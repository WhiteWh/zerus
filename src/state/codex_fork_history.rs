//! Read-only resolution of the immutable prefixes referenced by Codex forks.
use super::*;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

const DEPTH: usize = 8;
const DIRECTORY_ENTRIES: usize = 256;
pub(super) const NOTICE: &str = "Some inherited Codex history is unavailable.";

#[derive(Clone, Copy, serde::Serialize)]
pub(super) enum End {
    Bytes(u64),
    Rows(u64),
}

struct Base<'a> {
    thread: &'a str,
    end: End,
}

pub(super) fn paginated(header: &Value) -> bool {
    header["type"] == "session_meta" && header["payload"]["history_mode"] == "paginated"
}

fn base(header: &Value) -> Result<Option<Base<'_>>> {
    let meta = &header["payload"];
    if !paginated(header) {
        return Ok(None);
    }
    if meta["history_base"].is_null() {
        return if string(meta, "forked_from_id").is_empty() {
            Ok(None)
        } else {
            Err(NOTICE.into())
        };
    }
    let base = &meta["history_base"];
    let thread = string(base, "thread_id");
    if !session_id::canonical(thread)
        || thread == uuid::Uuid::nil().to_string()
        || meta.get("forked_from_id").is_some_and(|id| id != thread)
        || meta
            .get("forked_from_ordinal_exclusive")
            .is_some_and(|ordinal| {
                !ordinal.is_null()
                    && base
                        .get("end_ordinal_exclusive")
                        .is_some_and(|end| ordinal != end)
            })
    {
        return Err(NOTICE.into());
    }
    // The byte boundary is the native physical cut when supplied. With older
    // ordinal-only metadata, count complete physical JSONL rows, including meta.
    let end = if let Some(bytes) = base.get("end_byte_offset").filter(|bytes| !bytes.is_null()) {
        End::Bytes(bytes.as_u64().ok_or(NOTICE)?)
    } else {
        End::Rows(base["end_ordinal_exclusive"].as_u64().ok_or(NOTICE)?)
    };
    Ok(Some(Base { thread, end }))
}

pub(super) struct Source {
    pub thread: String,
    pub label: String,
    pub file: File,
    pub len: u64,
    pub end: End,
    pub identity: String,
}

impl Source {
    pub fn mark(&self, row: &mut Value, offset: u64) {
        row["inherited_from"] = json!(self.label);
        row["conversation_id"] = json!(self.thread);
        row["source_offset"] = json!(format!("{}:{offset}", self.thread));
        if string(row, "message_id").is_empty() {
            row["message_id"] = json!(format!("{}:{offset}", self.thread));
        }
    }
}

pub(super) fn origin(row: &Value, id: &str, role: &str) -> String {
    format!(
        "inherited_provider:{}:{}:{role}:native:{id}",
        string(row, "conversation_id"),
        string(row, "source")
    )
}

pub(super) fn wire_row(row: &mut Value) {
    let role = if row["type"] == "UserPromptSubmit" {
        "You"
    } else {
        "AgentMessage"
    };
    row["original_id"] = json!(origin(row, string(row, "message_id"), role));
    row["inherited_type"] = row["type"].take();
    row["type"] = json!("Inherited");
}

pub(super) fn matches_journal(native: &Value, journal: &Value) -> bool {
    let at = native["at"].as_f64().unwrap_or(0.0);
    if journal.get("inherited_from").is_none()
        || journal["conversation_id"] != native["conversation_id"]
        || !["", "main"].contains(&string(journal, "agent_id"))
        || !string(journal, "origin").is_empty()
        || !["", "user"].contains(&string(journal, "turn_origin"))
        || at <= 0.0
        || (at - journal["at"].as_f64().unwrap_or(0.0)).abs() > 3.0
    {
        return false;
    }
    let detail = string(native, "detail");
    match (string(native, "type"), string(journal, "type")) {
        ("UserPromptSubmit", "UserPromptSubmit" | "UserMessage" | "TurnStarted") => {
            !detail.is_empty()
                && [string(journal, "detail"), string(journal, "message_text")].contains(&detail)
        }
        ("AgentMessage", "AgentMessage") => {
            !detail.is_empty() && detail == string(journal, "detail")
        }
        ("AgentMessage", "Stop") => {
            let excerpt = string(journal, "detail");
            let prefix = excerpt.strip_suffix('…').unwrap_or(excerpt);
            !prefix.is_empty()
                && native["message_phase"] != "commentary"
                && detail.starts_with(prefix)
        }
        _ => false,
    }
}

