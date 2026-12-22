//! Per-session reasoning settings. Read provider-owned telemetry and operate the
//! native TUI only after verifying the exact process and an empty idle composer.
//! Neither shared defaults nor the user's draft are changed by this adapter.
use super::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

mod picker_list;

// Original ID Effort/Settings custody. The borrowed facade remains separate;
// legacy controllers keep their existing native behavior.
#[cfg(unix)]
#[allow(dead_code)]
mod picker_scope;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) use picker_scope::front_send as front_pending_send;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn picker_custodian_entry() -> Result<i32> {
    picker_scope::custodian_entry()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn remember_picker_caller_machine(config: &crate::config::Config, expected: &str) {
    picker_scope::remember_caller_machine(config, expected);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use picker_scope::{
    deadline as picker_deadline, entered as picker_entered, helper_read as picker_helper_read,
    own_marker as picker_own_marker, refuse as picker_refuse, ReadCall as PickerRead,
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use picker_scope::owned_send as picker_owned_send;

#[cfg(any(target_os = "linux", target_os = "macos"))]
const EFFORT_TARGET_CHANGED: &str = "Session identity changed; refresh before changing effort";
const SETTINGS_TARGET_CHANGED: &str = "session identity changed; refresh before changing settings";

const MAX_TAIL: u64 = 8 * 1024 * 1024;
const LEVELS: &[&str] = &[
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "on",
];

pub(super) fn valid(value: &str) -> bool {
    LEVELS.contains(&value)
}

#[derive(Clone, Default, Debug)]
struct Settings {
    model: String,
    effort: String,
    path: String,
    offset: u64,
}

/// The transcript-only settings reducer; native screen/chooser checks remain
/// on their existing paths. Watch keeps only the newest matching event.
pub(super) fn watch_settings(record: &Value, event: &Value) -> Option<(String,String)> {
    if string(record,"agent") == "claude" {
        claude_settings(event,string(record,"conversation_id"),&catalog(record))
    } else {
        event_settings(string(record,"agent"),event)
    }
}

/// Full-prefix reference used only for read-only replay qualification.
#[cfg(test)]
pub(super) fn watch_reference(record: &Value, boundary: u64) -> Result<(String,String,u64)> {
    let mut file = File::open(string(record,"transcript")).map_err(|error|error.to_string())?;
    let agent = string(record,"agent");
    let markers: &[&[u8]] = if agent == "claude" {
        &[b"\"requestedModel\"",b"Set model to ",b"Model set to "]
    } else { &[b"turn_context"] };
    let mut window = 64 * 1024;
    loop {
        let start = boundary.saturating_sub(window);
        file.seek(SeekFrom::Start(start)).map_err(|error|error.to_string())?;
        let mut bytes = Vec::new();
        (&mut file).take(window.min(boundary)).read_to_end(&mut bytes).map_err(|error|error.to_string())?;
        let mut offset = start+bytes.len() as u64;
        for line in bytes.split_inclusive(|byte|*byte == b'\n').rev() {
            let end = offset;
            offset -= line.len() as u64;
            if (start > 0 && offset == start) || line.len() > 1024*1024 || !line.ends_with(b"\n")
                || !markers.iter().any(|marker|line.windows(marker.len()).any(|part|part == *marker)) { continue; }
            if let Ok(event) = serde_json::from_slice::<Value>(line) {
                if let Some((model,effort)) = watch_settings(record,&event) { return Ok((model,effort,end)); }
            }
        }
        if start == 0 || window == MAX_TAIL { return Ok((String::new(),String::new(),0)); }
        window = (window*4).min(MAX_TAIL);
    }
}

fn agent_home(record: &Value) -> PathBuf {
    if !string(record, "agent_home").is_empty() {
        return PathBuf::from(string(record, "agent_home"));
    }
    home().join(match string(record, "agent") {
        "codex" => ".codex",
        "kimi" => ".kimi-code",
        _ => ".claude",
    })
}

fn event_settings(agent: &str, event: &Value) -> Option<(String, String)> {
    let value = match (agent, string(event, "type")) {
        ("codex", "turn_context") => &event["payload"],
        ("kimi", "profile.bind" | "llm.request") => event,
        _ => return None,
    };
    let model = if agent == "kimi" {
        string(value, "modelAlias")
    } else {
        string(value, "model")
    };
    let effort = if agent == "kimi" {
        string(value, "thinkingEffort")
    } else {
        value["effort"]
            .as_str()
            .or(value["reasoning_effort"].as_str())
            .unwrap_or("")
    };
    if model.is_empty() || model.len() > 120 || model.chars().any(char::is_control) {
        return None;
    }
    Some((
        model.into(),
        if valid(effort) {
            effort.into()
        } else {
            String::new()
        },
    ))
}

/// Claude names each transcript after its conversation; never trust another file.
fn claude_transcript(record: &Value) -> Result<PathBuf> {
    let id = string(record, "conversation_id");
    let path = PathBuf::from(string(record, "transcript"));
    if id.is_empty()
        || !path.is_absolute()
        || path.file_name().map(|name| name.to_string_lossy().into_owned())
            != Some(format!("{id}.jsonl"))
    {
        return Err("Claude's conversation transcript is not confirmed; refresh or use Terminal".into());
    }
    Ok(path)
}

/// Settings of the newest main-conversation Claude turn, or of a /model
/// receipt naming a catalog model. Rows of other conversations never count.
fn claude_settings(
    event: &Value,
    conversation: &str,
    models: &[ModelOption],
) -> Option<(String, String)> {
    if conversation.is_empty()
        || string(event, "sessionId") != conversation
        || event["isSidechain"] == true
    {
        return None;
    }
    match string(event, "type") {
        "assistant" => {
            let model = event["requestedModel"]
                .as_str()
                .filter(|model| !model.is_empty())
                .or(event["message"]["model"].as_str())?;
            // Locally generated replies carry "<synthetic>", not a model.
            if !safe_model(model) || model.starts_with('<') {
                return None;
            }
            let effort = event["effort"].as_str().filter(|value| valid(value));
            Some((model.into(), effort.unwrap_or_default().into()))
        }
        "user" | "system" => {
            let text = event["message"]["content"]
                .as_str()
                .or(event["content"].as_str())?;
            let (name, effort) = claude_receipt(text)?;
            let model = models.iter().find(|model| model.label.eq_ignore_ascii_case(&name) || model.id == name)?;
            Some((model.id.clone(), effort))
        }
        _ => None,
    }
}

/// Claude's /model result: "Set model to `Name` for this session only", or
/// "... and saved as your default for new sessions", with an optional
/// " with `level` effort" when the picker changed effort.
/// WhiteWh fork: newer Claude Code (2.1.25x) writes "Model set to Name for this
/// session only", its name and effort level with or without backticks, and may
/// color them; both forms are read.
/// Its default row's model is named "Name (default)"; that is still `Name`.
fn claude_receipt(text: &str) -> Option<(String, String)> {
    let text = text
        .strip_prefix("<local-command-stdout>")?
        .strip_suffix("</local-command-stdout>")?;
    let text = strip_ansi(text);
    let rest = text
        .strip_prefix("Set model to ")
        .or_else(|| text.strip_prefix("Model set to "))?;
    const SCOPES: [&str; 2] = [" for this session only", " and saved as your default for new sessions"];
    let (name, rest) = match rest.strip_prefix('`') {
        Some(quoted) => quoted.split_once('`')?,
        None => {
            let end = SCOPES.iter().filter_map(|scope| rest.find(scope)).min()?;
            rest.split_at(end)
        }
    };
    let rest = SCOPES.iter().find_map(|scope| rest.strip_prefix(scope))?;
    let effort = rest
        .strip_prefix(" with ")
        .and_then(|rest| rest.split_once(" effort"))
        .map(|(level, _)| level.trim_matches('`'))
        .filter(|level| valid(level))
        .unwrap_or_default();
    let name = name.trim();
    let name = name.strip_suffix(" (default)").unwrap_or(name);
    (!name.is_empty()).then(|| (name.to_owned(), effort.to_owned()))
}

/// The text without terminal color sequences (ESC [ ... letter).
fn strip_ansi(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.next() == Some('[') {
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        plain.push(ch);
    }
    plain
}

/// An unindented full-width rule, such as the borders of Claude's composer.
fn composer_rule(line: &str) -> bool {
    line.chars().count() >= 12 && line.chars().all(|ch| ch == '─')
}

/// The level in an indicator's text: "◐ medium", "● high · ultracode" or
/// "effort: high", without its " · /effort" suffix.
fn claude_effort_words(rest: &str) -> Option<String> {
    let rest = rest.strip_suffix(" · ultracode").unwrap_or(rest);
    let words: Vec<_> = rest.split_whitespace().collect();
    let [.., mark, level] = words.as_slice() else {
        return None;
    };
    let glyph = mark.chars().count() == 1 && !mark.chars().all(char::is_alphanumeric);
    (valid(level) && (glyph || *mark == "effort:")).then(|| (*level).to_owned())
}

/// Claude's right-aligned effort indicator for its composer: either on its own
/// line directly above the composer's rule ("◐ medium · /effort",
/// "● high · ultracode · /effort" or "effort: high · /effort"), or, in newer
/// Claude Code, drawn into that rule itself ("──── ◐ medium · /effort ─").
/// It shares a notification slot, so its absence is not evidence of a change.
fn claude_footer(screen: &str) -> Option<String> {
    let lines: Vec<_> = screen.lines().collect();
    lines.iter().enumerate().rev().find_map(|(index, line)| {
        if let Some(level) = claude_rule_indicator(line) {
            return Some(level);
        }
        if !lines.get(index + 1).is_some_and(|next| composer_rule(next)) {
            return None;
        }
        let line = line.trim_end();
        let rest = line.trim_start().strip_suffix(" · /effort")?;
        if line.len() - line.trim_start().len() < 8 {
            return None;
        }
        claude_effort_words(rest)
    })
}

/// The indicator drawn into an unindented rule: at least 12 `─` before it and
/// only `─` after it.
fn claude_rule_indicator(line: &str) -> Option<String> {
    let line = line.trim_end();
    let body = line.trim_start_matches('─');
    if line.chars().count() - body.chars().count() < 12 {
        return None;
    }
    let body = body.trim_end_matches('─').trim();
    claude_effort_words(body.strip_suffix(" · /effort")?)
}

/// The owner, 2026-11-02: a Claude session behind a gateway (a model server,
/// or an account whose settings set ANTHROPIC_BASE_URL, such as GB10) has no
/// signed cloud catalog, so its model switch offered nothing. Its models are
/// the gateway's list, read within 3 s and kept for a minute.
fn gateway_catalog(record: &Value) -> Vec<ModelOption> {
    type CatalogCache = Mutex<BTreeMap<String, (Instant, Vec<ModelOption>)>>;
    static CACHE: OnceLock<CatalogCache> = OnceLock::new();
    let Some(server) = gateway_server(record) else { return vec![] };
    let key = super::model_servers::root(&server);
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Some((at, models)) = cache.lock().ok().as_ref().and_then(|cache| cache.get(&key).cloned()) {
        if at.elapsed() < Duration::from_secs(60) {
            return models;
        }
    }
    let Ok(config) = crate::config::Config::load() else { return vec![] };
    let models: Vec<ModelOption> = super::model_servers::model_names(&config, &server, Duration::from_secs(3))
        .into_iter()
        .filter(|id| safe_model(id))
        .take(64)
        .map(|id| ModelOption { label: id.clone(), id, efforts: vec![], default_effort: String::new() })
        .collect();
    if let Ok(mut cache) = cache.lock() {
        cache.insert(key, (Instant::now(), models.clone()));
    }
    models
}

/// The gateway a Claude session talks to: its model server, else the base URL
/// and token its account's settings give Claude Code.
fn gateway_server(record: &Value) -> Option<super::model_servers::Server> {
    if let Some(name) = record["model_server"]["server"].as_str().filter(|name| !name.is_empty()) {
        let config = crate::config::Config::load().ok()?;
        return super::model_servers::load(&config).ok()?.into_iter().find(|server| server.name == name);
    }
    super::model_servers::account_gateway(&agent_home(record))
}

/// Claude Code caches its account's signed model catalog for the /model picker.
/// The picker lists main models and its expandable overflow section.
fn newest_claude_catalog(record: &Value) -> Option<(Option<SystemTime>, u64, PathBuf)> {
    let entries = fs::read_dir(agent_home(record).join("cache").join("model-catalog")).ok()?;
    // One file per account and organization; the newest belongs to this sign-in.
    entries
        .flatten()
        .take(64)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with("-cc.json"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            Some((meta.modified().ok(), meta.len(), entry.path()))
        })
        .max_by_key(|(modified, _, _)| *modified)
}

fn claude_models(value: &Value) -> Vec<ModelOption> {
    let catalog = &value["catalog"];
    if value["version"] != 2 || string(catalog, "surface") != "cc" {
        return vec![];
    }
    let defaults = catalog["state"]["thinking_by_model"].as_array();
    let mut models = Vec::new();
    for entry in catalog["config"]["models"].as_array().into_iter().flatten().take(64) {
        let (id, label) = (string(entry, "id"), string(entry, "name"));
        if !["main", "overflow"].contains(&string(entry, "section")) || !safe_model(id) || !safe_model(label) {
            continue;
        }
        let thinking = &entry["thinking"];
        let options = thinking["effort_options"].as_array().filter(|_| string(thinking, "type") == "effort");
        let efforts: Vec<String> = options
            .into_iter()
            .flatten()
            .map(|option| string(option, "id"))
            .filter(|value| valid(value))
            .map(str::to_owned)
            .collect();
        let recommended = options.into_iter().flatten().find_map(|option| {
            (option["badge"]["message"] == "Recommended").then(|| string(option, "id").to_owned())
        });
        let default_effort = defaults
            .into_iter()
            .flatten()
            .find(|state| string(state, "id") == id)
            .map(|state| string(&state["thinking"], "effort").to_owned())
            .filter(|value| efforts.contains(value))
            .or(recommended.filter(|value| efforts.contains(value)))
            .unwrap_or_default();
        models.push(ModelOption {
            id: id.into(),
            label: label.into(),
            efforts,
            default_effort,
        });
    }
    models
}

fn claude_catalog_snapshot_observed(record: &Value, after: impl FnOnce()) -> (Vec<ModelOption>, bool) {
    type Cached = (u64, Option<SystemTime>, Vec<ModelOption>, Option<f64>);
    static CACHE: OnceLock<Mutex<BTreeMap<PathBuf, Cached>>> = OnceLock::new();
    let Some((modified, size, path)) = newest_claude_catalog(record) else {
        return (vec![], true);
    };
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    let cached = cache.lock().ok().and_then(|entries| entries.get(&path).cloned());
    let (models, stale_at) = match cached {
        Some((cached_size, stamp, models, stale_at)) if cached_size == size && stamp == modified => (models, stale_at),
        _ => {
            let Some(value) = File::open(&path)
                .ok()
                .and_then(|file| serde_json::from_reader::<_, Value>(BufReader::new(file.take(MAX_TAIL))).ok())
            else {
                return (vec![], true);
            };
            let stale_at = value["staleAt"].as_f64().filter(|stale| stale.is_finite());
            let models = claude_models(&value);
            if let Ok(mut entries) = cache.lock() {
                entries.insert(path, (size, modified, models.clone(), stale_at));
            }
            (models, stale_at)
        }
    };
    after();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0;
    let unavailable = models.is_empty() || stale_at.is_none_or(|stale| stale <= now);
    (models, unavailable)
}

fn claude_catalog(record: &Value) -> Vec<ModelOption> {
    claude_catalog_snapshot_observed(record, || {}).0
}

fn history(record: &Value) -> Settings {
    if let Some((model,effort,offset)) = super::watch_index::settings(record) {
        return Settings { model,effort,offset,path:if offset == 0 {String::new()} else {string(record,"transcript").into()} };
    }
    let agent = string(record, "agent");
    let path = if agent == "kimi" {
        questions::wire_paths(record)
            .ok()
            .and_then(|paths| paths.into_iter().next())
    } else if agent == "codex" && !string(record, "conversation_id").is_empty() {
        let path = PathBuf::from(string(record, "transcript"));
        // A manifest points at the exact conversation, never a recent/global file.
        if path.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .contains(string(record, "conversation_id"))
        }) {
            Some(path)
        } else {
            None
        }
    } else if agent == "claude" {
        claude_transcript(record).ok()
    } else {
        None
    };
    let Some(path) = path else {
        return Settings::default();
    };
    let key = format!(
        "{agent}\0{}\0{}",
        string(record, "conversation_id"),
        path.display()
    );
    // Stopped and archived sessions keep their transcripts: reuse the scan across
    // listings instead of reading up to 8 MiB of each on every poll.
    let scanned = scan_cache::cached("effort-settings", &path, &key, || {
        let mut file = File::open(&path).ok()?;
        let meta = file.metadata().ok().filter(|m| m.is_file())?;
        // Claude's /model receipts name a model as its picker does.
        let models = if agent == "claude" { catalog(record) } else { Vec::new() };
        if agent == "codex" {
            let mut header = Vec::new();
            if BufReader::new((&mut file).take(256 * 1024))
                .read_until(b'\n', &mut header)
                .is_err()
                || !header.ends_with(b"\n")
            {
                return None;
            }
            let Ok(event) = serde_json::from_slice::<Value>(&header) else {
                return None;
            };
            if string(&event, "type") != "session_meta"
                || string(&event["payload"], "id") != string(record, "conversation_id")
            {
                return None;
            }
        }
        let mut window = 64 * 1024u64;
        let found = loop {
            let start = meta.len().saturating_sub(window);
            if file.seek(SeekFrom::Start(start)).is_err() {
                return None;
            }
            let mut bytes = Vec::new();
            if (&mut file).take(window).read_to_end(&mut bytes).is_err() {
                return None;
            }
            let mut offset = start + bytes.len() as u64;
            let mut found = None;
            // Most providers repeat settings per turn; start with 64 KiB and stop
            // at the newest metadata record instead of parsing every event in 8 MiB.
            for line in bytes.split_inclusive(|byte| *byte == b'\n').rev() {
                let end = offset;
                offset -= line.len() as u64;
                if (start > 0 && offset == start) || line.len() > 1024 * 1024 || !line.ends_with(b"\n")
                {
                    continue;
                }
                let markers: &[&[u8]] = match agent {
                    "kimi" => &[b"thinkingEffort"],
                    "claude" => &[b"\"requestedModel\"", b"Set model to ", b"Model set to "],
                    _ => &[b"turn_context"],
                };
                if !markers
                    .iter()
                    .any(|marker| line.windows(marker.len()).any(|part| part == *marker))
                {
                    continue;
                }
                let Ok(event) = serde_json::from_slice::<Value>(line) else {
                    continue;
                };
                let found_settings = if agent == "claude" {
                    claude_settings(&event, string(record, "conversation_id"), &models)
                } else {
                    event_settings(agent, &event)
                };
                if let Some((model, effort)) = found_settings {
                    found = Some(Settings {
                        model,
                        effort,
                        path: path.to_string_lossy().into_owned(),
                        offset: end,
                    });
                    break;
                }
            }
            if let Some(value) = found {
                break Some(value);
            }
            if start == 0 || window == MAX_TAIL {
                // Searched to the limit without settings: keep that answer too,
                // it is the most expensive one to repeat.
                break Some(Settings::default());
            }
            window = (window * 4).min(MAX_TAIL);
        };
        found.map(|value| json!({"model": value.model, "effort": value.effort, "path": value.path, "offset": value.offset}))
    });
    scanned
        .map(|value| Settings {
            model: string(&value, "model").into(),
            effort: string(&value, "effort").into(),
            path: string(&value, "path").into(),
            offset: value["offset"].as_u64().unwrap_or(0),
        })
        .unwrap_or_default()
}

