//! Zerus-owned operations on logical working files. Registered application
//! and MCP processes retain their own separately approved permissions.
use super::*;
use crate::state::repositories::directory::Directory;
use serde_json::json;
use sha2::Digest;
use std::io::Write;

mod native;
mod receipt;

pub(super) fn recover(config: &Config, call: &ApprovedCall<'_>) -> Decision<Option<Value>> {
    receipt::recover(config, call)
}

#[cfg(test)]
pub(in crate::project_tool) fn fail_completion_for_test() {
    receipt::FAIL_COMPLETION.set(true);
}
mod search;
#[cfg(windows)]
mod windows_edit;

use native::Access;

const MAX_FILE: usize = 1 << 20;
const MAX_PATH: usize = 512;
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 512;
const STAGE_PREFIX: &str = ".hgs-file-stage-";
pub(super) const TOOL_COUNT: usize = 9;

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Permissions {
    pub read: bool,
    pub write: bool,
    pub delete: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FileTool {
    List,
    Search,
    Read,
    Create,
    Edit,
    Rename,
    Delete,
    Diff,
    Receipt,
}

const TOOLS: [(&str, FileTool); TOOL_COUNT] = [
    ("file_list", FileTool::List),
    ("file_search", FileTool::Search),
    ("file_read", FileTool::Read),
    ("file_create", FileTool::Create),
    ("file_edit", FileTool::Edit),
    ("file_rename", FileTool::Rename),
    ("file_delete", FileTool::Delete),
    ("file_diff", FileTool::Diff),
    ("file_receipt", FileTool::Receipt),
];

pub(super) fn tool(name: &str) -> Option<FileTool> {
    TOOLS
        .iter()
        .find(|(registered, _)| *registered == name)
        .map(|(_, tool)| *tool)
}

impl FileTool {
    pub(super) fn mutates(self) -> bool {
        matches!(
            self,
            Self::Create | Self::Edit | Self::Rename | Self::Delete
        )
    }

    fn allowed(self, permissions: Permissions) -> bool {
        match self {
            Self::Create | Self::Edit | Self::Rename => permissions.write,
            Self::Delete => permissions.delete,
            Self::Receipt => permissions.read || permissions.write || permissions.delete,
            _ => permissions.read,
        }
    }
}

pub(super) fn descriptors(roots: impl Iterator<Item = Permissions>) -> Vec<registration::Tool> {
    let available = roots.fold(Permissions::default(), |all, root| Permissions {
        read: all.read || root.read,
        write: all.write || root.write,
        delete: all.delete || root.delete,
    });
    TOOLS.into_iter().filter(|(_, tool)| tool.allowed(available)).map(|(name, tool)| {
        let (description, extra, required) = match tool {
            FileTool::List => ("List a logical folder. Use . for the root.", json!({"limit":{"type":"integer"}}), vec![]),
            FileTool::Search => ("Search working files in a logical folder for exact text or a regular expression.", json!({
                "query":{"type":"string"}, "regex":{"type":"boolean"}, "pattern":{"type":"string"},
                "context":{"type":"integer"}
            }), vec!["query"]),
            FileTool::Read => ("Read current lines and the revision of a working file.", json!({
                "start_line":{"type":"integer","minimum":1},"line_count":{"type":"integer","minimum":1}
            }), vec![]),
            FileTool::Create => ("Create a new file without replacing an existing destination.", json!({"text":{"type":"string"}}), vec!["text"]),
            FileTool::Edit => ("Replace one exact occurrence in a file at its observed revision.", json!({
                "revision":{"type":"string"},"old":{"type":"string"},"new":{"type":"string"}
            }), vec!["revision","old","new"]),
            FileTool::Rename => ("Rename a file at its observed revision within the same logical root.", json!({
                "revision":{"type":"string"},"to":{"type":"string"}
            }), vec!["revision","to"]),
            FileTool::Delete => ("Delete a file at its observed revision in a root with delete permission.", json!({
                "revision":{"type":"string"}
            }), vec!["revision"]),
            FileTool::Diff => ("Show the working file's scoped Git diff against HEAD.", json!({}), vec![]),
            FileTool::Receipt => ("Look up the outcome of a file mutation by request ID.", json!({
                "request_id":{"type":"string"}
            }), vec!["request_id"]),
        };
        let mut properties = extra.as_object().unwrap().clone();
        properties.insert("root".into(), json!({"type":"string","description":"Registered logical root name"}));
        let mut fields = vec!["root"];
        if tool != FileTool::Receipt {
            properties.insert("path".into(), json!({"type":"string","description":"Relative slash-separated path"}));
            fields.push("path");
        }
        if tool.mutates() {
            properties.insert("request_id".into(), json!({"type":"string","format":"uuid",
                "description":"Optional stable ID for recovering this exact mutation"}));
        }
        fields.extend(required);
        registration::Tool::new(name, description,
            json!({"type":"object","properties":properties,"required":fields,"additionalProperties":false}))
    }).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    root: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    old: Option<String>,
    #[serde(default)]
    new: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    start_line: Option<usize>,
    #[serde(default)]
    line_count: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    regex: Option<bool>,
    #[serde(default)]
    pattern: Option<String>,
    #[serde(default)]
    context: Option<usize>,
    #[serde(default)]
    request_id: Option<Uuid>,
}

fn required(value: &Option<String>) -> Decision<&str> {
    value.as_deref().ok_or(Refusal::InvalidRequest)
}

pub(super) fn valid_component(part: &str) -> bool {
    if part.is_empty()
        || part == "."
        || part == ".."
        || part.ends_with(['.', ' '])
        || part.contains(['/', '\\', ':', '<', '>', '?', '*', '"', '|'])
        || part.chars().any(char::is_control)
        || part.eq_ignore_ascii_case(".git")
        || part
            .get(..STAGE_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(STAGE_PREFIX))
        || part.encode_utf16().count() > 255
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|rest| {
            matches!(
                rest,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

pub(super) fn components(path: &str, folder: bool) -> Decision<Vec<&str>> {
    if folder && path == "." {
        return Ok(Vec::new());
    }
    let parts: Vec<_> = path.split('/').collect();
    if path.len() > MAX_PATH
        || parts.len() > MAX_DEPTH
        || !parts.iter().all(|part| valid_component(part))
    {
        return Err(Refusal::InvalidRequest);
    }
    Ok(parts)
}

fn before(deadline: Instant) -> Decision<()> {
    (Instant::now() < deadline)
        .then_some(())
        .ok_or(Refusal::DeadlineExceeded)
}

struct Root {
    directory: Directory,
    device: u64,
    inode: u64,
    #[cfg(windows)]
    rename: bool,
}

impl Root {
    fn open(stored: &profile::Stored, name: &str, tool: FileTool) -> Decision<Self> {
        let (path, id, access) = stored.file_root(name)?;
        if !tool.allowed(access) {
            return Err(Refusal::ToolNotGranted);
        }
        #[cfg(windows)]
        let directory = Self::open_native(&path, tool == FileTool::Rename)?;
        #[cfg(unix)]
        let directory = Directory::open(&path).map_err(|_| Refusal::FileUnavailable)?;
        if directory.object().ok() != Some((id.device, id.inode)) {
            return Err(Refusal::WrongProject);
        }
        Ok(Self {
            directory,
            device: id.device,
            inode: id.inode,
            #[cfg(windows)]
            rename: tool == FileTool::Rename,
        })
    }

    #[cfg(windows)]
    fn open_native(path: &Path, rename: bool) -> Decision<Directory> {
        let directory = if rename {
            Directory::open_for_project_rename(path)
        } else {
            Directory::open(path)
        };
        directory.map_err(|_| Refusal::FileUnavailable)
    }

    fn folder(&self, parts: &[&str]) -> Decision<Directory> {
        self.directory
            .verify()
            .map_err(|_| Refusal::FileUnavailable)?;
        #[cfg(windows)]
        let mut current = Self::open_native(&self.directory.path, self.rename)?;
        #[cfg(unix)]
        let mut current =
            Directory::open(&self.directory.path).map_err(|_| Refusal::FileUnavailable)?;
        if current.object().ok() != Some((self.device, self.inode)) {
            return Err(Refusal::FileUnavailable);
        }
        for part in parts {
            #[cfg(windows)]
            {
                current = Self::open_native(&current.path.join(part), self.rename)?;
            }
            #[cfg(unix)]
            {
                current = current.child(part).map_err(|_| Refusal::FileUnavailable)?;
            }
            if current
                .object()
                .map_or(true, |(device, _)| device != self.device)
            {
                return Err(Refusal::FileUnavailable);
            }
        }
        current.verify().map_err(|_| Refusal::FileUnavailable)?;
        Ok(current)
    }

    fn parent<'a>(&self, path: &'a str) -> Decision<(Directory, &'a str)> {
        let parts = components(path, false)?;
        let (leaf, parents) = parts.split_last().ok_or(Refusal::InvalidRequest)?;
        Ok((self.folder(parents)?, leaf))
    }

    fn check(&self, parent: &Directory) -> Decision<()> {
        self.directory
            .verify()
            .and_then(|()| parent.verify())
            .map_err(|_| Refusal::FileUnavailable)
    }
}

struct Snapshot {
    file: fs::File,
    identity: platform::FileIdentity,
    data: Vec<u8>,
    revision: String,
}

fn snapshot(folder: &Directory, leaf: &str, access: Access, limit: usize) -> Decision<Snapshot> {
    let file = native::open(folder, leaf, access).map_err(|_| Refusal::FileUnavailable)?;
    let identity = native::identity(&file).map_err(|_| Refusal::FileUnavailable)?;
    let mut data = Vec::new();
    (&file)
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| Refusal::FileUnavailable)?;
    if data.len() > limit {
        return Err(Refusal::ResultTooLarge);
    }
    if native::identity(&file).ok() != Some(identity)
        || native::open(folder, leaf, Access::Read)
            .and_then(|named| native::identity(&named))
            .ok()
            != Some(identity)
    {
        return Err(Refusal::FileConflict);
    }
    let mut version = Sha256::new();
    Digest::update(&mut version, identity.device.to_le_bytes());
    Digest::update(&mut version, identity.inode.to_le_bytes());
    Digest::update(&mut version, identity.modified.to_le_bytes());
    Digest::update(&mut version, identity.modified_nanos.to_le_bytes());
    Digest::update(&mut version, &data);
    let revision = format!("{:x}", version.finalize());
    Ok(Snapshot {
        file,
        identity,
        data,
        revision,
    })
}

pub(super) fn context_folder(stored: &profile::Stored, root: &str, path: &str) -> bool {
    Root::open(stored, root, FileTool::List)
        .and_then(|root| root.folder(&components(path, true)?))
        .is_ok()
}

pub(super) fn declared_file(
    root: &Path,
    id: profile::DirectoryId,
    path: &str,
) -> Decision<(fs::File, PathBuf)> {
    declared(root, id, path, Access::Read)
}

#[cfg(windows)]
pub(super) fn declared_script(
    root: &Path,
    id: profile::DirectoryId,
    path: &str,
) -> Decision<(fs::File, PathBuf)> {
    declared(root, id, path, Access::Pin)
}

fn declared(
    root: &Path,
    id: profile::DirectoryId,
    path: &str,
    access: Access,
) -> Decision<(fs::File, PathBuf)> {
    #[cfg(windows)]
    let directory = Root::open_native(root, false)?;
    #[cfg(unix)]
    let directory = Directory::open(root).map_err(|_| Refusal::FileUnavailable)?;
    if directory.object().ok() != Some((id.device, id.inode)) {
        return Err(Refusal::WrongProject);
    }
    let root = Root {
        directory,
        device: id.device,
        inode: id.inode,
        #[cfg(windows)]
        rename: false,
    };
    let (folder, leaf) = root.parent(path)?;
    let file = native::open(&folder, leaf, access).map_err(|_| Refusal::FileUnavailable)?;
    root.check(&folder)?;
    Ok((file, folder.path.join(leaf)))
}

pub(super) fn code_location(stored: &profile::Stored, name: &str, path: &str) -> Decision<()> {
    let root = Root::open(stored, name, FileTool::Read)?;
    let (parent, leaf) = root.parent(path)?;
    let file = native::open(&parent, leaf, Access::Read).map_err(|_| Refusal::FileUnavailable)?;
    if file
        .metadata()
        .map_or(true, |metadata| metadata.len() > MAX_FILE as u64)
    {
        return Err(Refusal::FileUnavailable);
    }
    root.check(&parent)
}

fn read(request: &Request, root: &Root, path: &str, max: usize) -> Decision<Value> {
    let (folder, leaf) = root.parent(path)?;
    let observed = snapshot(&folder, leaf, Access::Read, MAX_FILE)?;
    root.check(&folder)?;
    let text = std::str::from_utf8(&observed.data).map_err(|_| Refusal::FileUnavailable)?;
    let start = request.start_line.unwrap_or(1);
    let count = request.line_count.unwrap_or(80);
    if start == 0 || !(1..=200).contains(&count) {
        return Err(Refusal::InvalidRequest);
    }
    let mut output = String::new();
    let mut returned = 0;
    let mut clipped = false;
    for line in text.split_inclusive('\n').skip(start - 1).take(count) {
        if output.len().saturating_add(line.len()) > max.saturating_sub(900) / 6 {
            clipped = true;
            break;
        }
        output.push_str(line);
        returned += 1;
    }
    if clipped && returned == 0 {
        return Err(Refusal::ResultTooLarge);
    }
    let total = text.split_inclusive('\n').count();
    Ok(
        json!({"root":request.root,"path":path,"revision":observed.revision,
        "start_line":start,"lines":returned,"total_lines":total,"text":output,
        "truncated":clipped || start.saturating_add(returned) <= total}),
    )
}

fn list(request: &Request, root: &Root, path: &str, max: usize) -> Decision<Value> {
    let folder = root.folder(&components(path, true)?)?;
    let limit = request.limit.unwrap_or(64);
    if !(1..=128).contains(&limit) {
        return Err(Refusal::InvalidRequest);
    }
    let (mut entries, mut truncated) =
        native::entries(&folder, MAX_ENTRIES).map_err(|_| Refusal::FileUnavailable)?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut items = Vec::new();
    let mut used = 0;
    for entry in entries
        .into_iter()
        .filter(|entry| valid_component(&entry.name))
    {
        let child = relative_child(path, &entry.name);
        if components(&child, false).is_err() {
            truncated = true;
            continue;
        }
        let item = json!({"path":child,
                         "kind":if entry.directory { "directory" } else { "file" }});
        if items.len() == limit || !push_bounded(&mut items, &mut used, item, max) {
            truncated = true;
            break;
        }
    }
    root.check(&folder)?;
    Ok(json!({"root":request.root,"path":path,"entries":items,"truncated":truncated}))
}

fn relative_child(base: &str, child: &str) -> String {
    if base == "." {
        child.to_owned()
    } else {
        format!("{base}/{child}")
    }
}

fn push_bounded(items: &mut Vec<Value>, used: &mut usize, item: Value, max: usize) -> bool {
    let length = serde_json::to_vec(&item).map_or(max, |bytes| bytes.len().saturating_add(1));
    if used.saturating_add(length) > max.saturating_sub(900) {
        return false;
    }
    *used += length;
    items.push(item);
    true
}

fn diff(call: &ApprovedCall<'_>, request: &Request, root: &Root, path: &str) -> Decision<Value> {
    let (folder, leaf) = root.parent(path)?;
    let working = snapshot(&folder, leaf, Access::Read, MAX_FILE)?;
    let relative = folder
        .path
        .join(leaf)
        .strip_prefix(call.root)
        .map_err(|_| Refusal::WrongProject)?
        .to_str()
        .ok_or(Refusal::InvalidRequest)?
        .replace('\\', "/");
    let (text, truncated) = state::project_file_diff(
        call.root,
        &relative,
        &working.data,
        call.deadline,
        call.max_bytes.saturating_sub(900) / 6,
    )
    .ok_or(Refusal::FileUnavailable)?;
    root.check(&folder)?;
    Ok(json!({"root":request.root,"path":path,"diff":text,"truncated":truncated}))
}

pub(super) fn execute(
    config: &Config,
    stored: &profile::Stored,
    call: ApprovedCall<'_>,
    tool: FileTool,
) -> Decision<Value> {
    before(call.deadline)?;
    let request: Request =
        serde_json::from_value(call.arguments.clone()).map_err(|_| Refusal::InvalidRequest)?;
    if tool.mutates() && request.request_id.is_some_and(|id| id != call.request_id) {
        return Err(Refusal::InvalidRequest);
    }
    let root = Root::open(stored, &request.root, tool)?;
    if tool == FileTool::Receipt {
        return receipt::query(
            config,
            &call,
            &request.root,
            request.request_id.ok_or(Refusal::InvalidRequest)?,
        );
    }
    let path = required(&request.path)?;
    match tool {
        FileTool::List => list(&request, &root, path, call.max_bytes),
        FileTool::Search => search::run(&request, &root, path, call.deadline, call.max_bytes),
        FileTool::Read => read(&request, &root, path, call.max_bytes),
        FileTool::Diff => diff(&call, &request, &root, path),
        _ => mutate(config, &call, &request, &root, path, tool),
    }
}

fn mutate(
    config: &Config,
    call: &ApprovedCall<'_>,
    request: &Request,
    root: &Root,
    path: &str,
    tool: FileTool,
) -> Decision<Value> {
    let (parent, leaf) = root.parent(path)?;
    let destination = if tool == FileTool::Rename {
        let to = required(&request.to)?;
        Some((to, root.parent(to)?))
    } else {
        None
    };
    let _locks = receipt::writer_locks(
        config,
        &parent,
        destination.as_ref().map(|(_, (parent, _))| parent),
    )?;
    root.check(&parent)?;
    before(call.deadline)?;
    let mut observed = if tool == FileTool::Create {
        if !native::missing(&parent, leaf) {
            return Err(Refusal::FileConflict);
        }
        None
    } else {
        let expected = required(&request.revision)?;
        let access = if tool == FileTool::Edit {
            Access::edit()
        } else {
            Access::Move
        };
        let current = snapshot(&parent, leaf, access, MAX_FILE)?;
        if current.revision != expected {
            return Err(Refusal::FileConflict);
        }
        Some(current)
    };
    let contents = match tool {
        FileTool::Create => Some(required(&request.text)?.as_bytes().to_vec()),
        FileTool::Edit => {
            let current = std::str::from_utf8(&observed.as_ref().unwrap().data)
                .map_err(|_| Refusal::FileUnavailable)?;
            let old = required(&request.old)?;
            if old.is_empty() || current.match_indices(old).take(2).count() != 1 {
                return Err(Refusal::FileConflict);
            }
            Some(
                current
                    .replacen(old, required(&request.new)?, 1)
                    .into_bytes(),
            )
        }
        _ => None,
    };
    if contents
        .as_ref()
        .is_some_and(|bytes| bytes.len() > MAX_FILE)
    {
        return Err(Refusal::ResultTooLarge);
    }
    if destination.as_ref().is_some_and(|(to, _)| *to == path) {
        return Err(Refusal::FileConflict);
    }
    if destination
        .as_ref()
        .is_some_and(|(_, (parent, leaf))| !native::missing(parent, leaf))
    {
        return Err(Refusal::FileConflict);
    }
    before(call.deadline)?;
    let tracker = receipt::begin(config, call, &request.root, path)?;
    #[cfg(windows)]
    let recovery = if let Some(original) = observed.as_ref().filter(|_| tool == FileTool::Edit) {
        let recovery = windows_edit::Recovery::new(call.request_id);
        tracker.remember_recovery(call, path, &recovery, &original.revision)?;
        Some(recovery)
    } else {
        None
    };
    let result = if let Some(bytes) = contents {
        write_file(
            root,
            &parent,
            leaf,
            observed.as_ref(),
            &bytes,
            call.deadline,
            #[cfg(windows)]
            recovery.as_ref(),
        )
        .map(|revision| json!({"path":path,"revision":revision}))
    } else {
        move_or_delete(
            root,
            &parent,
            leaf,
            path,
            observed.take().unwrap(),
            destination
                .as_ref()
                .map(|(path, (dir, leaf))| (*path, dir, *leaf)),
            call.deadline,
        )
    };
    let outcome = tracker.finish(call, &request.root, path, result);
    #[cfg(windows)]
    if outcome.is_ok() {
        if let Some((recovery, original)) = recovery.as_ref().zip(observed.as_ref()) {
            recovery.retire(&parent, original);
        }
    }
    outcome
}

fn unchanged(parent: &Directory, leaf: &str, original: &Snapshot) -> Decision<()> {
    if native::identity(&original.file).ok() != Some(original.identity)
        || native::open(parent, leaf, Access::Read)
            .and_then(|file| native::identity(&file))
            .ok()
            != Some(original.identity)
    {
        return Err(Refusal::FileConflict);
    }
    Ok(())
}

fn write_file(
    root: &Root,
    parent: &Directory,
    leaf: &str,
    original: Option<&Snapshot>,
    bytes: &[u8],
    deadline: Instant,
    #[cfg(windows)] recovery: Option<&windows_edit::Recovery>,
) -> Decision<String> {
    before(deadline)?;
    let new_stage = || format!("{STAGE_PREFIX}{}", Uuid::new_v4());
    #[cfg(windows)]
    let temporary = recovery.map_or_else(new_stage, |recovery| recovery.proposed.clone());
    #[cfg(unix)]
    let temporary = new_stage();
    let mut stage = native::stage(parent, &temporary).map_err(|_| Refusal::FileUnavailable)?;
    let prepared = (|| {
        if let Some(original) = original {
            native::preserve_access(&stage, &original.file)
                .map_err(|_| Refusal::FileUnavailable)?;
        }
        stage
            .write_all(bytes)
            .and_then(|()| stage.sync_all())
            .map_err(|_| Refusal::FileUnavailable)?;
        let id = native::identity(&stage).map_err(|_| Refusal::FileUnavailable)?;
        root.check(parent)?;
        if let Some(original) = original {
            unchanged(parent, leaf, original)?;
        }
        before(deadline)?;
        Ok(id)
    })();
    let id = match prepared {
        Ok(id) => id,
        Err(error) => {
            let _ = native::dispose(&stage, parent, &temporary);
            return Err(error);
        }
    };
    #[cfg(windows)]
    if let Some((recovery, original)) = recovery.zip(original) {
        // The original handle still excludes other renames and writes. Keep
        // that exact file under the recorded recovery name before publishing.
        recovery.retain(parent, leaf, original)?;
        #[cfg(test)]
        windows_edit::before_publish();
        before(deadline).map_err(|_| Refusal::OutcomeUnknown)?;
    }
    if let Err(error) = native::publish(
        &stage,
        parent,
        &temporary,
        parent,
        leaf,
        cfg!(unix) && original.is_some(),
    ) {
        if error.kind() == io::ErrorKind::AlreadyExists {
            if original.is_none() {
                let _ = native::dispose(&stage, parent, &temporary);
            }
            return Err(Refusal::FileConflict);
        }
        return Err(Refusal::OutcomeUnknown);
    }
    stage.sync_all().map_err(|_| Refusal::OutcomeUnknown)?;
    drop(stage);
    native::sync(parent)?;
    root.check(parent).map_err(|_| Refusal::OutcomeUnknown)?;
    let published =
        snapshot(parent, leaf, Access::Read, MAX_FILE).map_err(|_| Refusal::OutcomeUnknown)?;
    if (published.identity.device, published.identity.inode) != (id.device, id.inode)
        || published.data != bytes
    {
        return Err(Refusal::OutcomeUnknown);
    }
    Ok(published.revision)
}

fn move_or_delete(
    root: &Root,
    source: &Directory,
    leaf: &str,
    path: &str,
    original: Snapshot,
    destination: Option<(&str, &Directory, &str)>,
    deadline: Instant,
) -> Decision<Value> {
    root.check(source)?;
    if let Some((_, parent, _)) = destination {
        root.check(parent)?;
    }
    unchanged(source, leaf, &original)?;
    before(deadline)?;
    let result = if let Some((_, parent, to)) = destination {
        native::publish(&original.file, source, leaf, parent, to, false)
    } else {
        native::dispose(&original.file, source, leaf)
    };
    if let Err(error) = result {
        return Err(if error.kind() == io::ErrorKind::AlreadyExists {
            Refusal::FileConflict
        } else {
            Refusal::OutcomeUnknown
        });
    }
    let Snapshot {
        file,
        identity,
        data,
        revision,
    } = original;
    drop(file);
    native::sync(source)?;
    root.check(source).map_err(|_| Refusal::OutcomeUnknown)?;
    if !native::missing(source, leaf) {
        return Err(Refusal::OutcomeUnknown);
    }
    if let Some((to, parent, leaf)) = destination {
        native::sync(parent)?;
        root.check(parent).map_err(|_| Refusal::OutcomeUnknown)?;
        let named =
            snapshot(parent, leaf, Access::Read, MAX_FILE).map_err(|_| Refusal::OutcomeUnknown)?;
        if named.identity.device != identity.device
            || named.identity.inode != identity.inode
            || named.data != data
        {
            return Err(Refusal::OutcomeUnknown);
        }
        Ok(json!({"path":path,"to":to,"revision":named.revision}))
    } else {
        Ok(json!({"path":path,"deleted_revision":revision}))
    }
}

#[cfg(test)]
pub(super) mod tests;
