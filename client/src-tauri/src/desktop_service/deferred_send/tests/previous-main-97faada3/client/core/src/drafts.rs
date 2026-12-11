//! Durable composer drafts in the Qt client's format (version 1), so drafts
//! move between the clients. Ported from `tray/src/ComposerDraftStore.cpp`.
//!
//! Each draft has its own private folder, named by the SHA-256 of its key:
//! an atomically replaced `draft.json` manifest and immutable
//! `<sha256>.bin` attachment snapshots, so typing never rewrites attachment
//! bytes or relies on the original file staying around. The manifest is
//! authoritative, including an empty one after a send.
//!
//! [`DraftStore`] writes only its own root, on one writer thread with ordered
//! operations. Qt's store is read-only for this client ([`read_draft`],
//! [`read_index`]): Qt replaces its files atomically while they are read, so a
//! read that fails is tried once more before it counts as invalid.
use crate::attachments::{
    Attachment, Draft, MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES, MAX_TOTAL_BYTES,
};
use crate::migration::draft_preload;
use crate::operation_recovery::deferred_input::Checkpoint;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::UNIX_EPOCH;

/// The app's drafts folder, in its data folder: one store the composers
/// share, so every draft key has one writer.
pub const DIR: &str = "drafts";
/// A replay's drafts folder, so a replay never touches the real drafts.
pub const REPLAY_DIR: &str = "drafts-replay";

/// The drafts folder for a run, [`REPLAY_DIR`] in replay mode.
pub fn dir(replay: bool) -> &'static str {
    if replay {
        REPLAY_DIR
    } else {
        DIR
    }
}

pub const NOT_RESTORED: &str =
    crate::source!("Could not restore this draft completely. Saved files have been kept locally.");
pub const INTERRUPTED: &str =
    crate::source!("Delivery was interrupted. Check Activity or Terminal before sending again.");
/// A reloaded draft that holds a reserved deferred input but was not saved
/// while sending (a continuation's start or compaction may have run): it
/// stays uncertain until the user allows a retry (zerus-5wmh.66.4.4).
pub const UNCONFIRMED: &str =
    crate::source!("Delivery is not confirmed. Check Terminal before retrying.");
pub const ALREADY_EXISTS: &str =
    "Another draft already exists here. Recover the previous one from Saved drafts.";
/// A write refused for this run: the store's earlier drafts could not be
/// recorded first (zerus-5wmh.66.5.2.1.2), so nothing is overwritten.
pub const NOT_RECORDED: &str = "Drafts are not being saved: their earlier versions could not be recorded. Check access to the Zerus data folder, then use Retry in Saved drafts.";
/// A draft whose deferred-input checkpoint is inconsistent is never written:
/// no dispatch may follow a save that did not record its identity.
pub const NOT_SAVED_CHECKPOINT: &str =
    "Draft not saved: its delivery identity is invalid. Nothing was sent.";
/// The manifest field of a reserved deferred input ([`StoredDraft::checkpoint`]).
const CHECKPOINT: &str = "deferred_input";
/// Saved drafts skips larger manifests.
pub(crate) const MAX_MANIFEST: u64 = 1024 * 1024;
pub const RESTORE_TOO_LARGE: &str = "Draft not restored: the combined draft exceeds the 1 MiB storage limit. The original is still in the Zerus queue and the current draft is unchanged.";
const PREVIEW_CHARS: usize = 200;
/// The session part of a draft key for a session with a durable ID
/// (`machine\nid:<session_id>`), zerus-ucck P2c-2. Session names never hold
/// `:` (tmux turns it into `_`), so the part never names a session.
pub const SESSION_ID_PREFIX: &str = "id:";

/// A draft key's session part: `id:<session_id>` when the session carries a
/// canonical durable ID, else its name, as every key was before.
pub fn session_part(name: &str, session_id: Option<&str>) -> String {
    match session_id.filter(|id| crate::creation::canonical_uuid(id)) {
        Some(id) => format!("{SESSION_ID_PREFIX}{id}"),
        None => name.to_owned(),
    }
}

/// The exact run and conversation whose ordinary input was refused. The
/// manifest's draft key binds this to the selected computer and session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EarlierInputHold {
    run_id: String,
    conversation_id: String,
}

impl EarlierInputHold {
    pub fn new(run_id: &str, conversation_id: &str) -> Option<Self> {
        [run_id, conversation_id]
            .iter()
            .all(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
            .then(|| Self {
                run_id: run_id.into(),
                conversation_id: conversation_id.into(),
            })
    }

    pub fn identity(&self) -> (&str, &str) {
        (&self.run_id, &self.conversation_id)
    }

    pub fn matches(&self, run_id: &str, conversation_id: &str) -> bool {
        self.identity() == (run_id, conversation_id)
    }
}

/// Persisted proof that a legacy label-keyed draft belonged to a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionOwnership {
    pub machine: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub conversation_id: String,
}

impl SessionOwnership {
    pub fn new(
        machine: &str,
        session_id: Option<&str>,
        run_id: &str,
        conversation_id: &str,
    ) -> Option<Self> {
        let session_id = session_id.unwrap_or_default();
        if !session_id.is_empty() && !crate::creation::canonical_uuid(session_id)
            || [machine, session_id, run_id, conversation_id]
                .iter()
                .any(|value| value.len() > 512 || value.chars().any(char::is_control))
            || session_id.is_empty() && (run_id.is_empty() || conversation_id.is_empty())
        {
            return None;
        }
        Some(Self {
            machine: machine.into(),
            session_id: session_id.into(),
            run_id: run_id.into(),
            conversation_id: conversation_id.into(),
        })
    }

    pub fn matches(&self, current: &Self) -> bool {
        if self.machine != current.machine
            || !self.session_id.is_empty()
                && !current.session_id.is_empty()
                && self.session_id != current.session_id
        {
            return false;
        }
        if !self.session_id.is_empty() && self.session_id == current.session_id {
            return true;
        }
        !self.run_id.is_empty()
            && !self.conversation_id.is_empty()
            && (self.run_id.as_str(), self.conversation_id.as_str())
                == (current.run_id.as_str(), current.conversation_id.as_str())
    }
}

pub mod outbox;

/// One stored draft: the composer's text and attachments and what Qt keeps
/// with them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct StoredDraft {
    pub draft: Draft,
    /// The cursor and selection anchor, in UTF-16 code units.
    pub position: i64,
    pub anchor: i64,
    /// A name its owner gave it; Saved drafts shows it.
    pub label: String,
    /// The owner's form fields, such as a task's title.
    pub form_state: Map<String, Value>,
    /// The session's label at the save of a draft keyed by session ID:
    /// Saved drafts names the draft by it while its session is not listed.
    /// Empty for every other key, whose manifest then keeps its exact bytes.
    pub session_label: String,
    /// Identity retained for a guarded legacy-key adoption; old drafts have none.
    pub session_ownership: Option<SessionOwnership>,
    /// Saved while the message was being sent.
    pub sending: bool,
    pub uncertain: bool,
    /// The deferred input reserved before its dispatch (zerus-5wmh.66.4.4):
    /// its request identity and consent checkpoint, saved with the draft.
    /// Data only: nothing sends from it, and an imported or recovered draft
    /// never carries one.
    pub checkpoint: Option<Box<Checkpoint>>,
    pub earlier_input_hold: Option<EarlierInputHold>,
    pub outbox: Vec<outbox::Entry>,
    /// A malformed queue must survive every automatic or manual draft save.
    pub outbox_damaged: bool,
}

