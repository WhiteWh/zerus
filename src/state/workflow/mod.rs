//! Session Workflow on the session's owning computer
//! (docs/superpowers/plans/2026-11-28-session-workflow.md).
//!
//! `hgs project workflow <op> --json` with the request on stdin. The graph,
//! its validation and every transition come from `zerus_workflow`; the
//! journal is the CodeLore ledger of the project's store, or of a local store
//! under the state folder when the project has no memory. This process is a
//! run's only writer: every write names the heads it read.

mod ledger;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use zerus_workflow::step::{Next, Report, RunState};
use zerus_workflow::{Definition, Sample};

use super::*;
use ledger::{Ledger, WriteError};

pub(crate) const MARKER: &str = "session-workflow-v1";
/// Visits one `show` returns, newest last.
const PAGE: usize = 50;

pub(crate) fn dispatch(args: &[String]) -> Result<i32> {
    if args.len() != 2 || args[1] != "--json" {
        return Err(format!(
            "usage: hgs project workflow validate|preview|draft-get|draft-save|apply|enable|start|report|show --json (JSON stdin), {MARKER}"
        ));
    }
    let input = stdin_json()?;
    let result = run(&args[0], &input).map_err(|error| format!("{error:#}"))?;
    println!("{result}");
    Ok(0)
}

pub(crate) fn run(op: &str, input: &Value) -> anyhow::Result<Value> {
    match op {
        "validate" => Ok(json!({"problems": zerus_workflow::validate(&definition(&input["definition"])?)})),
        "preview" => {
            let samples: Vec<Sample> = serde_json::from_value(input["samples"].clone()).context("samples")?;
            match zerus_workflow::preview(&definition(&input["definition"])?, &samples) {
                Ok(steps) => Ok(json!({"steps": steps})),
                Err(problems) => Ok(json!({"problems": problems})),
            }
        }
        _ => {
            let place = Place::of(input)?;
            let _guard = lock(None).map_err(|error| anyhow!(error))?;
            let result = match op {
                "draft-get" => return place.draft_get(),
                "show" => return place.show(),
                "draft-save" => place.draft_save(input),
                "apply" => place.apply(input),
                "enable" => place.enable(input),
                "start" => place.start(input),
                "report" => place.report(input),
                _ => bail!("unknown workflow operation {op}"),
            };
            // A refused write may still have written its first lines (a
            // report's visit): the journal is committed either way.
            let committed = ledger::commit_journal(&place.ledger.store, &format!("lore: Session Workflow {op}"));
            let mut value = result?;
            if let Err(error) = committed {
                value["journal_note"] = json!(format!("The journal is written but not committed: {error:#}"));
            }
            Ok(value)
        }
    }
}

fn definition(value: &Value) -> anyhow::Result<Definition> {
    serde_json::from_value(value.clone()).context("definition")
}

