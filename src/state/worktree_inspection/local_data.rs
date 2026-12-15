//! Metadata only. A directory is a prefix of paths reported by Git, never a
//! caller-supplied path to open. List pages do not confer cleanup authority.
use super::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const PAGE: usize = 100;
const ENTRIES: usize = 200_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    folder: String,
    search: String,
    kind: String,
    sort: String,
    flat: bool,
    offset: usize,
    stamp: Option<String>,
}

impl Query {
    pub(super) fn parse(text: &str) -> Result<Self> {
        let invalid = "Invalid file list query.";
        if text.len() > 12_288 {
            return Err(invalid.into());
        }
        let query: Self = serde_json::from_str(text).map_err(|_| invalid)?;
        if query.folder.len() > 4096
            || query.search.len() > 1024
            || !matches!(query.sort.as_str(), "name" | "largest" | "smallest")
            || !matches!(
                query.kind.as_str(),
                "all" | "changed" | "untracked" | "ignored"
            )
            || query.offset > ENTRIES
            || !query.offset.is_multiple_of(PAGE)
            || query
                .stamp
                .as_ref()
                .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
            || query.offset != 0 && query.stamp.is_none()
        {
            return Err(invalid.into());
        }
        Ok(query)
    }
}

struct Row<'a> {
    path: &'a str,
    kind: &'static str,
    bytes: Option<u64>,
    files: usize,
    folder: bool,
}

// A deleted tracked path may now have a symlink for an ancestor.
fn size(root: &Path, path: &str) -> Option<u64> {
    let mut full = root.to_path_buf();
    let mut parts = Path::new(path).components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return None;
        };
        full.push(name);
        let meta = fs::symlink_metadata(&full).ok()?;
        if parts.peek().is_none() {
            return (!meta.is_dir()).then_some(meta.len());
        }
        if !meta.is_dir() || meta.is_symlink() {
            return None;
        }
    }
    None
}

pub(super) fn page(root: &Path, query: Query, deadline: Instant) -> Result<Value> {
    let status =
        super::super::worktrees::local_file_status(root, deadline).map_err(|e| e.detail)?;
    let mut fields = status.split(|b| *b == 0).filter(|b| !b.is_empty());
    let mut rows = Vec::new();
    let mut folders = BTreeMap::new();
    let prefix = if query.folder.is_empty() {
        String::new()
    } else {
        format!("{}/", query.folder)
    };
    let search = query.search.to_lowercase();
    let mut stamp = Sha256::new();
    for key in [&query.kind, &query.sort, &query.folder, &search] {
        stamp.update(key.as_bytes());
        stamp.update([0]);
    }
    stamp.update([u8::from(query.flat)]);
    let mut count = 0;
    while let Some(field) = fields.next() {
        count += 1;
        if count > ENTRIES || Instant::now() >= deadline {
            return Err("File list exceeded the inspection limit.".into());
        }
        let invalid = "Git returned an unsupported local path.";
        let path = std::str::from_utf8(field.get(3..).ok_or(invalid)?).map_err(|_| invalid)?;
        if path.is_empty() || path.len() > 4096 {
            return Err(invalid.into());
        }
        let kind = match &field[..2] {
            b"!!" => "ignored",
            b"??" => "untracked",
            xy => {
                if xy.iter().any(|c| matches!(c, b'R' | b'C')) {
                    fields.next().ok_or(invalid)?;
                }
                "changed"
            }
        };
        if query.kind != "all" && query.kind != kind {
            continue;
        }
        let Some(relative) = path.strip_prefix(&prefix) else {
            continue;
        };
        if !search.is_empty() && !relative.to_lowercase().contains(&search) {
            continue;
        }
        let bytes = size(root, path);
        stamp.update(field);
        stamp.update([0]);
        stamp.update(bytes.unwrap_or(u64::MAX).to_le_bytes());
        if !query.flat && search.is_empty() {
            if let Some((dir, rest)) = relative.split_once('/') {
                if !rest.is_empty() {
                    let key = &path[..prefix.len() + dir.len()];
                    let row = folders.entry(key).or_insert(Row {
                        path: key,
                        kind,
                        bytes: Some(0),
                        files: 0,
                        folder: true,
                    });
                    row.files += 1;
                    if row.kind != kind {
                        row.kind = "mixed";
                    }
                    row.bytes = row.bytes.zip(bytes).map(|(a, b)| a.saturating_add(b));
                    continue;
                }
            }
        }
        rows.push(Row {
            path,
            kind,
            bytes,
            files: 1,
            folder: false,
        });
    }
    let stamp = format!("{:x}", stamp.finalize());
    if query.stamp.is_some_and(|expected| expected != stamp) {
        return Ok(json!({"changed": true}));
    }
    rows.extend(folders.into_values());
    rows.sort_unstable_by(|a, b| {
        let order = match query.sort.as_str() {
            "largest" => b.bytes.cmp(&a.bytes),
            "smallest" => a
                .bytes
                .unwrap_or(u64::MAX)
                .cmp(&b.bytes.unwrap_or(u64::MAX)),
            _ => b.folder.cmp(&a.folder),
        };
        order
            .then_with(|| a.path.cmp(b.path))
            .then_with(|| a.kind.cmp(b.kind))
    });
    let total = rows.len();
    let items = rows
        .into_iter()
        .skip(query.offset)
        .take(PAGE)
        .map(|r| {
            json!({
                "path":r.path,"kind":r.kind,"bytes":r.bytes,"folder":r.folder,"files":r.files
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"stamp":stamp,"offset":query.offset,"total":total,"limit":PAGE,"items":items}))
}