/// Whether two stored drafts are the same in everything they store: text,
/// attachment bytes, cursor, label, form state, delivery flags and reserved
/// input. Only the session label, which a move adds, may differ.
fn same_apart_from_label(a: &StoredDraft, b: &StoredDraft) -> bool {
    let unlabelled = |draft: &StoredDraft| StoredDraft {
        session_label: String::new(),
        ..draft.clone()
    };
    unlabelled(a) == unlabelled(b)
}

impl StoredDraft {
    fn is_empty(&self) -> bool {
        self.draft.text.is_empty() && self.draft.attachments.is_empty()
    }

    /// Something a rename, recover or import never overwrites: content, or
    /// a deferred input or earlier-input hold even without content.
    fn occupied(&self) -> bool {
        !self.is_empty()
            || self.checkpoint.is_some()
            || self.earlier_input_hold.is_some()
            || !self.outbox.is_empty()
            || self.outbox_damaged
    }

    /// Anything a one-time move carries or must never overwrite: content, a
    /// reserved input, or form state such as an answer's chosen options.
    fn held(&self) -> bool {
        self.occupied() || !self.form_state.is_empty()
    }
}

/// A loaded draft with what the composer shows about it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Loaded {
    pub draft: StoredDraft,
    /// [`NOT_RESTORED`] when the manifest or an attachment was invalid; the
    /// files stay on disk.
    pub storage_error: Option<String>,
    /// [`INTERRUPTED`] for a draft saved while it was being sent.
    pub notice: Option<String>,
}

/// What Saved drafts lists for one nonempty draft.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub label: String,
    /// The first nonblank line, whitespace collapsed, at most 200 characters.
    pub preview: String,
    /// The manifest's modification time, in seconds since the epoch.
    pub modified: f64,
    pub attachments: usize,
    /// [`StoredDraft::session_label`].
    #[serde(default)]
    pub session_label: String,
}

/// Whose conversation a draft key names. Message, subagent, question-answer,
/// voice and task drafts share one store and name their session differently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    #[default]
    Unknown,
    Message,
    Subagent,
    Question,
    Voice,
    Task,
    TaskDescription,
    TaskComment,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub kind: OwnerKind,
    /// The host alias, empty for this computer; a subagent key holds the
    /// machine name instead.
    pub machine: String,
    pub session: String,
    /// Set for an archived session.
    pub archive: String,
    pub conversation: String,
    pub subagent: String,
    pub project: String,
    pub task: String,
    /// The durable session ID of a key whose session part is
    /// `id:<session_id>`; [`Owner::session`] then holds that part.
    #[serde(default)]
    pub session_id: String,
}

/// The owner of a draft key (`ComposerDraftStore::owner`).
pub fn owner(key: &str) -> Owner {
    for (prefix, kind) in [
        ("task-description\n", OwnerKind::TaskDescription),
        ("task-comment\n", OwnerKind::TaskComment),
    ] {
        if let Some(rest) = key.strip_prefix(prefix) {
            let parts: Vec<&str> = rest.split('\n').collect();
            if parts.len() != 2 || parts.iter().any(|part| part.is_empty()) {
                return Owner::default();
            }
            return Owner {
                kind,
                project: parts[0].into(),
                task: parts[1].into(),
                ..Owner::default()
            };
        }
    }
    for (prefix, kind) in [
        ("voice-message-draft\n", OwnerKind::Voice),
        ("task-draft\n", OwnerKind::Task),
    ] {
        if let Some(rest) = key.strip_prefix(prefix) {
            let mut result = owner(rest);
            let task_text = matches!(
                result.kind,
                OwnerKind::TaskDescription | OwnerKind::TaskComment
            );
            if result.kind == OwnerKind::Message || (kind == OwnerKind::Voice && task_text) {
                result.kind = kind;
                return result;
            }
        }
    }
    if let Some(rest) = key.strip_prefix("question\n") {
        // A question identity is a compact JSON array on one line; its first
        // item is the session's draft key.
        let identity = rest.split('\n').next().unwrap_or_default();
        let session = serde_json::from_str::<Value>(identity)
            .ok()
            .and_then(|value| value.get(0)?.as_str().map(str::to_owned))
            .unwrap_or_default();
        let mut result = owner(&session);
        if result.kind != OwnerKind::Unknown {
            result.kind = OwnerKind::Question;
            return result;
        }
    }
    let parts: Vec<&str> = key.split('\n').collect();
    if parts.len() < 2 || parts.len() > 4 || parts[1].is_empty() {
        return Owner::default();
    }
    let mut result = Owner {
        machine: parts[0].into(),
        session: parts[1].into(),
        ..Owner::default()
    };
    if let Some(id) = parts[1].strip_prefix(SESSION_ID_PREFIX) {
        if !crate::creation::canonical_uuid(id) {
            return Owner::default();
        }
        result.session_id = id.into();
    }
    if parts.len() == 4 {
        if parts[3].is_empty() {
            return Owner::default();
        }
        result.kind = OwnerKind::Subagent;
        result.conversation = parts[2].into();
        result.subagent = parts[3].into();
    } else {
        result.kind = OwnerKind::Message;
        if parts.len() == 3 {
            result.archive = parts[2].into();
        }
    }
    result
}

/// Qt's draft store: its settings file's path with `.drafts` appended.
pub fn qt_root() -> Option<PathBuf> {
    let home = || {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .filter(|path| !path.is_empty())
            .map(|path| {
                PathBuf::from(path)
                    .join("hgdev")
                    .join("hgs-tray.ini.drafts")
            })
    } else if cfg!(target_os = "macos") {
        home().map(|home| home.join("Library/Preferences/com.hgdev.hgs-tray.plist.drafts"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| home().map(|home| home.join(".config")))
            .map(|config| config.join("hgdev").join("hgs-tray.conf.drafts"))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn folder(root: &Path, key: &str) -> PathBuf {
    root.join(sha256_hex(key.as_bytes()))
}

#[cfg(unix)]
fn private(path: &Path, mode: u32) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).is_ok()
}

#[cfg(not(unix))]
fn private(_path: &Path, _mode: u32) -> bool {
    true
}

fn not_saved(error: impl std::fmt::Display) -> String {
    format!("Draft not saved: {error}. Keep this window open until saving succeeds.")
}

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `path` through a private temporary file, synced before
/// it replaces the old one.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_file_name(format!(
        ".{}.{}-{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = File::create(&temporary)?;
        private(&temporary, 0o600);
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    written.map_err(|error| {
        let _ = fs::remove_file(&temporary);
        not_saved(error)
    })
}

/// Reads at most `limit` bytes, failing when the file is larger.
fn read_bounded(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other("too large"));
    }
    Ok(bytes)
}

/// Writes one draft (`saveDirect`): blobs first, then the manifest; blobs the
/// manifest no longer names are removed after it.
fn save_direct(root: &Path, key: &str, draft: &StoredDraft) -> Result<(), String> {
    if !draft.outbox.is_empty() {
        outbox::preserve_inline(root, key, &draft.outbox)?;
    }
    save_editable(root, key, draft, None)
}

fn attachment_values(files: &[Attachment]) -> Vec<Value> {
    files
        .iter()
        .map(|attachment| {
            json!({
                "name": attachment.name, "mime": attachment.mime, "reference": attachment.reference,
                "sha256": sha256_hex(&attachment.bytes), "bytes": attachment.bytes.len(),
            })
        })
        .collect()
}

