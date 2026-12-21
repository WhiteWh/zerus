//! WhiteWh fork (docs/fork-project-panel.md): a project's setup on this
//! computer in one place. Where its agents run (the routing the desktop's
//! project panel edits and New session follows), whether AI agents may read
//! and change that setup, and whether Project tools pairing may go over the
//! verified SSH connection instead of a code typed on the other desktop.
//!
//! The person turns either permission on (the desktop, or a terminal outside
//! any agent). An agent may turn them off, never on. AI access is on by
//! default; pairing over SSH is off by default.
use super::*;
use serde_json::{json, Map};
use std::{collections::BTreeMap, io::Write};

const FILE: &str = "project-setup-v1.json";
const LOCK: &str = "project-setup.lock";
const SETUP_SCHEMA: u32 = 1;
const MAX_PROJECTS: usize = 512;
const MAX_COMPUTERS: usize = 64;

const USAGE: &str = "usage: hgs project setup [PROJECT] [--json] | hgs project setup set --json (JSON stdin) | \
hgs project setup connect PROJECT COMPUTER [--workspace PATH] [--folder PATH] [--json] | \
hgs project route PROJECT COMPUTER on|off|tools|folder [--workspace PATH] [--json]";
const AI_OFF: &str = "AI access to this project's setup is off. The person turns it on in the project's panel.";

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Book {
    schema: u32,
    #[serde(default)]
    projects: BTreeMap<String, Entry>,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ai_access: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ssh_pairing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    routing: Option<Routing>,
}

impl Entry {
    fn ai(&self) -> bool {
        self.ai_access != Some(false)
    }
    fn ssh(&self) -> bool {
        self.ssh_pairing == Some(true)
    }
    fn routing(&self) -> Routing {
        self.routing.clone().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Folder,
    Tools,
}

/// One computer of the pool, in the desktop's own JSON form.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
struct PoolEntry {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    workspace: String,
}

/// The routing, in the desktop's JSON form (`ui/sessions/project-agents.ts`).
/// The pool is keyed by computer: "" is this computer, otherwise its alias.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Routing {
    #[serde(default)]
    pool: BTreeMap<String, PoolEntry>,
    #[serde(default)]
    agent: String,
    #[serde(default)]
    account: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    last: String,
    #[serde(default = "yes", rename = "autoGrant")]
    auto_grant: bool,
}

fn yes() -> bool {
    true
}

impl Default for Routing {
    fn default() -> Self {
        Self {
            pool: BTreeMap::new(),
            agent: String::new(),
            account: String::new(),
            model: String::new(),
            last: String::new(),
            auto_grant: true,
        }
    }
}

fn text(value: &str, limit: usize) -> bool {
    value.len() <= limit && !value.chars().any(char::is_control)
}

fn computer_key(value: &str) -> bool {
    text(value, 256) && !value.contains(['/', '\\'])
}

impl Routing {
    fn check(&mut self) -> Result<(), String> {
        if self.pool.len() > MAX_COMPUTERS {
            return Err(format!("at most {MAX_COMPUTERS} computers in a project's pool"));
        }
        for (computer, entry) in &mut self.pool {
            if !computer_key(computer) {
                return Err(format!("invalid computer {computer:?}"));
            }
            if !text(&entry.workspace, 1024) {
                return Err(format!("invalid working folder for {computer:?}"));
            }
            if computer.is_empty() {
                entry.mode = Mode::Folder;
            }
        }
        if !text(&self.agent, 32) || !text(&self.account, 256) || !text(&self.model, 256) || !computer_key(&self.last) {
            return Err("invalid New session defaults".into());
        }
        Ok(())
    }

    fn entry(&self, computer: &str) -> PoolEntry {
        self.pool.get(computer).cloned().unwrap_or(PoolEntry { enabled: true, ..PoolEntry::default() })
    }
}

fn read(config: &Config) -> Decision<Book> {
    match read_private_config::<Book>(config, FILE) {
        Ok(book) if book.schema == SETUP_SCHEMA => Ok(book),
        Ok(_) => Err(Refusal::LocalUnavailable),
        Err(Refusal::ToolNotGranted) => Ok(Book { schema: SETUP_SCHEMA, projects: BTreeMap::new() }),
        Err(reason) => Err(reason),
    }
}