fn heads(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn written(result: std::result::Result<String, WriteError>) -> anyhow::Result<String> {
    result.map_err(|error| anyhow!("{error}"))
}

fn object(pairs: Value) -> Map<String, Value> {
    pairs.as_object().cloned().unwrap_or_default()
}

/// A session's workflow: its stable session ID and the ledger it lives in.
struct Place {
    session: String,
    ledger: Ledger,
}

impl Place {
    fn of(input: &Value) -> anyhow::Result<Self> {
        let name = string(input, "session");
        let record = read(name).map_err(|error| anyhow!("{name}: {error}"))?;
        let session = string(&record, "session_id").to_owned();
        if session.is_empty() {
            bail!("{name} has no session ID yet; a workflow attaches to a session Zerus has identified");
        }
        let expected = string(input, "session_id");
        if !expected.is_empty() && expected != session {
            bail!("The session changed; open its workflow again");
        }
        let store = store_for(string(input, "project"))?;
        ledger::ensure_kinds(&store)?;
        let bin = super::teams::lore_sync::lore_bin().ok_or_else(|| anyhow!("The lore binary is not installed beside hgs"))?;
        Ok(Self { session, ledger: Ledger { bin, pending: pending_file(&store)?, store } })
    }

    fn attachment(&self) -> anyhow::Result<Option<ledger::Entry>> {
        self.ledger.get("workflow-attachment", &self.session)
    }

    fn draft_get(&self) -> anyhow::Result<Value> {
        Ok(match self.ledger.get("workflow-draft", &self.session)? {
            Some(entry) => json!({"definition": entry.set.get("definition"), "base": entry.set.get("base"), "heads": entry.heads}),
            None => json!({"definition": null, "base": 0, "heads": []}),
        })
    }

    fn draft_save(&self, input: &Value) -> anyhow::Result<Value> {
        let definition = definition(&input["definition"])?;
        let base = self.attachment()?.and_then(|entry| entry.set.get("revision").and_then(Value::as_u64)).unwrap_or(0);
        let set = object(json!({"session": self.session, "definition": definition, "base": base}));
        let id = written(self.ledger.write("workflow-draft", &self.session, set, &heads(&input["heads"])))?;
        Ok(json!({"heads": [id], "problems": zerus_workflow::validate(&definition)}))
    }

    /// Pins the draft as the next revision and attaches it, execution off.
    fn apply(&self, input: &Value) -> anyhow::Result<Value> {
        let draft = self.ledger.get("workflow-draft", &self.session)?.ok_or_else(|| anyhow!("There is no draft to apply"))?;
        if draft.heads != heads(&input["draft_heads"]) {
            bail!("The draft changed meanwhile; review it again");
        }
        let mut definition = definition(draft.set.get("definition").unwrap_or(&Value::Null))?;
        let attachment = self.attachment()?;
        let previous = attachment.as_ref().and_then(|entry| entry.set.get("revision").and_then(Value::as_u64)).unwrap_or(0);
        definition.revision = previous + 1;
        let problems = zerus_workflow::validate(&definition);
        if !problems.is_empty() {
            return Ok(json!({"problems": problems}));
        }
        let key = format!("{}/r{}", self.session, definition.revision);
        let set = object(json!({"session": self.session, "revision": definition.revision, "definition": definition}));
        written(self.ledger.write("workflow-revision", &key, set, &[]))?;
        let run = attachment.as_ref().and_then(|entry| entry.set.get("run").cloned()).unwrap_or(json!(""));
        let set = object(json!({"session": self.session, "revision": definition.revision, "enabled": false, "run": run}));
        let expected = attachment.map(|entry| entry.heads).unwrap_or_default();
        let id = written(self.ledger.write("workflow-attachment", &self.session, set, &expected))?;
        Ok(json!({"revision": definition.revision, "enabled": false, "heads": [id]}))
    }

    fn enable(&self, input: &Value) -> anyhow::Result<Value> {
        let attachment = self.attachment()?.ok_or_else(|| anyhow!("No workflow is attached to this session"))?;
        let enabled = input["enabled"].as_bool().ok_or_else(|| anyhow!("enabled"))?;
        let mut set = attachment.set.clone();
        set.insert("enabled".into(), json!(enabled));
        let id = written(self.ledger.write("workflow-attachment", &self.session, set, &heads(&input["heads"])))?;
        Ok(json!({"enabled": enabled, "heads": [id]}))
    }

    fn revision(&self, revision: u64) -> anyhow::Result<Definition> {
        let entry = self
            .ledger
            .get("workflow-revision", &format!("{}/r{revision}", self.session))?
            .ok_or_else(|| anyhow!("Revision {revision} is missing from the journal"))?;
        definition(entry.set.get("definition").unwrap_or(&Value::Null))
    }

    fn run_entry(&self, run: &str) -> anyhow::Result<ledger::Entry> {
        let entry = self.ledger.get("workflow-run", run)?.ok_or_else(|| anyhow!("Run {run} is not in the journal"))?;
        if entry.set.get("session").and_then(Value::as_str) != Some(self.session.as_str()) {
            bail!("Run {run} belongs to another session");
        }
        Ok(entry)
    }

    /// Starts a run of the attached revision for `request`: one active run a chat.
    fn start(&self, input: &Value) -> anyhow::Result<Value> {
        let attachment = self.attachment()?.ok_or_else(|| anyhow!("No workflow is attached to this session"))?;
        if attachment.heads != heads(&input["heads"]) {
            bail!("The attachment changed meanwhile; read it again");
        }
        if attachment.set.get("enabled") != Some(&json!(true)) {
            bail!("The workflow is off for this session; turn it on to start a run");
        }
        let active = attachment.set.get("run").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !active.is_empty() && self.run_entry(&active)?.set["next"]["next"] != "finished" {
            bail!("Run {active} is still active in this session");
        }
        let request = string(input, "request").trim().to_owned();
        if request.is_empty() {
            bail!("A run starts with a request");
        }
        let revision = attachment.set.get("revision").and_then(Value::as_u64).unwrap_or(0);
        let def = self.revision(revision)?;
        let (state, next) = zerus_workflow::start(&def).map_err(|problem| anyhow!(problem.message))?;
        let run = uuid::Uuid::new_v4().to_string();
        self.record_visit(&run, &next)?;
        let set = object(json!({"session": self.session, "revision": revision, "request": request, "state": state, "next": next}));
        let run_id = written(self.ledger.write("workflow-run", &run, set, &[]))?;
        let mut attached = attachment.set.clone();
        attached.insert("run".into(), json!(run));
        written(self.ledger.write("workflow-attachment", &self.session, attached, &attachment.heads))?;
        Ok(json!({"run": run, "next": next, "heads": [run_id]}))
    }

    /// A new visit's entry when the run waits at a step. A visit already
    /// there for the same step (a report retried after a crash) is kept.
    fn record_visit(&self, run: &str, next: &Next) -> anyhow::Result<()> {
        if let Next::Wait { node, visit } = next {
            let key = format!("{run}/v{visit:06}");
            match self.ledger.get("workflow-visit", &key)? {
                Some(entry) if entry.set.get("node").and_then(Value::as_str) == Some(node.as_str()) => {}
                Some(_) => bail!("Visit {key} belongs to another step; the journal needs review"),
                None => {
                    let set = object(json!({"run": run, "visit": visit, "node": node}));
                    written(self.ledger.write("workflow-visit", &key, set, &[]))?;
                }
            }
        }
        Ok(())
    }

    /// The outcome of the step the run waits at, then the next step.
    ///
    /// Three writes, the run's last: the reported visit, the next visit, the
    /// run. The run is the commit point, so after a crash between them the
    /// same report with the same run heads finishes what was begun; each
    /// earlier write is found and kept, never written twice.
    fn report(&self, input: &Value) -> anyhow::Result<Value> {
        let run = string(input, "run").to_owned();
        let entry = self.run_entry(&run)?;
        if entry.heads != heads(&input["heads"]) {
            bail!("The run moved on meanwhile; read it again");
        }
        let state: RunState = serde_json::from_value(entry.set.get("state").cloned().unwrap_or_default()).context("run state")?;
        let revision = entry.set.get("revision").and_then(Value::as_u64).unwrap_or(0);
        let def = self.revision(revision)?;
        let report: Report = serde_json::from_value(json!({
            "node": input["node"], "outcome": input["outcome"], "result": input.get("result").cloned().unwrap_or(json!({}))
        }))
        .context("report")?;
        let (next_state, next) = zerus_workflow::advance(&def, &state, &report).map_err(|problem| anyhow!(problem.message))?;
        let key = format!("{run}/v{:06}", state.visits);
        let visit = self.ledger.get("workflow-visit", &key)?.ok_or_else(|| anyhow!("Visit {key} is not in the journal"))?;
        let mut note = Value::Null;
        let record = match visit.set.get("outcome").and_then(Value::as_str) {
            Some(outcome) if outcome == report.outcome => visit.set.get("record").cloned().unwrap_or(json!("")),
            Some(outcome) => bail!("Visit {key} already reported {outcome}; resend that report to continue"),
            None => {
                let result = if report.result.is_object() { report.result.clone() } else { json!({"value": report.result}) };
                let record = match knowledge(&def, &run, state.visits, &report.node, &report.outcome, &result) {
                    Some((kind, body)) => match self.ledger.add_record(kind, &body) {
                        Ok(id) => json!(id),
                        Err(reason) => {
                            note = json!(format!("Not recorded in CodeLore: {reason}"));
                            json!("")
                        }
                    },
                    None => json!(""),
                };
                let mut reported = visit.set.clone();
                reported.insert("outcome".into(), json!(report.outcome));
                reported.insert("result".into(), result);
                reported.insert("record".into(), record.clone());
                written(self.ledger.write("workflow-visit", &key, reported, &visit.heads))?;
                record
            }
        };
        self.record_visit(&run, &next)?;
        let mut set = entry.set.clone();
        set.insert("state".into(), json!(next_state));
        set.insert("next".into(), json!(next));
        let id = written(self.ledger.write("workflow-run", &run, set, &entry.heads))?;
        Ok(json!({"run": run, "next": next, "heads": [id], "record": record, "note": note}))
    }

    /// The attachment and the active run with its latest visits.
    fn show(&self) -> anyhow::Result<Value> {
        let Some(attachment) = self.attachment()? else {
            return Ok(json!({"attachment": null, "run": null}));
        };
        let run = attachment.set.get("run").and_then(Value::as_str).unwrap_or_default().to_owned();
        let run_view = if run.is_empty() {
            Value::Null
        } else {
            let entry = self.run_entry(&run)?;
            let visits = self.ledger.find("workflow-visit", "run", &run)?;
            let shown: Vec<Value> = visits.iter().skip(visits.len().saturating_sub(PAGE)).map(|(key, set)| json!({"key": key, "visit": set})).collect();
            json!({"id": run, "request": entry.set.get("request"), "revision": entry.set.get("revision"),
                "next": entry.set.get("next"), "iterations": entry.set["state"]["iterations"], "heads": entry.heads,
                "visits": shown, "visit_total": visits.len()})
        };
        Ok(json!({"attachment": {"revision": attachment.set.get("revision"), "enabled": attachment.set.get("enabled"), "heads": attachment.heads},
            "run": run_view}))
    }
}

/// What a reported visit teaches, as a CodeLore record: a review's verdict
/// is a decision; a command's result measured at a commit is a reading. Every
/// record names its run and visit; anything else stays in the journal only.
fn knowledge(def: &Definition, run: &str, visit: u64, node: &str, outcome: &str, result: &Value) -> Option<(&'static str, Value)> {
    use zerus_workflow::model::{NodeKind, Reviewer};
    let step = def.node(node)?;
    let label = if step.label.trim().is_empty() { step.id.as_str() } else { step.label.trim() };
    let short: String = run.chars().take(8).collect();
    let cite = format!("run {short}, visit {visit}");
    let text = |field: &str| result.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
    match &step.kind {
        NodeKind::Review { reviewer, .. } => {
            let decided_by = match reviewer {
                Reviewer::Person => text("by").unwrap_or("person").to_owned(),
                Reviewer::Role { role } => role.clone(),
            };
            Some(("decision", json!({"area": ledger::AREA, "title": clip(&format!("{label}: {outcome} ({cite})"), 120),
                "question": clip(&format!("{label} in Session Workflow {cite}"), 300), "choice": outcome,
                "reason": clip(text("reason").unwrap_or("No reason given"), 600), "decided_by": decided_by, "status": "active"})))
        }
        NodeKind::Command { command, .. } => {
            let commit = text("commit")?;
            let mut values = result.as_object()?.clone();
            values.remove("commit");
            let value = clip(&Value::Object(values).to_string(), 300);
            Some(("reading", json!({"area": ledger::AREA, "title": clip(&format!("{label}: {value} ({cite})"), 120),
                "what": clip(label, 200), "command": clip(command, 300), "value": value, "measured_at": commit, "status": "current"})))
        }
        _ => None,
    }
}

fn clip(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The project's store when its memory is on, else this computer's local
/// workflow store under the state folder (created on first use).
fn store_for(project: &str) -> anyhow::Result<PathBuf> {
    if super::project_memory::project_enabled(project) {
        let store = super::project_memory::entry(project)?.store_path(project);
        if store.join("lore.toml").is_file() {
            return Ok(store);
        }
    }
    let local = local_store();
    super::project_memory::init_store(&local)?;
    Ok(local)
}

fn local_store() -> PathBuf {
    root().join("lore").join("workflows")
}

/// This writer's pending lines for `store`, outside every store's journals.
fn pending_file(store: &Path) -> anyhow::Result<PathBuf> {
    let digest = Sha256::digest(store.to_string_lossy().as_bytes());
    let name: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    let dir = root().join("workflow-pending");
    std::fs::create_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
    Ok(dir.join(format!("{name}.jsonl")))
}