fn editable_manifest(
    key: &str,
    draft: &StoredDraft,
    queue_claim: Option<&str>,
) -> Result<Vec<u8>, String> {
    let attachments = attachment_values(&draft.draft.attachments);
    let mut manifest = json!({
        "version": 1, "key": key, "text": draft.draft.text,
        "position": draft.position, "anchor": draft.anchor, "label": draft.label,
        "form_state": draft.form_state,
        "next_attachment_number": draft.draft.next_attachment_number,
        "sending": draft.sending, "uncertain": draft.uncertain,
        "attachments": attachments,
    });
    // Only a draft keyed by session ID adds its session's label.
    if !draft.session_label.is_empty() {
        manifest["session_label"] = json!(draft.session_label);
    }
    if let Some(ownership) = &draft.session_ownership {
        manifest["session_ownership"] = json!(ownership);
    }
    // Write delivery metadata only for drafts that carry it.
    if let Some(checkpoint) = &draft.checkpoint {
        if !checkpoint.valid() {
            return Err(NOT_SAVED_CHECKPOINT.into());
        }
        manifest[CHECKPOINT] =
            serde_json::to_value(checkpoint).map_err(|_| NOT_SAVED_CHECKPOINT.to_owned())?;
    }
    if let Some(hold) = &draft.earlier_input_hold {
        manifest["earlier_input_hold"] = json!(hold);
    }
    if let Some(claim) = queue_claim {
        manifest["queue_claim"] = json!(claim);
    }
    Ok(manifest.to_string().into_bytes())
}

fn save_editable(
    root: &Path,
    key: &str,
    draft: &StoredDraft,
    queue_claim: Option<&str>,
) -> Result<(), String> {
    if key.is_empty() {
        return Ok(());
    }
    if draft.outbox_damaged {
        return Err(not_saved("the local message queue is unreadable"));
    }
    let manifest = editable_manifest(key, draft, queue_claim)?;
    if manifest.len() as u64 > MAX_MANIFEST {
        return Err(not_saved("the serialized draft exceeds 1 MiB"));
    }
    let path = folder(root, key);
    if fs::create_dir_all(&path).is_err() || !private(root, 0o700) || !private(&path, 0o700) {
        return Err("Draft not saved: cannot create private draft storage. Keep this window open until saving succeeds.".into());
    }
    let mut retained = HashSet::new();
    write_attachments(&path, &draft.draft.attachments, &mut retained)?;
    atomic_write(&path.join("draft.json"), &manifest)?;
    prune_blobs(&path, &retained);
    Ok(())
}

fn prune_blobs(path: &Path, retained: &HashSet<String>) {
    // The committed manifest is authoritative: a crash during this cleanup
    // cannot bring sent attachments back.
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".bin") && !retained.contains(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Pure original manifest header decoding, shared with read-only migration.
/// No attachments are opened and sending/uncertain flags are not normalized.
pub(crate) fn decode_manifest(key: &str, bytes: &[u8]) -> Option<Map<String, Value>> {
    if bytes.len() as u64 > MAX_MANIFEST {
        return None;
    }
    match serde_json::from_slice::<Value>(bytes).ok()? {
        Value::Object(object)
            if object.get("version").and_then(Value::as_i64) == Some(1)
                && object.get("key").and_then(Value::as_str) == Some(key) =>
        {
            Some(object)
        }
        _ => None,
    }
}

/// One read of a draft (`loadDirect`): what could be restored, and whether
/// the manifest and every attachment were valid.
fn load_once(root: &Path, key: &str) -> (StoredDraft, bool) {
    let (mut draft, valid, claim) = load_editable(root, key);
    match outbox::load(root, key) {
        Ok(Some(queue)) => {
            if claim.is_some() && claim == queue.consumed_draft {
                // Enqueue committed, but the process exited before clearing
                // its exact editor snapshot. A later ordinary edit removes
                // the claim even when it has identical text.
                draft.draft = Draft::default();
                draft.position = 0;
                draft.anchor = 0;
            }
            draft.outbox = queue.entries;
        }
        Ok(None) => {}
        Err(()) => {
            draft.outbox_damaged = true;
            return (draft, false);
        }
    }
    (draft, valid)
}

fn load_editable(root: &Path, key: &str) -> (StoredDraft, bool, Option<String>) {
    let path = folder(root, key);
    let manifest = path.join("draft.json");
    if !manifest.exists() {
        return (StoredDraft::default(), true, None);
    }
    let object = match read_bounded(&manifest, MAX_MANIFEST)
        .ok()
        .and_then(|bytes| decode_manifest(key, &bytes))
    {
        Some(object) => object,
        _ => return (StoredDraft::default(), false, None),
    };
    let text = |name: &str| {
        object
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let int = |name: &str| object.get(name).and_then(Value::as_i64).unwrap_or(0);
    let flag = |name: &str| object.get(name).and_then(Value::as_bool).unwrap_or(false);
    let mut draft = StoredDraft {
        draft: Draft {
            text: text("text"),
            attachments: Vec::new(),
            next_attachment_number: int("next_attachment_number").max(1) as u32,
        },
        position: int("position"),
        anchor: int("anchor"),
        label: text("label"),
        form_state: object
            .get("form_state")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        session_label: text("session_label"),
        session_ownership: None,
        sending: flag("sending"),
        uncertain: flag("uncertain"),
        checkpoint: None,
        earlier_input_hold: None,
        outbox: Vec::new(),
        outbox_damaged: false,
    };
    let mut valid = true;
    if let Some(value) = object.get("session_ownership") {
        match serde_json::from_value::<SessionOwnership>(value.clone()) {
            Ok(ownership)
                if SessionOwnership::new(
                    &ownership.machine,
                    Some(&ownership.session_id),
                    &ownership.run_id,
                    &ownership.conversation_id,
                ) == Some(ownership.clone()) =>
            {
                draft.session_ownership = Some(ownership);
            }
            _ => valid = false,
        }
    }
    if let Some(value) = object.get("earlier_input_hold") {
        match serde_json::from_value::<EarlierInputHold>(value.clone()) {
            Ok(hold) if EarlierInputHold::new(&hold.run_id, &hold.conversation_id).is_some() => {
                draft.earlier_input_hold = Some(hold);
            }
            _ => valid = false,
        }
    }
    // Only an absent field is a draft without a deferred input. A present
    // one that does not parse or is inconsistent is never dropped as absent:
    // the draft is not restored, and its files stay.
    if let Some(value) = object.get(CHECKPOINT) {
        match serde_json::from_value::<Checkpoint>(value.clone()) {
            Ok(checkpoint) if checkpoint.valid() => draft.checkpoint = Some(Box::new(checkpoint)),
            _ => valid = false,
        }
    }
    if let Some(value) = object.get("outbox") {
        match outbox::decode(&path, value) {
            Some(entries) => draft.outbox = entries,
            None => {
                draft.outbox_damaged = true;
                valid = false;
            }
        }
    }
    let (attachments, attachments_valid) =
        read_attachments(&path, object.get("attachments").and_then(Value::as_array));
    draft.draft.attachments = attachments;
    let claim = object
        .get("queue_claim")
        .and_then(Value::as_str)
        .map(str::to_owned);
    (draft, valid && attachments_valid, claim)
}

fn write_attachments(
    path: &Path,
    files: &[Attachment],
    retained: &mut HashSet<String>,
) -> Result<Vec<Value>, String> {
    let attachments = attachment_values(files);
    for (attachment, value) in files.iter().zip(&attachments) {
        let digest = value["sha256"].as_str().expect("attachment digest");
        let name = format!("{digest}.bin");
        let blob = path.join(&name);
        if !blob.exists() {
            atomic_write(&blob, &attachment.bytes)?;
        }
        retained.insert(name);
    }
    Ok(attachments)
}

fn read_attachments(path: &Path, listed: Option<&Vec<Value>>) -> (Vec<Attachment>, bool) {
    let mut total = 0;
    let mut attachments = Vec::new();
    let mut valid = true;
    for attachment in listed.into_iter().flatten() {
        let digest = attachment["sha256"].as_str().unwrap_or("");
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || attachments.len() >= MAX_ATTACHMENTS
        {
            valid = false;
            break;
        }
        let Ok(bytes) = read_bounded(
            &path.join(format!("{digest}.bin")),
            MAX_ATTACHMENT_BYTES as u64,
        ) else {
            valid = false;
            continue;
        };
        total += bytes.len();
        if bytes.is_empty()
            || total > MAX_TOTAL_BYTES
            || sha256_hex(&bytes) != digest
            || attachment["bytes"].as_u64() != Some(bytes.len() as u64)
        {
            valid = false;
            continue;
        }
        attachments.push(Attachment {
            name: attachment["name"].as_str().unwrap_or("").into(),
            mime: attachment["mime"].as_str().unwrap_or("").into(),
            bytes: bytes.into(),
            reference: attachment["reference"].as_str().unwrap_or("").into(),
        });
    }
    (attachments, valid)
}

fn loaded((mut draft, valid): (StoredDraft, bool)) -> Loaded {
    let storage_error = (!valid).then(|| NOT_RESTORED.to_owned());
    // A draft saved during a send may have been delivered. One holding a
    // reserved deferred input may have had its call run: it stays uncertain
    // until the user allows a retry, never continued from here.
    let held = draft.checkpoint.is_some() && !draft.uncertain && !draft.sending;
    draft.uncertain = draft.uncertain || draft.sending || draft.checkpoint.is_some();
    let notice = if held {
        Some(UNCONFIRMED.to_owned())
    } else {
        draft.uncertain.then(|| INTERRUPTED.to_owned())
    };
    Loaded {
        draft,
        storage_error,
        notice,
    }
}

/// A position in Saved drafts: a manifest's modification time and its
/// folder, which names its key. Opaque to the view; pass it back as is.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cursor {
    pub modified_ns: u64,
    pub folder: String,
}

/// Which page of Saved drafts to read: at most `limit` (1-200) drafts older
/// than `before`, or the newest when it is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexPage {
    pub limit: usize,
    #[serde(default)]
    pub before: Option<Cursor>,
}