fn write(config: &Config, book: &Book) -> Decision<()> {
    let unavailable = |_| Refusal::LocalUnavailable;
    let bytes = serde_json::to_vec(book).map_err(|_| Refusal::InvalidRequest)?;
    if bytes.len() as u64 > MAX_CONFIGURATION {
        return Err(Refusal::RequestTooLarge);
    }
    let mut file = tempfile::NamedTempFile::new_in(&config.dir).map_err(unavailable)?;
    platform::owner_only_file(file.path()).map_err(unavailable)?;
    if !platform::verify_private_file(file.as_file()).map_err(unavailable)? {
        return Err(Refusal::LocalUnavailable);
    }
    file.write_all(&bytes).map_err(unavailable)?;
    file.as_file().sync_all().map_err(unavailable)?;
    platform::persist(file, config.dir.join(FILE)).map_err(|_| Refusal::LocalUnavailable)?;
    platform::sync_dir(&config.dir).map_err(unavailable)
}

fn update<T>(config: &Config, edit: impl FnOnce(&mut Book) -> Result<T, String>) -> Result<T, String> {
    let refusal = |reason: Refusal| reason.message().to_owned();
    let lock = platform::no_follow(platform::private_open(
        fs::OpenOptions::new().read(true).write(true).create(true).truncate(false),
    ))
    .open(config.dir.join(LOCK))
    .map_err(|_| refusal(Refusal::LocalUnavailable))?;
    if !platform::verify_private_file(&lock).unwrap_or(false) {
        return Err(refusal(Refusal::LocalUnavailable));
    }
    fs2::FileExt::lock_exclusive(&lock).map_err(|_| refusal(Refusal::LocalUnavailable))?;
    let mut book = read(config).map_err(refusal)?;
    let result = edit(&mut book)?;
    book.projects.retain(|_, entry| *entry != Entry::default());
    if book.projects.len() > MAX_PROJECTS {
        return Err(format!("at most {MAX_PROJECTS} project setups on a computer"));
    }
    write(config, &book).map_err(refusal)?;
    Ok(result)
}

fn entry(config: &Config, project: &str) -> Entry {
    read(config).ok().and_then(|mut book| book.projects.remove(project)).unwrap_or_default()
}

/// Whether an AI agent may read and change this project's setup (on by default).
pub(in crate::project_tool) fn ai_allowed(config: &Config, project: &str) -> bool {
    entry(config, project).ai()
}

/// Whether Project tools pairing for this project may go over the verified
/// SSH connection without a code (off by default).
pub(in crate::project_tool) fn ssh_pairing(config: &Config, project: &str) -> bool {
    entry(config, project).ssh()
}

/// Whether the project's routing grants Project tools access to a session of
/// `alias` without a review: that computer is in the pool, in Project tools
/// mode, and automatic access is on.
pub(in crate::project_tool) fn rule_grants(config: &Config, project: &str, alias: &str) -> bool {
    let routing = entry(config, project).routing();
    let pool = routing.pool.get(alias);
    !alias.is_empty() && routing.auto_grant && pool.is_some_and(|entry| entry.enabled && entry.mode == Mode::Tools)
}

/// Whether the caller is an agent rather than the person.
pub(in crate::project_tool) fn agent_caller() -> bool {
    #[cfg(windows)]
    if crate::state::backend::host::HOST.caller_session().is_some() {
        return true;
    }
    cli::agent_caller()
}

fn fail(message: impl Into<String>) -> cli::Error {
    cli::Error::new(2, message.into())
}

/// The project's ID from its ID or its unique name.
fn project(config: &Config, wanted: &str) -> cli::Result<(String, String)> {
    let projects = swarm::projects(config).map_err(|error| fail(error.to_string()))?;
    if let Some(found) = projects.iter().find(|(id, _)| id == wanted) {
        return Ok(found.clone());
    }
    let named: Vec<_> = projects.iter().filter(|(_, name)| name.eq_ignore_ascii_case(wanted)).collect();
    match named.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(fail(format!("no project {wanted:?}; hgs swarm get lists them"))),
        _ => Err(fail(format!("several projects are named {wanted:?}; use the project ID"))),
    }
}

