//! Session Workflow's journal in a CodeLore ledger (FORMAT.md section 8),
//! driven through the pinned `lore` binary as the rest of hgs drives it.
//!
//! The owner's service is a run's only writer. A write names the heads it
//! read: when the entry moved meanwhile it is refused here, before lore
//! would record a conflict. Every line goes to a pending file first, so its
//! content-hash ID is known before it reaches the journal; a write whose
//! move into the journal is not confirmed is looked up by that ID and never
//! written again as a new line.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};

/// The CodeLore area of what runs learn (plan, Knowledge in CodeLore).
/// One area for every workflow: lore areas are declared in lore.toml, and a
/// record names its run and visit in its title.
pub(crate) const AREA: &str = "workflow";

/// Who writes: lore's ledger names allow `[a-z0-9][a-z0-9._-]*`.
pub(crate) const BY: &str = "zerus-workflow";

/// The ledger kinds Session Workflow declares in a store's lore.toml, with
/// their fields (plan section 4). Fields are only ever added; a field no
/// longer written is retired, never removed (FORMAT.md section 8).
pub(crate) const KINDS: &[(&str, &[(&str, &str)])] = &[
    ("workflow-draft", &[("session", "string"), ("definition", "object"), ("base", "number"), ("layout", "object"), ("executors", "object")]),
    ("workflow-revision", &[("session", "string"), ("revision", "number"), ("definition", "object")]),
    ("workflow-attachment", &[("session", "string"), ("revision", "number"), ("enabled", "bool"), ("run", "string"), ("executors", "object")]),
    ("workflow-run", &[("session", "string"), ("revision", "number"), ("request", "string"), ("state", "object"), ("next", "object")]),
    ("workflow-visit", &[("run", "string"), ("visit", "number"), ("page", "number"), ("node", "string"), ("outcome", "string"), ("result", "object"), ("record", "string"), ("attempt", "string"), ("delivery", "string")]),
    // The designer conversation of a session: the person's requests and the
    // agent's answers and proposed drafts, newest last and bounded.
    ("workflow-design", &[("session", "string"), ("thread", "object")]),
    // A project's saved workflows, by name.
    ("workflow-template", &[("name", "string"), ("description", "string"), ("definition", "object"), ("layout", "object")]),
    // The session Zerus started for a role of a chat's workflow: its start
    // (written before it happens), its name once seen, and what it runs.
    ("workflow-executor", &[("session", "string"), ("role", "string"), ("name", "string"), ("launch", "string"), ("spec", "object")]),
];

/// One entry as `lore ledger get` folds it.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Entry {
    pub set: Map<String, Value>,
    pub heads: Vec<String>,
    pub conflicted: bool,
}

#[derive(Debug)]
pub(crate) enum WriteError {
    /// The entry changed since the caller read it: nothing was written.
    Stale,
    /// Refused before any line reached the journal.
    Refused(String),
    /// The line `id` may or may not be in the journal: look it up, never rewrite it.
    Unknown { id: String, reason: String },
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteError::Stale => write!(f, "The workflow changed meanwhile; read it again"),
            WriteError::Refused(reason) => write!(f, "{reason}"),
            WriteError::Unknown { id, reason } => write!(f, "The workflow write {id} is not confirmed: {reason}"),
        }
    }
}

pub(crate) struct Ledger {
    pub bin: PathBuf,
    pub store: PathBuf,
    /// This writer's pending file, outside the store's journals.
    pub pending: PathBuf,
}