fn capture(record: &Value) -> Result<String> {
    let pane = string(record, "pane");
    if !pane
        .strip_prefix('%')
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("invalid tracked pane".into());
    }
    // A status summary shares this screen with its terminal choosers.
    let output = kimi_tui_choice::plain(pane)?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn agy_footer(screen: &str) -> Option<String> {
    for line in screen.lines().rev().take(3) {
        let trimmed = line.trim();
        let parts: Vec<&str> = trimmed.split(" · ").collect();
        if parts.len() >= 3 {
            let candidate = parts.last()?.trim().to_ascii_lowercase();
            if valid(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn footer(agent: &str, model: &str, screen: &str) -> Option<String> {
    if agent == "claude" {
        return claude_footer(screen);
    }
    if agent == "agy" {
        return agy_footer(screen);
    }
    for line in screen.lines().rev().take(3) {
        let line = line.trim().to_ascii_lowercase();
        if agent == "codex" {
            let prefix = format!("{} ", model.to_ascii_lowercase());
            let Some(tail) = line.strip_prefix(&prefix) else {
                continue;
            };
            let value = tail.split_whitespace().next()?;
            if valid(value) {
                return Some(value.into());
            }
        }
    }
    None
}

const KIMI_MODES: [&str; 4] = ["Ask When Needed", "Never Ask", "Plan", "Always Ask"];

/// The effort Kimi's status line shows for a model displayed as one of `names`.
/// The line joins slots (mode, goal, model, tasks, folder, git) with two spaces.
/// Older releases print it in the last rows, starting with the permission mode;
/// 2.1 prints it on the first row under the boxed composer. The model slot is
/// `<name>`, `<name> thinking` or `<name> thinking: <level>`. A bare name means
/// effort off on the built-in line, but a custom status line command need not
/// show effort, so `custom` never reads a bare name as off.
fn kimi_effort(screen: &str, names: &[&str], custom: bool) -> Option<String> {
    let lines: Vec<_> = screen.lines().collect();
    let below = lines
        .iter()
        .rposition(|line| {
            let line = line.trim();
            line.starts_with('╰') && line.ends_with('╯')
        })
        .and_then(|border| lines[border + 1..].iter().find(|line| !line.trim().is_empty()));
    let legacy = lines.iter().rev().take(3).filter(|line| {
        let first = line.trim().split("  ").next().unwrap_or_default();
        KIMI_MODES.contains(&first)
    });
    for line in below.into_iter().chain(legacy) {
        for slot in line.trim().split("  ").map(str::trim) {
            for name in names.iter().filter(|name| !name.is_empty()) {
                let Some(tail) = slot.strip_prefix(*name) else {
                    continue;
                };
                let value = if tail.is_empty() && !custom {
                    "off".to_owned()
                } else if tail == " thinking" {
                    "on".to_owned()
                } else if let Some(level) = tail.strip_prefix(" thinking: ") {
                    level.split_whitespace().next().unwrap_or_default().to_ascii_lowercase()
                } else {
                    continue;
                };
                if valid(&value) {
                    return Some(value);
                }
            }
        }
    }
    None
}

/// Whether tui.toml replaces Kimi's status line with a command's output.
/// An unreadable configuration counts as custom.
fn kimi_custom_status(record: &Value) -> bool {
    let Ok(file) = File::open(agent_home(record).join("tui.toml")) else {
        return false;
    };
    let mut text = String::new();
    if file.take(256 * 1024).read_to_string(&mut text).is_err() {
        return true;
    }
    text.parse::<toml_edit::DocumentMut>().map_or(true, |config| {
        config
            .get("status_line")
            .and_then(|line| line.get("command"))
            .is_some_and(|command| !command.as_str().is_some_and(|c| c.trim().is_empty()))
    })
}

/// A Kimi model entry's value, as overridden by its `overrides` table.
fn kimi_value<'a>(entry: &'a toml_edit::Item, key: &str) -> Option<&'a toml_edit::Item> {
    entry
        .get("overrides")
        .and_then(|overrides| overrides.get(key))
        .or_else(|| entry.get(key))
}

/// The displayed effort of the session's model (an ID or a display name).
/// Kimi's status line names its model, so it must match that catalog entry.
fn visible_effort(record: &Value, model: &str, screen: &str) -> Option<String> {
    if string(record, "agent") != "kimi" {
        return footer(string(record, "agent"), model, screen);
    }
    let option = catalog(record)
        .into_iter()
        .find(|option| option.id == model || option.label == model)?;
    target_footer(record, &option, screen)
}

#[cfg(test)]
thread_local! { static MODEL_CACHE_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Codex's models_cache.json (hundreds of KiB) for this record's account. Every
/// listed Codex session reads its options and catalog from it, so one listing
/// parsed it twice per session. Reuse the parse while the file is unchanged.
fn codex_models(home: &Path) -> Option<std::sync::Arc<Value>> {
    type Cached = (u64, Option<SystemTime>, std::sync::Arc<Value>);
    static CACHE: OnceLock<Mutex<BTreeMap<PathBuf, Cached>>> = OnceLock::new();
    let path = home.join("models_cache.json");
    let file = File::open(&path).ok()?;
    let meta = file.metadata().ok()?;
    let modified = meta.modified().ok();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Some((size, stamp, value)) = cache.lock().ok()?.get(&path) {
        if *size == meta.len() && *stamp == modified {
            return Some(value.clone());
        }
    }
    #[cfg(test)]
    MODEL_CACHE_PARSES.with(|count| count.set(count.get() + 1));
    // serde_json's reader requests individual bytes. Buffer the bounded
    // file so every session does not issue hundreds of thousands of reads.
    let value = std::sync::Arc::new(
        serde_json::from_reader::<_, Value>(BufReader::new(file.take(MAX_TAIL))).ok()?,
    );
    if let Ok(mut cached) = cache.lock() {
        cached.insert(path, (meta.len(), modified, value.clone()));
    }
    Some(value)
}

#[derive(Default, PartialEq)]
pub(crate) struct CodexCacheInfo {
    pub(crate) client_version: Option<String>,
    pub(crate) fetched_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub(crate) fn codex_cache_info(home: &Path) -> CodexCacheInfo {
    let Some(cache) = codex_models(home) else {
        return CodexCacheInfo::default();
    };
    CodexCacheInfo {
        client_version: cache["client_version"].as_str().map(str::to_owned),
        fetched_at: cache["fetched_at"].as_str().and_then(|date| date.parse().ok()),
    }
}

fn options(record: &Value, model: &str) -> Vec<String> {
    match string(record, "agent") {
        "codex" => {
            let Some(cache) = codex_models(&agent_home(record)) else {
                return vec![];
            };
            cache["models"]
                .as_array()
                .and_then(|models| {
                    models
                        .iter()
                        .find(|entry| string(entry, "slug").eq_ignore_ascii_case(model))
                })
                .and_then(|entry| entry["supported_reasoning_levels"].as_array())
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|value| value["effort"].as_str())
                        .filter(|value| valid(value))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        }
        "kimi" => {
            let Ok(file) = File::open(agent_home(record).join("config.toml")) else {
                return vec![];
            };
            let mut text = String::new();
            if file.take(1024 * 1024).read_to_string(&mut text).is_err() {
                return vec![];
            }
            let Ok(config) = text.parse::<toml_edit::DocumentMut>() else {
                return vec![];
            };
            let Some(entry) = config.get("models").and_then(|models| models.get(model)) else {
                return vec![];
            };
            let mut levels: Vec<String> = kimi_value(entry, "support_efforts")
                .and_then(|value| value.as_array())
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|v| v.as_str())
                        .filter(|v| valid(v))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let always = kimi_value(entry, "capabilities")
                .and_then(|v| v.as_array())
                .is_some_and(|v| v.iter().any(|v| v.as_str() == Some("always_thinking")));
            if levels.is_empty() {
                let thinking = always
                    || kimi_value(entry, "capabilities")
                        .and_then(|v| v.as_array())
                        .is_some_and(|v| v.iter().any(|v| v.as_str() == Some("thinking")))
                    || kimi_value(entry, "adaptive_thinking").and_then(|v| v.as_bool()) == Some(true);
                if thinking {
                    levels.push("on".into());
                }
                if !always {
                    levels.push("off".into());
                }
            } else if !always {
                levels.insert(0, "off".into());
            }
            levels
        }
        "claude" => claude_catalog(record)
            .into_iter()
            .find(|option| option.id == model)
            .map(|option| option.efforts)
            .unwrap_or_default(),
        "agy" => {
            let models = agy_catalog();
            agy_catalog_model_id(&models, model)
                .and_then(|id| models.iter().find(|option| option.id == id))
                .map(|option| option.efforts.clone())
                .unwrap_or_default()
        }
        _ => vec![],
    }
}

#[derive(Clone, Debug)]
struct ModelOption {
    id: String,
    label: String,
    efforts: Vec<String>,
    default_effort: String,
}

fn safe_model(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 120
        && !value.chars().any(char::is_control)
        && !value.starts_with('-')
}

fn agy_catalog_from_path(path: &Path) -> Vec<ModelOption> {
    let data = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or(Value::Null);
    let Some(models) = data["catalog"]["models"].as_array() else {
        return Vec::new();
    };
    models
        .iter()
        .take(64)
        .filter_map(|entry| {
            let id = string(entry, "id");
            if !safe_model(id) {
                return None;
            }
            let label = string(entry, "label");
            let efforts: Vec<String> = entry["effort_options"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|v| valid(v))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let default_effort = string(entry, "default_effort").to_owned();
            Some(ModelOption {
                id: id.to_owned(),
                label: if label.is_empty() { id.to_owned() } else { label.to_owned() },
                efforts,
                default_effort,
            })
        })
        .collect()
}

fn agy_catalog() -> Vec<ModelOption> {
    let Ok(config) = crate::config::Config::load() else {
        return Vec::new();
    };
    agy_catalog_from_path(&config.dir.join("account-status").join("agy-models.json"))
}

fn agy_catalog_model_id<'a>(models: &'a [ModelOption], raw: &str) -> Option<&'a str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(found) = models.iter().find(|m| m.id == raw) {
        return Some(found.id.as_str());
    }
    for suffix in ["-low", "-medium", "-high", "-xhigh", "-max"] {
        if let Some(base) = raw.strip_suffix(suffix) {
            if let Some(found) = models.iter().find(|m| m.id == base) {
                return Some(found.id.as_str());
            }
        }
    }
    let stripped_label = raw
        .rsplit_once(" (")
        .and_then(|(head, tail)| {
            let inside = tail.strip_suffix(')')?;
            ["low", "medium", "high", "xhigh", "max"]
                .iter()
                .any(|effort| inside.eq_ignore_ascii_case(effort))
                .then_some(head.trim())
        });
    models
        .iter()
        .find(|m| {
            m.label.eq_ignore_ascii_case(raw)
                || stripped_label.is_some_and(|head| m.label.eq_ignore_ascii_case(head))
        })
        .map(|m| m.id.as_str())
}

fn catalog(record: &Value) -> Vec<ModelOption> {
    // Managed sessions pin the server model. Listing sessions must never
    // contact a server or advertise the signed-in account's cloud models.
    if let Some(binding) = record.get("model_server") {
        return binding["api_model"].as_str().or_else(|| binding["model"].as_str())
            .filter(|model| safe_model(model))
            .map(|model| ModelOption {
                id: model.to_owned(),
                label: model.to_owned(),
                efforts: Vec::new(),
                default_effort: String::new(),
            })
            .into_iter()
            .collect();
    }
    if string(record, "agent") == "claude" {
        let models = claude_catalog(record);
        return if models.is_empty() { gateway_catalog(record) } else { models };
    }
    if string(record, "agent") == "agy" {
        return agy_catalog();
    }
    let mut result = Vec::new();
    if string(record, "agent") == "codex" {
        let parsed = codex_models(&agent_home(record));
        if let Some(models) = parsed.as_ref().and_then(|v| v["models"].as_array()) {
            let mut entries: Vec<_> = models.iter().take(256).collect();
            // Codex's ModelsManager stably sorts by its signed i32 priority.
            // Incomplete legacy entries follow ranked models in source order.
            entries.sort_by_key(|entry| {
                let priority = entry["priority"].as_i64().and_then(|value| i32::try_from(value).ok());
                (priority.is_none(), priority)
            });
            for entry in entries {
                let id = string(entry, "slug");
                if !safe_model(id)
                    || (!string(entry, "visibility").is_empty()
                        && string(entry, "visibility") != "list")
                {
                    continue;
                }
                let label = if safe_model(string(entry, "display_name")) {
                    string(entry, "display_name")
                } else {
                    id
                };
                let mut efforts: Vec<String> = entry["supported_reasoning_levels"]
                    .as_array()
                    .map(|v| {
                        v.iter()
                            .filter_map(|v| v["effort"].as_str())
                            .filter(|v| valid(v))
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                efforts.sort_by_key(|v| match v.as_str() {
                    "max" => 1,
                    "ultra" => 2,
                    _ => 0,
                });
                if id.starts_with("codex-auto-") {
                    efforts.retain(|e| e != "ultra");
                }
                result.push(ModelOption {
                    id: id.into(),
                    label: label.into(),
                    efforts,
                    default_effort: string(entry, "default_reasoning_level").into(),
                });
            }
        }
    } else if string(record, "agent") == "kimi" {
        let mut text = String::new();
        if File::open(agent_home(record).join("config.toml"))
            .and_then(|f| f.take(1024 * 1024).read_to_string(&mut text))
            .is_ok()
        {
            if let Ok(config) = text.parse::<toml_edit::DocumentMut>() {
                if let Some(models) = config.get("models").and_then(|v| v.as_table_like()) {
                    for (id, entry) in models.iter().take(256) {
                        if !safe_model(id) {
                            continue;
                        }
                        // Kimi shows the overridden alias on its status line.
                        let label = kimi_value(entry, "display_name")
                            .or_else(|| kimi_value(entry, "model"))
                            .and_then(|v| v.as_str())
                            .filter(|v| safe_model(v))
                            .unwrap_or(id);
                        let efforts = options(record, id);
                        let default_effort = kimi_value(entry, "default_effort")
                            .and_then(|v| v.as_str())
                            .filter(|v| efforts.iter().any(|e| e == v))
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                efforts.get(efforts.len() / 2).cloned().unwrap_or_default()
                            });
                        result.push(ModelOption {
                            id: id.into(),
                            label: label.into(),
                            efforts,
                            default_effort,
                        });
                    }
                }
            }
        }
    }
    result
}

/// Read-only admission probe; it grants no Settings or input capability.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn pending_catalog_available(record: &Value) -> bool {
    !catalog(record).is_empty()
}

fn account_models_observed(provider: &str, home: &Path, after: impl FnOnce()) -> Value {
    let record = json!({"agent":provider,"agent_home":home});
    let (models, unavailable) = if provider == "claude" {
        claude_catalog_snapshot_observed(&record, after)
    } else {
        (catalog(&record), false)
    };
    let mut result = json!({"models":models.iter().take(64).map(|m| json!({"id":m.id,"label":m.label,
        "effort_options":m.efforts,"default_effort":m.default_effort})).collect::<Vec<_>>(),
        "truncated":models.len()>64});
    if provider == "claude" {
        result["catalog_unavailable"] = json!(unavailable);
    }
    result
}

pub(super) fn account_models(provider: &str, home: &Path) -> Value {
    // Task #19: DeepSeek's catalog is its host's, else its composed profile's.
    if provider == "dsh" {
        return super::dsh::account_models(home);
    }
    account_models_observed(provider, home, || {})
}

fn settings_reason(record: &Value, models: &[ModelOption]) -> &'static str {
    if record.get("archive_id").is_some() || string(record, "state") == "archived" {
        return "Restore the archived session before changing its settings";
    }
    if !["codex", "kimi", "claude", "agy"].contains(&string(record, "agent")) {
        return "Model settings are available in Terminal for this provider.";
    }
    if models.is_empty() {
        return "No model catalog is available for this account; open the agent once to populate it";
    }
    // Claude confirms each session-only change in its own transcript.
    if string(record, "agent") == "claude" && claude_transcript(record).is_err() {
        return "Waiting for the agent to confirm this conversation";
    }
    if string(record, "run_id").is_empty()
        || (string(record, "conversation_id").is_empty() && !input::first_message_candidate(record))
        || !string(record, "expected_id").is_empty()
    {
        return "Waiting for the agent to confirm this conversation";
    }
    if string(record, "conversation_id").is_empty()
        && {
            let ordinary = || input::checked_settings(string(record,"name"),string(record,"run_id"),"")
                .and_then(|r| input::checked_terminal(&r,true));
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let check = picker_scope::send_settings_ready(record).unwrap_or_else(ordinary);
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let check = ordinary();
            check.is_err()
        }
    {
        return "Wait for the agent's empty prompt before changing model settings";
    }
    if !string(record, "error").is_empty() || pause_active(record) {
        return "Wait for the session transition to finish";
    }
    ""
}

/// Settings apply now while the session is Ready as the listing reports it, or
/// while a new session waits at its first prompt; otherwise they wait for Ready.
fn ready(record: &Value) -> bool {
    telemetry::settled(record) || input::first_message_ready(record) || failed_turn_ready(record)
}

/// WhiteWh fork: Claude's StopFailure ends its turn with a provider error (a
/// gateway 500 for an unloaded model, a refused request): the prompt is back
/// and `/model` is the way out of that model, so settings apply now instead of
/// waiting for an idle reading that only a later turn would bring.
fn failed_turn_ready(record: &Value) -> bool {
    string(record, "agent") == "claude"
        && string(record, "phase") == "error"
        && !record["main_done"].as_bool().unwrap_or(false)
        && !telemetry::work_remains(record)
}

/// Claude's PostModelSwitch: the exact model the session runs from now on,
/// after /model in Terminal or from Zerus, an automatic switch or a resume. It
/// stands until the transcript records a later turn or /model receipt; the
/// transcript's length now marks the history it replaces.
pub(super) fn observe_switch(record: &mut Value, event: &Value) {
    let model = string(event, "to_model");
    if string(record, "agent") != "claude" || !safe_model(model) {
        return;
    }
    record["model"] = json!(model);
    match claude_transcript(record) {
        Ok(path) => {
            // Claude writes the transcript with its first message.
            record["model_source_offset"] = json!(fs::metadata(&path).map_or(0, |meta| meta.len()));
            record["model_source_path"] = json!(path.to_string_lossy());
        }
        Err(_) => {
            let fields = record.as_object_mut().unwrap();
            fields.remove("model_source_path");
            fields.remove("model_source_offset");
        }
    }
}

fn settings(record: &Value, live_pane: bool) -> Settings {
    let mut value = history(record);
    let confirmed = string(record, "effort_source_path") == value.path
        && record["effort_source_offset"]
            .as_u64()
            .is_some_and(|offset| offset >= value.offset);
    let switched = string(record, "model_source_path") == value.path
        && record["model_source_offset"]
            .as_u64()
            .is_some_and(|offset| offset >= value.offset);
    if value.model.is_empty() || confirmed || switched {
        value.model = string(record, "model").into();
    }
    if value.effort.is_empty() || confirmed {
        value.effort = string(record, "effort").into();
    }
    if live_pane && process_alive(record) {
        if let Ok(screen) = capture(record) {
            {
                // The native status line also reflects changes made in Terminal
                // before the next turn writes fresh history. The account catalog
                // resolves its exact displayed name, never supplies a default.
                let observed: Vec<_> = catalog(record)
                    .into_iter()
                    .filter_map(|model| {
                        target_footer(record, &model, &screen).map(|effort| (model.id, effort))
                    })
                    .collect();
                if let [(model, effort)] = observed.as_slice() {
                    value.model = model.clone();
                    value.effort = effort.clone();
                }
            }
            // Kimi's status line names its model; the catalog match above covers it.
            if string(record, "agent") != "kimi" {
                if let Some(effort) = footer(string(record, "agent"), &value.model, &screen) {
                    value.effort = effort;
                }
            }
        }
    }
    value
}

/// Claude asks before a change that discards its prompt cache. Zerus states the
/// cost before Apply and then confirms only that built-in notice.
const CLAUDE_NOTICE: &str = "In a conversation that already has replies, Claude re-reads the full history on the next message after a model or effort change. That response is slower and uses more tokens.";

/// Why `hgs effort` is unavailable, or "". It dispatches through
/// `input::checked_settings`, so it waits for Ready as the listing reports it,
/// including Kimi profile groups that outlast the main turn's Stop.
fn effort_reason(record: &Value, known: bool, running: bool) -> &'static str {
    if !["codex", "kimi", "claude"].contains(&string(record, "agent")) {
        "Use the provider's Terminal to change effort"
    } else if !known {
        "Waiting for the provider's model and effort settings"
    } else if !running {
        "Resume the session to change effort"
    } else if !telemetry::settled(record) {
        "Wait for Ready to change effort"
    } else {
        ""
    }
}

/// Read-only effective alias, including a native model choice made in Terminal.
/// The cache-expiry reader still requires a matching main-agent upstream route.
pub(super) fn native_model(record: &Value) -> String { settings(record,true).model }

pub(super) fn summary(record: &Value, live_pane: bool) -> Value {
    if record["agent"] == "cursor" {
        let models: Vec<Value> = record["cursor_model_state"]["availableModels"].as_array().into_iter().flatten().take(128)
            .filter_map(|m| Some(json!({"id":m["modelId"].as_str()?,"label":m["name"].as_str()?,"effort_options":[]}))).collect();
        return json!({"model":string(record,"model"),"effort":"","model_options":models,"effort_options":[],
            "settings_change_supported":false,"settings_change_reason":"Select a model on launch with --model, or use the native terminal.",
            "effort_change_supported":false,"effort_change_reason":"Native effort controls are not exposed by this adapter.","settings_scope":"session"});
    }
    let value = settings(record, live_pane);
    let models = catalog(record);
    let agy_settings_model = if string(record, "agent") == "agy" {
        agy_catalog_model_id(&models, &value.model).map(str::to_owned)
    } else {
        None
    };
    let mut choices = if let Some(ref model_id) = agy_settings_model {
        models
            .iter()
            .find(|option| &option.id == model_id)
            .map(|option| option.efforts.clone())
            .unwrap_or_default()
    } else {
        options(record, &value.model)
    };
    // Codex deliberately requires its explicit advanced picker for Ultra.
    if string(record, "agent") == "codex" {
        choices.retain(|value| value != "ultra");
    }
    let reason = if string(record, "agent") == "agy" {
        "Change Antigravity model and effort in Terminal or on resume"
    } else {
        effort_reason(
            record,
            !value.effort.is_empty() && !choices.is_empty(),
            live_pane && process_alive(record),
        )
    };
    let settings_reason = settings_reason(record, &models);
    let when = if string(record, "agent") == "agy" || !live_pane || !process_alive(record) {
        "resume"
    } else if ready(record) {
        "now"
    } else {
        "ready"
    };
    let pending = &record["pending_settings"];
    let notice = if string(record, "agent") == "claude" { CLAUDE_NOTICE } else { "" };
    let mut out = json!({"model":value.model,"effort":value.effort,"effort_options":choices,
        "model_options":models.iter().map(|m| json!({"id":m.id,"label":m.label,"effort_options":m.efforts})).collect::<Vec<_>>(),
        "settings_change_supported":settings_reason.is_empty(),"settings_change_reason":settings_reason,
        "settings_change_notice":notice,"settings_scope":"session","settings_apply_when":when,
        "pending_model":string(pending,"model"),"pending_effort":string(pending,"effort"),
        "pending_settings_id":string(pending,"request_id"),
        "effort_change_supported":reason.is_empty(),"effort_change_reason":reason,
        "effort_scope":"session"});
    if let Some(model_id) = agy_settings_model {
        out["settings_model"] = json!(model_id);
    }
    out
}

/// A live session's summary while a chooser that only the terminal shows
/// waits for an answer. Its saved record stays idle, but `hgs effort` and an
/// immediate settings change refuse the chooser (`input::checked_settings`):
/// effort changes wait for it, and settings changes are scheduled for Ready,
/// as `dispatch_settings` schedules them. Earlier reasons keep precedence.
pub(super) fn wait_for_chooser(output: &mut Value, reason: &str) {
    if output["settings_apply_when"] == "now" {
        output["settings_apply_when"] = json!("ready");
    }
    if output["effort_change_supported"] == true {
        output["effort_change_supported"] = json!(false);
        output["effort_change_reason"] = json!(reason);
    }
}

/// Whether a settings change applies now rather than waiting for Ready. A
/// chooser that only the terminal shows leaves the saved record Ready, but
/// applying refuses it and no key may reach it, so the change is scheduled.
fn applies_now(record: &Value, running: bool) -> bool {
    string(record, "agent") != "agy"
        && running
        && ready(record)
        && journal::terminal_chooser(record).is_none()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    request_id: String,
    expected_run_id: String,
    expected_conversation_id: String,
    effort: String,
}

thread_local! {
    /// Whether this settings attempt sent keys, and whether the agent has yet to
    /// visibly react to the last of them; a reaction proves it read the earlier ones.
    static ATTEMPT_KEYS: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    /// Set only by this attempt's verified Kimi picker after its session-only key.
    static KIMI_EFFORT_HANDOFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn start_attempt() {
    ATTEMPT_KEYS.with(|keys| keys.set((false, false)));
    KIMI_EFFORT_HANDOFF.with(|handoff| handoff.set(false));
}

fn take_kimi_effort_handoff() -> bool {
    KIMI_EFFORT_HANDOFF.with(|handoff| handoff.replace(false))
}

fn sent_keys() {
    ATTEMPT_KEYS.with(|keys| keys.set((true, true)));
}

fn reacted() {
    ATTEMPT_KEYS.with(|keys| keys.set((keys.get().0, false)));
}

/// After a failed attempt nothing is unconfirmed when it sent no keys, or when
/// the agent reacted to the last of them and is back at its empty prompt.
/// Otherwise input stays blocked until a native event, or until the agent's own
/// evidence shows the requested `model` and `effort` at its empty prompt
/// ([`settings_evidence`]); the request is kept beside the mark for that.
fn mark_unconfirmed(record: &mut Value, model: &str, effort: &str) {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if picker_entered() {
        let _ = picker_refuse::<()>("Legacy failure writes are forbidden in the original picker keeper".into());
        return;
    }
    let (sent, unread) = ATTEMPT_KEYS.with(|keys| keys.replace((false, false)));
    if !sent || (!unread && input::checked_terminal(record, true).is_ok()) {
        return;
    }
    record["settings_unconfirmed_at"] = json!(now());
    record["settings_unconfirmed_model"] = json!(model);
    record["settings_unconfirmed_effort"] = json!(effort);
    let _ = write(record);
}

/// What the agent itself shows about an unconfirmed model or effort change
/// (task #7): whether its terminal is back at an empty prompt with no dialog,
/// and the model and effort its status line, receipts or history name.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Evidence {
    /// The agent shows the requested model and effort at its empty prompt.
    pub confirmed: bool,
    /// Its terminal shows an empty prompt and no dialog: text typed now would
    /// reach its composer.
    pub at_prompt: bool,
    pub requested_model: String,
    pub requested_effort: String,
    pub shown_model: String,
    pub shown_effort: String,
    /// Why it is not confirmed, in the owner's words; empty when confirmed.
    pub reason: String,
}

/// Whether what the agent shows is the requested change. An empty requested
/// effort (a model without effort levels) accepts any effort.
pub(super) fn evidence_matches(
    requested_model: &str,
    requested_effort: &str,
    shown_model: &str,
    shown_effort: &str,
) -> bool {
    !requested_model.is_empty()
        && shown_model == requested_model
        && (requested_effort.is_empty() || shown_effort == requested_effort)
}

/// The agent's evidence for the session's unconfirmed change: its terminal is
/// read once (never typed into), and the change counts as confirmed only when
/// that terminal is at an empty prompt with no dialog and the model and effort
/// it reports are the requested ones. Without a recorded request (a mark from
/// an older hgs) nothing can match.
pub(super) fn settings_evidence(record: &Value) -> Evidence {
    let mut evidence = Evidence {
        requested_model: string(record, "settings_unconfirmed_model").into(),
        requested_effort: string(record, "settings_unconfirmed_effort").into(),
        ..Evidence::default()
    };
    if !process_alive(record) {
        evidence.reason = "The agent is not running.".into();
        return evidence;
    }
    if let Err(error) = input::checked_terminal(record, true) {
        evidence.reason = format!("The agent's Terminal is not at an empty prompt: {error}");
        return evidence;
    }
    evidence.at_prompt = true;
    let shown = settings(record, true);
    evidence.shown_model = shown.model;
    evidence.shown_effort = shown.effort;
    evidence.confirmed = evidence_matches(
        &evidence.requested_model,
        &evidence.requested_effort,
        &evidence.shown_model,
        &evidence.shown_effort,
    );
    if !evidence.confirmed {
        evidence.reason = if evidence.requested_model.is_empty() {
            "The requested model was not recorded, so the agent's settings cannot confirm it."
                .into()
        } else {
            let effort = |value: &str| {
                if value.is_empty() {
                    String::new()
                } else {
                    format!(" ({value} effort)")
                }
            };
            format!(
                "The agent shows {}{}, not the requested {}{}.",
                if evidence.shown_model.is_empty() {
                    "no model"
                } else {
                    evidence.shown_model.as_str()
                },
                effort(&evidence.shown_effort),
                evidence.requested_model,
                effort(&evidence.requested_effort)
            )
        };
    }
    evidence
}

/// The inspection's `settings_confirmation` (task #7): null without an
/// unconfirmed change, otherwise its request and what the agent shows, with
/// `state` `confirmed` (a send goes through) or `unknown` (the composer offers
/// Check again, or Continue anyway once Terminal shows the empty prompt).
pub(super) fn confirmation_summary(record: &Value, live_pane: bool) -> Value {
    if !input::settings_unconfirmed(record) {
        return Value::Null;
    }
    let evidence = if live_pane {
        settings_evidence(record)
    } else {
        Evidence {
            reason: "The agent is not running.".into(),
            ..Evidence::default()
        }
    };
    confirmation_json(record, &evidence)
}