/// The pool key of a computer: "" for this one, otherwise a configured alias.
fn computer(config: &Config, wanted: &str) -> cli::Result<String> {
    if wanted.is_empty() || wanted == "local" || config.is_self(wanted) || wanted.eq_ignore_ascii_case(config.host()) {
        return Ok(String::new());
    }
    if config.peers.iter().any(|alias| alias == wanted) {
        return Ok(wanted.to_owned());
    }
    Err(fail(format!("no computer {wanted:?}; hgs machine ls lists the configured ones")))
}

fn paired_with(config: &Config, project: &str) -> Vec<String> {
    Grants::load(config).map(|grants| grants.inbound.into_iter()
        .filter(|row| row.managed && row.project.id == project)
        .map(|row| row.peer_alias)
        .collect()).unwrap_or_default()
}

fn view(config: &Config, id: &str, name: &str, entry: &Entry, agent: bool) -> Value {
    if agent && !entry.ai() {
        return json!({"project":id,"name":name,"ai_access":false});
    }
    json!({
        "project": id, "name": name, "ai_access": entry.ai(), "ssh_pairing": entry.ssh(),
        "routing": entry.routing(), "paired": paired_with(config, id),
    })
}

fn describe(value: &Value) -> String {
    let mut out = format!("{} ({})\n", value["name"].as_str().unwrap_or_default(), value["project"].as_str().unwrap_or_default());
    if value["ai_access"] == false && value.get("routing").is_none() {
        out.push_str("  AI access to this setup is off.\n");
        return out;
    }
    let routing: Routing = serde_json::from_value(value["routing"].clone()).unwrap_or_default();
    out.push_str(&format!("  AI may read and change this setup: {}\n", if value["ai_access"] == true { "yes" } else { "no" }));
    out.push_str(&format!("  Pairing over SSH without a code: {}\n", if value["ssh_pairing"] == true { "yes" } else { "no" }));
    if routing.pool.is_empty() {
        out.push_str("  Agents run on every computer, each in its own project folder (no rules saved).\n");
    }
    let paired: Vec<String> = serde_json::from_value(value["paired"].clone()).unwrap_or_default();
    for (computer, entry) in &routing.pool {
        let label = if computer.is_empty() { "this computer" } else { computer.as_str() };
        let how = match entry.mode {
            Mode::Folder => "its own project folder".to_owned(),
            Mode::Tools => format!("Project tools to this computer, working in {}{}", if entry.workspace.is_empty() { "(no folder yet)" } else { &entry.workspace },
                if paired.contains(computer) { ", paired" } else { ", not paired" }),
        };
        out.push_str(&format!("  {label}: {}, {how}\n", if entry.enabled { "on" } else { "off" }));
    }
    out.push_str(&format!("  Project tools access by rule: {}\n", if routing.auto_grant { "yes" } else { "no" }));
    out
}

fn print(value: &Value, json_out: bool) {
    if json_out {
        println!("{value}");
    } else {
        print!("{}", describe(value));
    }
}