pub(super) fn enrich_journal(journal: &mut Value, native: &Value) -> bool {
    let detail = string(native, "detail");
    if journal["type"] != "Stop" || detail.len() <= string(journal, "detail").len() {
        return false;
    }
    // Clip by bytes to keep the joined body within the public row contract.
    let mut end = detail.len().min(journal::REPLY_LIMIT);
    if end < detail.len() {
        end -= '…'.len_utf8();
        while !detail.is_char_boundary(end) {
            end -= 1;
        }
        journal["detail"] = json!(format!("{}…", &detail[..end]));
        journal["detail_truncated"] = json!(true);
    } else {
        journal["detail"] = native["detail"].clone();
    }
    true
}

#[derive(Default)]
pub(super) struct Chain {
    /// Immediate parent first, then its ancestors.
    pub sources: Vec<Source>,
    pub unavailable: bool,
    pub paginated: bool,
}

fn label(record: &Value, id: &str) -> String {
    if let Some(name) = record["fork_lineage"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry[1] == id)
        .and_then(|entry| entry[0].as_str())
    {
        return journal::lineage_label(record, name).to_owned();
    }
    if record["fork_parent_id"] == id && !string(record, "fork_source_name").is_empty() {
        return string(record, "fork_source_name").to_owned();
    }
    format!("Codex {id}")
}

fn named(path: &Path, thread: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.starts_with("rollout-")
                && name.strip_suffix(".jsonl").is_some_and(|stem| {
                    stem.strip_suffix(thread)
                        .is_some_and(|prefix| prefix.ends_with('-'))
                })
        })
}