fn confirmation_json(record: &Value, evidence: &Evidence) -> Value {
    json!({"state": if evidence.confirmed { "confirmed" } else { "unknown" },
        "since": record["settings_unconfirmed_at"],
        "requested_model": string(record, "settings_unconfirmed_model"),
        "requested_effort": string(record, "settings_unconfirmed_effort"),
        "shown_model": evidence.shown_model, "shown_effort": evidence.shown_effort,
        "at_prompt": evidence.at_prompt, "reason": evidence.reason})
}

/// Whether a pending change is stale once the unconfirmed one settles: it is
/// the change that was attempted (the same model and effort), or its receipt
/// no longer waits to be applied (an attempt left it `in_progress`, which a
/// send would refuse as unsafe to retry, a dead end without Terminal).
pub(super) fn pending_is_stale(
    pending: &Value,
    requested_model: &str,
    requested_effort: &str,
    receipt_status: &str,
) -> bool {
    pending.is_object()
        && ((!requested_model.is_empty()
            && string(pending, "model") == requested_model
            && string(pending, "effort") == requested_effort)
            || receipt_status != "scheduled")
}

fn pending_receipt_status(pending: &Value) -> String {
    let Ok(id) = uuid::Uuid::parse_str(string(pending, "request_id")) else {
        return String::new();
    };
    absolute_root()
        .ok()
        .and_then(|root| {
            fs::read_to_string(root.join("settings_receipts").join(format!("{id}.json"))).ok()
        })
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|receipt| string(&receipt, "status").to_owned())
        .unwrap_or_default()
}

/// Settles an unconfirmed change in the record: the mark goes, the model and
/// effort the agent showed become the session's (and its resume's), and a
/// stale pending change is dropped, so the next send types no settings keys.
fn settle_unconfirmed(record: &mut Value, evidence: &Evidence) {
    record["model"] = json!(evidence.shown_model);
    if !evidence.shown_effort.is_empty() {
        record["effort"] = json!(evidence.shown_effort);
    }
    if !evidence.shown_model.is_empty() {
        record["resume_settings"] =
            json!({"model":evidence.shown_model,"effort":evidence.shown_effort});
    }
    let latest = history(record);
    record["effort_source_path"] = json!(latest.path);
    record["effort_source_offset"] = json!(latest.offset);
    let status = pending_receipt_status(&record["pending_settings"]);
    let stale = pending_is_stale(
        &record["pending_settings"],
        &evidence.requested_model,
        &evidence.requested_effort,
        &status,
    );
    let fields = record.as_object_mut().unwrap();
    for key in [
        "settings_unconfirmed_at",
        "settings_unconfirmed_model",
        "settings_unconfirmed_effort",
    ] {
        fields.remove(key);
    }
    if stale {
        fields.remove("pending_settings");
    }
}

/// `hgs settings <session> --check [--accept] --json` (task #7): checks the
/// agent's evidence for an unconfirmed model or effort change again, without
/// typing anything, and settles it when the agent shows the requested settings
/// at its empty prompt. `--accept` is the person's explicit confirmation to
/// continue with whatever the agent shows: it settles the change only while
/// the terminal shows an empty prompt and no dialog, so nothing that follows
/// can type into one. Prints the `settings_confirmation` state (`none` when
/// nothing is unconfirmed, `accepted` after an accepted change).
fn check_settings(name: &str, accept: bool) -> Result<i32> {
    let _guard = lock(None)?;
    let mut record = read(name)?;
    terminating::check_mutation(&record)?;
    if !input::settings_unconfirmed(&record) {
        println!("{}", json!({"state":"none"}));
        return Ok(0);
    }
    let evidence = settings_evidence(&record);
    let mut shown = confirmation_json(&record, &evidence);
    if evidence.confirmed {
        settle_unconfirmed(&mut record, &evidence);
        write(&mut record)?;
    } else if accept {
        if !evidence.at_prompt {
            return Err(format!(
                "{} Nothing was changed; answer or close it in Terminal, then try again.",
                evidence.reason
            ));
        }
        settle_unconfirmed(&mut record, &evidence);
        record["settings_accepted_at"] = json!(now());
        write(&mut record)?;
        shown["state"] = json!("accepted");
    }
    println!("{shown}");
    Ok(0)
}

fn checked(name: &str, request: &Request, empty: bool) -> Result<Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if picker_entered() { return picker_scope::native_checked(name, request, empty); }
    let record = input::checked_settings(
        name,
        &request.expected_run_id,
        &request.expected_conversation_id,
    )?;
    input::checked_terminal(&record, empty)?;
    Ok(record)
}

fn send_key(record: &Value, key: &str) -> Result<()> {
    sent_keys();
    backend::current().send(string(record, "pane"), &[backend::Key::Named(key)])
}

/// The cursor as reported, in cells.
fn cursor(record: &Value) -> Result<backend::PaneInfo> {
    backend::current().pane_info(
        backend::Target::Pane(string(record, "pane")),
        &[backend::PaneField::CursorX, backend::PaneField::CursorY],
    )
}

const PICKER_REACTION_TIMEOUT: Duration = Duration::from_secs(2);
const PICKER_TIMEOUT: &str = "provider did not confirm the expected change; inspect Terminal";

fn wait_until<T>(read: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    wait_until_for(PICKER_REACTION_TIMEOUT, read)
}

fn picker_observation_deadline(deadline: Instant) -> Result<Instant> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let deadline = picker_scope::deadline(deadline)?;
    Ok(deadline)
}

fn wait_until_for<T>(timeout: Duration, read: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    wait_until_deadline(picker_observation_deadline(Instant::now() + timeout)?, read)
}