/// One page of Saved drafts, newest first; `next` reads the following one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub items: Vec<(String, Summary)>,
    pub next: Option<Cursor>,
}

/// The largest page.
pub const MAX_PAGE: usize = 200;

fn modified_ns(path: &Path) -> Option<u64> {
    let since = fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?;
    u64::try_from(since.as_nanos()).ok()
}

/// The Summary of one folder, `None` for an empty, damaged or foreign draft.
fn summary(root: &Path, folder: &str, modified_ns: u64) -> Option<(String, Summary)> {
    let bytes = read_bounded(&root.join(folder).join("draft.json"), MAX_MANIFEST).ok()?;
    let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(&bytes) else {
        return None;
    };
    let key = object.get("key").and_then(Value::as_str).unwrap_or("");
    let text = object.get("text").and_then(Value::as_str).unwrap_or("");
    let attachments = object
        .get("attachments")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if object.get("version").and_then(Value::as_i64) != Some(1)
        || folder != sha256_hex(key.as_bytes())
        || (text.trim().is_empty() && attachments == 0)
    {
        return None;
    }
    let preview = text
        .split('\n')
        .find(|line| !line.trim().is_empty())
        .map(|line| {
            line.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(PREVIEW_CHARS)
                .collect()
        })
        .unwrap_or_default();
    let field = |name: &str| {
        object
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .into()
    };
    Some((
        key.to_owned(),
        Summary {
            label: field("label"),
            preview,
            modified: modified_ns as f64 / 1e9,
            attachments,
            session_label: field("session_label"),
        },
    ))
}

/// One page of the nonempty drafts under `root` (`indexDirect`), newest
/// first. Ordering needs only each manifest's modification time; manifests
/// are read for the page alone. A draft saved while someone pages moves to
/// the front, so the drafts that did not change keep their places: no page
/// repeats or skips one of them.
fn index_page(root: &Path, page: &IndexPage) -> Page {
    let limit = page.limit.clamp(1, MAX_PAGE);
    let Ok(entries) = fs::read_dir(root) else {
        return Page::default();
    };
    let mut drafts: Vec<Cursor> = entries
        .flatten()
        .filter_map(|entry| {
            let folder = entry.file_name().into_string().ok()?;
            if folder.len() != 64
                || !folder
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                return None;
            }
            let modified_ns = modified_ns(&entry.path().join("draft.json"))?;
            Some(Cursor {
                modified_ns,
                folder,
            })
        })
        .filter(|cursor| page.before.as_ref().is_none_or(|before| cursor < before))
        .collect();
    drafts.sort_unstable_by(|a, b| b.cmp(a));
    let mut result = Page::default();
    for (index, cursor) in drafts.iter().enumerate() {
        if let Some(item) = summary(root, &cursor.folder, cursor.modified_ns) {
            result.items.push(item);
        }
        if result.items.len() == limit {
            if index + 1 < drafts.len() {
                result.next = Some(cursor.clone());
            }
            break;
        }
    }
    result
}

/// Reads a draft from Qt's store, never writing to it. Qt may replace a file
/// while it is read, so an invalid read is tried once more.
pub fn read_draft(qt_root: &Path, key: &str) -> Loaded {
    let first = load_once(qt_root, key);
    loaded(if first.1 {
        first
    } else {
        load_once(qt_root, key)
    })
}

/// One page of Saved drafts of Qt's store, read-only.
pub fn read_index(qt_root: &Path, page: &IndexPage) -> Page {
    index_page(qt_root, page)
}

type Work = Box<dyn FnOnce() + Send>;

/// A queued operation; a coalescing save may still replace its work.
type Slot = Arc<Mutex<Option<Work>>>;

#[derive(Default)]
struct Queue {
    jobs: VecDeque<(String, Slot)>,
    /// Saves that a later save of the same key may still replace.
    pending: HashMap<String, Slot>,
    closed: bool,
}