/// `hgs project setup ...` and `hgs project route ...`.
pub(crate) fn command(config: &Config, route: bool, args: &[String]) -> cli::Result<i32> {
    let json_out = args.iter().any(|arg| arg == "--json");
    let agent = agent_caller();
    let mut positional = Vec::new();
    let mut workspace = None;
    let mut folder = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--json" => {}
            "--workspace" => workspace = Some(rest.next().ok_or_else(|| fail(USAGE))?.clone()),
            "--folder" => folder = Some(rest.next().ok_or_else(|| fail(USAGE))?.clone()),
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(0);
            }
            other if other.starts_with("--") => return Err(fail(USAGE)),
            other => positional.push(other.to_owned()),
        }
    }
    if route {
        let [name, machine, state] = positional.as_slice() else { return Err(fail(USAGE)) };
        let (id, label) = project(config, name)?;
        let key = computer(config, machine)?;
        let value = change_routing(config, &id, &label, agent, |routing| {
            let mut entry = routing.entry(&key);
            match state.as_str() {
                "on" => entry.enabled = true,
                "off" => entry.enabled = false,
                "tools" if key.is_empty() => return Err("this computer always works in its own folder".into()),
                "tools" => { entry.enabled = true; entry.mode = Mode::Tools; }
                "folder" => { entry.enabled = true; entry.mode = Mode::Folder; }
                _ => return Err(USAGE.into()),
            }
            if let Some(path) = &workspace {
                entry.workspace = path.trim().to_owned();
            }
            routing.pool.insert(key.clone(), entry);
            Ok(())
        })?;
        print(&value, json_out);
        return Ok(0);
    }
    match positional.first().map(String::as_str) {
        Some("set") => {
            let mut input = Vec::new();
            io::stdin().lock().take(MAX_CONFIGURATION + 1).read_to_end(&mut input)?;
            if input.len() as u64 > MAX_CONFIGURATION {
                return Err(fail("the setup request is too large"));
            }
            let request: Value = serde_json::from_slice(state::without_bom(&input)).map_err(|_| fail("invalid setup JSON"))?;
            let value = set(config, &request, agent)?;
            print(&value, true);
            Ok(0)
        }
        Some("connect") => {
            let [_, name, machine] = positional.as_slice() else { return Err(fail(USAGE)) };
            let value = connect(config, name, machine, workspace.as_deref(), folder.as_deref(), agent)?;
            if json_out {
                println!("{value}");
            } else {
                println!("{}", value["summary"].as_str().unwrap_or_default());
            }
            Ok(if value["paired"] == true { 0 } else { 3 })
        }
        None => {
            let book = read(config).map_err(|reason| fail(reason.message()))?;
            let projects = swarm::projects(config).map_err(|error| fail(error.to_string()))?;
            let rows: Vec<Value> = projects.iter()
                .filter_map(|(id, name)| book.projects.get(id).map(|entry| view(config, id, name, entry, agent)))
                .collect();
            if json_out {
                println!("{}", json!({"projects": rows}));
            } else if rows.is_empty() {
                println!("No project has a saved setup: agents run on every computer in its own project folder.");
            } else {
                for row in &rows {
                    print!("{}", describe(row));
                }
            }
            Ok(0)
        }
        Some(name) if positional.len() == 1 => {
            let (id, label) = project(config, name)?;
            let entry = entry(config, &id);
            print(&view(config, &id, &label, &entry, agent), json_out);
            Ok(0)
        }
        _ => Err(fail(USAGE)),
    }
}

fn change_routing(
    config: &Config, id: &str, name: &str, agent: bool,
    edit: impl FnOnce(&mut Routing) -> Result<(), String>,
) -> cli::Result<Value> {
    let entry = update(config, |book| {
        let entry = book.projects.entry(id.to_owned()).or_default();
        if agent && !entry.ai() {
            return Err(AI_OFF.into());
        }
        let mut routing = entry.routing();
        edit(&mut routing)?;
        routing.check()?;
        entry.routing = Some(routing);
        Ok(entry.clone())
    }).map_err(fail)?;
    Ok(view(config, id, name, &entry, agent))
}