impl Ledger {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.bin);
        command.arg("-C").arg(&self.store).args(["--json", "--by", BY]).args(args);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // The store's git never takes the caller's identity or repository.
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "LORE_BY"] {
            command.env_remove(name);
        }
        command
    }

    fn run(&self, args: &[&str], stdin: &str) -> std::result::Result<Value, String> {
        let mut child = self.command(args).spawn().map_err(|error| format!("lore did not start: {error}"))?;
        if let Some(mut input) = child.stdin.take() {
            use std::io::Write;
            let _ = input.write_all(stdin.as_bytes());
        }
        let output = child.wait_with_output().map_err(|error| format!("lore failed: {error}"))?;
        let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        if output.status.success() {
            return Ok(value);
        }
        let details: Vec<&str> = value["details"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if let Some(error) = value["error"].as_str() {
            return Err(if details.is_empty() { error.to_owned() } else { format!("{error}: {}", details.join("; ")) });
        }
        Err(String::from_utf8_lossy(&output.stderr).lines().find(|line| !line.trim().is_empty()).unwrap_or("lore refused").to_owned())
    }

    /// The entry in force, or None when it was never written. A state that is
    /// not complete (a journal cut short) is refused: the engine never decides
    /// on part of a run.
    pub(crate) fn get(&self, kind: &str, key: &str) -> Result<Option<Entry>> {
        let value = match self.run(&["ledger", "get", kind, key], "") {
            Ok(value) => value,
            // lore answers an entry never written with this refusal.
            Err(error) if error.starts_with("no ledger entry") => return Ok(None),
            Err(error) => bail!(error),
        };
        if value["complete"] != true {
            bail!("The workflow journal is not complete; lore ledger repair may be needed");
        }
        let heads: Vec<String> = value["heads"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        if heads.is_empty() {
            return Ok(None);
        }
        Ok(Some(Entry {
            set: value["set"].as_object().cloned().unwrap_or_default(),
            heads,
            conflicted: value["conflicts"].as_object().is_some_and(|conflicts| !conflicts.is_empty()),
        }))
    }

    /// The entries of `kind` whose `field` equals `value`, by key.
    #[cfg(test)]
    pub(crate) fn find(&self, kind: &str, field: &str, value: &str) -> Result<Vec<(String, Map<String, Value>)>> {
        self.find_all(kind, &[(field, value)])
    }

    /// The entries of `kind` matching every `field=value`, by key.
    pub(crate) fn find_all(&self, kind: &str, wheres: &[(&str, &str)]) -> Result<Vec<(String, Map<String, Value>)>> {
        let filters: Vec<String> = wheres.iter().map(|(field, value)| format!("{field}={value}")).collect();
        let mut args = vec!["ledger", "find", kind];
        for filter in &filters {
            args.extend(["--where", filter.as_str()]);
        }
        let found = self.run(&args, "").map_err(|error| anyhow!(error))?;
        let mut entries: Vec<(String, Map<String, Value>)> = found["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| Some((entry["key"].as_str()?.to_owned(), entry["set"].as_object()?.clone())))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(entries)
    }

    /// Writes `set` on `kind`/`key` when its heads are still `expected`
    /// (empty for a new entry); the new line's ID.
    pub(crate) fn write(&self, kind: &str, key: &str, set: Map<String, Value>, expected: &[String]) -> std::result::Result<String, WriteError> {
        let current = self.get(kind, key).map_err(|error| WriteError::Refused(format!("{error:#}")))?;
        let heads = current.as_ref().map(|entry| entry.heads.clone()).unwrap_or_default();
        if heads != expected || current.as_ref().is_some_and(|entry| entry.conflicted) {
            return Err(WriteError::Stale);
        }
        let line = json!({"kind": kind, "key": key, "set": set, "parents": heads});
        let pending = self.pending.to_string_lossy().into_owned();
        let staged = self
            .run(&["ledger", "set", "--batch", "--to", &pending], &format!("{line}\n"))
            .map_err(WriteError::Refused)?;
        let id = staged["lines"][0]["id"].as_str().map(str::to_owned).ok_or_else(|| WriteError::Refused("lore named no line".into()))?;
        match self.run(&["ledger", "promote", &pending, "--id", &id], "") {
            Ok(moved) if moved["moved"].as_array().is_some_and(|ids| ids.iter().any(|moved| moved == id.as_str())) || moved["already"].as_u64().unwrap_or(0) > 0 => Ok(id),
            Ok(other) => Err(WriteError::Unknown { id, reason: format!("lore moved {}", other["moved"]) }),
            Err(reason) => Err(WriteError::Unknown { id, reason }),
        }
    }
}

impl Ledger {
    /// Adds one knowledge record of `kind` to the store; its ID. A record lore
    /// already holds (a report retried after a crash) answers with that ID.
    pub(crate) fn add_record(&self, kind: &str, record: &Value) -> std::result::Result<String, String> {
        match self.run(&["add", kind, "--json", "--skip-duplicates"], &record.to_string()) {
            Ok(added) => added["records"][0]["id"].as_str().map(str::to_owned).ok_or_else(|| "lore named no record".to_owned()),
            // "left out '<title>': it is <id> (words 1.0)"
            Err(error) if error.contains("duplicate") => error
                .split_once("it is ")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .map(str::to_owned)
                .ok_or(error),
            Err(error) => Err(error),
        }
    }
}

/// Declares Session Workflow's ledger kinds in `store`'s lore.toml (adding a
/// `[ledger]` table when it has none), and commits that in a store that is
/// its own repository. A kind or field already declared is left as it is.
pub(crate) fn ensure_kinds(store: &Path) -> Result<()> {
    let path = store.join("lore.toml");
    let text = std::fs::read_to_string(&path).with_context(|| format!("{}", path.display()))?;
    let updated = with_kinds(&text)?;
    if updated == text {
        return Ok(());
    }
    std::fs::write(&path, &updated).with_context(|| format!("{}", path.display()))?;
    crate::state::project_memory::commit_config(store, "lore: Session Workflow ledger kinds")
}

/// Commits the store's ledger journals and records after a workflow write,
/// in a private Zerus store (a project's shared tree commits its own way).
pub(crate) fn commit_journal(store: &Path, subject: &str) -> Result<()> {
    let text = std::fs::read_to_string(store.join("lore.toml")).unwrap_or_default();
    let document = text.parse::<toml_edit::DocumentMut>().ok();
    let dir = |table: &str, default: &str| {
        document.as_ref().and_then(|doc| doc.get(table)).and_then(|item| if table == "ledger" { item.get("dir") } else { Some(item) })
            .and_then(|item| item.as_str()).unwrap_or(default).to_owned()
    };
    let journals = dir("ledger", "ledger");
    let records = dir("dir", "lore");
    let paths: Vec<&str> = [journals.as_str(), records.as_str()].into_iter().filter(|path| store.join(path).exists()).collect();
    if paths.is_empty() {
        return Ok(());
    }
    crate::state::project_memory::commit_paths(store, &paths, subject)
}

/// `text` with the workflow kinds declared; unchanged when they all are.
pub(crate) fn with_kinds(text: &str) -> Result<String> {
    let mut document = text.parse::<toml_edit::DocumentMut>().context("lore.toml does not parse")?;
    let mut changed = false;
    let areas = document.entry("areas").or_insert(toml_edit::value(toml_edit::Array::new()));
    let areas = areas.as_array_mut().ok_or_else(|| anyhow!("lore.toml's areas is not a list"))?;
    if !areas.iter().any(|area| area.as_str() == Some(AREA)) {
        areas.push(AREA);
        changed = true;
    }
    let ledger = document.entry("ledger").or_insert(toml_edit::table());
    let ledger = ledger.as_table_mut().ok_or_else(|| anyhow!("lore.toml's ledger is not a table"))?;
    if !ledger.contains_key("dir") {
        ledger.insert("dir", toml_edit::value("ledger"));
    }
    let kinds = ledger.entry("kinds").or_insert(toml_edit::table());
    let kinds = kinds.as_table_mut().ok_or_else(|| anyhow!("lore.toml's ledger.kinds is not a table"))?;
    kinds.set_implicit(true);
    for (kind, fields) in KINDS {
        let table = kinds.entry(kind).or_insert(toml_edit::table());
        let table = table.as_table_mut().ok_or_else(|| anyhow!("ledger kind {kind} is not a table"))?;
        for (field, kind_of) in *fields {
            if !table.contains_key(field) {
                table.insert(field, toml_edit::value(*kind_of));
                changed = true;
            }
        }
    }
    Ok(if changed { document.to_string() } else { text.to_owned() })
}