struct Writer {
    queue: Mutex<Queue>,
    ready: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Writer {
    /// Queues `work`. A coalescing save replaces a queued save of the same
    /// key; anything else seals what is queued, so no later edit jumps ahead
    /// of it.
    fn enqueue(&self, key: &str, coalesce: bool, work: Work) {
        let mut queue = lock(&self.queue);
        if !coalesce {
            queue.pending.clear();
        } else if let Some(slot) = queue.pending.get(key) {
            *lock(slot) = Some(work);
            return;
        }
        let slot: Slot = Arc::new(Mutex::new(Some(work)));
        if coalesce {
            queue.pending.insert(key.to_owned(), Arc::clone(&slot));
        }
        queue.jobs.push_back((key.to_owned(), slot));
        self.ready.notify_one();
    }

    fn run(&self) {
        loop {
            let work = {
                let mut queue = lock(&self.queue);
                loop {
                    if let Some((key, slot)) = queue.jobs.pop_front() {
                        if queue
                            .pending
                            .get(&key)
                            .is_some_and(|queued| Arc::ptr_eq(queued, &slot))
                        {
                            queue.pending.remove(&key);
                        }
                        break lock(&slot).take();
                    }
                    if queue.closed {
                        return;
                    }
                    queue = self
                        .ready
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            if let Some(work) = work {
                work();
            }
        }
    }
}

/// The client's own draft store. Every operation runs in order on its writer
/// thread, and each callback runs there too. Dropping the store flushes it.
pub struct DraftStore {
    root: PathBuf,
    writer: Arc<Writer>,
    fence: Arc<Mutex<Fence>>,
    thread: Option<JoinHandle<()>>,
}

/// What the store's first job allows the jobs after it (G3 drafts capture,
/// zerus-5wmh.66.5.2.1.2). Only writer jobs read or change it, in queue order.
struct Fence {
    capture: Option<Arc<draft_preload::Capture>>,
    gate: draft_preload::Gate,
    /// The one-time import's sources while it waits for an explicit Retry.
    parked: Option<Vec<ImportSource>>,
}

impl Default for Fence {
    fn default() -> Self {
        Fence {
            capture: None,
            gate: draft_preload::Gate {
                writes: true,
                import: true,
            },
            parked: None,
        }
    }
}

/// Every draft write of the store: refused for the run while the capture's
/// lineage is not durable, so no original is overwritten without it.
fn save_fenced(
    fence: &Mutex<Fence>,
    root: &Path,
    key: &str,
    draft: &StoredDraft,
) -> Result<(), String> {
    if !lock(fence).gate.writes {
        return Err(NOT_RECORDED.into());
    }
    save_direct(root, key, draft)
}

impl DraftStore {
    pub fn open(root: PathBuf) -> DraftStore {
        let writer = Arc::new(Writer {
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
        });
        let worker = Arc::clone(&writer);
        let thread = std::thread::Builder::new()
            .name("zerus-draft-writer".into())
            .spawn(move || worker.run())
            .expect("the draft writer thread starts");
        DraftStore {
            root,
            writer,
            fence: Arc::default(),
            thread: Some(thread),
        }
    }

    /// Opens the store with the G3 capture ([`draft_preload::Capture`]) as
    /// its first job, queued before any other job can be: Next's manifests
    /// are recorded as they were before this run's first load, save, recovery
    /// or import. A failed attempt pauses the one-time import until
    /// [`DraftStore::retry_import`]; a capture without durable lineage
    /// refuses every write for the run ([`NOT_RECORDED`]).
    pub fn open_captured(root: PathBuf, capture: Arc<draft_preload::Capture>) -> DraftStore {
        let store = DraftStore::open(root);
        let fence = Arc::clone(&store.fence);
        store.writer.enqueue(
            "",
            false,
            Box::new(move || {
                let gate = capture.prepare();
                let mut fence = lock(&fence);
                fence.gate = gate;
                fence.capture = Some(capture);
            }),
        );
        store
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Saves as the user types: a later save of the same key replaces this
    /// one while it waits.
    pub fn save(
        &self,
        key: &str,
        draft: StoredDraft,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        if key.is_empty() {
            return;
        }
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            true,
            Box::new(move || done(save_fenced(&fence, &root, &owned, &draft))),
        );
    }

    /// Saves before something depends on it, such as a send: never replaced.
    pub fn save_durable(
        &self,
        key: &str,
        draft: StoredDraft,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || done(save_fenced(&fence, &root, &owned, &draft))),
        );
    }

    /// Commits a queue entry while preserving a separate editable draft.
    /// The first write marks the exact draft to clear. After the independent
    /// queue commit the claim makes a lost clear harmless on recovery.
    pub fn enqueue_outbox(
        &self,
        key: &str,
        before: StoredDraft,
        after: StoredDraft,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                let key = owned;
                let write = || {
                    if !lock(&fence).gate.writes {
                        return Err(NOT_RECORDED.into());
                    }
                    let claim = after
                        .outbox
                        .last()
                        .ok_or_else(|| not_saved("missing queued message"))?;
                    if !before.outbox.is_empty() {
                        outbox::preserve_inline(&root, &key, &before.outbox)?;
                    }
                    save_editable(&root, &key, &before, Some(&claim.request_id))?;
                    outbox::save(&root, &key, &after.outbox, Some(&claim.request_id))?;
                    // The queue owns the message already. A failed clear leaves
                    // only the matching draft claim for the next load to retire.
                    let _ = save_editable(&root, &key, &after, None);
                    Ok(())
                };
                done(write());
            }),
        );
    }

    /// Saves a reservation, receipt settlement or explicit queue removal.
    /// No snapshot of the independent editor participates in it.
    pub fn save_outbox(
        &self,
        key: &str,
        entries: Vec<outbox::Entry>,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                if !lock(&fence).gate.writes {
                    return done(Err(NOT_RECORDED.into()));
                }
                done(outbox::save(&root, &owned, &entries, None));
            }),
        );
    }

    /// Restores an explicitly skipped original as an editable draft, then
    /// removes its queue entry. An oversized combined draft or a failed queue
    /// write cannot lose the original.
    pub fn restore_outbox(
        &self,
        key: &str,
        draft: StoredDraft,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                if !lock(&fence).gate.writes {
                    return done(Err(NOT_RECORDED.into()));
                }
                let manifest = match editable_manifest(&owned, &draft, None) {
                    Ok(manifest) => manifest,
                    Err(error) => return done(Err(error)),
                };
                if manifest.len() as u64 > MAX_MANIFEST {
                    return done(Err(RESTORE_TOO_LARGE.into()));
                }
                if let Err(error) = save_editable(&root, &owned, &draft, None) {
                    return done(Err(error));
                }
                done(outbox::save(&root, &owned, &draft.outbox, None));
            }),
        );
    }

    pub fn resolve_cleared_waiting(
        &self,
        key: &str,
        head: outbox::Entry,
        remaining: Vec<outbox::Entry>,
        draft: Option<StoredDraft>,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                if !lock(&fence).gate.writes {
                    return done(Err(NOT_RECORDED.into()));
                }
                done(match draft {
                    Some(draft) => outbox::restore_waiting(&root, &owned, &head, &draft),
                    None => outbox::remove_cleared_waiting(&root, &owned, &head, &remaining),
                });
            }),
        );
    }

    /// Visits one bounded portion of this store's saved queues on its writer.
    pub fn scan_outboxes(
        &self,
        scan: outbox::Scan,
        done: impl FnOnce(Option<outbox::Scan>, Option<String>) + Send + 'static,
    ) {
        let (root, fence) = (self.root.clone(), self.fence.clone());
        self.writer.enqueue(
            "",
            false,
            Box::new(move || {
                if !lock(&fence).gate.writes {
                    return done(None, None);
                }
                let (next, key) = scan.page(&root);
                done(next, key);
            }),
        );
    }

    /// Loads after every save queued before it.
    pub fn load(&self, key: &str, done: impl FnOnce(Loaded) + Send + 'static) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                if lock(&fence).gate.writes {
                    let _ = outbox::recover_restore(&root, &owned);
                }
                done(loaded(load_once(&root, &owned)));
            }),
        );
    }

    /// Clear a successfully submitted snapshot only while its content still
    /// matches. The comparison and save share one writer job: an edit queued
    /// before it is preserved, and an edit queued after it wins afterwards.
    pub fn clear_if_unchanged(
        &self,
        key: &str,
        expected: Draft,
        done: impl FnOnce(Result<bool, String>) + Send + 'static,
    ) {
        self.settle_if_unchanged(key, expected, true, done);
    }

    /// Ends a verified attempt only if its saved content still matches.
    /// Recovery of an older note may preserve the newer draft's content.
    pub fn settle_if_unchanged(
        &self,
        key: &str,
        expected: Draft,
        clear: bool,
        done: impl FnOnce(Result<bool, String>) + Send + 'static,
    ) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                let (mut current, valid) = load_once(&root, &owned);
                let result = if !valid {
                    Err(NOT_RESTORED.to_owned())
                } else if current.draft.text != expected.text
                    || current.draft.attachments != expected.attachments
                {
                    Ok(false)
                } else {
                    if clear {
                        current.draft = Draft::default();
                        current.position = 0;
                        current.anchor = 0;
                    }
                    current.sending = false;
                    current.uncertain = false;
                    save_fenced(&fence, &root, &owned, &current).map(|()| true)
                };
                done(result);
            }),
        );
    }

    /// Replace a private form only if its complete checkpoint still matches.
    /// Form fields can hold a reserved request identity; text equality alone
    /// must never authorize clearing or overwriting that identity.
    pub fn replace_if_unchanged(
        &self,
        key: &str,
        expected: StoredDraft,
        next: StoredDraft,
        done: impl FnOnce(Result<bool, String>) + Send + 'static,
    ) {
        let (root, owned, fence) = (self.root.clone(), key.to_owned(), self.fence.clone());
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                let (mut current, valid) = load_once(&root, &owned);
                let mut expected = expected;
                current.uncertain |= current.sending;
                expected.uncertain |= expected.sending;
                let result = if !valid {
                    Err(NOT_RESTORED.to_owned())
                } else if current != expected {
                    Ok(false)
                } else {
                    save_fenced(&fence, &root, &owned, &next).map(|()| true)
                };
                done(result);
            }),
        );
    }

    /// One page of Saved drafts, after every save queued before it.
    pub fn index(&self, page: IndexPage, done: impl FnOnce(Page) + Send + 'static) {
        let root = self.root.clone();
        self.writer
            .enqueue("", false, Box::new(move || done(index_page(&root, &page))));
    }

    /// Moves a draft to a renamed session's key. An existing draft there is
    /// never overwritten ([`ALREADY_EXISTS`]); the old key is emptied only
    /// after the new one is durable, so a failure leaves both recoverable.
    pub fn rename(
        &self,
        old: &str,
        new: &str,
        draft: StoredDraft,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let (root, old, new) = (self.root.clone(), old.to_owned(), new.to_owned());
        let fence = self.fence.clone();
        let key = old.clone();
        self.writer.enqueue(
            &key,
            false,
            Box::new(move || {
                let destination = loaded(load_once(&root, &new));
                if destination.draft.occupied() || destination.storage_error.is_some() {
                    return done(Err(ALREADY_EXISTS.into()));
                }
                let result = save_fenced(&fence, &root, &new, &draft)
                    .and_then(|()| save_fenced(&fence, &root, &old, &StoredDraft::default()));
                done(result)
            }),
        );
    }

    /// The one-time move of a session's draft from its name key to its
    /// session ID key (zerus-ucck P2c-2), on the writer like a rename: only
    /// when `key` holds nothing and `legacy` holds a valid draft whose retained
    /// ownership matches `ownership`; an old draft without that proof stays put.
    /// The draft moves as stored, with its delivery state and reserved input, and is
    /// labelled `session_label` when it has no label of its own. The old key
    /// is emptied only after the new one is durable, so a failure leaves both
    /// recoverable and nothing is overwritten: a draft with content, a
    /// reserved input or form state counts. When the ID key already holds the
    /// same draft, apart from the session label the move adds, a crash cut an
    /// earlier move short, and the name key is emptied now. `done` gets
    /// whether it moved or finished a move.
    pub fn adopt(
        &self,
        legacy: &str,
        key: &str,
        session_label: &str,
        ownership: &SessionOwnership,
        done: impl FnOnce(bool) + Send + 'static,
    ) {
        let (root, fence) = (self.root.clone(), self.fence.clone());
        let (legacy, owned, label) = (legacy.to_owned(), key.to_owned(), session_label.to_owned());
        let ownership = ownership.clone();
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                if legacy.is_empty() || legacy == owned {
                    return done(false);
                }
                let (here, valid) = load_once(&root, &owned);
                if !valid {
                    return done(false);
                }
                let (mut draft, valid) = load_once(&root, &legacy);
                if !valid || !draft.held() {
                    return done(false);
                }
                if draft
                    .session_ownership
                    .as_ref()
                    .is_none_or(|proof| !proof.matches(&ownership))
                {
                    return done(false);
                }
                if here.held() {
                    // A move a crash interrupted after its first write left
                    // the same draft at both keys: it ends now. Different
                    // drafts are never merged or chosen between; both stay.
                    if same_apart_from_label(&here, &draft) {
                        let _ = save_fenced(&fence, &root, &legacy, &StoredDraft::default());
                        return done(true);
                    }
                    return done(false);
                }
                if draft.session_label.is_empty() {
                    draft.session_label = label;
                }
                if save_fenced(&fence, &root, &owned, &draft).is_err() {
                    return done(false);
                }
                // The draft is durable at its new key: the old copy goes.
                let _ = save_fenced(&fence, &root, &legacy, &StoredDraft::default());
                done(true)
            }),
        );
    }

    /// Copies a draft from Qt's store into this one ("Recover"); Qt's copy
    /// stays. A nonempty draft here is never overwritten.
    pub fn recover(
        &self,
        qt_root: &Path,
        key: &str,
        done: impl FnOnce(Result<Loaded, String>) + Send + 'static,
    ) {
        let (root, qt_root, owned) = (self.root.clone(), qt_root.to_path_buf(), key.to_owned());
        let fence = self.fence.clone();
        self.writer.enqueue(
            key,
            false,
            Box::new(move || {
                let here = loaded(load_once(&root, &owned));
                if here.draft.occupied() || here.storage_error.is_some() {
                    return done(Err(ALREADY_EXISTS.into()));
                }
                let mut copy = read_draft(&qt_root, &owned);
                if copy.storage_error.is_some() {
                    return done(Ok(copy));
                }
                // A recovered draft never carries a deferred input either.
                copy.draft.checkpoint = None;
                copy.draft.outbox.clear();
                done(save_fenced(&fence, &root, &owned, &copy.draft).map(|()| copy))
            }),
        );
    }

    /// The one-time import ([`import_once`]) on this store's writer, so it
    /// runs between the client's own writes. While the G3 capture has not
    /// recorded Next's drafts, an import not done yet waits, with its sources,
    /// for [`DraftStore::retry_import`]; its report says so.
    pub fn import(
        &self,
        sources: Vec<ImportSource>,
        done: impl FnOnce(ImportReport) + Send + 'static,
    ) {
        let (root, fence) = (self.root.clone(), self.fence.clone());
        self.writer.enqueue(
            "",
            false,
            Box::new(move || {
                let mut fence = lock(&fence);
                if fence.gate.import || root.join(IMPORT_MARKER).exists() {
                    drop(fence);
                    return done(import_once(&root, &sources));
                }
                let report = ImportReport {
                    sources: sources.iter().map(|source| source.name.clone()).collect(),
                    unfinished: vec![IMPORT_PAUSED.into()],
                    ..ImportReport::default()
                };
                fence.parked = Some(sources);
                if let Some(capture) = &fence.capture {
                    capture.set_paused(true);
                }
                drop(fence);
                eprintln!("zerus-client-core: drafts import: {IMPORT_PAUSED}");
                done(report)
            }),
        );
    }

    /// Retry (zerus-5wmh.66.5.2.1.2). A run whose capture lineage was not
    /// durable wrote nothing and imported nothing, so it attempts the capture
    /// again. After a recorded attempt, Retry runs the waiting import; the
    /// attempt stays not captured: no original is backfilled.
    pub fn retry_import(&self) {
        let (root, fence) = (self.root.clone(), self.fence.clone());
        self.writer.enqueue(
            "",
            false,
            Box::new(move || {
                let mut fence = lock(&fence);
                let Some(capture) = fence.capture.clone() else {
                    return;
                };
                if !fence.gate.writes {
                    fence.gate = capture.prepare();
                    if !fence.gate.import {
                        return;
                    }
                }
                let Some(sources) = fence.parked.take() else {
                    return;
                };
                drop(fence);
                capture.set_paused(false);
                import_once(&root, &sources);
            }),
        );
    }

    /// Blocks until everything queued so far is written: on quit, and on a
    /// termination signal before the process exits.
    pub fn flush(&self) {
        let (sender, receiver) = mpsc::channel();
        self.writer.enqueue(
            "",
            false,
            Box::new(move || {
                let _ = sender.send(());
            }),
        );
        let _ = receiver.recv();
    }
}