/// `hgs project setup set --json`: `project` (ID or name) and any of
/// `ai_access`, `ssh_pairing`, `routing` (the whole routing), `pool` (by
/// computer: `enabled`, `mode`, `workspace`), `agent`, `account`, `model`,
/// `last` and `autoGrant`.
fn set(config: &Config, request: &Value, agent: bool) -> cli::Result<Value> {
    let object = request.as_object().ok_or_else(|| fail("the setup request must be a JSON object"))?;
    const FIELDS: [&str; 10] = ["project", "ai_access", "ssh_pairing", "routing", "pool", "agent", "account", "model", "last", "autoGrant"];
    if let Some(unknown) = object.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        return Err(fail(format!("unknown setup field {unknown:?}")));
    }
    let (id, name) = project(config, object.get("project").and_then(Value::as_str).ok_or_else(|| fail("name the project"))?)?;
    let flag = |key: &str| -> cli::Result<Option<bool>> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(on)) => Ok(Some(*on)),
            _ => Err(fail(format!("{key} must be true or false"))),
        }
    };
    let (ai, ssh) = (flag("ai_access")?, flag("ssh_pairing")?);
    let mut pool_patch = Map::new();
    if let Some(pool) = object.get("pool") {
        pool_patch = pool.as_object().cloned().ok_or_else(|| fail("pool must map computers to their settings"))?;
    }
    let mut keys = BTreeMap::new();
    for machine in pool_patch.keys() {
        keys.insert(machine.clone(), computer(config, machine)?);
    }
    let whole: Option<Routing> = match object.get("routing") {
        None | Some(Value::Null) => None,
        Some(value) => Some(serde_json::from_value(value.clone()).map_err(|error| fail(format!("invalid routing: {error}")))?),
    };
    let entry = update(config, |book| {
        let entry = book.projects.entry(id.clone()).or_default();
        if agent {
            if !entry.ai() {
                return Err(AI_OFF.into());
            }
            if ssh == Some(true) && !entry.ssh() {
                return Err("Only the person turns on pairing over SSH, in the project's panel.".into());
            }
        }
        if let Some(on) = ai {
            entry.ai_access = (!on).then_some(false);
        }
        if let Some(on) = ssh {
            entry.ssh_pairing = on.then_some(true);
        }
        let mut routing = whole.clone().unwrap_or_else(|| entry.routing());
        for (machine, patch) in &pool_patch {
            let key = &keys[machine];
            let mut current = routing.entry(key);
            let patch = patch.as_object().ok_or_else(|| format!("invalid pool entry for {machine:?}"))?;
            for (field, value) in patch {
                match (field.as_str(), value) {
                    ("enabled", Value::Bool(on)) => current.enabled = *on,
                    ("mode", Value::String(mode)) if mode == "tools" => current.mode = Mode::Tools,
                    ("mode", Value::String(mode)) if mode == "folder" => current.mode = Mode::Folder,
                    ("workspace", Value::String(path)) => current.workspace = path.trim().to_owned(),
                    _ => return Err(format!("invalid pool field {field:?} for {machine:?}")),
                }
            }
            routing.pool.insert(key.clone(), current);
        }
        for (field, target) in [("agent", &mut routing.agent), ("account", &mut routing.account), ("model", &mut routing.model), ("last", &mut routing.last)] {
            match object.get(field) {
                None => {}
                Some(Value::String(value)) => *target = value.trim().to_owned(),
                Some(_) => return Err(format!("{field} must be text")),
            }
        }
        match object.get("autoGrant") {
            None => {}
            Some(Value::Bool(on)) => routing.auto_grant = *on,
            Some(_) => return Err("autoGrant must be true or false".into()),
        }
        routing.check()?;
        entry.routing = (routing != Routing::default()).then_some(routing);
        Ok(entry.clone())
    }).map_err(fail)?;
    Ok(view(config, &id, &name, &entry, agent))
}