fn wait_until_deadline<T>(deadline: Instant, mut read: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    loop {
        if let Some(value) = read()? {
            reacted();
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(PICKER_TIMEOUT.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn codex_change(
    name: &str,
    request: &Request,
    current: &Settings,
    levels: &[String],
) -> Result<()> {
    let mut index = levels
        .iter()
        .position(|value| value == &current.effort)
        .ok_or("current effort is not in the provider model catalog; open Terminal")?;
    let target = levels
        .iter()
        .position(|value| value == &request.effort)
        .ok_or("unsupported effort for this model")?;
    while index != target {
        let record = checked(name, request, true)?;
        if footer("codex", &current.model, &capture(&record)?).as_deref()
            != Some(levels[index].as_str())
        {
            return Err("the provider effort changed; refresh before trying again".into());
        }
        let next = if target > index { index + 1 } else { index - 1 };
        send_key(&record, if target > index { "M-." } else { "M-," })?;
        // Released Codex hides its model/effort footer for a 2.5-second Max or
        // Ultra status-line animation. Wait for the exact footer; never repeat
        // the step or treat the animation label as confirmation.
        wait_until_for(Duration::from_secs(5), || {
            let record = checked(name, request, false)?;
            Ok(
                (footer("codex", &current.model, &capture(&record)?).as_deref()
                    == Some(levels[next].as_str()))
                .then_some(()),
            )
        })?;
        input::checked_terminal(&record, true)?;
        index = next;
    }
    Ok(())
}

fn kimi_picker(screen: &str) -> Option<(Vec<String>, usize)> {
    let lines: Vec<_> = screen.lines().collect();
    let title = lines
        .iter()
        .position(|line| line.trim() == "Select thinking effort")?;
    if !lines
        .get(title + 1)?
        .contains("←→ switch · Enter select · Alt+S session-only · Esc cancel")
    {
        return None;
    }
    for line in lines.iter().skip(title + 2) {
        if !line.contains("[ ") || !line.contains(" ]") {
            continue;
        }
        let mut selected = None;
        let mut levels = Vec::new();
        let mut mark = false;
        for word in line.split_whitespace() {
            if word == "[" {
                mark = true;
                continue;
            }
            if word == "]" {
                mark = false;
                continue;
            }
            let word = word.to_ascii_lowercase();
            if !valid(&word) {
                return None;
            }
            if mark {
                if selected.is_some() {
                    return None;
                }
                selected = Some(levels.len());
            }
            if levels.contains(&word) {
                return None;
            }
            levels.push(word);
        }
        return Some((levels, selected?));
    }
    None
}

fn kimi_command_ready(record: &Value) -> Result<bool> {
    let cursor = cursor(record)?;
    let Some((x, y)) = cursor.pair() else {
        return Ok(false);
    };
    let screen = capture(record)?;
    let Some(row) = y.parse::<usize>().ok().and_then(|y| screen.lines().nth(y)) else {
        return Ok(false);
    };
    Ok(x == "12"
        && row.starts_with(" │ > /effort")
        && row.chars().skip(12).collect::<String>().trim() == "│")
}

fn open_kimi_effort_picker(
    mut observe: impl FnMut() -> Result<Option<Value>>,
    enter: impl FnOnce(&Value) -> Result<()>,
    now: impl Fn() -> Instant,
) -> Result<()> {
    let deadline = picker_observation_deadline(now() + PICKER_REACTION_TIMEOUT)?;
    let check_deadline = || {
        if now() < deadline { Ok(()) } else { Err(PICKER_TIMEOUT.to_owned()) }
    };
    let record = wait_until_deadline(deadline, || {
        check_deadline()?;
        let first = observe()?;
        if first.is_some() {
            reacted();
        }
        check_deadline()?;
        if first.is_none() {
            return Ok(None);
        }
        // Kimi can redraw the composer as its completion menu settles.
        // Recheck the exact command with a fresh terminal guard.
        // A missed frame remains pending within the original deadline.
        let fresh = observe()?;
        check_deadline()?;
        Ok(fresh)
    })?;
    check_deadline()?;
    enter(&record)
}

fn kimi_effort_confirmation(screen: &str, from: &str, to: &str) -> bool {
    let title = format!("Switch effort from {from} to {to}?");
    let lines: Vec<_> = screen.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
    // Match the last bordered panel, including its continuation controls. The
    // same text may also be present in scrollback or in a previous response.
    let border = |line: &str| !line.is_empty() && line.chars().all(|ch| ch == '─');
    let Some(end) = lines.iter().rposition(|line| border(line)) else {
        return false;
    };
    matches!(lines[..=end].last_chunk::<6>(),
        Some([top, heading, "↑↓ navigate · Enter select · Esc cancel", confirm, cancel, bottom])
        if top == bottom && *heading == title
            && matches!(*confirm, "❯ Confirm switch" | "Confirm switch")
            && (confirm.starts_with('❯') != cancel.starts_with('❯'))
            && cancel.strip_prefix('❯').unwrap_or(cancel).split_whitespace()
                .eq(["Cancel", "Stay", "on", "the", "current", "effort"]))
}

fn kimi_change(name: &str, request: &Request, current: &Settings) -> Result<()> {
    let record = checked(name, request, true)?;
    if visible_effort(&record, &current.model, &capture(&record)?).as_deref()
        != Some(current.effort.as_str())
    {
        return Err("the current Kimi effort is not visible; open Terminal".into());
    }
    sent_keys();
    backend::current().send(string(&record, "pane"), &[backend::Key::Literal("/effort")])?;
    open_kimi_effort_picker(
        || {
            let record = checked(name, request, false)?;
            Ok(kimi_command_ready(&record)?.then_some(record))
        },
        |record| send_key(record, "Enter"),
        Instant::now,
    )?;
    let (levels, mut index) = wait_until(|| {
        let record = checked(name, request, false)?;
        Ok(kimi_picker(&capture(&record)?))
    })?;
    let target = levels
        .iter()
        .position(|value| value == &request.effort)
        .ok_or("effort is not offered by the native picker; inspect Terminal")?;
    while index != target {
        let record = checked(name, request, false)?;
        if kimi_picker(&capture(&record)?) != Some((levels.clone(), index)) {
            return Err("effort picker changed; inspect Terminal".into());
        }
        let next = if target > index { index + 1 } else { index - 1 };
        send_key(&record, if target > index { "Right" } else { "Left" })?;
        wait_until(|| {
            let record = checked(name, request, false)?;
            Ok((kimi_picker(&capture(&record)?) == Some((levels.clone(), next))).then_some(()))
        })?;
        index = next;
    }
    let record = checked(name, request, false)?;
    if kimi_picker(&capture(&record)?) != Some((levels, target)) {
        return Err("effort picker changed before applying; inspect Terminal".into());
    }
    send_key(&record, "M-s")?; // Native session-only selection; Enter changes shared defaults.
    wait_until(|| {
        let record = checked(name, request, false)?;
        let screen = capture(&record)?;
        if kimi_effort_confirmation(&screen, &current.effort, &request.effort) {
            KIMI_EFFORT_HANDOFF.with(|handoff| handoff.set(true));
            return Err("Kimi is waiting for your effort choice in Terminal".into());
        }
        Ok((kimi_picker(&screen).is_none()
            && visible_effort(&record, &current.model, &screen).as_deref()
                == Some(request.effort.as_str()))
        .then_some(()))
    })?;
    input::checked_terminal(&record, true)
}

// Only interact with provider-owned settings dialogs that advertise their
// session-only action. The apply key depends on the panel and native version.
fn command_ready(record: &Value, command: &str) -> Result<bool> {
    let cursor = cursor(record)?;
    let Some((x, y)) = cursor.pair() else {
        return Ok(false);
    };
    let screen = capture(record)?;
    let Some(row) = y.parse::<usize>().ok().and_then(|y| screen.lines().nth(y)) else {
        return Ok(false);
    };
    let Some(x) = x.parse::<usize>().ok() else {
        return Ok(false);
    };
    let before = row.chars().take(x).collect::<String>();
    let after = row.chars().skip(x).collect::<String>();
    Ok(match string(record, "agent") {
        "kimi" => before.trim() == format!("│ > {command}") && after.trim() == "│",
        // Claude follows its prompt glyph with a non-breaking space. Enter runs
        // the highlighted completion, so it must be this exact command.
        "claude" => {
            before.replace('\u{a0}', " ").trim() == format!("❯ {command}")
                && after.trim().is_empty()
                && screen.lines().all(|line| {
                    let Some(completion) = line.strip_prefix("  ❯ /") else {
                        return true;
                    };
                    completion.split_whitespace().next() == command.strip_prefix('/')
                })
        }
        "codex" => input::codex_prompt(before.trim()).is_some_and(|text| text.trim() == command)
            && after.trim().is_empty(),
        _ => false,
    })
}

fn open_model(name: &str, request: &Request) -> Result<()> {
    open_model_tracked(name, request, None)
}

fn open_model_tracked(name: &str, request: &Request, opened: Option<&std::cell::Cell<bool>>) -> Result<()> {
    let record = checked(name, request, true)?;
    sent_keys();
    backend::current().send(string(&record, "pane"), &[backend::Key::Literal("/model")])?;
    wait_until(|| {
        let r = checked(name, request, false)?;
        Ok(command_ready(&r, "/model")?.then_some(()))
    })?;
    let record = checked(name, request, false)?;
    if !command_ready(&record, "/model")? {
        return Err("terminal changed before opening model settings".into());
    }
    // This is only a cleanup correlation, minted before our possibly effectful
    // opening key. A pre-existing/replacement picker never supplies it.
    if let Some(opened) = opened { opened.set(true); }
    send_key(&record, "Enter")
}

fn selected_codex(screen: &str, title: &str) -> Option<(picker_list::List, Option<&'static str>)> {
    let lines: Vec<_> = screen.lines().collect();
    let index = lines.iter().rposition(|line| line.trim() == title)?;
    let below = &lines[index + 1..];
    let legend = picker_legend(below)?.to_ascii_lowercase();
    let keys = |key: &str| legend.split_whitespace().any(|word| word == key);
    if !keys("esc") || !keys("enter") {
        return None;
    }
    let list = picker_list::List::read(below.iter().copied(), picker_list::Layout::Numbered)?;
    // Codex 0.178.0 gives Enter a different meaning on the two reasoning
    // panels. Accept that exact footer only. On earlier versions Enter can
    // persist a shared default, and only the advertised s is session-local.
    let reasoning = title.starts_with("Select Reasoning Level for ") || title == "Advanced Reasoning";
    let session_key = match legend.as_str() {
        "enter session · esc back" if reasoning => Some("Enter"),
        "enter default · s session · esc back" | "enter select · s session · esc back" => Some("s"),
        _ => None,
    };
    Some((list, session_key))
}

fn footer_row_is(row: &str, label: &str) -> bool {
    row.strip_prefix(label).is_some_and(|tail| {
        tail.is_empty()
            || tail.starts_with("  ")
            || tail.starts_with(" (current)")
            || tail.starts_with(" (default)")
    })
}

fn codex_select_row(
    name: &str,
    request: &Request,
    title: &str,
    label: &str,
) -> Result<Option<&'static str>> {
    let mut visited = Vec::new();
    let mut seen = picker_list::Seen::default();
    for _ in 0..256 {
        let record = checked(name, request, false)?;
        let screen = capture(&record)?;
        if !screen.lines().any(|l| l.trim() == title) {
            return Err("model settings dialog changed; inspect Terminal".into());
        }
        let (list, session_key) = selected_codex(&screen, title)
            .ok_or("model selection is not visible; enlarge Terminal")?;
        seen.observe(&list);
        if list.selected_matches(label)? {
            return Ok(session_key);
        }
        let selected = &list.selected().position;
        if visited.contains(selected) {
            return Err(seen.refusal("requested choice is not offered in the native model picker"));
        }
        visited.push(selected.clone());
        send_key(&record, "Down")?;
        wait_until(|| {
            let r = checked(name, request, false)?;
            let s = capture(&r)?;
            let moved = selected_codex(&s, title)
                .is_some_and(|(next, _)| next.selected().position != *selected);
            Ok(moved.then_some(()))
        })?;
    }
    Err(seen.refusal("model picker exceeded the supported catalog size"))
}

fn effort_label(value: &str) -> &str {
    match value {
        "xhigh" => "Extra high",
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "max" => "Max",
        _ => value,
    }
}

fn target_footer(record: &Value, model: &ModelOption, screen: &str) -> Option<String> {
    // Claude's indicator shows effort only; it cannot identify the model.
    if string(record, "agent") == "claude" {
        return None;
    }
    if string(record, "agent") == "codex" && model.efforts.is_empty() {
        return screen
            .lines()
            .rev()
            .take(3)
            .any(|line| {
                let line = line.trim().to_ascii_lowercase();
                [&model.id, &model.label]
                    .iter()
                    .any(|id| footer_row_is(&line, &id.to_ascii_lowercase()))
            })
            .then(String::new);
    }
    if string(record, "agent") == "codex" {
        footer("codex", &model.id, screen).or_else(|| footer("codex", &model.label, screen))
    } else {
        kimi_effort(screen, &[&model.label, &model.id], kimi_custom_status(record))
    }
}

fn codex_model(name: &str, request: &Request, model: &ModelOption) -> Result<()> {
    open_model(name, request)?;
    let screen = wait_until(|| {
        let r = checked(name, request, false)?;
        let s = capture(&r)?;
        Ok(s.lines()
            .any(|l| ["Select Model", "Select Model and Effort"].contains(&l.trim()))
            .then_some(s))
    })?;
    if screen.lines().any(|l| l.trim() == "Select Model") {
        if model.id.starts_with("codex-auto-") {
            if codex_select_row(name, request, "Select Model", &model.label)? != Some("s") {
                return Err(
                    "model picker does not offer a session-only action; use Terminal".into(),
                );
            }
            send_key(&checked(name, request, false)?, "s")?;
            let initial = wait_until(|| {
                let r = checked(name, request, false)?;
                Ok(target_footer(&r, model, &capture(&r)?))
            })?;
            let current = Settings {
                model: model.label.clone(),
                effort: initial,
                ..Default::default()
            };
            return codex_change(name, request, &current, &model.efforts);
        }
        codex_select_row(name, request, "Select Model", "All models")?;
        send_key(&checked(name, request, false)?, "Enter")?;
        wait_until(|| {
            let r = checked(name, request, false)?;
            Ok(capture(&r)?
                .lines()
                .any(|l| l.trim() == "Select Model and Effort")
                .then_some(()))
        })?;
    }
    let session_key = codex_select_row(name, request, "Select Model and Effort", &model.label)?;
    if model.efforts.len() <= 1 && session_key == Some("s") {
        send_key(&checked(name, request, false)?, "s")?;
    } else {
        // This Enter opens the reasoning subdialog, it does not apply defaults.
        if model.efforts.len() <= 1 {
            return Err("model picker cannot safely apply this model session-only".into());
        }
        send_key(&checked(name, request, false)?, "Enter")?;
        let title = format!("Select Reasoning Level for {}", model.label);
        wait_until(|| {
            let r = checked(name, request, false)?;
            Ok(capture(&r)?
                .lines()
                .any(|l| l.trim() == title)
                .then_some(()))
        })?;
        let (panel, label) = if ["max", "ultra"].contains(&request.effort.as_str()) {
            codex_select_row(name, request, &title, "More reasoning…")?;
            send_key(&checked(name, request, false)?, "Enter")?;
            wait_until(|| {
                let r = checked(name, request, false)?;
                Ok(capture(&r)?
                    .lines()
                    .any(|l| l.trim() == "Advanced Reasoning")
                    .then_some(()))
            })?;
            let level = if request.effort == "ultra" { "Ultra" } else { "Max" };
            ("Advanced Reasoning", level)
        } else {
            (title.as_str(), effort_label(&request.effort))
        };
        let key = codex_select_row(name, request, panel, label)?
            .ok_or("reasoning picker does not offer a session-only action; use Terminal")?;
        let record = checked(name, request, false)?;
        let (list, current_key) = selected_codex(&capture(&record)?, panel)
            .ok_or("reasoning picker changed; inspect Terminal")?;
        if current_key != Some(key) || !list.selected_matches(label)? {
            return Err("reasoning picker changed; inspect Terminal".into());
        }
        send_key(&record, key)?;
    }
    wait_until_for(Duration::from_secs(5), || {
        let r = checked(name, request, false)?;
        Ok(
            (target_footer(&r, model, &capture(&r)?).as_deref() == Some(request.effort.as_str()))
                .then_some(()),
        )
    })?;
    input::checked_terminal(&checked(name, request, false)?, true)
}

fn kimi_model_list(screen: &str) -> Option<picker_list::List> {
    let lines: Vec<_> = screen.lines().collect();
    let title = lines
        .iter()
        .rposition(|line| line.trim().starts_with("Select a model"))?;
    let below = &lines[title + 1..];
    let legend = below
        .iter()
        .position(|line| line.contains("Alt+S session-only"))?;
    if below[..legend]
        .iter()
        .any(|line| line.trim().starts_with("Thinking"))
    {
        return None;
    }
    let below = &below[legend + 1..];
    let first = below.iter().position(|line| !line.trim().is_empty())?;
    let thinking = below
        .iter()
        .position(|line| line.trim().starts_with("Thinking"))?;
    let rows = below.get(first..thinking)?;
    // The provider tab strip can sit directly above the choices.
    let skip_provider = lines[title + 1..=title + 1 + legend]
        .iter()
        .any(|line| line.contains("Tab toggle provider"))
        && rows.first().is_some_and(|line| {
            line.split_whitespace()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("All"))
        });
    picker_list::List::read(
        rows.iter().copied().skip(usize::from(skip_provider)),
        picker_list::Layout::Kimi,
    )
}

/// Whether the selected picker row is visibly the first and the last model row.
fn kimi_model_edges(screen: &str) -> (bool, bool) {
    kimi_model_list(screen).map_or((false, false), |list| list.edges())
}

fn kimi_thinking(screen: &str) -> Option<String> {
    let lines: Vec<_> = screen.lines().collect();
    // The picker is below the conversation, which can quote "Thinking set to …".
    let title = lines
        .iter()
        .rposition(|l| l.trim().starts_with("Thinking"))?;
    let row = lines.get(title + 1)?;
    let value = row
        .split_once("[ ")?
        .1
        .split_once(" ]")?
        .0
        .to_ascii_lowercase();
    valid(&value).then_some(value)
}

fn kimi_model(name: &str, request: &Request, model: &ModelOption) -> Result<()> {
    open_model(name, request)?;
    wait_until(|| {
        let r = checked(name, request, false)?;
        Ok(kimi_model_list(&capture(&r)?).is_some().then_some(()))
    })?;
    let mut visited = Vec::new();
    let mut tabs = Vec::new();
    let mut seen = picker_list::Seen::default();
    // Older pickers wrap around; Kimi 2.1 stops at either end, so a key that
    // does not move the selection turns the walk around once per provider.
    let mut down = true;
    let mut turned = false;
    for _ in 0..256 {
        let record = checked(name, request, false)?;
        let screen = capture(&record)?;
        let list = kimi_model_list(&screen).ok_or("model picker changed; inspect Terminal")?;
        seen.observe(&list);
        if list.selected_matches(&model.label)? {
            break;
        }
        let row = &list.selected().position;
        if visited.contains(row) {
            if !screen.contains("Tab toggle provider") || tabs.contains(row) {
                return Err(seen.refusal("model is not offered in the native picker"));
            }
            tabs.push(row.clone());
            visited.clear();
            (down, turned) = (true, false);
            send_key(&record, "Tab")?;
            wait_until(|| {
                let r = checked(name, request, false)?;
                let moved = kimi_model_list(&capture(&r)?)
                    .is_some_and(|next| next.selected().position != *row);
                Ok(moved.then_some(()))
            })?;
            continue;
        }
        send_key(&record, if down { "Down" } else { "Up" })?;
        let deadline = Instant::now() + Duration::from_secs(2);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let deadline = picker_scope::deadline(deadline)?;
        let moved = loop {
            let r = checked(name, request, false)?;
            if kimi_model_list(&capture(&r)?).is_some_and(|next| next.selected().position != *row) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        if moved {
            visited.push(row.clone());
            continue;
        }
        // Turn only at a visible end of the list. A key that does not move the
        // selection elsewhere may still be pending, so stop instead of guessing.
        let (top, bottom) = kimi_model_edges(&capture(&checked(name, request, false)?)?);
        if down && !turned && bottom {
            // Walk up; rows passed on the way down are not a loop.
            (down, turned) = (false, true);
            visited.clear();
        } else if !down && top {
            visited.push(row.clone());
        } else {
            return Err("model picker selection did not move; inspect Terminal".into());
        }
    }
    for _ in 0..16 {
        let record = checked(name, request, false)?;
        let screen = capture(&record)?;
        let list = kimi_model_list(&screen).ok_or("model picker changed; inspect Terminal")?;
        if !list.selected_matches(&model.label)? {
            return Err("requested model is not selected".into());
        }
        let effort =
            kimi_thinking(&screen).ok_or("native model thinking selection is not visible")?;
        if effort == request.effort {
            send_key(&record, "M-s")?;
            wait_until(|| {
                let r = checked(name, request, false)?;
                Ok((target_footer(&r, model, &capture(&r)?).as_deref()
                    == Some(request.effort.as_str()))
                .then_some(()))
            })?;
            return input::checked_terminal(&checked(name, request, false)?, true);
        }
        let current = model
            .efforts
            .iter()
            .position(|v| v == &effort)
            .ok_or("unsupported native thinking selection")?;
        let target = model
            .efforts
            .iter()
            .position(|v| v == &request.effort)
            .ok_or("unsupported effort")?;
        send_key(&record, if target > current { "Right" } else { "Left" })?;
        wait_until(|| {
            let r = checked(name, request, false)?;
            Ok((kimi_thinking(&capture(&r)?).as_deref() != Some(effort.as_str())).then_some(()))
        })?;
    }
    Err("native model effort did not settle".into())
}

#[derive(Debug)]
struct ClaudePicker {
    /// A selected model row or a section with its advertised expansion action.
    rows: picker_list::List,
    section: Option<ClaudeSection>,
    /// The shown effort; empty when the model has none, None when not visible.
    effort: Option<String>,
    /// Enter saves a new default; only `s` keeps the choice in this session.
    session_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ClaudeSection {
    Collapsed,
    Expanded,
}

/// The top rule Claude draws above a panel: "▔", with the effort indicator
/// embedded near its end, or "─" in Windows' normal-screen layout.
fn claude_panel_rule(line: &str) -> bool {
    let line = line.trim();
    composer_rule(line)
        || (line.chars().take_while(|ch| *ch == '▔').count() >= 12 && line.ends_with('▔'))
}

/// A panel's key legend: its last block of lines below a blank line, joined
/// where a narrow terminal wraps it.
fn picker_legend(below: &[&str]) -> Option<String> {
    let end = below.iter().rposition(|line| !line.trim().is_empty())? + 1;
    let start = below[..end]
        .iter()
        .rposition(|line| line.trim().is_empty())?
        + 1;
    Some(
        below[start..end]
            .iter()
            .map(|line| line.trim())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Recognize the native panel independently of its selected row. In particular,
/// a collapsed section has no numbered selection and offers no model apply key.
/// Claude rewords the panel's prose between releases, so only its structure
/// counts: the title directly below Claude's panel rule, and a key legend that
/// offers Esc to cancel. The title matters: since 2.1.327 the /effort panel
/// shows this exact legend, and its `s` applies only an effort.
fn claude_model_panel(screen: &str) -> Option<Vec<&str>> {
    let lines: Vec<_> = screen.lines().collect();
    let title = lines
        .iter()
        .rposition(|line| line.trim() == "Select model")?;
    if !claude_panel_rule(lines[..title].last()?) {
        return None;
    }
    let below = &lines[title + 1..];
    // Claude Code 2.1.346 lowercases the key names in this legend.
    picker_legend(below)?
        .split('·')
        .any(|hint| hint.trim().eq_ignore_ascii_case("esc to cancel"))
        .then(|| below.to_vec())
}

/// Claude's /model picker: numbered rows (the label column, then the model's
/// name and description), the effort adjusted with ←/→, and the key legend.
fn claude_picker(screen: &str) -> Option<ClaudePicker> {
    let below = claude_model_panel(screen)?;
    let legend = picker_legend(&below)?;
    let rows = picker_list::List::read(below.iter().copied(), picker_list::Layout::Claude)?;
    let offers = |action: &str| legend.split('·').any(|hint| hint.trim().eq_ignore_ascii_case(action));
    let section = if offers("enter to expand") {
        Some(ClaudeSection::Collapsed)
    } else if offers("enter to collapse") {
        Some(ClaudeSection::Expanded)
    } else {
        None
    };
    // Only the corresponding explicit legend permits a section action.
    let marker = match section {
        Some(ClaudeSection::Collapsed) => Some('▸'),
        Some(ClaudeSection::Expanded) => Some('▾'),
        None => None,
    };
    if rows.selected().position.section != marker {
        return None;
    }
    // "◐ Medium effort (default)", maybe followed by " · Ultracode on (/effort)".
    // Its "←/→ to adjust" hint follows the label until 2.1.326 and is in the
    // legend since 2.1.327; either way the arrows must be offered.
    let effort = below.iter().find_map(|line| {
        if line.contains("Effort not supported") {
            return Some(String::new());
        }
        let (shown, rest) = line.trim().split_once(" effort")?;
        let [mark, level] = shown.split_whitespace().collect::<Vec<_>>()[..] else {
            return None;
        };
        let glyph = mark.chars().count() == 1 && !mark.chars().all(char::is_alphanumeric);
        let level = level.to_ascii_lowercase();
        let adjustable = rest.contains("←/→ to adjust") || legend.contains("←/→ to adjust");
        (glyph && adjustable && valid(&level)).then_some(level)
    });
    // Only `s` keeps the choice in this session; Enter, whatever its label,
    // saves a default and is never pressed on a model row.
    let session_only = legend.contains("s to use this session only");
    Some(ClaudePicker {
        rows,
        section,
        effort,
        session_only,
    })
}

#[derive(Debug, PartialEq)]
enum ClaudeSwitch {
    /// Claude's own prompt-cache notice; `choice` follows "Yes, switch to".
    Cache { model: bool, choice: String },
    /// A PreModelSwitch hook asks; its policy is never answered for the user.
    Hook,
    Unknown,
}

fn claude_switch_dialog(screen: &str) -> Option<ClaudeSwitch> {
    let lines: Vec<_> = screen.lines().collect();
    let title = lines
        .iter()
        .rposition(|line| ["Switch model?", "Change effort level?"].contains(&line.trim()))?;
    let model = lines[title].trim() == "Switch model?";
    match lines.get(title + 1).map(|line| line.trim()) {
        Some("A PreModelSwitch hook asked you to confirm") => return Some(ClaudeSwitch::Hook),
        Some("Your next response will be slower and use more tokens") => {}
        _ => return Some(ClaudeSwitch::Unknown),
    }
    let below = &lines[title + 2..];
    let selected: Vec<_> = below
        .iter()
        .filter_map(|line| line.trim_start().strip_prefix("❯ "))
        .collect();
    let choice = match selected.as_slice() {
        [row] => row.trim_end().strip_prefix("1. Yes, switch to "),
        _ => None,
    };
    let declinable = below.iter().any(|line| line.trim() == "2. No, go back");
    match choice {
        Some(choice) if declinable => Some(ClaudeSwitch::Cache {
            model,
            choice: choice.to_owned(),
        }),
        _ => Some(ClaudeSwitch::Unknown),
    }
}

/// The effort of a "Set model to `name` …" receipt appended after `offset` to
/// this conversation's transcript, or None while Claude has not written it.
fn claude_receipt_since(path: &Path, conversation: &str, offset: u64, name: &str) -> Result<Option<String>> {
    let Ok(mut file) = File::open(path) else {
        return Ok(None);
    };
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    if length <= offset {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_TAIL).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    for line in bytes.split(|byte| *byte == b'\n') {
        let Ok(event) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if string(&event, "sessionId") != conversation || event["isSidechain"] == true {
            continue;
        }
        let text = event["message"]["content"].as_str().or(event["content"].as_str());
        if let Some((receipt, effort)) = text.and_then(claude_receipt) {
            if receipt.eq_ignore_ascii_case(name) && text.is_some_and(|text| strip_ansi(text).contains(" for this session only")) {
                return Ok(Some(effort));
            }
        }
    }
    Ok(None)
}

/// Esc cancels Claude's picker without saving anything.
fn claude_close_picker(name: &str, request: &Request) {
    let closed = || -> Result<bool> {
        let record = checked(name, request, false)?;
        Ok(claude_model_panel(&capture(&record)?).is_none())
    };
    if closed().unwrap_or(true) {
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if picker_entered() {
        let _ = picker_scope::close_claude_model(name, request);
        let _ = wait_until(|| Ok(closed()?.then_some(())));
        return;
    }
    if let Ok(record) = checked(name, request, false) {
        let _ = send_key(&record, "Escape");
        let _ = wait_until(|| Ok(closed()?.then_some(())));
    }
}

/// Select the model and effort in Claude's /model picker and apply them with its
/// session-only key. Enter would save both as defaults for new sessions.
fn claude_model(name: &str, request: &Request, model: &ModelOption) -> Result<()> {
    let record = checked(name, request, true)?;
    let transcript = claude_transcript(&record)?;
    let conversation = string(&record, "conversation_id").to_owned();
    let offset = fs::metadata(&transcript).map(|meta| meta.len()).unwrap_or(0);
    let opened = std::cell::Cell::new(false);
    let result = claude_model_opened(name, request, model, &transcript, &conversation, offset, &opened);
    if result.is_err() && opened.get() {
        claude_close_picker(name, request);
    }
    result
}

fn claude_model_opened(
    name: &str,
    request: &Request,
    model: &ModelOption,
    transcript: &Path,
    conversation: &str,
    offset: u64,
    opened: &std::cell::Cell<bool>,
) -> Result<()> {
    open_model_tracked(name, request, Some(opened))?;
    let selected = (|| -> Result<()> {
        let mut observed = wait_until(|| {
            let record = checked(name, request, false)?;
            Ok(claude_picker(&capture(&record)?).map(|picker| (record, picker)))
        })?;
        if !observed.1.session_only && observed.1.section.is_none() {
            return Err("Claude's model picker does not offer a session-only choice; use Terminal".into());
        }
        let mut visited = Vec::new();
        let mut seen = picker_list::Seen::default();
        loop {
            // The checked observation that found this row supplies its next
            // key's fresh turn. Reprobing it doubled native reads and could
            // exhaust the original host deadline before failure cleanup.
            let (record, picker) = observed;
            seen.observe(&picker.rows);
            if picker.rows.selected_matches(&model.label)? {
                break;
            }
            // The list wraps around: a repeated row means every row was seen.
            let position = &picker.rows.selected().position;
            if visited.contains(position) || visited.len() >= 64 {
                // WhiteWh fork: a running Claude keeps the model list it read
                // at start, so a model released since needs a new process.
                return Err(seen.refusal("model is not offered by Claude's model picker; Claude lists the models it knew when this session started, so restart the session to choose a newer one"));
            }
            visited.push(position.clone());
            let key = if picker.section == Some(ClaudeSection::Collapsed) { "Enter" } else { "Down" };
            send_key(&record, key)?;
            observed = wait_until(|| {
                let record = checked(name, request, false)?;
                Ok(claude_picker(&capture(&record)?)
                    .filter(|next| next.rows.selected().position != *position)
                    .map(|next| (record, next)))
            })?;
        }
        for _ in 0..=model.efforts.len() {
            let record = checked(name, request, false)?;
            let screen = capture(&record)?;
            let picker = claude_picker(&screen).ok_or("model picker changed; inspect Terminal")?;
            // In search mode `s` would be typed into the filter instead.
            if !picker.session_only {
                return Err("Claude's model picker does not offer a session-only choice; use Terminal".into());
            }
            if !picker.rows.selected_matches(&model.label)? {
                return Err("model picker selection changed; inspect Terminal".into());
            }
            // A gateway's model (GB10) offers no effort in Zerus's catalog:
            // Claude keeps whatever it shows for it.
            if model.efforts.is_empty() {
                return Ok(());
            }
            let shown = picker.effort.ok_or("Claude's effort selection is not visible; enlarge Terminal")?;
            if shown == request.effort {
                return Ok(());
            }
            let index = model.efforts.iter().position(|value| value == &shown);
            let target = model.efforts.iter().position(|value| value == &request.effort);
            let (Some(index), Some(target)) = (index, target) else {
                return Err("effort is not offered for this model by Claude's picker".into());
            };
            send_key(&record, if target > index { "Right" } else { "Left" })?;
            wait_until(|| {
                let record = checked(name, request, false)?;
                let changed = claude_picker(&capture(&record)?)
                    .is_some_and(|next| next.effort.as_deref() != Some(shown.as_str()));
                Ok(changed.then_some(()))
            })?;
        }
        Err("Claude's effort selection did not settle; inspect Terminal".into())
    })();
    selected?;
    send_key(&checked(name, request, false)?, "s")?;
    let mut confirmed = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let deadline = picker_scope::deadline(deadline)?;
    loop {
        let record = checked(name, request, false)?;
        let screen = capture(&record)?;
        match claude_switch_dialog(&screen) {
            Some(ClaudeSwitch::Cache { model: kind, choice }) if !confirmed.contains(&kind) => {
                let expected = if kind {
                    choice == model.label
                } else {
                    choice.eq_ignore_ascii_case(&request.effort)
                };
                if !expected {
                    return Err("Claude asks to confirm a different change; inspect Terminal".into());
                }
                // The person accepted this notice in Zerus before applying.
                send_key(&record, "Enter")?;
                confirmed.push(kind);
                continue;
            }
            Some(ClaudeSwitch::Hook) => {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if picker_entered() { return picker_refuse("a PreModelSwitch hook asks for confirmation; change the model in Terminal".into()); }
                send_key(&record, "Escape")?;
                let _ = wait_until(|| {
                    let record = checked(name, request, false)?;
                    Ok(claude_switch_dialog(&capture(&record)?).is_none().then_some(()))
                });
                return Err("a PreModelSwitch hook asks for confirmation; change the model in Terminal".into());
            }
            Some(ClaudeSwitch::Unknown) => {
                return Err("Claude shows an unrecognized confirmation; inspect Terminal".into());
            }
            _ => {}
        }
        if claude_picker(&screen).is_none() {
            // Without a dialog, a closed picker shows Claude read the last key.
            reacted();
            if let Some(effort) = claude_receipt_since(transcript, conversation, offset, &model.label)? {
                // The receipt names effort only when the picker changed it; the
                // indicator, when shown, must agree with the request.
                let shown = claude_footer(&screen);
                let effort_agrees = model.efforts.is_empty()
                    || ((effort.is_empty() || effort == request.effort)
                        && shown.as_deref().is_none_or(|shown| shown == request.effort));
                if effort_agrees && input::checked_terminal(&record, true).is_ok()
                {
                    return Ok(());
                }
            }
        }
        if Instant::now() >= deadline {
            return Err("Claude did not confirm the session-only change; inspect Terminal".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn claude_change(name: &str, request: &Request, current: &Settings) -> Result<()> {
    let record = checked(name, request, true)?;
    let model = catalog(&record)
        .into_iter()
        .find(|model| model.id == current.model)
        .ok_or("the current model is not in Claude's model catalog; use Terminal")?;
    claude_model(name, request, &model)
}

pub(super) fn dispatch(args: &[String]) -> Result<i32> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if picker_entered() {return picker_refuse("A picker keeper cannot enter another public controller".into());}
    if args.len() != 2 || args[1] != "--json" {
        return Err("usage: hgs effort <session> --json (JSON from stdin)".into());
    }
    let mut bytes = Vec::new();
    io::stdin()
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 4096 {
        return Err("effort payload exceeds 4 KiB".into());
    }
    let bytes = crate::state::without_bom(&bytes);
    let request: Request =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid effort payload: {e}"))?;
    let id = uuid::Uuid::parse_str(&request.request_id)
        .map_err(|_| "request_id must be a UUID")?
        .to_string();
    if request.expected_run_id.is_empty()
        || request.expected_conversation_id.is_empty()
        || !valid(&request.effort)
    {
        return Err("a confirmed session identity and supported effort are required".into());
    }
    let name = &args[0];
    let digest = format!("{:x}", Sha256::digest(bytes));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(result) = picker_scope::front(name, bytes) { return result; }
    let receipt_path = absolute_root()?
        .join("effort_receipts")
        .join(format!("{id}.json"));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let _guard = Guard::exclusive(storage::lock_file(&root().join(".lock"))?)
        .map_err(|error|error.to_string())?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _guard = lock(None)?;
    if receipt_path.exists() {
        let text = fs::read_to_string(&receipt_path).map_err(|e| e.to_string())?;
        let receipt: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if string(&receipt, "name") != name || string(&receipt, "digest") != digest {
            return Err("request ID was already used for different content".into());
        }
        if receipt["status"] != "confirmed" {
            return Err("effort change may already have reached the provider; inspect Terminal before retrying".into());
        }
        println!("{text}");
        return Ok(0);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if session_id::selected().is_none() {
            super::resolve_picker_label(
                name,
                super::LabelGuard::Given {
                    run: request.expected_run_id.clone(),
                    conversation: request.expected_conversation_id.clone(),
                },
                Some(EFFORT_TARGET_CHANGED),
            )
            .map_err(|error| error.text)?;
        }
        let original=storage::read_metadata(name)?;
        if storage::in_id_layout(&original) {
            return Err("Session moved into the ID layout; refresh before changing effort".into());
        }
        // Given metadata resolution already pinned the unique raw-guarded
        // legacy route. Its old deferred report is now only informational;
        // ordinary expect must not resolve the siblings again under that pin.
        session_id::take_deferred(name);
        // Only the verified old legacy route reaches its unchanged recovery
        // and native controller. Cached UUID results above need none of it.
        rename::recover_locked()?;
        rename::sync_legacy_locked()?;
        worktree_lock::recover_locked();
        let current=storage::read_metadata(name)?;
        if storage::in_id_layout(&current) || !picker_scope::same_target(&original,&current) {
            return Err("Original legacy Effort target changed during recovery".into());
        }
    }
    let mut record = checked(name, &request, true)?;
    let current = settings(&record, true);
    if visible_effort(&record, &current.model, &capture(&record)?).as_deref()
        != Some(current.effort.as_str())
    {
        return Err("the current provider effort is not visible; open Terminal".into());
    }
    let mut levels = options(&record, &current.model);
    if string(&record, "agent") == "codex" && request.effort == "ultra" {
        return Err("Ultra requires the explicit advanced reasoning picker in Terminal".into());
    }
    if levels.len() > 16 || !levels.contains(&request.effort) || current.effort.is_empty() {
        return Err("effort is unavailable for the active model; refresh or use Terminal".into());
    }
    // Codex walks regular choices followed by advanced choices (Max, Ultra).
    if string(&record, "agent") == "codex" {
        levels.sort_by_key(|v| match v.as_str() {
            "max" => 1,
            "ultra" => 2,
            _ => 0,
        });
    }
    let mut receipt = json!({"request_id":id,"name":name,"digest":digest,"status":"in_progress", "run_id":request.expected_run_id,"conversation_id":request.expected_conversation_id,"effort":request.effort,"model":current.model,"scope":"session","at":now()});
    atomic(&receipt_path, &receipt.to_string())?;
    start_attempt();
    let result = if current.effort == request.effort {
        Ok(())
    } else {
        match string(&record, "agent") {
            "codex" => codex_change(name, &request, &current, &levels),
            "kimi" => kimi_change(name, &request, &current),
            "claude" => claude_change(name, &request, &current),
            _ => Err("change this provider's effort in Terminal".into()),
        }
    };
    if let Err(error) = result {
        mark_unconfirmed(&mut record, &current.model, &request.effort);
        return Err(format!("effort change not confirmed: {error}"));
    }
    let latest = history(&record);
    record["effort"] = json!(request.effort);
    record["model"] = json!(current.model);
    record["effort_source_path"] = json!(latest.path);
    record["effort_source_offset"] = json!(latest.offset);
    write(&mut record)?;
    receipt["status"] = json!("confirmed");
    atomic(&receipt_path, &receipt.to_string())?;
    println!("{receipt}");
    Ok(0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsRequest {
    request_id: String,
    expected_run_id: String,
    expected_conversation_id: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    expected_pending_id: Option<String>,
}

fn requested_model(record: &Value, request: &SettingsRequest) -> Result<(ModelOption, String)> {
    let models = catalog(record);
    let reason = settings_reason(record, &models);
    if !reason.is_empty() {
        return Err(reason.into());
    }
    let current = settings(record, true);
    let raw_id = request.model.as_deref().unwrap_or_else(|| {
        let pending = string(&record["pending_settings"], "model");
        if pending.is_empty() {
            &current.model
        } else {
            pending
        }
    });
    let id = if string(record, "agent") == "agy" {
        agy_catalog_model_id(&models, raw_id).unwrap_or(raw_id)
    } else {
        raw_id
    };
    let model = models
        .iter()
        .find(|m| m.id == id)
        .ok_or("model is not in this account's provider catalog")?
        .clone();
    let effort = request.effort.clone().unwrap_or_else(|| {
        let pending = string(&record["pending_settings"], "effort");
        if string(&record["pending_settings"], "model") == id
            && model.efforts.iter().any(|e| e == pending)
        {
            pending.into()
        } else if model.efforts.contains(&current.effort) {
            current.effort.clone()
        } else if model.efforts.contains(&model.default_effort) {
            model.default_effort.clone()
        } else {
            model.efforts.first().cloned().unwrap_or_default()
        }
    });
    if (!effort.is_empty() && !model.efforts.contains(&effort))
        || (effort.is_empty() && !model.efforts.is_empty())
    {
        return Err("effort is unavailable for the selected model".into());
    }
    if id != current.model && models.iter().filter(|m| m.label == model.label).count() != 1 {
        return Err("provider model names are ambiguous; select this model in Terminal".into());
    }
    Ok((model, effort))
}

fn apply_settings(
    name: &str,
    request: &Request,
    model: &ModelOption,
    receipt_path: &Path,
    receipt: &mut Value,
) -> Result<Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if picker_entered() {
        return picker_refuse("Legacy Settings application is forbidden in the original picker keeper".into());
    }
    // The lock is the session's own, keyed by its verified record (#1437
    // review); the record and its terminal are checked once it is held.
    let owner = input::checked_settings(name, &request.expected_run_id, &request.expected_conversation_id)?;
    let _driving = startup_choice::driving(&owner)?;
    let mut record = checked(name, request, true)?;
    let current = settings(&record, true);
    receipt["status"] = json!("in_progress");
    receipt["run_id"] = json!(request.expected_run_id);
    receipt["name"] = json!(name);
    atomic(receipt_path, &receipt.to_string())?;
    let screen = capture(&record)?;
    let visible_effort = target_footer(&record, model, &screen);
    start_attempt();
    let result = if string(&record, "agent") == "claude" {
        // Its indicator shows effort only; history or a receipt names the model.
        let shown = claude_footer(&screen);
        if current.model == model.id
            && (shown.as_deref() == Some(request.effort.as_str()) || model.efforts.is_empty())
        {
            Ok(())
        } else {
            claude_model(name, request, model)
        }
    } else if visible_effort.as_deref() == Some(request.effort.as_str()) {
        Ok(())
    } else if current.model != model.id
        || visible_effort.is_none()
        || (string(&record, "agent") == "codex" && request.effort == "ultra")
    {
        match string(&record, "agent") {
            "codex" => codex_model(name, request, model),
            "kimi" => kimi_model(name, request, model),
            _ => Err("unsupported model adapter".into()),
        }
    } else {
        match string(&record, "agent") {
            "codex" => {
                let visible = Settings {
                    model: model.label.clone(),
                    effort: visible_effort
                        .clone()
                        .unwrap_or_else(|| current.effort.clone()),
                    ..current.clone()
                };
                codex_change(name, request, &visible, &model.efforts)
            }
            "kimi" => kimi_change(
                name,
                request,
                &Settings {
                    effort: visible_effort
                        .clone()
                        .unwrap_or_else(|| current.effort.clone()),
                    ..current.clone()
                },
            ),
            _ => Err("unsupported effort adapter".into()),
        }
    };
    if let Err(error) = result {
        if take_kimi_effort_handoff()
            && string(&record["pending_settings"], "request_id") == request.request_id
        {
            retire_pending_settings(&mut record);
            write(&mut record)?;
        } else {
            mark_unconfirmed(&mut record, &model.id, &request.effort);
        }
        return Err(format!("settings change not confirmed: {error}"));
    }
    let latest = history(&record);
    record["model"] = json!(model.id);
    record["effort"] = json!(request.effort);
    record["effort_source_path"] = json!(latest.path);
    record["effort_source_offset"] = json!(latest.offset);
    record["resume_settings"] = json!({"model":model.id,"effort":request.effort});
    record.as_object_mut().unwrap().remove("pending_settings");
    write(&mut record)?;
    receipt["status"] = json!("applied");
    atomic(receipt_path, &receipt.to_string())?;
    Ok(record)
}

pub(super) fn dispatch_settings(args: &[String]) -> Result<i32> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if picker_entered() {return picker_refuse("A picker keeper cannot enter another public controller".into());}
    match args {
        [name, check, json] if check == "--check" && json == "--json" => {
            return check_settings(name, false)
        }
        [name, check, accept, json]
            if check == "--check" && accept == "--accept" && json == "--json" =>
        {
            return check_settings(name, true)
        }
        _ => {}
    }
    if args.len() != 2 || args[1] != "--json" {
        return Err("usage: hgs settings <session> --json (JSON from stdin), or hgs settings <session> --check [--accept] --json".into());
    }
    let mut bytes = Vec::new();
    io::stdin()
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 4096 {
        return Err("settings payload exceeds 4 KiB".into());
    }
    let bytes = crate::state::without_bom(&bytes);
    let request: SettingsRequest =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid settings payload: {e}"))?;
    let id = uuid::Uuid::parse_str(&request.request_id)
        .map_err(|_| "request_id must be a UUID")?
        .to_string();
    if request.expected_run_id.is_empty()
        || (request.model.is_none() && request.effort.is_none())
        || request.model.as_deref().is_some_and(|v| !safe_model(v))
        || request
            .effort
            .as_deref()
            .is_some_and(|v| !v.is_empty() && !valid(v))
    {
        return Err(
            "confirmed session identity and a supported model or effort are required".into(),
        );
    }
    let name = &args[0];
    let digest = format!("{:x}", Sha256::digest(bytes));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(result) = picker_scope::front_settings(name, bytes) { return result; }
    let receipt_path = absolute_root()?
        .join("settings_receipts")
        .join(format!("{id}.json"));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let _guard = Guard::exclusive(storage::lock_file(&root().join(".lock"))?).map_err(|e|e.to_string())?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _guard = lock(None)?;
    if receipt_path.exists() {
        let text = fs::read_to_string(&receipt_path).map_err(|e| e.to_string())?;
        let receipt: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if string(&receipt, "name") != name || string(&receipt, "digest") != digest {
            return Err("request ID was already used for different content".into());
        }
        if !["applied", "scheduled"].contains(&string(&receipt, "status")) {
            return Err("settings change may already have reached the provider; inspect Terminal before retrying".into());
        }
        println!("{text}");
        return Ok(0);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if session_id::selected().is_none() {
            super::resolve_picker_label(
                name,
                super::LabelGuard::Given {
                    run: request.expected_run_id.clone(),
                    conversation: request.expected_conversation_id.clone(),
                },
                Some(SETTINGS_TARGET_CHANGED),
            )
            .map_err(|error| error.text)?;
        }
        let original=storage::read_metadata(name)?;
        if storage::in_id_layout(&original) {return Err("Session moved into the ID layout; refresh before changing settings".into());}
        session_id::take_deferred(name);
        rename::recover_locked()?;
        rename::sync_legacy_locked()?;
        worktree_lock::recover_locked();
        let current=storage::read_metadata(name)?;
        if storage::in_id_layout(&current) || !picker_scope::same_target(&original,&current) {
            return Err("Original legacy Settings target changed during recovery".into());
        }
    }
    // zerus-ucck P3c: the request's identities select among sessions that
    // share the label.
    expect_or(
        name,
        &request.expected_run_id,
        &request.expected_conversation_id,
        SETTINGS_TARGET_CHANGED,
    )?;
    let mut record = read(name)?;
    terminating::check_mutation(&record)?;
    if string(&record, "run_id") != request.expected_run_id
        || string(&record, "conversation_id") != request.expected_conversation_id
    {
        return Err(SETTINGS_TARGET_CHANGED.into());
    }
    if request
        .expected_pending_id
        .as_deref()
        .is_some_and(|id| id != string(&record["pending_settings"], "request_id"))
    {
        return Err("pending settings changed; refresh before applying".into());
    }
    if string(&record, "agent") == "agy" && agy_catalog().is_empty() {
        if let Ok(config) = crate::config::Config::load() {
            let _ = crate::accounts::agy_catalog::models(&config);
        }
    }
    let (model, effort) = requested_model(&record, &request)?;
    if request.expected_pending_id.is_some()
        && (string(&record["pending_settings"], "model") != model.id
            || string(&record["pending_settings"], "effort") != effort)
    {
        return Err("pending settings target changed; refresh before applying".into());
    }
    let running = process_alive(&record);
    if running && !matches(&record, panes_of(&live()?, &record)) {
        return Err(
            "the tracked terminal identity changed; refresh before changing settings".into(),
        );
    }
    let mut receipt = json!({"request_id":id,"name":name,"digest":digest,"status":"scheduled","run_id":request.expected_run_id,"conversation_id":request.expected_conversation_id,"model":model.id,"effort":effort,"scope":"session","at":now()});
    let immediate = applies_now(&record, running);
    if request.expected_pending_id.is_some() {
        let pending_id = string(&record["pending_settings"], "request_id").to_owned();
        if immediate {
            receipt["status"] = json!("in_progress");
            atomic(&receipt_path, &receipt.to_string())?;
            apply_pending_settings(name, record, false)?;
            receipt["status"] = json!("applied");
        } else {
            let is_agy = string(&record, "agent") == "agy";
            receipt["pending_settings_id"] = json!(pending_id);
            receipt["apply_when"] = json!(if is_agy || !running { "resume" } else { "ready" });
        }
        atomic(&receipt_path, &receipt.to_string())?;
        println!("{receipt}");
        return Ok(0);
    }
    if immediate {
        let native = Request {
            request_id: id,
            expected_run_id: request.expected_run_id,
            expected_conversation_id: request.expected_conversation_id,
            effort,
        };
        apply_settings(name, &native, &model, &receipt_path, &mut receipt)?;
    } else {
        if !running {
            recipes::argv(&record)?;
        }
        // No terminal bytes on a busy or stopped session, or to a chooser. The
        // UI applies this explicit request once Ready; send also applies it
        // before the next idle message. A busy message keeps the currently
        // active settings.
        let pending = json!({"request_id":id,"model":model.id,"effort":effort,"run_id":request.expected_run_id,"conversation_id":request.expected_conversation_id,"receipt_name":name,"receipt_run_id":request.expected_run_id});
        let resume = json!({"model":model.id,"effort":effort});
        let is_agy = string(&record, "agent") == "agy";
        schedule_settings(&mut record, pending, resume, || {
            receipt["pending_settings_id"] = json!(id);
            receipt["apply_when"] = json!(if is_agy || !running {
                "resume"
            } else {
                "ready"
            });
            atomic(&receipt_path, &receipt.to_string())
        })?;
    }
    println!("{receipt}");
    Ok(0)
}

/// Saves scheduled settings, then publishes their receipt. When publishing
/// fails, the previous record is written back. A record an older hgs wrote
/// gets its session ID before the snapshot, so the rollback keeps the ID the
/// first write saved instead of assigning another (zerus-ucck, #1317 R6).
fn schedule_settings(
    record: &mut Value,
    pending: Value,
    resume: Value,
    publish: impl FnOnce() -> Result<()>,
) -> Result<()> {
    ensure_session_id(record);
    let original = record.clone();
    record["pending_settings"] = pending;
    record["resume_settings"] = resume;
    write(record)?;
    if let Err(error) = publish() {
        let mut restore = original;
        write(&mut restore).map_err(|rollback| {
            format!("{error}; could not restore previous settings: {rollback}")
        })?;
        return Err(error);
    }
    Ok(())
}

// Called under the existing input transaction lock; never a mutation from ls or
// inspect. It deliberately does nothing while the agent is still working.
/// Whether [`apply_pending`] would type pending settings into the terminal.
pub(super) fn pending_applies(record: &Value) -> bool {
    string(record, "agent") != "agy" && record["pending_settings"].is_object() && ready(record)
}

pub(super) fn apply_pending(name: &str, record: Value) -> Result<Value> {
    apply_pending_settings(name, drop_interrupted_pending(record)?, true)
}

/// Owner, 2026-12-14: a Claude settings change that Zerus started but the
/// agent never confirmed leaves its receipt "in_progress". Refusing it as not
/// safe to retry kept every later message, the Zerus queue included, from an
/// idle agent until the person typed in Terminal. When no settings key is
/// known to be unread there (no `settings_unconfirmed_at`), a new message
/// drops those pending settings instead: they are never typed again and the
/// person chooses them again, as for an interrupted attempt's receipt (owner,
/// 2026-11-10). The send's own terminal checks still refuse a composer that
/// holds text. Anything else is returned unchanged.
pub(super) fn drop_interrupted_pending(record: Value) -> Result<Value> {
    if string(&record, "agent") != "claude" || !pending_applies(&record) {
        return Ok(record);
    }
    let Ok(id) = uuid::Uuid::parse_str(string(&record["pending_settings"], "request_id")) else {
        return Ok(record);
    };
    let path = absolute_root()?
        .join("settings_receipts")
        .join(format!("{id}.json"));
    let Some(mut receipt) = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Ok(record);
    };
    if !interrupted_pending(&record, &receipt) {
        return Ok(record);
    }
    let mut record = record;
    retire_pending_settings(&mut record);
    write(&mut record)?;
    receipt["status"] = json!("abandoned");
    receipt["note"] = json!("not confirmed by the agent: dropped so input is not blocked");
    let _ = atomic(&path, &receipt.to_string());
    Ok(record)
}

/// Whether `receipt` is the record's own pending settings change, left
/// "in_progress" with no settings key known to be unread in Terminal.
fn interrupted_pending(record: &Value, receipt: &Value) -> bool {
    let pending = &record["pending_settings"];
    pending.is_object()
        && record.get("settings_unconfirmed_at").is_none()
        && receipt["status"] == "in_progress"
        && !string(pending, "request_id").is_empty()
        && string(receipt, "request_id") == string(pending, "request_id")
        && string(pending, "run_id") == string(record, "run_id")
        && string(pending, "conversation_id") == string(record, "conversation_id")
        && string(receipt, "name") == string(pending, "receipt_name")
        && string(receipt, "run_id") == string(pending, "receipt_run_id")
        && string(receipt, "conversation_id") == string(record, "conversation_id")
}

fn retire_pending_settings(record: &mut Value) {
    let pending = &record["pending_settings"];
    let resume_matches = record["resume_settings"]
        == json!({"model":pending["model"],"effort":pending["effort"]});
    if let Some(object) = record.as_object_mut() {
        object.remove("pending_settings");
        if resume_matches {
            object.remove("resume_settings");
        }
    }
}

fn apply_pending_settings(name: &str, record: Value, new_send: bool) -> Result<Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if picker_entered() {
        return picker_refuse("Legacy pending application is forbidden in the original picker keeper".into());
    }
    terminating::check_mutation(&record)?;
    if !pending_applies(&record) {
        return Ok(record);
    }
    let pending = &record["pending_settings"];
    if string(pending, "run_id") != string(&record, "run_id")
        || string(pending, "conversation_id") != string(&record, "conversation_id")
    {
        return Err("pending settings belong to a different session; refresh settings".into());
    }
    let request = SettingsRequest {
        request_id: string(pending, "request_id").into(),
        expected_run_id: string(&record, "run_id").into(),
        expected_conversation_id: string(&record, "conversation_id").into(),
        model: Some(string(pending, "model").into()),
        effort: Some(string(pending, "effort").into()),
        expected_pending_id: None,
    };
    let id = uuid::Uuid::parse_str(&request.request_id)
        .map_err(|_| "invalid pending settings ID")?
        .to_string();
    let path = absolute_root()?
        .join("settings_receipts")
        .join(format!("{id}.json"));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let original = guarded_recovery::Original::read_existing(&path, 16 * 1024)?
        .ok_or("Original settings receipt is missing")?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let bytes = original.bytes();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let contents = fs::read(&path).map_err(|e| e.to_string())?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let bytes = contents.as_slice();
    let mut receipt: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if string(&receipt, "name") != string(pending, "receipt_name")
        || string(&receipt, "run_id") != string(pending, "receipt_run_id")
        || string(&receipt, "conversation_id") != request.expected_conversation_id
    {
        // Owner, 2026-11-10: an interrupted attempt left its receipt
        // "in_progress"; refusing here refused every later message while the
        // agent was idle, so nothing but Terminal could reach it. Pending
        // settings that are not safe to retry are dropped (never typed
        // again) and the message goes on; the owner chooses them again.
        let mut record = record;
        record.as_object_mut().map(|object| object.remove("pending_settings"));
        write(&mut record)?;
        if string(&receipt, "status") == "scheduled" || string(&receipt, "status") == "in_progress" {
            receipt["status"] = json!("abandoned");
            receipt["note"] = json!("not safe to retry: dropped so input is not blocked");
            let _ = atomic(&path, &receipt.to_string());
        }
        return Ok(record);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if new_send
        && matches!(string(&record, "agent"), "claude" | "codex" | "kimi")
        && receipt["status"] == "in_progress"
        && receipt["scope"] == "session"
        && receipt["request_id"] == id
        && pending["request_id"] == id
        && receipt["model"] == pending["model"]
        && receipt["effort"] == pending["effort"]
        && safe_model(string(&receipt, "model"))
        && receipt["effort"].is_string()
        && !string(&receipt, "name").is_empty()
        && !string(&receipt, "run_id").is_empty()
        && input::native_send::cid_matches(&receipt["conversation_id"], &request.expected_conversation_id)
        && input::native_send::cid_matches(&pending["conversation_id"], &request.expected_conversation_id)
    {
        // A separate Send can retire the old attempt after the ordinary input
        // floor proves a ready composer. The spent Settings receipt is retained
        // verbatim, including when a native event settled its unread-key marker.
        input::checked_terminal(&record, true)?;
        original.verify()?;
        let mut record = record;
        retire_pending_settings(&mut record);
        write(&mut record)?;
        return Ok(record);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = new_send;
    if receipt["status"] != "scheduled" {
        return Err("pending settings are not safe to retry; inspect Terminal".into());
    }
    let (model, effort) = requested_model(&record, &request)?;
    let native = Request {
        request_id: id,
        expected_run_id: request.expected_run_id,
        expected_conversation_id: request.expected_conversation_id,
        effort,
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    original.verify()?;
    apply_settings(name, &native, &model, &path, &mut receipt)
}

// Kimi has a per-invocation model flag but no effort flag. Restore its saved
// session effort through the same guarded adapter once the resumed TUI is Ready.
pub(super) fn restore_pending(record: &mut Value) -> Result<()> {
    if record["resume_settings"].is_object() {
        record["resume_settings"] = effective_resume_settings(record);
    }
    if string(record, "agent") != "kimi"
        || record["pending_settings"].is_object()
        || !safe_model(string(&record["resume_settings"], "model"))
    {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let model = string(&record["resume_settings"], "model").to_owned();
    let effort = string(&record["resume_settings"], "effort").to_owned();
    record["pending_settings"] = json!({"request_id":id,"run_id":record["run_id"],"conversation_id":record["conversation_id"],"model":model,"effort":effort,"receipt_name":record["name"],"receipt_run_id":record["run_id"]});
    let receipt = json!({"request_id":id,"name":record["name"],"run_id":record["run_id"],"conversation_id":record["conversation_id"],"model":model,"effort":effort,"scope":"session","status":"scheduled","apply_when":"ready","at":now()});
    atomic(
        &absolute_root()?
            .join("settings_receipts")
            .join(format!("{id}.json")),
        &receipt.to_string(),
    )
}

fn effective_resume_settings(record: &Value) -> Value {
    // Claude resumes with the account's settings unless this session has a
    // choice made through Zerus; then its newer native history wins as usual.
    if string(record, "agent") == "claude" && !record["resume_settings"].is_object() {
        return Value::Null;
    }
    let native = history(record);
    if !record["pending_settings"].is_object()
        && safe_model(&native.model)
        && (native.path != string(record, "effort_source_path")
            || native.offset > record["effort_source_offset"].as_u64().unwrap_or(0))
    {
        json!({"model":native.model,"effort":native.effort})
    } else {
        record["resume_settings"].clone()
    }
}

pub(super) fn resume_argv(record: &Value, mut args: Vec<String>) -> Vec<String> {
    let effective = effective_resume_settings(record);
    let settings = &effective;
    if let Some(model) = settings["model"].as_str().filter(|m| safe_model(m)) {
        // argparse rejects duplicate scalar options in some providers. Remove
        // only the two owned overrides; keep every unrelated launch option.
        let mut clean = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let key = args[i].split('=').next().unwrap_or("");
            if ["--model", "-m"].contains(&key) {
                i += if args[i].contains('=') { 1 } else { 2 };
                continue;
            }
            if matches!(string(record, "agent"), "claude" | "agy") && key == "--effort" {
                i += if args[i].contains('=') { 1 } else { 2 };
                continue;
            }
            if string(record, "agent") == "codex" && ["-c", "--config"].contains(&key) {
                let value = if let Some((_, v)) = args[i].split_once('=') {
                    Some(v)
                } else {
                    args.get(i + 1).map(String::as_str)
                };
                if value.is_some_and(|v| {
                    v.starts_with("model=") || v.starts_with("model_reasoning_effort=")
                }) {
                    i += if args[i].contains('=') { 1 } else { 2 };
                    continue;
                }
            }
            clean.push(args[i].clone());
            i += 1;
        }
        args = clean;
        if string(record, "agent") == "agy" {
            let effort = settings["effort"].as_str().filter(|v| valid(v)).unwrap_or("");
            let catalog = crate::config::Config::load()
                .ok()
                .and_then(|c| crate::accounts::agy_catalog::cached_models_json(&c));
            let resolved =
                crate::accounts::agy_catalog::resolve_cli_model(model, effort, catalog.as_ref());
            args.extend(["--model".into(), resolved]);
            if !effort.is_empty() {
                args.extend(["--effort".into(), effort.into()]);
            }
            return args;
        }
        args.extend(["--model".into(), model.into()]);
        if string(record, "agent") == "codex" {
            if let Some(effort) = settings["effort"].as_str().filter(|v| valid(v)) {
                args.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]);
            }
        }
        // Claude's --effort applies to the launched session only.
        if string(record, "agent") == "claude" {
            if let Some(effort) = settings["effort"].as_str().filter(|v| valid(v)) {
                args.extend(["--effort".into(), effort.into()]);
            }
        }
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    impl ClaudePicker {
        fn row(&self) -> &str {
            &self.rows.selected().raw
        }
    }

    impl PartialEq for ClaudePicker {
        fn eq(&self, other: &Self) -> bool {
            self.rows.selected().position == other.rows.selected().position
                && self.section == other.section
                && self.effort == other.effort
                && self.session_only == other.session_only
        }
    }

    fn row_is(row: &str, label: &str) -> bool {
        picker_list::row_matches(row, picker_list::Layout::Kimi, label)
    }

    fn claude_row_is(row: &str, label: &str) -> bool {
        picker_list::row_matches(row, picker_list::Layout::Claude, label)
    }

    fn kimi_model_row(screen: &str) -> Option<String> {
        kimi_model_list(screen).map(|list| list.selected().raw.clone())
    }

    #[test]
    fn kimi_command_wait_keeps_a_redraw_pending_until_a_fresh_recheck() {
        let mut frames = [
            Some(json!("first frame")),
            None,
            Some(json!("settled frame")),
            Some(json!("verified frame")),
        ]
        .into_iter();
        let mut entered = None;
        open_kimi_effort_picker(
            || Ok(frames.next().expect("unexpected observation")),
            |record| {
                entered = Some(record.clone());
                Ok(())
            },
            Instant::now,
        )
        .unwrap();
        assert_eq!(entered, Some(json!("verified frame")));
        assert!(frames.next().is_none());
    }

    #[test]
    fn kimi_command_wait_propagates_a_fresh_guard_refusal() {
        let mut frames = [
            Ok(Some(json!("first frame"))),
            Err("terminal ownership changed".into()),
        ]
        .into_iter();
        assert_eq!(
            open_kimi_effort_picker(
                || frames.next().expect("unexpected observation"),
                |_| panic!("ownership refusal admitted Enter"),
                Instant::now,
            )
            .unwrap_err(),
            "terminal ownership changed"
        );
        assert!(frames.next().is_none());
    }

    #[test]
    fn kimi_command_wait_refuses_enter_when_either_frame_crosses_its_deadline() {
        use std::cell::Cell;

        for late_read in [1, 2] {
            let start = Instant::now();
            let clock = Cell::new(start);
            let mut reads = 0;
            let mut enters = 0;
            let result = open_kimi_effort_picker(
                || {
                    reads += 1;
                    if reads == late_read {
                        clock.set(start + PICKER_REACTION_TIMEOUT + Duration::from_millis(50));
                    }
                    Ok(Some(json!("exact command frame")))
                },
                |_| {
                    enters += 1;
                    Ok(())
                },
                || clock.get(),
            );
            assert_eq!(result.unwrap_err(), PICKER_TIMEOUT);
            assert_eq!(reads, late_read, "another read started after expiry");
            assert_eq!(enters, 0, "a late frame admitted Enter");
        }
    }

    /// #1317 R6: a failed settings receipt writes the previous record back
    /// with the session ID the first write gave a record an older hgs wrote.
    /// The fixture runs in a child process with a private state directory.
    #[test]
    fn a_failed_settings_receipt_keeps_the_session_id_the_first_write_saved() {
        let state = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "state::effort::tests::settings_rollback_fixture",
                "--ignored",
                "--test-threads=1",
            ])
            .env("HGS_STATE_DIR", state.path())
            .env("ZERUS_SETTINGS_ROLLBACK_FIXTURE", "1")
            .env_remove("HGS_SESSION")
            .env_remove("HGS_SESSION_ID")
            .env_remove("HGS_RUN_ID")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[test]
    #[ignore = "run by a_failed_settings_receipt_keeps_the_session_id_the_first_write_saved"]
    fn settings_rollback_fixture() {
        if std::env::var_os("ZERUS_SETTINGS_ROLLBACK_FIXTURE").is_none() {
            return;
        }
        fs::create_dir_all(root()).unwrap();
        let name = "codex/example/legacy";
        // A busy session saved by an older hgs, without a session ID.
        let legacy = json!({"version":1,"agent":"codex","name":name,"run_id":"run-1",
            "conversation_id":"conversation-1","activity":"busy","phase":"working","created":100});
        atomic(&record_path(name), &legacy.to_string()).unwrap();
        let mut record = read(name).unwrap();
        assert_eq!(string(&record, "session_id"), "");
        let mut first = String::new();
        let error = schedule_settings(&mut record, json!({"request_id":"one"}), json!({"effort":"low"}), || {
            let saved = read(name).unwrap();
            assert_eq!(saved["pending_settings"]["request_id"], "one");
            first = string(&saved, "session_id").to_owned();
            Err("receipt publication failed".into())
        })
        .unwrap_err();
        assert_eq!(error, "receipt publication failed");
        assert!(uuid::Uuid::parse_str(&first).is_ok(), "{first:?}");
        let restored = read(name).unwrap();
        assert!(restored["pending_settings"].is_null() && restored["resume_settings"].is_null());
        assert_eq!(string(&restored, "session_id"), first, "the rollback keeps the first write's ID");
        // A schedule whose receipt is published keeps it too.
        let mut record = read(name).unwrap();
        schedule_settings(&mut record, json!({"request_id":"two"}), json!({"effort":"low"}), || Ok(())).unwrap();
        let scheduled = read(name).unwrap();
        assert_eq!(scheduled["pending_settings"]["request_id"], "two");
        assert_eq!(string(&scheduled, "session_id"), first);
    }
    #[test]
    fn evidence_confirms_only_the_requested_model_and_effort() {
        // Task #7: the agent's shown settings confirm an unconfirmed change.
        assert!(evidence_matches(
            "claude-sonnet-5-5",
            "high",
            "claude-sonnet-5-5",
            "high"
        ));
        // A model without effort levels accepts whatever effort is shown.
        assert!(evidence_matches(
            "claude-opus-4-8",
            "",
            "claude-opus-4-8",
            "medium"
        ));
        for (model, effort) in [
            ("claude-opus-5-5", "high"),
            ("claude-sonnet-5-5", "medium"),
            ("claude-sonnet-5-5", ""),
            ("", ""),
        ] {
            assert!(
                !evidence_matches("claude-sonnet-5-5", "high", model, effort),
                "{model} {effort}"
            );
        }
        // A mark without its request (an older hgs) is never confirmed.
        assert!(!evidence_matches("", "", "claude-sonnet-5-5", "high"));
        assert!(!evidence_matches("", "", "", ""));
    }

    #[test]
    fn an_unconfirmed_change_is_summarized_and_settled_from_the_evidence() {
        let mut record = json!({"agent":"claude","model":"claude-opus-5-5","effort":"medium","last_event_at":5.0,
            "settings_unconfirmed_at":10.0,"settings_unconfirmed_model":"claude-sonnet-5-5","settings_unconfirmed_effort":"high"});
        // Without its pane nothing is shown: the state is unknown, never at a prompt.
        let shown = confirmation_summary(&record, false);
        assert_eq!(
            (shown["state"].as_str(), shown["at_prompt"].as_bool()),
            (Some("unknown"), Some(false))
        );
        assert_eq!(
            (
                shown["requested_model"].as_str(),
                shown["requested_effort"].as_str()
            ),
            (Some("claude-sonnet-5-5"), Some("high"))
        );
        assert!(!shown["reason"].as_str().unwrap().is_empty());
        // A native event after the mark settles it as before: nothing to show.
        let mut later = record.clone();
        later["last_event_at"] = json!(11.0);
        assert!(confirmation_summary(&later, false).is_null());
        // The agent's evidence settles it: the mark goes, its settings stay.
        let evidence = Evidence {
            confirmed: true,
            at_prompt: true,
            requested_model: "claude-sonnet-5-5".into(),
            requested_effort: "high".into(),
            shown_model: "claude-sonnet-5-5".into(),
            shown_effort: "high".into(),
            reason: String::new(),
        };
        settle_unconfirmed(&mut record, &evidence);
        assert!(!input::settings_unconfirmed(&record));
        for key in [
            "settings_unconfirmed_at",
            "settings_unconfirmed_model",
            "settings_unconfirmed_effort",
        ] {
            assert!(record.get(key).is_none(), "{key}");
        }
        assert_eq!(
            (string(&record, "model"), string(&record, "effort")),
            ("claude-sonnet-5-5", "high")
        );
        assert_eq!(
            record["resume_settings"],
            json!({"model":"claude-sonnet-5-5","effort":"high"})
        );
        assert!(confirmation_summary(&record, false).is_null());
    }

    #[test]
    fn an_unconfirmed_claude_change_is_dropped_only_when_nothing_was_typed() {
        // Owner, 2026-12-14: a change left "in_progress" no longer holds every
        // later message (the Zerus queue included) until Terminal is used.
        let record = json!({"agent":"claude","run_id":"run","conversation_id":"conv",
            "pending_settings":{"request_id":"caf42d7f-8c6a-4c4c-a151-23aa28355eb9","model":"claude-opus-5-5",
                "effort":"xhigh","run_id":"run","conversation_id":"conv","receipt_name":"claude/P/s","receipt_run_id":"run"}});
        let receipt = json!({"request_id":"caf42d7f-8c6a-4c4c-a151-23aa28355eb9","name":"claude/P/s","run_id":"run",
            "conversation_id":"conv","status":"in_progress"});
        assert!(interrupted_pending(&record, &receipt));
        // Keys may be unread in Terminal: the send keeps refusing.
        let mut typed = record.clone();
        typed["settings_unconfirmed_at"] = json!(10.0);
        assert!(!interrupted_pending(&typed, &receipt));
        // A change still scheduled for Ready, or already applied, stays.
        for status in ["scheduled", "applied", ""] {
            let mut other = receipt.clone();
            other["status"] = json!(status);
            assert!(!interrupted_pending(&record, &other), "{status}");
        }
        // Another request, run or conversation is not this change.
        for (key, value) in [("request_id", "00000000-0000-0000-0000-000000000000"), ("run_id", "old"),
            ("conversation_id", "other"), ("name", "claude/P/t")] {
            let mut other = receipt.clone();
            other[key] = json!(value);
            assert!(!interrupted_pending(&record, &other), "{key}");
        }
        let mut moved = record.clone();
        moved["run_id"] = json!("new");
        assert!(!interrupted_pending(&moved, &receipt));
        assert!(!interrupted_pending(&json!({"agent":"claude"}), &receipt));
    }

    #[test]
    fn a_settled_change_drops_its_stale_pending_settings() {
        // Task #7: the attempted change, or one whose receipt was left in
        // progress, would be typed (or refused as unsafe) before the next
        // message; a change still scheduled for Ready stays.
        let attempted = json!({"request_id":"r","model":"claude-sonnet-5-5","effort":"high"});
        assert!(pending_is_stale(
            &attempted,
            "claude-sonnet-5-5",
            "high",
            "scheduled"
        ));
        let other = json!({"request_id":"r","model":"claude-haiku-5-5","effort":"low"});
        assert!(pending_is_stale(
            &other,
            "claude-sonnet-5-5",
            "high",
            "in_progress"
        ));
        assert!(pending_is_stale(&other, "claude-sonnet-5-5", "high", ""));
        assert!(!pending_is_stale(
            &other,
            "claude-sonnet-5-5",
            "high",
            "scheduled"
        ));
        assert!(!pending_is_stale(
            &Value::Null,
            "claude-sonnet-5-5",
            "high",
            ""
        ));
        // Settling removes an unreadable (stale) pending change from the record.
        let mut record = json!({"agent":"claude","settings_unconfirmed_at":10.0,"settings_unconfirmed_model":"claude-sonnet-5-5",
            "settings_unconfirmed_effort":"high","pending_settings":{"request_id":"not-a-uuid","model":"claude-haiku-5-5","effort":"low"}});
        let evidence = Evidence {
            confirmed: false,
            at_prompt: true,
            requested_model: "claude-sonnet-5-5".into(),
            requested_effort: "high".into(),
            shown_model: "claude-opus-5-5".into(),
            shown_effort: "medium".into(),
            reason: "x".into(),
        };
        settle_unconfirmed(&mut record, &evidence);
        assert!(record.get("pending_settings").is_none());
        assert!(!pending_applies(&record));
    }

    #[test]
    fn a_failed_attempt_without_keys_preserves_the_first_message() {
        let mut record = json!({
            "agent": "codex", "run_id": "fresh", "run_identity_version": 1,
            "supervisor": {}, "last_event_at": 0, "activity": "unknown", "phase": "unknown"
        });
        let before = record.clone();
        assert!(input::first_message_candidate(&record));
        start_attempt();
        mark_unconfirmed(&mut record, "gpt-6-sol", "low");
        assert_eq!(record, before);
        assert!(input::first_message_candidate(&record));
    }

    #[test]
    fn claude_settings_apply_after_a_turn_that_ended_with_a_provider_error() {
        let failed = json!({"agent":"claude","phase":"error","activity":"unknown","main_done":false});
        assert!(ready(&failed));
        for agent in ["codex", "kimi", "agy"] {
            let mut other = failed.clone();
            other["agent"] = json!(agent);
            assert!(!ready(&other), "{agent}");
        }
        // A child, tool or other work still running keeps the settings waiting.
        for (case, mut record) in telemetry::remaining_work() {
            if !telemetry::work_remains(&record) {
                continue;
            }
            record["agent"] = json!("claude");
            record["phase"] = json!("error");
            assert!(!ready(&record), "{case}");
        }
    }
    #[test]
    fn settings_apply_now_when_the_listing_reports_ready() {
        assert!(ready(&telemetry::stale_hook_child()));
        for (case, record) in telemetry::remaining_work() {
            assert!(!ready(&record), "{case}");
        }
    }
    #[test]
    fn effort_changes_are_offered_when_dispatch_accepts_them() {
        // `hgs effort` dispatches through input::checked_settings, which
        // requires the listing's Ready; a Kimi profile group still working
        // after the main Stop leaves the saved activity idle.
        assert_eq!(effort_reason(&telemetry::stale_hook_child(), true, true), "");
        for (case, record) in telemetry::remaining_work() {
            assert_eq!(effort_reason(&record, true, true), "Wait for Ready to change effort", "{case}");
        }
        let mut kimi = telemetry::stale_hook_child();
        kimi.as_object_mut().unwrap().remove("kimi_native_roster");
        kimi["subagents"]["coder"]["state"] = json!("finished");
        assert_eq!(effort_reason(&kimi, true, true), "Wait for Ready to change effort");
        assert_eq!(effort_reason(&kimi, true, false), "Resume the session to change effort");
        assert_eq!(effort_reason(&kimi, false, true), "Waiting for the provider's model and effort settings");
        kimi["agent"] = json!("opencode");
        assert_eq!(effort_reason(&kimi, true, true), "Use the provider's Terminal to change effort");
    }
    #[test]
    fn a_terminal_chooser_schedules_settings_and_keeps_earlier_reasons() {
        let reason = "Wait until the agent's question is answered";
        let output = |when: &str, effort: &str| {
            let mut output = json!({"settings_apply_when":when,"settings_change_supported":true,"settings_change_reason":"",
                "effort_change_supported":effort.is_empty(),"effort_change_reason":effort});
            wait_for_chooser(&mut output, reason);
            output
        };
        assert_eq!(output("now", ""), json!({"settings_apply_when":"ready","settings_change_supported":true,
            "settings_change_reason":"","effort_change_supported":false,"effort_change_reason":reason}));
        // A busy or stopped session keeps its own timing and reasons.
        for (when, effort) in [("ready", "Wait for Ready to change effort"), ("resume", "Resume the session to change effort")] {
            assert_eq!(output(when, effort), json!({"settings_apply_when":when,"settings_change_supported":true,
                "settings_change_reason":"","effort_change_supported":false,"effort_change_reason":effort}));
        }
        // A stopped or working session schedules without reading a chooser.
        assert!(!applies_now(&telemetry::stale_hook_child(), false));
        for (case, record) in telemetry::remaining_work() {
            assert!(!applies_now(&record, true), "{case}");
        }
    }
    #[test]
    fn provider_settings_ignore_text_and_thinking_content() {
        assert_eq!(
            event_settings(
                "codex",
                &json!({"type":"turn_context","payload":{"model":"gpt-6-astra","effort":"xhigh"}})
            ),
            Some(("gpt-6-astra".into(), "xhigh".into()))
        );
        assert_eq!(
            event_settings(
                "kimi",
                &json!({"type":"llm.request","modelAlias":"kimi-code/k3","thinkingEffort":"max"})
            ),
            Some(("kimi-code/k3".into(), "max".into()))
        );
        assert!(event_settings(
            "kimi",
            &json!({"type":"agent.message.appended","modelAlias":"wrong","thinkingEffort":"high"})
        )
        .is_none());
    }
    #[test]
    fn exact_conversation_history_and_confirmed_override() {
        let root = tempfile::tempdir().unwrap();
        let id = "12345678-1234-1234-1234-123456789abc";
        let path = root.path().join(format!("rollout-{id}.jsonl"));
        let context = |effort: &str| {
            json!({"type":"turn_context","payload":{"model":"gpt-6-astra","effort":effort}})
                .to_string()
                + "\n"
        };
        let header = json!({"type":"session_meta","payload":{"id":id}}).to_string() + "\n";
        fs::write(&path, header.clone() + &context("high")).unwrap();
        let mut record =
            json!({"agent":"codex","conversation_id":id,"transcript":path,"model":"gpt-6-astra"});
        let initial = history(&record);
        assert_eq!(initial.effort, "high");
        record["effort"] = json!("low");
        record["effort_source_path"] = json!(initial.path);
        record["effort_source_offset"] = json!(initial.offset);
        assert_eq!(settings(&record, false).effort, "low");
        fs::write(&path, header.clone() + &context("high") + &context("max")).unwrap();
        assert_eq!(settings(&record, false).effort, "max");
        // A matching filename is not enough to trust another conversation.
        fs::write(
            &path,
            json!({"type":"session_meta","payload":{"id":"different"}}).to_string()
                + "\n"
                + &context("max"),
        )
        .unwrap();
        assert!(history(&record).effort.is_empty());
        fs::write(
            &path,
            header + &context("medium") + "{\"type\":\"turn_context\",\"payload\":",
        )
        .unwrap();
        assert_eq!(history(&record).effort, "medium");
    }

    #[test]
    fn native_model_names_require_exact_column_boundaries() {
        assert!(row_is("K3  kimi", "K3"));
        assert!(!row_is("K3 Pro  kimi", "K3"));
        assert!(row_is("GPT-6-Sol (current)  Workhorse", "GPT-6-Sol"));
        assert!(!row_is("GPT-6-Sol Mini  Lightweight", "GPT-6-Sol"));
        let model = ModelOption {
            id: "k3".into(),
            label: "K3".into(),
            efforts: vec!["high".into()],
            default_effort: "high".into(),
        };
        assert_eq!(
            target_footer(
                &json!({"agent":"kimi"}),
                &model,
                "Ask When Needed  K3 thinking: high  /tmp\n context: 2%"
            ),
            Some("high".into())
        );
        assert!(target_footer(
            &json!({"agent":"kimi","model":"k3"}),
            &model,
            "Ask When Needed  K3 Pro thinking: high  /tmp\n context: 2%"
        )
        .is_none());
    }

    #[test]
    fn resume_preserves_newer_native_settings_unless_an_intent_is_pending() {
        let root = tempfile::tempdir().unwrap();
        let id = "native-session";
        let path = root.path().join(format!("rollout-{id}.jsonl"));
        let header = json!({"type":"session_meta","payload":{"id":id}}).to_string() + "\n";
        fs::write(
            &path,
            header.clone()
                + &json!({"type":"turn_context","payload":{"model":"native-model","effort":"high"}})
                    .to_string() + "\n",
        )
        .unwrap();
        let mut record = json!({"agent":"codex","conversation_id":id,"transcript":path,"resume_settings":{"model":"old-override","effort":"low"},"effort_source_path":path,"effort_source_offset":header.len()});
        let args = resume_argv(&record, vec!["codex".into(), "resume".into(), id.into()]);
        assert!(args.contains(&"native-model".into()));
        assert!(args.contains(&"model_reasoning_effort=\"high\"".into()));
        record["pending_settings"] = json!({"model":"old-override","effort":"low"});
        let args = resume_argv(&record, vec!["codex".into(), "resume".into(), id.into()]);
        assert!(args.contains(&"old-override".into()));
        assert!(!args.contains(&"native-model".into()));
        let model = ModelOption {
            id: "k3".into(),
            label: "K3".into(),
            efforts: vec!["high".into()],
            default_effort: "high".into(),
        };
        assert!(target_footer(
            &json!({"agent":"kimi","model":"k3"}),
            &model,
            "Ask When Needed  Pro K3 thinking: high  /tmp\n context: 2%"
        )
        .is_none());
    }

    #[test]
    fn settings_searches_without_a_result_are_kept_across_listings() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        scan_cache::DIR.with(|dir| *dir.borrow_mut() = Some(cache.clone()));
        let id = uuid::Uuid::new_v4().to_string();
        let path = temp.path().join(format!("rollout-{id}.jsonl"));
        // A long conversation whose tail has no settings record searches up to 8 MiB.
        let filler = json!({"type":"event_msg","payload":{"type":"agent_message","message":"x".repeat(1000)}}).to_string() + "\n";
        fs::write(&path, json!({"type":"session_meta","payload":{"id":id}}).to_string() + "\n" + &filler.repeat(200)).unwrap();
        let record = json!({"agent":"codex","conversation_id":id,"transcript":path});
        assert!(history(&record).model.is_empty());
        let entries: Vec<_> = fs::read_dir(&cache).unwrap().collect();
        assert_eq!(entries.len(), 1);
        let stored: Value = serde_json::from_str(&fs::read_to_string(entries[0].as_ref().unwrap().path()).unwrap()).unwrap();
        assert_eq!(stored["value"]["model"], "");
        scan_cache::DIR.with(|dir| *dir.borrow_mut() = None);
    }

    #[test]
    fn model_cache_is_parsed_once_per_file_version() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("models_cache.json");
        let models = |levels: &[&str]| json!({"models":[{"slug":"m","supported_reasoning_levels":
            levels.iter().map(|level| json!({"effort":level})).collect::<Vec<_>>()}]}).to_string();
        fs::write(&path, models(&["low"])).unwrap();
        let record = json!({"agent":"codex","agent_home":root.path()});
        let parses = || MODEL_CACHE_PARSES.with(|count| count.get());
        let before = parses();
        // Each listed session asks for its options and catalog: one parse serves them all.
        for _ in 0..5 {
            assert_eq!(options(&record, "m"), vec!["low"]);
            assert_eq!(catalog(&record)[0].efforts, vec!["low"]);
        }
        assert_eq!(parses() - before, 1);
        // A rewritten file is parsed again, even within the same second.
        fs::write(&path, models(&["low", "high"])).unwrap();
        assert_eq!(options(&record, "m"), vec!["low", "high"]);
        assert_eq!(catalog(&record)[0].efforts, vec!["low", "high"]);
        assert_eq!(parses() - before, 2);
        fs::remove_file(&path).unwrap();
        assert!(options(&record, "m").is_empty());
        assert!(catalog(&record).is_empty());
    }

    #[test]
    fn codex_catalog_uses_native_priority_with_stable_ties() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("models_cache.json");
        let source = json!({"models":[
            {"slug":"later","display_name":"Later model","priority":8,"supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]},
            {"slug":"tie-zeta","priority":2},
            {"slug":"first","priority":i32::MIN},
            {"slug":"tie-alpha","priority":2},
            {"slug":"zero","priority":0},
            {"slug":"hidden","priority":i32::MIN,"visibility":"hide"},
            {"slug":"-invalid","priority":i32::MIN},
            {"slug":"last-ranked","priority":i32::MAX}
        ]}).to_string();
        fs::write(&path, &source).unwrap();
        let models = catalog(&json!({"agent":"codex","agent_home":root.path()}));
        assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
            vec!["first", "zero", "tie-zeta", "tie-alpha", "later", "last-ranked"]);
        assert_eq!(models[4].label, "Later model");
        assert_eq!(models[4].efforts, vec!["low", "high"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
    }

    #[test]
    fn codex_catalog_keeps_legacy_unranked_order_after_ranked_models() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("models_cache.json");
        let mut entries = vec![
            json!({"slug":"missing"}),
            json!({"slug":"string","priority":"1"}),
            json!({"slug":"fraction","priority":1.5}),
            json!({"slug":"null","priority":null}),
            json!({"slug":"too-large","priority":i64::from(i32::MAX) + 1}),
            json!({"slug":"too-small","priority":i64::from(i32::MIN) - 1}),
            json!({"slug":"boolean","priority":false}),
        ];
        let record = json!({"agent":"codex","agent_home":root.path()});
        fs::write(&path, json!({"models":entries}).to_string()).unwrap();
        let ids = |models: Vec<ModelOption>| models.into_iter().map(|model| model.id).collect::<Vec<_>>();
        let legacy = vec!["missing", "string", "fraction", "null", "too-large", "too-small", "boolean"];
        assert_eq!(ids(catalog(&record)), legacy);
        entries.insert(2, json!({"slug":"positive","priority":3}));
        entries.push(json!({"slug":"negative","priority":-1}));
        fs::write(&path, json!({"models":entries}).to_string()).unwrap();
        let expected = [vec!["negative", "positive"], legacy].concat();
        assert_eq!(ids(catalog(&record)), expected);
    }

    #[test]
    fn account_catalog_and_resume_override_are_scoped() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("models_cache.json"),json!({"models":[
            {"slug":"available","display_name":"Available model","supported_reasoning_levels":[{"effort":"low"},{"effort":"unknown-level"},{"effort":"ultra"}]},
            {"slug":"hidden","visibility":"hide","supported_reasoning_levels":[]}
        ]}).to_string()).unwrap();
        let mut record = json!({"agent":"codex","agent_home":root.path(),"resume_settings":{"model":"available","effort":"low"}});
        let models = catalog(&record);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "available");
        assert_eq!(models[0].efforts, vec!["low", "ultra"]);
        let args = vec![
            "codex",
            "resume",
            "conversation",
            "--model=old",
            "-c",
            "model_reasoning_effort=high",
            "--profile",
            "work",
            "-c",
            "sandbox_mode=read-only",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            resume_argv(&record, args),
            vec![
                "codex",
                "resume",
                "conversation",
                "--profile",
                "work",
                "-c",
                "sandbox_mode=read-only",
                "--model",
                "available",
                "-c",
                "model_reasoning_effort=\"low\""
            ]
        );
        record["archive_id"] = json!("archived");
        assert!(settings_reason(&record, &models).contains("Restore"));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn parses_only_native_footer_and_picker() {
        assert_eq!(
            footer(
                "codex",
                "gpt-6-astra",
                "\n  GPT-6-Astra xhigh · /work\n  ? for shortcuts"
            ),
            Some("xhigh".into())
        );
        let effort = |screen: &str, name: &str| kimi_effort(screen, &[name], false);
        assert_eq!(effort(" Ask When Needed  K3 thinking: max  /work\n context: 22%", "K3").as_deref(), Some("max"));
        assert!(effort("User said thinking: high", "K3").is_none());
        // Kimi 2.1 status rows under its composer, captured from the native TUI or
        // laid out by its footer slots (mode, goal, model, tasks, folder, git).
        let composer = |status: &str| {
            format!(" ● Fixture reply: hello thinking: max\n ╭────╮\n │ >  │\n ╰────╯\n {status}\n                    context: 1% (15/32k)")
        };
        for (status, name, expected) in [
            ("kimi-levels thinking: high  ~/sample-project  main [±]          ctrl+c: cancel", "kimi-levels", "high"),
            ("kimi-think thinking  ~/sample-project  main [±]", "kimi-think", "on"),
            ("kimi-think  ~/sample-project  main [±]", "kimi-think", "off"),
            ("Levels Pro thinking: max  /work", "Levels Pro", "max"),
            ("Never Ask  kimi-think thinking  ~/work", "kimi-think", "on"),
            ("plan  K3 thinking: max  ~/work", "K3", "max"),
            ("Ask When Needed plan  K3 thinking: max  ~/work", "K3", "max"),
            ("swarm  [goal ● paused · 7m · 3 turns]  K3 thinking: high  ~/work", "K3", "high"),
            ("~/work  K3 thinking: low", "K3", "low"),
            ("Ask When Needed  K3 thinking: high /fixture", "K3", "high"),
        ] {
            assert_eq!(effort(&composer(status), name).as_deref(), Some(expected), "{status}");
        }
        assert!(effort(&composer("K3 Pro thinking: max  ~/work"), "K3").is_none());
        assert!(effort(&composer("plan  K3 thinking: unknown  ~/work"), "K3").is_none());
        assert!(effort(&composer("ctrl+c again to exit"), "K3").is_none());
        assert!(effort(" ● Fixture reply: K3  ~/work", "K3").is_none());
        // A custom status line command need not show effort: never read "off".
        assert!(kimi_effort(&composer("K3  ~/work  main"), &["K3"], true).is_none());
        assert_eq!(kimi_effort(&composer("K3 thinking: max  ~/work"), &["K3"], true).as_deref(), Some("max"));
        let model = |id: &str, label: &str, efforts: &[&str]| ModelOption {
            id: id.into(),
            label: label.into(),
            efforts: efforts.iter().map(|v| v.to_string()).collect(),
            default_effort: String::new(),
        };
        let home = tempfile::tempdir().unwrap();
        let kimi = json!({"agent":"kimi","agent_home":home.path()});
        let plain = composer("kimi-plain  ~/sample-project  main [±]");
        assert_eq!(
            target_footer(&kimi, &model("fixture-plain", "kimi-plain", &["off"]), &plain),
            Some("off".into())
        );
        assert!(target_footer(&kimi, &model("fixture-think", "kimi-think", &["on", "off"]), &plain).is_none());
        // A status line command replaces the built-in line: a bare name is not "off".
        fs::write(home.path().join("tui.toml"), "[status_line]\ncommand = \"my-status\"\n").unwrap();
        assert!(target_footer(&kimi, &model("fixture-plain", "kimi-plain", &["off"]), &plain).is_none());
        fs::write(home.path().join("tui.toml"), "[status_line]\nitems = [\"cwd\", \"model\"]\n").unwrap();
        assert_eq!(
            target_footer(&kimi, &model("fixture-plain", "kimi-plain", &["off"]), &plain),
            Some("off".into())
        );
        // The status line shows the alias as overridden, like Kimi's effective model.
        fs::write(
            home.path().join("config.toml"),
            "[models.\"kimi-code/k3\"]\nmodel = \"k3\"\ndisplay_name = \"K3\"\nsupport_efforts = [\"low\", \"high\"]\n[models.\"kimi-code/k3\".overrides]\ndisplay_name = \"K3 Max\"\nsupport_efforts = [\"high\", \"max\"]\n",
        )
        .unwrap();
        let k3 = catalog(&kimi).into_iter().find(|m| m.id == "kimi-code/k3").unwrap();
        assert_eq!((k3.label.as_str(), k3.efforts.clone()), ("K3 Max", vec!["off".to_owned(), "high".into(), "max".into()]));
        assert_eq!(
            visible_effort(&kimi, "kimi-code/k3", &composer("K3 Max thinking: max  ~/work")).as_deref(),
            Some("max")
        );
        let panel = "────\n Select thinking effort\n ←→ switch · Enter select · Alt+S session-only · Esc cancel\n\n Low  [ High ]  Max\n────";
        assert_eq!(
            kimi_picker(panel),
            Some((vec!["low".into(), "high".into(), "max".into()], 1))
        );
        assert!(kimi_picker(&panel.replace("Alt+S session-only · ", "")).is_none());
        // Kimi 2.1 model picker below a conversation that reported an earlier change.
        let models = " Thinking set to max for this session only.\n ────\n  Select a model  (type to search)\n  Tab toggle provider · ↑↓ navigate · Enter select · Alt+S session-only · Es...\n   All   fixture\n     kimi-think   fixture\n   ❯ kimi-plain   fixture\n     kimi-levels  fixture ← current\n  Thinking\n     On (Unsupported)   [ Off ]\n ────";
        assert_eq!(kimi_model_row(models).as_deref(), Some("kimi-plain   fixture"));
        assert_eq!(kimi_thinking(models).as_deref(), Some("off"));
        assert_eq!(
            kimi_thinking(&models.replace("On (Unsupported)   [ Off ]", "[ On ]    Off")).as_deref(),
            Some("on")
        );
        assert_eq!(kimi_model_edges(models), (false, false));
        let top = models.replace("     kimi-think", "   ❯ kimi-think").replace("   ❯ kimi-plain", "     kimi-plain");
        assert_eq!(kimi_model_edges(&top), (true, false));
        let bottom = models.replace("   ❯ kimi-plain", "     kimi-plain").replace("     kimi-levels", "   ❯ kimi-levels");
        assert_eq!(kimi_model_edges(&bottom), (false, true));
        assert!(kimi_picker(&panel.replace("[ High ]", "[ Low ]")).is_none());
    }

    // Captured from Claude Code 2.1.296 at 120 columns, trailing spaces trimmed.
    const CLAUDE_PICKER: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔\n   Select model\n   Switch between Claude models. Your pick becomes the default for new sessions. For other/previous model names,\n   specify with --model.\n\n   ❯ 1. Default (recommended) ✔  Use the default model (currently Opus 5.5) · $4/$20 per Mtok\n     2. Opus                     Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok\n     3. Fable                    Fable 5.1 · Most capable for your hardest and longest-running tasks · $10/$50 per\n                                 Mtok\n     4. Sonnet                   Sonnet 5.5 · Efficient for routine tasks · $2/$10 per Mtok\n     5. Haiku                    Haiku 5.5 · Fastest for quick answers · $0.10/$0.50 per Mtok ($0.50/$2.50 for\n                                 prompts over 100k)\n\n   ◐ Medium effort (default) ←/→ to adjust\n\n   Enter to set as default · s to use this session only · Esc to cancel\n";
    const CLAUDE_SWITCH: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔\n   Switch model?\n   Your next response will be slower and use more tokens\n   This conversation is cached for the current model. Switching to Haiku 5.5 means the full history gets re-read on\n   your next message.\n   ❯ 1. Yes, switch to Haiku 5.5\n     2. No, go back\n";

    #[test]
    fn claude_picker_rows_effort_and_session_only_legend() {
        let picker = claude_picker(CLAUDE_PICKER).unwrap();
        assert!(picker.row().starts_with("1. Default (recommended) ✔"));
        assert_eq!(picker.effort.as_deref(), Some("medium"));
        assert!(picker.session_only);
        // The default row describes the default model; it is not that model's row.
        assert!(!claude_row_is(picker.row(), "Opus 5.5"));
        assert!(!claude_row_is("1. Default (recommended) ✔  Opus 5.5 · Best for everyday tasks", "Opus 5.5"));
        let opus = CLAUDE_PICKER.replace("   ❯ 1. Default", "     1. Default").replace("     2. Opus", "   ❯ 2. Opus");
        let picker = claude_picker(&opus).unwrap();
        assert!(claude_row_is(picker.row(), "Opus 5.5"));
        assert!(!claude_row_is(picker.row(), "Opus 5"));
        assert!(claude_row_is("5. Haiku ✔                Haiku 5.5 · Fastest for quick answers", "Haiku 5.5"));
        assert!(claude_row_is("3. Fable                    Fable 5.1 · Most capable for your hardest and", "Fable 5.1"));
        assert!(claude_row_is("6. Fable 5.2                Most capable for your hardest tasks", "Fable 5.2"));
        assert!(claude_row_is("6. Fable 5.2 ✔              Most capable for your hardest tasks", "Fable 5.2"));
        assert!(!claude_row_is("6. Fable 5.2                Most capable for your hardest tasks", "Fable 5"));
        for (shown, level) in [("○ Low effort", "low"), ("● High effort", "high"), ("◉ xHigh effort", "xhigh"), ("◈ Max effort", "max")] {
            let screen = CLAUDE_PICKER.replace("◐ Medium effort (default)", shown);
            assert_eq!(claude_picker(&screen).unwrap().effort.as_deref(), Some(level), "{shown}");
        }
        let none = CLAUDE_PICKER.replace("◐ Medium effort (default) ←/→ to adjust", "○ Effort not supported for Haiku 4.5");
        assert_eq!(claude_picker(&none).unwrap().effort.as_deref(), Some(""));
        // Older pickers without the session-only key, or an ambiguous selection, are never driven.
        assert!(!claude_picker(&CLAUDE_PICKER.replace(" · s to use this session only", "")).unwrap().session_only);
        assert!(claude_picker(&CLAUDE_PICKER.replace("     4. Sonnet", "   ❯ 4. Sonnet")).is_none());
        assert!(claude_picker(&CLAUDE_PICKER.replace("Select model", "Select a model")).is_none());
    }

    // Newer Claude Code: the model's name is the label column, the default row
    // names the default model, and the list scrolls ("↓ 10.", "… +3 models").
    const CLAUDE_PICKER_NAMED: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔\n   Select model\n   Switch between Claude models. Your pick becomes the default for new sessions. For other/previous model names,\n   specify with --model.\n\n   ❯ 1. Default (recommended) ✔  Opus 5.5 · Best for everyday, complex tasks\n     2. Opus 5.5                 For complex work and everyday tasks\n     3. Fable 5.1                For your toughest challenges\n     4. Sonnet 5.5               Most efficient for simpler tasks\n     5. Haiku 5.5                Fastest for quick answers\n     6. Haiku 4.5                Fastest for quick answers\n     7. Sonnet 5                 Efficient for routine tasks\n     8. Opus 5                   Best for everyday, complex tasks\n     9. Fable 5                  Most capable for your hardest and longest-running tasks\n   ↓ 10. Opus 4.8                Best for everyday, complex tasks\n      … +3 models\n\n   ◐ Medium effort (default) ←/→ to adjust\n\n   Enter to set as default · s to use this session only · Esc to cancel\n";

    #[test]
    fn claude_picker_rows_named_in_the_label_column() {
        let picker = claude_picker(CLAUDE_PICKER_NAMED).unwrap();
        assert!(picker.session_only);
        assert_eq!(picker.effort.as_deref(), Some("medium"));
        // The default row describes Opus 5.5 but is not its row.
        assert!(!claude_row_is(picker.row(), "Opus 5.5"));
        let row = |number: &str| {
            let screen = CLAUDE_PICKER_NAMED
                .replace("   ❯ 1. Default", "     1. Default")
                .replace(&format!("     {number}. "), &format!("   ❯ {number}. "));
            claude_picker(&screen).unwrap().row().to_owned()
        };
        assert!(claude_row_is(&row("2"), "Opus 5.5"));
        assert!(!claude_row_is(&row("2"), "Opus 5"));
        assert!(claude_row_is(&row("3"), "Fable 5.1"));
        assert!(!claude_row_is(&row("3"), "Fable 5"));
        assert!(claude_row_is(&row("8"), "Opus 5"));
        assert!(claude_row_is("3. Fable 5.1 ✔              For your toughest challenges", "Fable 5.1"));
    }

    #[test]
    fn claude_receipt_names_the_default_model_without_its_mark() {
        let wrap = |text: &str| format!("<local-command-stdout>{text}</local-command-stdout>");
        assert_eq!(
            claude_receipt(&wrap("Set model to `Opus 5.5 (default)` for this session only with `xhigh` effort")),
            Some(("Opus 5.5".into(), "xhigh".into()))
        );
        assert_eq!(
            claude_receipt(&wrap("Set model to Opus 5.5 (default) for this session only with medium effort")),
            Some(("Opus 5.5".into(), "medium".into()))
        );
        assert_eq!(
            claude_receipt(&wrap("Set model to Fable 5.1 for this session only")),
            Some(("Fable 5.1".into(), String::new()))
        );
        assert_eq!(claude_receipt(&wrap("Kept model as Opus 5.5 (default)")), None);
    }

    #[test]
    fn claude_effort_indicator_drawn_into_the_composer_rule() {
        let rule = "─".repeat(40);
        let screen = |indicator: &str| format!("● Hi!\n{rule}{indicator}\n❯\u{a0}\n{rule}\n  ⏸ manual mode on");
        assert_eq!(claude_footer(&screen(" ◐ medium · /effort ─")).as_deref(), Some("medium"));
        assert_eq!(claude_footer(&screen(" ● high · ultracode · /effort ─")).as_deref(), Some("high"));
        assert_eq!(claude_footer(&screen(" effort: xhigh · /effort")).as_deref(), Some("xhigh"));
        assert!(claude_footer(&screen(" ◐ turbo · /effort ─")).is_none());
        // A short rule or indented text quoting the indicator is not the composer's rule.
        assert!(claude_footer("──── ◐ medium · /effort ─\n❯\u{a0}").is_none());
        assert!(claude_footer(&format!("  {rule} ◐ medium · /effort\n❯\u{a0}")).is_none());
    }

    #[test]
    fn claude_picker_sections_have_only_their_advertised_navigation_action() {
        let section = CLAUDE_PICKER
            .replace("   ❯ 1. Default", "     1. Default")
            .replace("   ◐ Medium effort (default) ←/→ to adjust", "   ❯ ▸ More models")
            .replace("Enter to set as default · s to use this session only", "Enter to expand");
        let picker = claude_picker(&section).unwrap();
        assert_eq!(picker.section, Some(ClaudeSection::Collapsed));
        assert_eq!(picker.row(), "▸ More models");
        assert!(!picker.session_only);
        assert!(!claude_row_is(picker.row(), "More models"));
        let expanded = section.replace('▸', "▾").replace("Enter to expand", "Enter to collapse");
        assert_eq!(claude_picker(&expanded).unwrap().section, Some(ClaudeSection::Expanded));
        for screen in [&section, &expanded] {
            let lower = screen.replace("Enter to", "enter to").replace("Esc to", "esc to");
            assert_eq!(claude_picker(&lower).unwrap().section, claude_picker(screen).unwrap().section);
            assert!(claude_picker(&lower.replace("esc to cancel", "esc to close")).is_none());
        }
        assert!(claude_model_panel(&section).is_some());
        assert!(claude_model_panel(&expanded).is_some());
        // A section and a model cannot both be selected, and an unadvertised
        // Enter must never become the model picker's save-as-default action.
        assert!(claude_picker(&section.replace("     1. Default", "   ❯ 1. Default")).is_none());
        assert!(claude_picker(&section.replace("Enter to expand", "Enter to set as default")).is_none());
        assert!(claude_picker(&section.replace("   ❯ ▸ More models", "   ❯ ▸ More models\n   ❯ ▸ Another section")).is_none());
        assert!(claude_picker(&section.replace("   ❯ ▸ More models", "   ❯ ▸ More models\n     ▸ Another section")).is_some());
    }

    #[test]
    fn claude_picker_cleanup_recognizes_the_panel_without_a_model_selection() {
        let unknown = CLAUDE_PICKER.replace("   ❯ 1. Default", "     1. Default");
        assert!(claude_picker(&unknown).is_none());
        assert!(claude_model_panel(&unknown).is_some());
        assert!(claude_model_panel(&format!("{unknown}\nA different dialog")).is_none());
        assert!(claude_model_panel(&unknown.replace("Esc to cancel", "Esc to close")).is_none());
        assert!(claude_model_panel(CLAUDE_SWITCH).is_none());
    }

    // Claude Code 2.1.326 and 2.1.327 at 120 columns, verbatim from private
    // native captures (tests/fixtures): the compiled picker, then a served
    // catalog's expanded overflow section with Fable 5.2 and xhigh selected.
    // 2.1.327 rewrote the subtitle, moved "←/→ to adjust" from the effort line
    // into the legend and renamed Enter's action to "save".
    const CLAUDE_PICKER_326: &str =
        include_str!("../../tests/fixtures/claude-model-picker-2.1.326.txt");
    const CLAUDE_PICKER_327: &str =
        include_str!("../../tests/fixtures/claude-model-picker-2.1.327.txt");
    const CLAUDE_SERVED_326: &str =
        include_str!("../../tests/fixtures/claude-model-picker-served-2.1.326.txt");
    const CLAUDE_SERVED_327: &str =
        include_str!("../../tests/fixtures/claude-model-picker-served-2.1.327.txt");
    const CLAUDE_PADDED: &str =
        include_str!("../../tests/fixtures/claude-model-picker-padded-2.1.327.txt");
    const CLAUDE_PADDED_EXPANDED: &str =
        include_str!("../../tests/fixtures/claude-model-picker-padded-expanded-2.1.327.txt");
    const CODEX_MODEL_LIST: &str = "Select Model and Effort\n\n  › 1. GPT-6-Sol (current)  Workhorse\n    2. GPT-6-Sol Mini  Lightweight\n\n  enter select · s session · esc back";
    const KIMI_MODEL_LIST: &str = "Select a model\n  Tab toggle provider · ↑↓ navigate · Enter select · Alt+S session-only · Esc cancel\n\n  All   provider\n  ❯ K3  Long context\n    K3 Pro  More context\n\n  Thinking\n  [ High ]";
    // 2.1.327's /effort panel shows the model picker's exact key legend.
    const CLAUDE_EFFORT_327: &str =
        include_str!("../../tests/fixtures/claude-effort-panel-2.1.327.txt");

    #[test]
    fn claude_parses_padded_main_and_expanded_model_lists() {
        let main = claude_picker(CLAUDE_PADDED).unwrap();
        assert!(main.row().starts_with("1.  Default (recommended) ✔"));
        assert_eq!(main.effort.as_deref(), Some("xhigh"));
        assert!(main.session_only);
        assert_eq!(main.rows.selected_matches("Opus 5.5"), Ok(false));
        assert!(!claude_row_is(main.row(), "Default (recommended)"));

        let with_selected = |screen: &str, old: &str, new: &str| {
            let screen = screen.replace(old, &format!("    {}", &old["  ❯ ".len()..]));
            claude_picker(&screen.replace(&format!("    {new}"), &format!("  ❯ {new}"))).unwrap()
        };
        for (ordinal, name) in [("2.", "Opus 5.5"), ("3.", "Fable 5.2")] {
            let picker = with_selected(CLAUDE_PADDED, "  ❯ 1.", ordinal);
            assert_eq!(picker.rows.selected_matches(name), Ok(true));
        }

        let expanded = claude_picker(CLAUDE_PADDED_EXPANDED).unwrap();
        assert_eq!(expanded.section, Some(ClaudeSection::Expanded));
        assert!(!expanded.session_only);
        let screen = CLAUDE_PADDED_EXPANDED.replace("Enter to collapse", "Enter to save");
        let tenth = with_selected(&screen, "  ❯ ▾", "10.");
        assert_eq!(tenth.rows.selected_matches("Fable 5"), Ok(true));
        assert_eq!(tenth.rows.selected_matches("Fable 5.1"), Ok(false));
        assert_eq!(tenth.rows.selected_matches("Fable 5.2"), Ok(false));
        assert!(!claude_row_is(
            "6.  Fable  Fable 5.1 · Description",
            "Fable 5"
        ));
        assert!(!claude_row_is(
            "9.  Fable  Fable 5.2 · Description",
            "Fable 5"
        ));
    }

    #[test]
    fn codex_0_178_enter_applies_only_the_explicit_session_reasoning_action() {
        for title in ["Select Reasoning Level for GPT-6-Sol", "Advanced Reasoning"] {
            let action = |hint: &str| {
                let frame = format!("{title}\n\n› 1. High\n  2. Extra high\n\n  {hint}\n");
                selected_codex(&frame, title).and_then(|(_, key)| key)
            };
            assert_eq!(action("enter session · esc back"), Some("Enter"));
            assert_eq!(action("Enter session ·\n  Esc back"), Some("Enter"));
            assert_eq!(action("enter default · s session · esc back"), Some("s"));
            for hint in [
                "enter select · esc back",
                "enter default · esc back",
                "enter session",
                "enter session default · esc back",
                "enter session · esc back · s default",
                "enter default · saves session · esc back",
                "enter session · esc back\nNew dialog",
            ] {
                assert_eq!(action(hint), None, "{hint}");
            }
        }
        let menu = CODEX_MODEL_LIST.replace("enter select · s session", "enter session");
        assert_eq!(selected_codex(&menu, "Select Model and Effort").unwrap().1, None);
    }

    #[test]
    fn native_picker_layout_changes_preserve_selection_and_matching() {
        let claude = CLAUDE_PADDED
            .replace("  ❯ 1.", "    1.")
            .replace("    3.", "  ❯ 3.");
        let original_claude = claude_picker(&claude).unwrap();
        let (original_codex, _) =
            selected_codex(CODEX_MODEL_LIST, "Select Model and Effort").unwrap();
        let original_kimi = kimi_model_list(KIMI_MODEL_LIST).unwrap();
        let original_section = claude_picker(CLAUDE_PADDED_EXPANDED).unwrap();
        let gaps: Vec<_> = (2..=20)
            .map(|width| " ".repeat(width))
            .chain(["\t".into(), "\u{a0}".repeat(4)])
            .collect();
        for padding in [" ", "  ", "   ", "\t", "\u{a0}\u{a0}"] {
            for gap in &gaps {
                for glyph in ['❯', '›', '>', '▶'] {
                    for badge in ["", " ✔", " ✓", " ●", " ◉", " (CURRENT)", " (default)"] {
                        let claude_variant = claude.replace(
                            "  ❯ 3.  Fable 5.2                For your toughest challenges",
                            &format!("  {glyph}{padding}3.{padding}fable\u{a0}5.2{badge}{gap}For your toughest challenges  "),
                        );
                        let picker = claude_picker(&claude_variant).unwrap();
                        assert_eq!(picker, original_claude, "{claude_variant}");
                        assert_eq!(picker.rows.selected_matches("Fable 5.2"), Ok(true));
                        assert_eq!(picker.rows.selected_matches("Fable 5"), Ok(false));

                        let section_variant = CLAUDE_PADDED_EXPANDED.replace(
                            "  ❯ ▾   More models",
                            &format!("  {glyph}{padding}▾{gap}MORE models"),
                        );
                        assert_eq!(claude_picker(&section_variant).unwrap(), original_section);

                        let codex_variant = CODEX_MODEL_LIST.replace(
                            "  › 1. GPT-6-Sol (current)  Workhorse",
                            &format!(
                                "  {glyph}{padding}1.{padding}gpt-6-SOL{badge}{gap}Workhorse  "
                            ),
                        );
                        let (list, session_key) =
                            selected_codex(&codex_variant, "Select Model and Effort").unwrap();
                        assert_eq!(session_key, Some("s"));
                        assert_eq!(list.selected().position, original_codex.selected().position);
                        assert_eq!(list.selected_matches("GPT-6-Sol"), Ok(true));
                        assert_eq!(list.selected_matches("GPT-6-Sol Mini"), Ok(false));

                        let kimi_variant = KIMI_MODEL_LIST.replace(
                            "  ❯ K3  Long context",
                            &format!("\t{glyph}{padding}k3{badge}{gap}Long context  "),
                        );
                        let list = kimi_model_list(&kimi_variant).unwrap();
                        assert_eq!(list.selected().position, original_kimi.selected().position);
                        assert_eq!(list.selected_matches("K3"), Ok(true));
                        assert_eq!(list.selected_matches("K3 Pro"), Ok(false));
                        assert_eq!(kimi_model_edges(&kimi_variant), (true, false));
                        assert_eq!(kimi_thinking(&kimi_variant).as_deref(), Some("high"));
                    }
                }
            }
        }
    }

    #[test]
    fn native_picker_refuses_duplicate_matches_and_unscoped_rows() {
        let duplicate = CLAUDE_PADDED.replace("Sonnet 5.5", "Fable 5.2 ✔");
        let picker = claude_picker(&duplicate).unwrap();
        assert!(picker.rows.selected_matches("Fable 5.2").is_err());
        let duplicate = CODEX_MODEL_LIST.replace("GPT-6-Sol Mini", "gpt-6-sol ✓");
        let (codex, _) = selected_codex(&duplicate, "Select Model and Effort").unwrap();
        assert!(codex.selected_matches("GPT-6-Sol").is_err());
        let duplicate = KIMI_MODEL_LIST.replace("K3 Pro", "k3");
        assert!(kimi_model_list(&duplicate)
            .unwrap()
            .selected_matches("K3")
            .is_err());

        let description_only = CODEX_MODEL_LIST
            .replace("GPT-6-Sol (current)  Workhorse", "GPT-6-Astra  GPT-6-Sol compatible")
            .replace("GPT-6-Sol Mini", "GPT-6-Astra Mini");
        let (codex, _) = selected_codex(&description_only, "Select Model and Effort").unwrap();
        assert_eq!(codex.selected_matches("GPT-6-Sol"), Ok(false));
        assert!(!claude_row_is("3. Fable  Fable 5.2 is fastest", "Fable 5.2"));
        assert!(claude_row_is("3. Fable  Fable 5.2 · Most capable", "Fable 5.2"));

        let quoted = "● The list was:\n    2.  Opus 5.5  Complex tasks\n  ▶ 3.  Fable 5.2  Tough challenges\n\n❯ ";
        assert!(claude_picker(quoted).is_none());
        assert!(selected_codex(quoted, "Select Model and Effort").is_none());
        assert!(kimi_model_list(quoted).is_none());
        let screen = format!("{quoted}\n{KIMI_MODEL_LIST}");
        assert_eq!(
            kimi_model_list(&screen).unwrap().selected_matches("K3"),
            Ok(true)
        );
    }

    #[test]
    fn claude_picker_of_2_1_326_and_2_1_327_is_recognized_by_its_title_rows_and_keys() {
        for screen in [CLAUDE_PICKER_326, CLAUDE_PICKER_327] {
            let picker = claude_picker(screen).unwrap_or_else(|| panic!("{screen}"));
            assert!(
                picker.row().starts_with("1. Default (recommended) ✔"),
                "{}",
                picker.row()
            );
            assert_eq!(picker.section, None);
            assert_eq!(picker.effort.as_deref(), Some("medium"));
            assert!(picker.session_only);
        }
        for screen in [CLAUDE_SERVED_326, CLAUDE_SERVED_327] {
            let picker = claude_picker(screen).unwrap_or_else(|| panic!("{screen}"));
            assert!(claude_row_is(picker.row(), "Fable 5.2"), "{}", picker.row());
            assert!(!claude_row_is(picker.row(), "Fable 5"));
            assert_eq!(picker.section, None);
            assert_eq!(picker.effort.as_deref(), Some("xhigh"));
            assert!(picker.session_only);
        }
        // Neither the subtitle nor Enter's wording is something hgs uses.
        let reworded = CLAUDE_PICKER_327
            .replace(
                "Your pick is the default for new sessions. For other models, use --model.",
                "Reworded prose.",
            )
            .replace("Enter to save", "Enter to keep");
        assert_eq!(claude_picker(&reworded), claude_picker(CLAUDE_PICKER_327));
        let unsubtitled = CLAUDE_PICKER_327.replace(
            "  Your pick is the default for new sessions. For other models, use --model.\n",
            "",
        );
        assert_eq!(
            claude_picker(&unsubtitled),
            claude_picker(CLAUDE_PICKER_327)
        );
        // A wrapped legend is still one legend.
        let wrapped = CLAUDE_PICKER_327.replace(" · Enter to save", "\n  Enter to save");
        assert_eq!(claude_picker(&wrapped), claude_picker(CLAUDE_PICKER_327));
        // Ultracode follows the effort label on the same line.
        let ultracode =
            CLAUDE_SERVED_327.replace("◉ xHigh effort", "◉ xHigh effort · Ultracode on (/effort)");
        assert_eq!(
            claude_picker(&ultracode).unwrap().effort.as_deref(),
            Some("xhigh")
        );
        let ultracode =
            CLAUDE_SERVED_326.replace("←/→ to adjust", "←/→ to adjust · Ultracode on (/effort)");
        assert_eq!(
            claude_picker(&ultracode).unwrap().effort.as_deref(),
            Some("xhigh")
        );
    }

    #[test]
    fn claude_346_legend_keeps_session_only_and_cancel_guards() {
        let picker = CLAUDE_PICKER.replace(
            "Enter to set as default · s to use this session only · Esc to cancel",
            "↑/↓ to navigate · s to use this session only · enter to save · esc to cancel",
        );
        let selected = claude_picker(&picker).unwrap();
        assert!(selected.session_only);
        assert_eq!(selected.effort.as_deref(), Some("medium"));
        let save_only = picker.replace(" · s to use this session only", "");
        assert!(!claude_picker(&save_only).unwrap().session_only);
        assert!(claude_picker(&picker.replace("Select model", "Select effort")).is_none());
        assert!(claude_picker(&picker.replace("esc to cancel", "no esc to cancel")).is_none());
    }

    #[test]
    fn claude_picker_needs_every_key_hgs_presses_on_screen() {
        for screen in [
            CLAUDE_PICKER_326,
            CLAUDE_PICKER_327,
            CLAUDE_SERVED_326,
            CLAUDE_SERVED_327,
        ] {
            // s applies the change for this session only; without it nothing is applied.
            let picker =
                claude_picker(&screen.replace(" · s to use this session only", "")).unwrap();
            assert!(!picker.session_only, "{screen}");
            // Esc cancels: a panel without it is neither driven nor cleaned up.
            assert!(
                claude_model_panel(&screen.replace("Esc to cancel", "Esc to go back")).is_none()
            );
            assert!(claude_picker(&screen.replace("Esc to cancel", "Esc to go back")).is_none());
        }
        // ←/→ adjusts effort: the level alone is not an adjustable effort.
        assert_eq!(
            claude_picker(&CLAUDE_PICKER_327.replace("←/→ to adjust · ", ""))
                .unwrap()
                .effort,
            None
        );
        assert_eq!(
            claude_picker(&CLAUDE_PICKER_326.replace(" ←/→ to adjust", ""))
                .unwrap()
                .effort,
            None
        );
        // A key named in a model's description is not the legend's key.
        let described = CLAUDE_PICKER_327
            .replace(" · s to use this session only", "")
            .replace(
                "Efficient for routine tasks",
                "Press s to use this session only · Esc to cancel",
            );
        assert!(!claude_picker(&described).unwrap().session_only);
        let described = CLAUDE_PICKER_327.replace("Efficient for routine tasks", "Enter to expand");
        assert_eq!(claude_picker(&described), claude_picker(CLAUDE_PICKER_327));
        // Effort words in a description are not the effort line.
        let described =
            CLAUDE_PICKER_327.replace("Efficient for routine tasks", "Fast at low effort");
        assert_eq!(
            claude_picker(&described).unwrap().effort.as_deref(),
            Some("medium")
        );
        let described = CLAUDE_PICKER_327
            .replace("  ◐ Medium effort (default)\n", "")
            .replace("Efficient for routine tasks", "Fast at low effort");
        assert_eq!(claude_picker(&described).unwrap().effort, None);
    }

    #[test]
    fn screens_that_are_not_the_model_picker_are_never_driven() {
        // The /effort panel offers the same keys; its s applies only an effort.
        assert!(CLAUDE_EFFORT_327.contains(
            "←/→ to adjust · s to use this session only · Enter to save · Esc to cancel"
        ));
        assert!(claude_model_panel(CLAUDE_EFFORT_327).is_none());
        assert!(claude_picker(CLAUDE_EFFORT_327).is_none());
        // The model picker quoted in conversation text: above the composer, or
        // ending the screen without Claude's panel rule above its title.
        let start = CLAUDE_PICKER_327.find("  Select model").unwrap();
        let quoted = &CLAUDE_PICKER_327[start..];
        let rule = "─".repeat(120);
        let above_composer = format!(
            "● The picker read:\n\n{quoted}\n{:>100}\n{rule}\n❯\u{a0}\n{rule}\n  ⏵⏵ auto mode on\n",
            "◐ medium · /effort"
        );
        assert!(claude_model_panel(&above_composer).is_none());
        assert!(claude_picker(&above_composer).is_none());
        let ending = format!("● The picker read:\n{quoted}");
        assert!(claude_model_panel(&ending).is_none());
        assert!(claude_picker(&ending).is_none());
        // Another title below the same rule, and the cache notice, are not it either.
        assert!(
            claude_picker(&CLAUDE_PICKER_327.replace("Select model", "Select agent")).is_none()
        );
        assert!(claude_model_panel(CLAUDE_SWITCH).is_none());
        // A legend is the panel's last block, below a blank line.
        let unseparated: String = CLAUDE_PICKER_327
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(claude_model_panel(&unseparated).is_none());
    }

    #[test]
    fn claude_switch_dialog_distinguishes_its_notice_from_hooks() {
        assert_eq!(
            claude_switch_dialog(CLAUDE_SWITCH),
            Some(ClaudeSwitch::Cache { model: true, choice: "Haiku 5.5".into() })
        );
        let effort = CLAUDE_SWITCH.replace("Switch model?", "Change effort level?").replace("Haiku 5.5", "high");
        assert_eq!(claude_switch_dialog(&effort), Some(ClaudeSwitch::Cache { model: false, choice: "high".into() }));
        let hook = CLAUDE_SWITCH.replace("Your next response will be slower and use more tokens", "A PreModelSwitch hook asked you to confirm");
        assert_eq!(claude_switch_dialog(&hook), Some(ClaudeSwitch::Hook));
        let focus = CLAUDE_SWITCH.replace("   ❯ 1. Yes", "     1. Yes").replace("     2. No", "   ❯ 2. No");
        assert_eq!(claude_switch_dialog(&focus), Some(ClaudeSwitch::Unknown));
        assert!(claude_switch_dialog(CLAUDE_PICKER).is_none());
    }

    #[test]
    fn claude_effort_indicator_is_only_the_line_above_the_composer() {
        let rule = "─".repeat(40);
        let screen = |indicator: &str| format!("● Hi!\n{indicator}\n{rule}\n❯\u{a0}\n{rule}\n  ⏸ manual mode on");
        assert_eq!(claude_footer(&screen("                    ◐ medium · /effort")).as_deref(), Some("medium"));
        assert_eq!(claude_footer(&screen("                    ● high · ultracode · /effort")).as_deref(), Some("high"));
        assert_eq!(claude_footer(&screen("                    effort: xhigh · /effort")).as_deref(), Some("xhigh"));
        // Conversation text quoting the indicator, or an unknown level, is not the indicator.
        assert!(claude_footer(&screen("◐ medium · /effort")).is_none());
        assert!(claude_footer(&format!("                    ◐ medium · /effort\n\n{rule}\n❯\u{a0}")).is_none());
        assert!(claude_footer(&screen("                    ◐ turbo · /effort")).is_none());
        assert!(claude_footer(&screen("                    word medium · /effort")).is_none());
    }

    fn claude_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("cache/model-catalog");
        fs::create_dir_all(&dir).unwrap();
        let effort = |recommended: &str| {
            let options: Vec<_> = ["low", "medium", "high", "xhigh", "max"].iter()
                .map(|id| if *id == recommended { json!({"id":id,"badge":{"message":"Recommended"}}) } else { json!({"id":id}) }).collect();
            json!({"type":"effort","effort_options":options})
        };
        fs::write(dir.join("org-0123456789ab-cc.json"), json!({"version":2,"catalog":{"surface":"cc","config":{"models":[
            {"id":"claude-opus-5-5","name":"Opus 5.5","short_name":"Opus","section":"main","thinking":effort("medium")},
            {"id":"claude-haiku-5-5","name":"Haiku 5.5","short_name":"Haiku","section":"main","thinking":effort("medium")},
            {"id":"claude-haiku-4-5","name":"Haiku 4.5","short_name":"Haiku","section":"overflow","thinking":{"type":"none"}},
            {"id":"-flag","name":"Bad","section":"main"}
        ]},"state":{"thinking_by_model":[{"id":"claude-opus-5-5","thinking":{"type":"effort","effort":"high"}}]}}}).to_string()).unwrap();
        fs::write(dir.join("masked-ids.json"), "{}").unwrap();
        home
    }

    /// The owner, 2026-11-02: the GB10 account (ANTHROPIC_BASE_URL in its
    /// settings) has no signed catalog; its switch lists the gateway's models.
    #[test]
    fn a_gateway_accounts_claude_catalog_is_the_gateways_model_list() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let read = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            let body = r#"{"data":[{"id":"qwen-coder"},{"id":"glm-flash"}]}"#;
            write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
            request
        });
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("settings.json"),
            json!({"env":{"ANTHROPIC_BASE_URL":format!("http://127.0.0.1:{port}"),"ANTHROPIC_AUTH_TOKEN":"sk-gateway"}}).to_string(),
        )
        .unwrap();
        let record = json!({"agent":"claude","agent_home":home.path()});
        let models = catalog(&record);
        let request = server.join().unwrap();
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["qwen-coder", "glm-flash"]);
        assert!(request.starts_with("GET /v1/models"), "{request}");
        assert!(request.contains("sk-gateway"), "the account's token reaches its gateway");
        // An account without a gateway and without a catalog still has none.
        let plain = tempfile::tempdir().unwrap();
        assert!(catalog(&json!({"agent":"claude","agent_home":plain.path()})).is_empty());
    }

    #[test]
    fn claude_catalog_offers_the_pickers_main_and_overflow_models() {
        let home = claude_home();
        let record = json!({"agent":"claude","agent_home":home.path()});
        let models = catalog(&record);
        assert_eq!(models.iter().map(|m| (m.id.as_str(), m.label.as_str())).collect::<Vec<_>>(),
            vec![("claude-opus-5-5", "Opus 5.5"), ("claude-haiku-5-5", "Haiku 5.5"), ("claude-haiku-4-5", "Haiku 4.5")]);
        assert_eq!(models[0].efforts, vec!["low", "medium", "high", "xhigh", "max"]);
        assert_eq!((models[0].default_effort.as_str(), models[1].default_effort.as_str()), ("high", "medium"));
        assert_eq!(options(&record, "claude-haiku-5-5").len(), 5);
        assert!(options(&record, "claude-haiku-4-5").is_empty());
        assert!(catalog(&json!({"agent":"claude","agent_home":home.path().join("missing")})).is_empty());
    }

    #[test]
    fn claude_catalog_models_and_availability_survive_a_refresh_boundary() {
        for (initial_stale, replacement_stale) in [(false, true), (true, false)] {
            let home = claude_home();
            let path = home.path().join("cache/model-catalog/org-0123456789ab-cc.json");
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as i64;
            let mut original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            original["staleAt"] = json!(if initial_stale { 0 } else { now + 60_000 });
            fs::write(&path, original.to_string()).unwrap();
            let result = account_models_observed("claude", home.path(), || {
                let mut replacement: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                replacement["staleAt"] = json!(if replacement_stale { 0 } else { now + 60_000 });
                fs::write(&path, replacement.to_string()).unwrap();
            });
            assert!(!result["models"].as_array().unwrap().is_empty());
            assert_eq!(result["catalog_unavailable"], initial_stale, "{initial_stale} -> {replacement_stale}");
        }
    }

    #[test]
    fn claude_history_reads_turns_and_session_only_receipts_of_this_conversation() {
        let home = claude_home();
        let id = "11111111-2222-4333-8444-555555555555";
        let path = home.path().join(format!("{id}.jsonl"));
        let row = |value: Value| value.to_string() + "\n";
        let turn = |model: &str, effort: &str, session: &str| row(json!({"type":"assistant","sessionId":session,"isSidechain":false,
            "requestedModel":model,"effort":effort,"message":{"model":model,"content":[]}}));
        let receipt = |text: &str, session: &str| row(json!({"type":"user","sessionId":session,"message":{"content":format!("<local-command-stdout>{text}</local-command-stdout>")}}));
        fs::write(&path, turn("claude-opus-5-5", "xhigh", id)).unwrap();
        let record = json!({"agent":"claude","agent_home":home.path(),"conversation_id":id,"transcript":path});
        let found = history(&record);
        assert_eq!((found.model.as_str(), found.effort.as_str()), ("claude-opus-5-5", "xhigh"));
        // A later /model receipt changes the model before the next turn is written.
        fs::write(&path, turn("claude-opus-5-5", "xhigh", id) + &receipt("Set model to `Haiku 5.5` for this session only with `high` effort", id)).unwrap();
        let found = history(&record);
        assert_eq!((found.model.as_str(), found.effort.as_str()), ("claude-haiku-5-5", "high"));
        // Subagents, synthetic replies, other conversations and unknown names never count.
        for extra in [
            turn("claude-sonnet-5-5", "low", "another-conversation"),
            row(json!({"type":"assistant","sessionId":id,"isSidechain":true,"requestedModel":"claude-sonnet-5-5","effort":"low"})),
            row(json!({"type":"assistant","sessionId":id,"message":{"model":"<synthetic>"}})),
            receipt("Set model to `Mystery 9` for this session only", id),
            receipt("Kept model as `Sonnet 5.5`", id),
        ] {
            fs::write(&path, turn("claude-opus-5-5", "xhigh", id) + &extra).unwrap();
            assert_eq!(history(&record).model, "claude-opus-5-5", "{extra}");
        }
        assert_eq!(claude_receipt("<local-command-stdout>Set model to `Sonnet 5.5` and saved as your default for new sessions</local-command-stdout>"),
            Some(("Sonnet 5.5".into(), String::new())));
        // WhiteWh fork: the wording of Claude Code 2.1.25x, plain or colored.
        assert_eq!(claude_receipt("<local-command-stdout>Model set to Opus 5.5 for this session only</local-command-stdout>"),
            Some(("Opus 5.5".into(), String::new())));
        assert_eq!(claude_receipt("<local-command-stdout>Model set to \u{1b}[1mHaiku 5.5\u{1b}[22m for this session only with high effort</local-command-stdout>"),
            Some(("Haiku 5.5".into(), "high".into())));
        assert_eq!(claude_receipt("<local-command-stdout>Model set to `Sonnet 5.5` and saved as your default for new sessions with `low` effort</local-command-stdout>"),
            Some(("Sonnet 5.5".into(), "low".into())));
        assert_eq!(claude_receipt("<local-command-stdout>Model set to Opus 5.5 (session-scoped, not persisted)</local-command-stdout>"), None);
        let other = json!({"agent":"claude","agent_home":home.path(),"conversation_id":"another","transcript":path});
        assert!(history(&other).model.is_empty());
        assert!(settings_reason(&other, &catalog(&other)).contains("confirm this conversation"));
    }

    #[test]
    fn claude_model_switch_names_the_exact_model_until_newer_history() {
        let home = claude_home();
        let id = "22222222-3333-4444-8555-666666666666";
        let path = home.path().join(format!("{id}.jsonl"));
        let turn = |model: &str| json!({"type":"assistant","sessionId":id,"isSidechain":false,
            "requestedModel":model,"effort":"high","message":{"model":model,"content":[]}}).to_string() + "\n";
        let switch = |model: Value| json!({"hook_event_name":"PostModelSwitch","session_id":id,
            "from_model":"claude-opus-5-5","to_model":model,"requested_model":null,"source":"auto"});
        fs::write(&path, turn("claude-opus-5-5")).unwrap();
        let mut record = json!({"agent":"claude","agent_home":home.path(),"conversation_id":id,"transcript":path,
            "model":"claude-opus-5-5","effort":"low"});
        // /model in Terminal names the exact ID before Claude's next turn; effort stays Claude's.
        observe_switch(&mut record, &switch(json!("claude-haiku-5-5")));
        assert_eq!(record["model"], "claude-haiku-5-5");
        assert_eq!(record["model_source_offset"], fs::metadata(&path).unwrap().len());
        let value = settings(&record, false);
        assert_eq!((value.model.as_str(), value.effort.as_str()), ("claude-haiku-5-5", "high"));
        // An automatic switch has no /model receipt, and its model need not be in the picker.
        observe_switch(&mut record, &switch(json!("claude-sonnet-5-5[1m]")));
        assert_eq!(settings(&record, false).model, "claude-sonnet-5-5[1m]");
        // A later turn is newer evidence.
        fs::write(&path, turn("claude-opus-5-5") + &turn("claude-fable-5-1")).unwrap();
        assert_eq!(settings(&record, false).model, "claude-fable-5-1");
        // Invalid models, and other agents, change nothing.
        let before = record.clone();
        for model in [json!(""), json!("-flag"), json!("x".repeat(121)), json!("a\nb"), json!(5), Value::Null] {
            observe_switch(&mut record, &switch(model));
            assert_eq!(record, before);
        }
        let mut codex = json!({"agent":"codex","model":"gpt-6-astra"});
        observe_switch(&mut codex, &switch(json!("claude-haiku-5-5")));
        assert_eq!(codex, json!({"agent":"codex","model":"gpt-6-astra"}));
        // Before the first message there is no transcript: every row written later is newer.
        let fresh = home.path().join("33333333-4444-4555-8666-777777777777.jsonl");
        let mut first = json!({"agent":"claude","agent_home":home.path(),
            "conversation_id":"33333333-4444-4555-8666-777777777777","transcript":fresh});
        observe_switch(&mut first, &switch(json!("claude-haiku-5-5")));
        assert_eq!((first["model_source_path"].as_str(), first["model_source_offset"].as_u64()), (fresh.to_str(), Some(0)));
        assert_eq!(settings(&first, false).model, "claude-haiku-5-5");
        // An unconfirmed transcript keeps the model, with no stale mark.
        let mut unconfirmed = json!({"agent":"claude","conversation_id":id,"transcript":"relative.jsonl",
            "model_source_path":"relative.jsonl","model_source_offset":5});
        observe_switch(&mut unconfirmed, &switch(json!("claude-haiku-5-5")));
        assert_eq!(unconfirmed, json!({"agent":"claude","conversation_id":id,"transcript":"relative.jsonl",
            "model":"claude-haiku-5-5"}));
    }

    #[test]
    fn claude_receipt_after_the_request_must_be_session_only() {
        let root = tempfile::tempdir().unwrap();
        let id = "conversation";
        let path = root.path().join(format!("{id}.jsonl"));
        let receipt = |text: &str| json!({"type":"user","sessionId":id,"message":{"content":format!("<local-command-stdout>{text}</local-command-stdout>")}}).to_string() + "\n";
        let old = receipt("Set model to `Haiku 5.5` for this session only with `high` effort");
        fs::write(&path, &old).unwrap();
        let offset = old.len() as u64;
        assert_eq!(claude_receipt_since(&path, id, offset, "Haiku 5.5").unwrap(), None);
        fs::write(&path, old.clone() + &receipt("Set model to `Haiku 5.5` and saved as your default for new sessions")).unwrap();
        assert_eq!(claude_receipt_since(&path, id, offset, "Haiku 5.5").unwrap(), None);
        fs::write(&path, old.clone() + &receipt("Set model to `Haiku 5.5` for this session only")).unwrap();
        assert_eq!(claude_receipt_since(&path, id, offset, "Haiku 5.5").unwrap(), Some(String::new()));
        assert_eq!(claude_receipt_since(&path, "other", offset, "Haiku 5.5").unwrap(), None);
        assert_eq!(claude_receipt_since(&path, id, offset, "Opus 5.5").unwrap(), None);
    }

    #[test]
    fn claude_resume_replays_only_a_zerus_choice() {
        let args: Vec<String> = ["claude", "--resume", "conversation", "--effort", "low", "--model=old", "--name", "x"]
            .into_iter().map(str::to_owned).collect();
        let record = json!({"agent":"claude","conversation_id":"conversation"});
        assert_eq!(resume_argv(&record, args.clone()), args);
        let record = json!({"agent":"claude","conversation_id":"conversation","resume_settings":{"model":"claude-haiku-5-5","effort":"high"}});
        assert_eq!(resume_argv(&record, args), ["claude", "--resume", "conversation", "--name", "x", "--model", "claude-haiku-5-5", "--effort", "high"]);
    }

    #[test]
    fn agy_catalog_resolves_models_and_save_for_resume_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        let status_dir = config_dir.join("account-status");
        fs::create_dir_all(&status_dir).unwrap();
        let models_json = json!({
            "cached_at": 1_796_588_000u64,
            "catalog": {
                "models": [
                    {
                        "id": "gemini-4-neon",
                        "label": "Gemini 4 Neon",
                        "effort_options": ["low", "medium", "high", "xhigh"],
                        "default_effort": "high",
                        "raw_ids": {
                            "low": "gemini-4-neon-low",
                            "medium": "gemini-4-neon-medium",
                            "high": "gemini-4-neon-high",
                            "xhigh": "gemini-4-neon-xhigh"
                        }
                    },
                    {
                        "id": "gemini-pro-orchestrator-neon",
                        "label": "Orchestrator (Neon)",
                        "effort_options": [],
                        "default_effort": "",
                        "raw_ids": {}
                    }
                ],
                "truncated": false
            }
        });
        let cache_file = status_dir.join("agy-models.json");
        fs::write(&cache_file, models_json.to_string()).unwrap();

        let models = agy_catalog_from_path(&cache_file);
        assert_eq!(agy_catalog_model_id(&models, "gemini-4-neon"), Some("gemini-4-neon"));
        assert_eq!(agy_catalog_model_id(&models, "gemini-4-neon-high"), Some("gemini-4-neon"));
        assert_eq!(agy_catalog_model_id(&models, "Gemini 4 Neon (High)"), Some("gemini-4-neon"));
        assert_eq!(
            agy_catalog_model_id(&models, "Orchestrator (Neon)"),
            Some("gemini-pro-orchestrator-neon")
        );

        let record = json!({
            "agent": "agy",
            "run_id": "run-agy",
            "conversation_id": "cid-agy",
            "model": "Gemini 4 Neon (High)",
            "effort": "high",
            "pending_settings": {
                "request_id": "11111111-2222-4333-8444-555555555555",
                "model": "gemini-4-neon",
                "effort": "xhigh"
            },
            "resume_settings": {
                "model": "gemini-4-neon",
                "effort": "xhigh"
            }
        });
        assert!(!pending_applies(&record));

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "state::effort::tests::agy_summary_and_resume_argv_probe",
                "--ignored",
                "--nocapture",
            ])
            .env("HOME", dir.path())
            .env("USERPROFILE", dir.path())
            .env("HGS_CONFIG_DIR", &config_dir)
            .env("HGS_STATE_DIR", dir.path().join("state"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[ignore]
    fn agy_summary_and_resume_argv_probe() {
        let record = json!({
            "agent": "agy",
            "run_id": "run-agy",
            "conversation_id": "cid-agy",
            "model": "Gemini 4 Neon (High)",
            "effort": "high",
            "resume_settings": {
                "model": "gemini-4-neon",
                "effort": "xhigh"
            }
        });
        let info = summary(&record, false);
        assert_eq!(info["settings_change_supported"], true);
        assert_eq!(info["settings_change_reason"], "");
        assert_eq!(info["settings_apply_when"], "resume");
        assert_eq!(info["settings_model"], "gemini-4-neon");
        assert_eq!(info["effort_options"], json!(["low", "medium", "high", "xhigh"]));
        assert_eq!(info["model_options"].as_array().unwrap().len(), 2);

        let args: Vec<String> = ["agy", "--resume", "cid-agy", "--model", "gemini-4-neon-high", "--effort", "high"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            resume_argv(&record, args),
            ["agy", "--resume", "cid-agy", "--model", "gemini-4-neon-xhigh", "--effort", "xhigh"]
        );
    }
}