impl Drop for DraftStore {
    fn drop(&mut self) {
        self.flush();
        lock(&self.writer.queue).closed = true;
        self.writer.ready.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One draft store the import reads. It is never written to: no locks,
/// writes or renames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSource {
    /// A short name for the report, such as `qt` or `dev`.
    pub name: String,
    pub root: PathBuf,
}

/// What a draft import did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// The import ran before: nothing was read or written now.
    pub already_done: bool,
    /// Drafts copied into this store.
    pub imported: usize,
    /// Copies whose content this store already holds under the same key.
    pub identical: usize,
    /// Copies not written because a different draft already exists here
    /// under their key, or a newer copy won: they stay in their source, where
    /// Saved drafts can still recover them.
    pub conflicts: Vec<ImportConflict>,
    /// Copies that could not be read completely, or draft folders without a
    /// manifest naming their key; they stay in their source. Also drafts
    /// that could not be saved here.
    pub invalid: usize,
    /// The sources read, by name.
    pub sources: Vec<String>,
    /// Why the import runs again at the next start: a source that exists but
    /// could not be listed, or drafts that could not be saved here. Empty
    /// when the marker was written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unfinished: Vec<String>,
}

/// One copy the import left in its source: its key and source name only,
/// never its text.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ImportConflict {
    pub key: String,
    pub source: String,
}