/// `hgs project setup connect PROJECT COMPUTER`: in one step, the project's
/// Project tools profile for its folder here, COMPUTER in the pool in Project
/// tools mode with its working folder (also added to the project as that
/// computer's folder), and the pairing. Pairing goes over SSH when the
/// project allows it; otherwise the reply carries the code the person enters
/// on COMPUTER's desktop.
fn connect(config: &Config, name: &str, machine: &str, workspace: Option<&str>, folder: Option<&str>, agent: bool) -> cli::Result<Value> {
    let (id, label) = project(config, name)?;
    let alias = computer(config, machine)?;
    if alias.is_empty() {
        return Err(fail("this computer works in its own folder; connect another computer"));
    }
    let setup = entry(config, &id);
    if agent && !setup.ai() {
        return Err(fail(AI_OFF));
    }
    let (node, _, folders) = swarm::project_setup_view(config, &id).map_err(|error| fail(error.to_string()))?;
    let local: Vec<&Value> = folders.iter().filter(|f| f["machine_id"] == node.as_str()).collect();
    let chosen = match folder {
        Some(path) => local.iter().find(|f| f["path"].as_str().is_some_and(|p| swarm::same_folder_path(p, path))).copied()
            .ok_or_else(|| fail(format!("{label} has no folder {path:?} on this computer")))?,
        None => match local.as_slice() {
            [one] => *one,
            [] => return Err(fail(format!("{label} has no folder on this computer: add the project's folder here first"))),
            [first, ..] => *first,
        },
    };
    let folder_id = chosen["id"].as_str().unwrap_or_default().to_owned();
    let machine_id = Uuid::parse_str(&node).map_err(|_| fail("this computer's catalog identity is unavailable"))?;
    let peers = swarm::project_tool_peers(config).map_err(|error| fail(error.to_string()))?;
    let peer_machine = peers.iter().find(|(peer, _)| *peer == alias).map(|(_, id)| id.clone())
        .ok_or_else(|| fail(format!("{alias} is not a verified Windows peer of this computer's project catalog")))?;
    let current = setup.routing().entry(&alias);
    let workspace = workspace.map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned)
        .or_else(|| (!current.workspace.is_empty()).then(|| current.workspace.clone()))
        .or_else(|| folders.iter().find(|f| f["machine_id"] == peer_machine.as_str()).and_then(|f| f["path"].as_str()).map(str::to_owned))
        .ok_or_else(|| fail(format!("name the agent's working folder on {alias} with --workspace PATH")))?;
    if !text(&workspace, 1024) {
        return Err(fail("invalid working folder"));
    }
    let added = swarm::add_project_folder(config, &id, &peer_machine, &workspace, &format!("{label} agent"))
        .map_err(|error| fail(error.to_string()))?;
    change_routing(config, &id, &label, agent, |routing| {
        let mut entry = routing.entry(&alias);
        entry.enabled = true;
        entry.mode = Mode::Tools;
        entry.workspace = workspace.clone();
        routing.pool.insert(alias.clone(), entry);
        Ok(())
    })?;
    let mut result = profile::desktop::connect(config, &id, &folder_id, machine_id, &alias, setup.ssh())
        .map_err(|reason| fail(reason.message()))?;
    let checkout = chosen["path"].as_str().unwrap_or_default();
    let summary = if result["paired"] == true {
        format!("{alias} works on {label} ({checkout} on this computer) through Project tools, in {workspace}. \
Sessions on {alias} in that folder get access at their first Project tools call.")
    } else {
        format!("{label} is set up; {alias} still needs the pairing. On {alias}, select {label} in Zerus: \
its panel shows the pairing request (older desktops: Projects, Incoming Project tools pairings). \
Enter {} there, then run this command again. \
(The person can allow pairing over SSH without a code in the project's panel.)",
            result["verification_code"].as_str().unwrap_or_default())
    };
    result["project"] = json!(id);
    result["computer"] = json!(alias);
    result["workspace"] = json!(workspace);
    result["folder_added"] = json!(added);
    result["summary"] = json!(summary);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_reads_the_desktop_form_and_keeps_this_computer_in_its_folder() {
        let mut routing: Routing = serde_json::from_value(json!({
            "pool": {"": {"enabled": true, "mode": "tools"}, "laptop": {"enabled": true, "mode": "tools", "workspace": "C:/Work/a"}},
            "agent": "claude", "autoGrant": false
        })).unwrap();
        routing.check().unwrap();
        assert_eq!(routing.pool[""].mode, Mode::Folder);
        assert_eq!(routing.pool["laptop"].mode, Mode::Tools);
        assert!(!routing.auto_grant);
        let defaulted: Routing = serde_json::from_value(json!({})).unwrap();
        assert!(defaulted.auto_grant, "automatic access is on unless turned off");
        assert_eq!(defaulted.entry("other"), PoolEntry { enabled: true, mode: Mode::Folder, workspace: String::new() });
    }

    #[test]
    fn routing_bounds_refuse_bad_keys_and_text() {
        let mut bad: Routing = serde_json::from_value(json!({"pool": {"a/b": {"enabled": true}}})).unwrap();
        assert!(bad.check().is_err());
        let mut long: Routing = serde_json::from_value(json!({"model": "x".repeat(300)})).unwrap();
        assert!(long.check().is_err());
    }

    #[test]
    fn permissions_default_to_ai_on_and_ssh_pairing_off() {
        let entry = Entry::default();
        assert!(entry.ai());
        assert!(!entry.ssh());
        let off = Entry { ai_access: Some(false), ssh_pairing: Some(true), routing: None };
        assert!(!off.ai());
        assert!(off.ssh());
    }
}