fn lookup(home: &Path, sibling: &Path, id: &str, until: Instant) -> Result<PathBuf> {
    let index = home.join("state_5.sqlite");
    if fs::symlink_metadata(&index).is_ok_and(|meta| meta.is_file()) {
        let found = codex_sqlite::NativeConnection::open(index)
            .ok()
            .and_then(|db| {
                db.busy_timeout(Duration::from_millis(20)).ok()?;
                db.query_row(
                    "SELECT substr(rollout_path,1,4097) FROM threads WHERE id=?1",
                    [id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .ok()
                .flatten()
            });
        if let Some(found) = found.filter(|found| found.len() <= 4096) {
            return Ok(found.into());
        }
    }
    // Switch can copy a rollout before Codex indexes it in the target home.
    // Check only the current dated folder, the native thread's date (including
    // timezone boundaries), and the flat native archive directory.
    let sessions = home.join("sessions");
    let archived = home.join("archived_sessions");
    let mut directories = BTreeSet::from([archived]);
    if sibling.starts_with(&sessions) {
        directories.insert(sibling.to_owned());
    }
    if let Some(date) = uuid::Uuid::parse_str(id)
        .ok()
        .and_then(|id| id.get_timestamp())
        .and_then(|at| chrono::DateTime::from_timestamp(i64::try_from(at.to_unix().0).ok()?, 0))
    {
        for day in [-1, 0, 1] {
            let date = date + chrono::TimeDelta::days(day);
            directories.insert(sessions.join(date.format("%Y/%m/%d").to_string()));
        }
    }
    let mut found = None;
    for directory in directories {
        // A missing date directory is routine. An existing alias must not
        // redirect the enumeration outside the selected account.
        if !crate::platform::canonical(&directory).is_ok_and(|actual| actual == directory) {
            continue;
        }
        for (index, entry) in fs::read_dir(directory).map_err(|_| NOTICE)?.enumerate() {
            if index >= DIRECTORY_ENTRIES || Instant::now() >= until {
                return Err(NOTICE.into());
            }
            let path = entry.map_err(|_| NOTICE)?.path();
            if named(&path, id) && found.replace(path).is_some() {
                return Err(NOTICE.into());
            }
        }
    }
    found.ok_or_else(|| NOTICE.into())
}

fn open_source(
    home: &Path,
    candidate: &Path,
    base: Base<'_>,
    record: &Value,
) -> Result<(Source, Value)> {
    let path = crate::platform::canonical(candidate).map_err(|_| NOTICE)?;
    if !named(&path, base.thread)
        || !(path.starts_with(home.join("sessions"))
            || path.starts_with(home.join("archived_sessions")))
        || !fs::symlink_metadata(candidate).is_ok_and(|meta| meta.is_file())
    {
        return Err(NOTICE.into());
    }
    let directory = repositories::directory::Directory::open(path.parent().ok_or(NOTICE)?)?;
    let mut file = directory.read_private(
        path.file_name()
            .and_then(|name| name.to_str())
            .ok_or(NOTICE)?,
    )?;
    let (identity, meta) =
        crate::platform::FileIdentity::with_metadata(&file).map_err(|_| NOTICE)?;
    if !meta.is_file() || !crate::platform::canonical(candidate).is_ok_and(|actual| actual == path)
    {
        return Err(NOTICE.into());
    }
    let first = provider_messages::first_line(&mut file, "codex", base.thread)?;
    if !first.ends_with(b"\n") {
        return Err(NOTICE.into());
    }
    let header = serde_json::from_slice(&first).map_err(|_| NOTICE)?;
    let len = match base.end {
        End::Bytes(0) => 0,
        End::Bytes(end) if end >= first.len() as u64 && end <= meta.len() => {
            file.seek(SeekFrom::Start(end - 1)).map_err(|_| NOTICE)?;
            let mut last = [0];
            file.read_exact(&mut last).map_err(|_| NOTICE)?;
            if last[0] != b'\n' {
                return Err(NOTICE.into());
            }
            end
        }
        End::Bytes(_) => return Err(NOTICE.into()),
        End::Rows(_) => meta.len(),
    };
    let identity = json!([
        identity.device,
        identity.inode,
        format!("{:x}", Sha256::digest(first)),
        base.end
    ])
    .to_string();
    directory.verify()?;
    Ok((
        Source {
            thread: base.thread.to_owned(),
            label: label(record, base.thread),
            file,
            len,
            end: base.end,
            identity,
        },
        header,
    ))
}

pub(super) fn chain(record: &Value, path: &Path, first: &[u8]) -> Chain {
    let mut result = Chain::default();
    if record["agent"] != "codex" {
        return result;
    }
    let Ok(mut header) = serde_json::from_slice::<Value>(first) else {
        return result;
    };
    result.paginated = paginated(&header);
    let until = Instant::now() + Duration::from_millis(250);
    let mut seen = BTreeSet::from([string(record, "conversation_id").to_owned()]);
    let mut sibling = path.parent().unwrap_or(path).to_owned();
    let mut admit = || -> Result<()> {
        let home = if string(record, "agent_home").is_empty() {
            home().join(".codex")
        } else {
            PathBuf::from(string(record, "agent_home"))
        };
        let mut canonical_home = None;
        while let Some(base) = base(&header)? {
            if matches!(base.end, End::Bytes(0) | End::Rows(0)) {
                break;
            }
            if seen.len() > DEPTH || !seen.insert(base.thread.to_owned()) || Instant::now() >= until
            {
                return Err(NOTICE.into());
            }
            if canonical_home.is_none() {
                canonical_home = Some(crate::platform::canonical(&home).map_err(|_| NOTICE)?);
            }
            let home = canonical_home.as_deref().ok_or(NOTICE)?;
            let candidate = lookup(home, &sibling, base.thread, until)?;
            let (source, parent_header) = open_source(home, &candidate, base, record)?;
            sibling = candidate.parent().unwrap_or(home).to_owned();
            result.sources.push(source);
            header = parent_header;
        }
        Ok(())
    };
    result.unavailable = admit().is_err();
    result
}