/// Marks this store's one-time import (`<root>/.imported-v1.json`).
pub const IMPORT_MARKER: &str = ".imported-v1.json";

/// Why an import waits: the G3 capture did not record Next's drafts first.
pub const IMPORT_PAUSED: &str = "paused until Retry: earlier drafts were not recorded";

/// The draft roots of the dev app (`dev.zerus.next` and its phase builds)
/// that exist on this computer: Tauri's app data folder plus `drafts`.
pub fn dev_roots() -> Vec<PathBuf> {
    let data = if cfg!(windows) {
        std::env::var_os("APPDATA")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|home| !home.is_empty())
                    .map(|home| PathBuf::from(home).join(".local/share"))
            })
    };
    let Some(data) = data else {
        return Vec::new();
    };
    ["dev.zerus.next", "dev.zerus.next.phase2"]
        .into_iter()
        .map(|identifier| data.join(identifier).join(DIR))
        .filter(|root| root.is_dir())
        .collect()
}

/// `path` with its longest existing ancestor resolved, so a folder not
/// created yet still compares by where it will be.
fn resolved(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(real) = fs::canonicalize(existing) {
            return missing
                .iter()
                .rev()
                .fold(real, |path, part| path.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Whether two folders overlap: one is the other or lies inside it.
fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (resolved(a), resolved(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// The import's sources for the store at `own`: Qt's store (`qt`) and the
/// dev app's stores (`dev`), without any that is, holds or lies inside `own`.
pub fn import_sources(own: &Path, qt: Option<PathBuf>, dev: Vec<PathBuf>) -> Vec<ImportSource> {
    qt.map(|root| ImportSource {
        name: "qt".into(),
        root,
    })
    .into_iter()
    .chain(dev.into_iter().map(|root| ImportSource {
        name: "dev".into(),
        root,
    }))
    .filter(|source| !overlaps(&source.root, own))
    .collect()
}

/// Queues the one-time import of the Next dev app's drafts as the job
/// the store runs next. Call it right after the store opens, before anything
/// reads it: loads and pages run on the same writer after it, so every read
/// sees the imported drafts. The report goes to the marker and a log line.
pub fn import_at_start(store: &DraftStore) {
    // Qt drafts are deliberately excluded by the 0.48.0 upgrade policy.
    // Next's own interim stores remain eligible; neither source is removed.
    let sources = import_sources(store.root(), None, dev_roots());
    store.import(sources, |_| {});
}

/// What makes two copies of a draft the same: the text, label, form state
/// and attachments, not the cursor or delivery flags.
fn content_hash(draft: &StoredDraft) -> String {
    let attachments: Vec<Value> = draft
        .draft
        .attachments
        .iter()
        .map(|attachment| {
            json!([
                attachment.name,
                attachment.mime,
                attachment.reference,
                sha256_hex(&attachment.bytes)
            ])
        })
        .collect();
    let content = json!({
        "text": draft.draft.text,
        "label": draft.label,
        "form_state": draft.form_state,
        "attachments": attachments,
    });
    sha256_hex(content.to_string().as_bytes())
}

/// One draft folder found in a source: only its key and manifest time, so
/// the first pass holds no draft in memory.
struct Candidate {
    key: String,
    source: usize,
    modified_ns: u64,
}

/// The keys of the drafts under `root`, and how many draft folders have no
/// manifest naming their key: each folder's manifest names its key, and the
/// folder must be that key's hash. Plain files are not drafts. A root that
/// does not exist has no drafts; one that cannot be listed is an error.
fn source_keys(root: &Path) -> std::io::Result<(Vec<(String, u64)>, usize)> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), 0));
        }
        Err(error) => return Err(error),
    };
    let (mut keys, mut invalid) = (Vec::new(), 0);
    for entry in entries {
        let entry = entry?;
        if !entry.path().is_dir() {
            continue;
        }
        let manifest = entry.path().join("draft.json");
        let key = entry.file_name().into_string().ok().and_then(|folder| {
            let bytes = read_bounded(&manifest, MAX_MANIFEST).ok()?;
            let key = serde_json::from_slice::<Value>(&bytes)
                .ok()?
                .get("key")?
                .as_str()?
                .to_owned();
            (sha256_hex(key.as_bytes()) == folder).then_some(key)
        });
        match key {
            Some(key) => keys.push((key, modified_ns(&manifest).unwrap_or(0))),
            None => invalid += 1,
        }
    }
    Ok((keys, invalid))
}

/// Imports every draft of `sources` into the store at `root` once, at the
/// switch of the default client. Per key the newest valid, nonempty copy is
/// written when this store has none; the same content is never written
/// twice, and a different draft here is never overwritten. The sources are
/// only read: Qt may replace a file while it is read, so [`read_draft`]
/// tries an invalid read once more.
///
/// Memory stays bounded by one draft: the first pass lists only keys and
/// manifest times, and then each copy is read, compared or saved, and
/// dropped before the next. Only the hash of this store's own draft is kept.
///
/// The marker is written only when every existing source was listed and
/// every save succeeded. Otherwise the next start runs the import again,
/// which is safe: drafts copied before read as identical and are never
/// written again. Blocking: run it before the client's own store opens, or
/// through [`DraftStore::import`].
pub fn import_once(root: &Path, sources: &[ImportSource]) -> ImportReport {
    let marker = root.join(IMPORT_MARKER);
    if marker.exists() {
        return ImportReport {
            already_done: true,
            ..ImportReport::default()
        };
    }
    let mut report = ImportReport {
        sources: sources.iter().map(|source| source.name.clone()).collect(),
        ..ImportReport::default()
    };
    let mut candidates = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        match source_keys(&source.root) {
            Ok((keys, invalid)) => {
                report.invalid += invalid;
                candidates.extend(keys.into_iter().map(|(key, modified_ns)| Candidate {
                    key,
                    source: index,
                    modified_ns,
                }));
            }
            Err(error) => report
                .unfinished
                .push(format!("{} not listed: {error}", source.name)),
        }
    }
    // Per key, newest first; equal times keep the sources' order.
    candidates.sort_by(|a, b| a.key.cmp(&b.key).then(b.modified_ns.cmp(&a.modified_ns)));
    let mut not_saved = 0;
    for copies in candidates.chunk_by(|a, b| a.key == b.key) {
        let key = &copies[0].key;
        let here = loaded(load_once(root, key));
        let mut kept = (here.storage_error.is_some() || here.draft.occupied())
            .then(|| content_hash(&here.draft));
        drop(here);
        for copy in copies {
            let source = &sources[copy.source];
            let found = read_draft(&source.root, key);
            if found.storage_error.is_some() {
                report.invalid += 1;
                continue;
            }
            if found.draft.is_empty() {
                continue;
            }
            let hash = content_hash(&found.draft);
            match &kept {
                Some(existing) if *existing == hash => report.identical += 1,
                Some(_) => report.conflicts.push(ImportConflict {
                    key: key.clone(),
                    source: source.name.clone(),
                }),
                // An imported draft never carries another app's deferred
                // input: its original belongs there, never re-sent here.
                None => match save_direct(
                    root,
                    key,
                    &StoredDraft {
                        checkpoint: None,
                        outbox: Vec::new(),
                        ..found.draft.clone()
                    },
                ) {
                    Ok(()) => {
                        report.imported += 1;
                        kept = Some(hash);
                    }
                    Err(_) => {
                        report.invalid += 1;
                        not_saved += 1;
                    }
                },
            }
        }
    }
    if not_saved > 0 {
        report.unfinished.push(format!("{not_saved} not saved"));
    }
    let finished = report.unfinished.is_empty();
    eprintln!(
        "zerus-client-core: drafts import: {} imported, {} identical, {} conflicts, {} invalid{}",
        report.imported,
        report.identical,
        report.conflicts.len(),
        report.invalid,
        if finished {
            String::new()
        } else {
            format!(
                "; runs again at the next start ({})",
                report.unfinished.join("; ")
            )
        }
    );
    if finished && fs::create_dir_all(root).is_ok() && private(root, 0o700) {
        let record = json!({
            "version": 1,
            "imported_at": std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
            "report": report,
        });
        let _ = atomic_write(&marker, record.to_string().as_bytes());
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_ownership_requires_matching_persistent_identity() {
        let legacy = SessionOwnership::new("studio", None, "run-1", "conv-1").unwrap();
        let upgraded = SessionOwnership::new(
            "studio",
            Some("3f2a9c1d-6b7e-4c2a-9d1f-0a1b2c3d4e5f"),
            "run-1",
            "conv-1",
        )
        .unwrap();
        assert!(legacy.matches(&upgraded));
        assert!(upgraded.matches(&legacy));
        assert!(upgraded.matches(&upgraded));
        let replacement = SessionOwnership::new(
            "studio",
            Some("11111111-2222-4333-8444-555555555555"),
            "run-2",
            "conv-2",
        )
        .unwrap();
        assert!(!legacy.matches(&replacement));
        assert!(!upgraded.matches(&replacement));
        let other_machine = SessionOwnership::new("other", None, "run-1", "conv-1").unwrap();
        assert!(!legacy.matches(&other_machine));
        assert!(SessionOwnership::new("studio", None, "", "conv-1").is_none());
        assert!(SessionOwnership::new("studio", Some("not-a-uuid"), "run-1", "conv-1").is_none());
    }

    #[test]
    fn owners_follow_qt_key_kinds() {
        let message = owner("studio\nclaude/sample-project/review");
        assert_eq!(
            (
                message.kind,
                message.machine.as_str(),
                message.session.as_str()
            ),
            (OwnerKind::Message, "studio", "claude/sample-project/review")
        );
        assert_eq!(owner("\nclaude/p/a\narchive-7").archive, "archive-7");
        let subagent = owner("workstation\nclaude/p/a\nconv-1\nagent-2");
        assert_eq!(
            (
                subagent.kind,
                subagent.conversation.as_str(),
                subagent.subagent.as_str()
            ),
            (OwnerKind::Subagent, "conv-1", "agent-2")
        );
        assert_eq!(
            owner("workstation\nclaude/p/a\nconv-1\n").kind,
            OwnerKind::Unknown
        );
        assert_eq!(
            owner("voice-message-draft\n\nclaude/p/a").kind,
            OwnerKind::Voice
        );
        assert_eq!(
            owner("voice-message-draft\ntask-comment\nalpha\nt-1").kind,
            OwnerKind::Voice
        );
        assert_eq!(owner("task-draft\n\nclaude/p/a").kind, OwnerKind::Task);
        let comment = owner("task-comment\nalpha\nt-1");
        assert_eq!(
            (
                comment.kind,
                comment.project.as_str(),
                comment.task.as_str()
            ),
            (OwnerKind::TaskComment, "alpha", "t-1")
        );
        assert_eq!(owner("task-description\nalpha\n").kind, OwnerKind::Unknown);
        let question = owner("question\n[\"studio\\nclaude/p/a\",\"q-1\"]\nanswer");
        assert_eq!(
            (question.kind, question.session.as_str()),
            (OwnerKind::Question, "claude/p/a")
        );
        assert_eq!(owner("lonely").kind, OwnerKind::Unknown);
        // zerus-ucck P2c-2: a session keyed by its durable ID.
        let id = "3f2a9c1d-6b7e-4c2a-9d1f-0a1b2c3d4e5f";
        for (key, kind) in [
            (format!("studio\nid:{id}"), OwnerKind::Message),
            (
                format!("studio\nid:{id}\nconv-1\nagent-2"),
                OwnerKind::Subagent,
            ),
            (
                format!("voice-message-draft\nstudio\nid:{id}"),
                OwnerKind::Voice,
            ),
            (
                format!("question\n[\"studio\\nid:{id}\",\"q-1\"]\nanswer"),
                OwnerKind::Question,
            ),
        ] {
            let parsed = owner(&key);
            assert_eq!(
                (
                    parsed.kind,
                    parsed.session_id.as_str(),
                    parsed.machine.as_str()
                ),
                (kind, id, "studio"),
                "{key:?}"
            );
        }
        assert_eq!(owner("studio\nclaude/p/a").session_id, "");
        for bad in [
            "id:",
            "id:3F2A9C1D-6B7E-4C2A-9D1F-0A1B2C3D4E5F",
            "id:not-a-uuid",
        ] {
            assert_eq!(
                owner(&format!("studio\n{bad}")).kind,
                OwnerKind::Unknown,
                "{bad}"
            );
        }
        assert_eq!(session_part("claude/p/a", Some(id)), format!("id:{id}"));
        for other in [None, Some(""), Some("3F2A9C1D-6B7E-4C2A-9D1F-0A1B2C3D4E5F")] {
            assert_eq!(session_part("claude/p/a", other), "claude/p/a");
        }
        assert_eq!(owner("a\n\nb").kind, OwnerKind::Unknown);
        assert_eq!(owner("a\nb\nc\nd\ne").kind, OwnerKind::Unknown);
    }
}
