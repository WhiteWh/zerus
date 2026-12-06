//! Drafts waiting in Zerus to enter a particular native conversation.
use super::{
    atomic_write, editable_manifest, folder, not_saved, private, prune_blobs, read_attachments,
    read_bounded, write_attachments, StoredDraft, MAX_MANIFEST,
};
use crate::attachments::{Attachment, MAX_TOTAL_BYTES};
use crate::Target;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 16;
const MAX_TEXT_BYTES: usize = 80 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Waiting,
    Reserved,
    Unknown,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub request_id: String,
    /// Unix seconds from the desktop's original enqueue, absent for older entries.
    pub queued_at: Option<f64>,
    /// The original's presentation is chosen before saving or drawing it.
    pub delivery_in_composer: bool,
    pub target: Target,
    pub catalog_key: String,
    /// If a draft move leaves two copies during recovery, only the original
    /// manifest is eligible to dispatch. A copied entry stays data.
    pub draft_key: String,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub state: State,
}

pub fn enqueue_time(seconds: f64) -> Option<f64> {
    (seconds > 0.0 && seconds < 253_402_300_800.0).then_some(seconds)
}

pub fn capacity(entries: &[Entry], text: &str, attachments: &[Attachment]) -> bool {
    entries.len() < MAX_ENTRIES
        && entries.iter().map(|entry| entry.text.len()).sum::<usize>() + text.len()
            <= MAX_TEXT_BYTES
        && attachment_bytes(entries) + bytes(attachments) <= MAX_TOTAL_BYTES
}

fn bytes(files: &[Attachment]) -> usize {
    files.iter().map(|file| file.bytes.len()).sum()
}

pub fn attachment_bytes(entries: &[Entry]) -> usize {
    entries.iter().map(|entry| bytes(&entry.attachments)).sum()
}

fn valid(entries: &[Entry]) -> bool {
    let ids: HashSet<_> = entries.iter().map(|entry| &entry.request_id).collect();
    ids.len() == entries.len()
        && entries.len() <= MAX_ENTRIES
        && entries.iter().map(|entry| entry.text.len()).sum::<usize>() <= MAX_TEXT_BYTES
        && attachment_bytes(entries) <= MAX_TOTAL_BYTES
        && entries.iter().enumerate().all(|(index, entry)| {
            uuid::Uuid::parse_str(&entry.request_id)
                .is_ok_and(|id| id.to_string() == entry.request_id)
                && !entry.catalog_key.is_empty()
                && !entry.draft_key.is_empty()
                && !entry.target.name.is_empty()
                && !entry.target.run_id.is_empty()
                && !entry.target.conversation_id.is_empty()
                && (!entry.text.trim().is_empty() || !entry.attachments.is_empty())
                && (index == 0 || entry.state == State::Waiting)
        })
}

pub(super) struct Queue {
    pub(super) entries: Vec<Entry>,
    pub(super) consumed_draft: Option<String>,
}

// The previous desktop prunes attachment blobs only inside the editable
// draft's folder. Its writer never sees these per-queue directories.
fn queue_dir(root: &Path, key: &str) -> PathBuf {
    folder(&root.join("outbox"), key)
}

mod discovery;
pub use discovery::Scan;

fn read_manifest(path: &Path, key: &str) -> Result<Option<Value>, ()> {
    let value = read_queue(path, key)?;
    if value.as_ref().is_some_and(|value| value["version"] != 1) {
        return Err(());
    }
    Ok(value)
}

fn read_queue(path: &Path, key: &str) -> Result<Option<Value>, ()> {
    let bytes = match read_bounded(&path.join("queue.json"), MAX_MANIFEST) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    if !matches!(value["version"].as_u64(), Some(1 | 2))
        || value["key"] != key
        || !value["entries"].is_array()
        || value.get("consumed_draft").is_some_and(|claim| {
            !claim.as_str().is_some_and(|id| {
                uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
            })
        })
    {
        return Err(());
    }
    Ok(Some(value))
}

/// A v2 queue exists only while Restore owns its original. Older programs
/// reject it as unreadable, so they cannot reserve, replace or prune its rows.
/// The editor stays untouched until the queue has retired that exact head.
pub(super) fn restore_waiting(
    root: &Path,
    key: &str,
    head: &Entry,
    draft: &StoredDraft,
) -> Result<(), String> {
    let path = queue_dir(root, key);
    let bytes = stage_restore(root, key, head, draft)?;
    atomic_write(&path.join("queue.json"), bytes.as_bytes())?;
    recover_restore(root, key)
}

fn stage_restore(
    root: &Path,
    key: &str,
    head: &Entry,
    draft: &StoredDraft,
) -> Result<String, String> {
    let path = queue_dir(root, key);
    let mut next = read_manifest(&path, key)
        .map_err(|()| not_saved("queue changed"))?
        .ok_or_else(|| not_saved("queue changed"))?;
    let entries = decode(&path, &next["entries"]).ok_or_else(|| not_saved("queue changed"))?;
    if head.state != State::Waiting || entries.first() != Some(head) || entries[1..] != draft.outbox
    {
        return Err(not_saved("queue changed"));
    }
    let editor = folder(root, key);
    let base = editor_digest(&editor)?;
    let mut installed = serde_json::from_slice::<Value>(&editable_manifest(key, draft, None)?)
        .map_err(not_saved)?;
    installed["restored_queue_request"] = json!(head.request_id);
    prune_blobs(&path, &queue_blobs(&next));
    next["entries"].as_array_mut().unwrap().remove(0);
    next["version"] = json!(2);
    next["restore"] = json!({"request_id":head.request_id,"base":base,"editor":installed});
    let bytes = next.to_string();
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(super::RESTORE_TOO_LARGE.into());
    }
    let mut retained = HashSet::new();
    write_attachments(&path, &draft.draft.attachments, &mut retained)?;
    sync_directory(&path)?;
    Ok(bytes)
}

pub(super) fn recover_restore(root: &Path, key: &str) -> Result<(), String> {
    let path = queue_dir(root, key);
    let Some(mut queue) = read_queue(&path, key)
        .map_err(|()| not_saved("queue is unreadable"))?
        .filter(|value| value["version"] == 2)
    else {
        return Ok(());
    };
    // Include the queue rename in the durability boundary before publishing
    // the editor. A crash before this commit leaves the old Waiting head.
    sync_directory(&path)?;
    install_restored_editor(root, key, &queue)?;
    queue["version"] = json!(1);
    queue.as_object_mut().unwrap().remove("restore");
    atomic_write(&path.join("queue.json"), queue.to_string().as_bytes())?;
    sync_directory(&path)?;
    prune_blobs(&path, &queue_blobs(&queue));
    Ok(())
}

pub(super) fn remove_cleared_waiting(
    root: &Path,
    key: &str,
    head: &Entry,
    remaining: &[Entry],
) -> Result<(), String> {
    let path = queue_dir(root, key);
    let mut queue = read_manifest(&path, key)
        .map_err(|()| not_saved("queue changed"))?
        .ok_or_else(|| not_saved("queue changed"))?;
    let entries = decode(&path, &queue["entries"]).ok_or_else(|| not_saved("queue changed"))?;
    if head.state != State::Waiting || entries.first() != Some(head) || entries[1..] != *remaining {
        return Err(not_saved("queue changed"));
    }
    queue["entries"].as_array_mut().unwrap().remove(0);
    atomic_write(&path.join("queue.json"), queue.to_string().as_bytes())?;
    sync_directory(&path)?;
    prune_blobs(&path, &queue_blobs(&queue));
    Ok(())
}

fn queue_blobs(queue: &Value) -> HashSet<String> {
    queue["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["attachments"].as_array().into_iter().flatten())
        .filter_map(|file| file["sha256"].as_str())
        .map(|digest| format!("{digest}.bin"))
        .collect()
}

fn install_restored_editor(root: &Path, key: &str, queue: &Value) -> Result<(), String> {
    let path = queue_dir(root, key);
    let restore = queue
        .get("restore")
        .ok_or_else(|| not_saved("missing Restore"))?;
    let installed = &restore["editor"];
    let bytes = installed.to_string();
    let key_id = restore["request_id"]
        .as_str()
        .filter(|id| uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id))
        .ok_or_else(|| not_saved("invalid Restore request"))?;
    if installed["restored_queue_request"] != key_id
        || super::decode_manifest(key, bytes.as_bytes()).is_none()
        || decode(&path, &queue["entries"])
            .is_none_or(|entries| entries.iter().any(|entry| entry.request_id == key_id))
    {
        return Err(not_saved("invalid Restore"));
    }
    let editor = folder(root, key);
    let current = editor_digest(&editor)?;
    if current.as_deref() != Some(super::sha256_hex(bytes.as_bytes()).as_str()) {
        if json!(current) != restore["base"] {
            return Err(not_saved("the editor changed during Restore"));
        }
        let (files, complete) = read_attachments(&path, installed["attachments"].as_array());
        if !complete {
            return Err(not_saved("Restore files are incomplete"));
        }
        fs::create_dir_all(&editor).map_err(not_saved)?;
        if !private(&editor, 0o700) {
            return Err(not_saved("cannot create private draft storage"));
        }
        let mut retained = HashSet::new();
        write_attachments(&editor, &files, &mut retained)?;
        sync_directory(&editor)?;
        atomic_write(&editor.join("draft.json"), bytes.as_bytes())?;
    }
    sync_directory(&editor)?;
    // The editor directory itself may have been created by this recovery.
    sync_directory(root)
}

fn editor_digest(editor: &Path) -> Result<Option<String>, String> {
    match read_bounded(&editor.join("draft.json"), MAX_MANIFEST) {
        Ok(bytes) => Ok(Some(super::sha256_hex(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(not_saved(error)),
    }
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(not_saved)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) fn load(root: &Path, key: &str) -> Result<Option<Queue>, ()> {
    let path = queue_dir(root, key);
    let manifest = match read_manifest(&path, key) {
        Ok(Some(manifest)) => manifest,
        Ok(None) => return Ok(None),
        Err(()) => {
            // An obstruction at or above the draft root means there is no
            // queue there yet. The ordinary writer can still retry its save.
            // An unreadable queue below an existing root stays damaged.
            return match fs::metadata(root) {
                Ok(metadata) if !metadata.is_dir() => Ok(None),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    Ok(None)
                }
                _ => Err(()),
            };
        }
    };
    Ok(Some(Queue {
        entries: decode(&path, &manifest["entries"]).ok_or(())?,
        consumed_draft: manifest["consumed_draft"].as_str().map(str::to_owned),
    }))
}

pub(super) fn preserve_inline(root: &Path, key: &str, entries: &[Entry]) -> Result<(), String> {
    let path = queue_dir(root, key);
    match read_manifest(&path, key) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => save(root, key, entries, None),
        Err(()) => Err(not_saved("the local message queue is unreadable")),
    }
}

pub(super) fn save(
    root: &Path,
    key: &str,
    entries: &[Entry],
    claim: Option<&str>,
) -> Result<(), String> {
    let path = queue_dir(root, key);
    let previous = read_manifest(&path, key)
        .map_err(|()| not_saved("the local message queue is unreadable"))?;
    let claim = claim.or_else(|| previous.as_ref()?.get("consumed_draft")?.as_str());
    fs::create_dir_all(&path).map_err(not_saved)?;
    if !private(root, 0o700) || !private(&root.join("outbox"), 0o700) || !private(&path, 0o700) {
        return Err(not_saved("cannot create private queue storage"));
    }
    let mut retained = HashSet::new();
    let mut manifest =
        json!({"version": 1, "key": key, "entries": encode(&path, entries, &mut retained)?});
    if let Some(claim) = claim {
        manifest["consumed_draft"] = json!(claim);
    }
    let bytes = manifest.to_string();
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(not_saved("the local message queue is full"));
    }
    atomic_write(&path.join("queue.json"), bytes.as_bytes())?;
    prune_blobs(&path, &retained);
    Ok(())
}

fn encode(path: &Path, entries: &[Entry], retained: &mut HashSet<String>) -> Result<Value, String> {
    if !valid(entries) {
        return Err(not_saved("invalid local message queue"));
    }
    let queued = entries
        .iter()
        .map(|entry| {
            let files = write_attachments(path, &entry.attachments, retained)?;
            let mut row = json!({
                "request_id": entry.request_id, "target": entry.target,
                "catalog_key": entry.catalog_key, "draft_key": entry.draft_key, "text": entry.text,
                "attachments": files, "state": entry.state,
            });
            row["delivery_in_composer"] = json!(entry.delivery_in_composer);
            if let Some(queued_at) = entry.queued_at {
                row["queued_at"] = json!(queued_at);
            }
            Ok(row)
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Value::Array(queued))
}

pub(super) fn decode(path: &Path, value: &Value) -> Option<Vec<Entry>> {
    let rows = value.as_array()?;
    if rows.len() > MAX_ENTRIES {
        return None;
    }
    let mut entries = Vec::with_capacity(rows.len());
    let mut attachment_total = 0usize;
    for row in rows {
        let files = row["attachments"].as_array()?;
        // Limit reads as well as the saved queue, even if a damaged manifest
        // repeatedly points at a large blob.
        let listed = files.iter().try_fold(0usize, |sum, file| {
            let size = usize::try_from(file["bytes"].as_u64()?).ok()?;
            sum.checked_add(size)
        })?;
        attachment_total = attachment_total.checked_add(listed)?;
        if attachment_total > MAX_TOTAL_BYTES {
            return None;
        }
        let (attachments, complete) = read_attachments(path, Some(files));
        if !complete {
            return None;
        }
        let state = serde_json::from_value(row["state"].clone()).ok()?;
        let target: Target = serde_json::from_value(row["target"].clone()).ok()?;
        entries.push(Entry {
            delivery_in_composer: row["delivery_in_composer"]
                .as_bool()
                .unwrap_or_else(|| target.name.starts_with("codex/")),
            request_id: row["request_id"].as_str()?.into(),
            queued_at: row["queued_at"].as_f64().and_then(enqueue_time),
            target,
            catalog_key: row["catalog_key"].as_str()?.into(),
            draft_key: row["draft_key"].as_str()?.into(),
            text: row["text"].as_str()?.into(),
            attachments,
            // The write before dispatch is durable. A crash can occur on
            // either side of the native call, so the reserved head stops here.
            state: if state == State::Reserved {
                State::Unknown
            } else {
                state
            },
        });
    }
    valid(&entries).then_some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drafts::{load_once, save_editable, StoredDraft};

    const KEY: &str = "\ncodex/example";
    const ID: &str = "a0000000-0000-4000-8000-000000000001";

    pub(super) struct Scratch(pub(super) PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    pub(super) fn scratch() -> Scratch {
        Scratch(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()))
    }

    fn restore_fixture(root: &Path) -> (Entry, StoredDraft) {
        let editor = StoredDraft {
            draft: crate::attachments::Draft {
                text: "Existing editor".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let entry = Entry {
            request_id: ID.into(),
            queued_at: None,
            delivery_in_composer: true,
            target: Target {
                computer: String::new(),
                name: "codex/example".into(),
                run_id: "run".into(),
                conversation_id: "before-clear".into(),
            },
            catalog_key: "session".into(),
            draft_key: KEY.into(),
            text: "Original [File #1]".into(),
            attachments: vec![Attachment {
                name: "fixture.txt".into(),
                mime: "text/plain".into(),
                reference: "[File #1]".into(),
                bytes: b"original file".as_slice().into(),
            }],
            state: State::Waiting,
        };
        let mut merged = editor.clone();
        merged
            .draft
            .append(&crate::attachments::Draft {
                text: entry.text.clone(),
                attachments: entry.attachments.clone(),
                next_attachment_number: 2,
            })
            .unwrap();
        save_editable(root, KEY, &editor, None).unwrap();
        save(root, KEY, std::slice::from_ref(&entry), None).unwrap();
        (entry, merged)
    }

    #[test]
    fn interrupted_before_restore_commit_leaves_original_waiting_and_editor_unchanged() {
        let root = scratch();
        let (entry, draft) = restore_fixture(&root.0);
        stage_restore(&root.0, KEY, &entry, &draft).unwrap();
        recover_restore(&root.0, KEY).unwrap();
        let (loaded, valid) = load_once(&root.0, KEY);
        assert!(valid);
        assert_eq!(loaded.draft.text, "Existing editor");
        assert_eq!(loaded.outbox, vec![entry]);
    }

    #[test]
    fn restore_reopens_once_after_queue_commit_and_after_editor_install() {
        for install_before_restart in [false, true] {
            let root = scratch();
            let (entry, draft) = restore_fixture(&root.0);
            let bytes = stage_restore(&root.0, KEY, &entry, &draft).unwrap();
            let path = queue_dir(&root.0, KEY);
            atomic_write(&path.join("queue.json"), bytes.as_bytes()).unwrap();
            // Both the scheduler and an older desktop refuse this manifest.
            assert!(load(&root.0, KEY).is_err());
            assert!(save(&root.0, KEY, &[entry], None).is_err());
            if install_before_restart {
                install_restored_editor(&root.0, KEY, &serde_json::from_str(&bytes).unwrap())
                    .unwrap();
            }
            recover_restore(&root.0, KEY).unwrap();
            recover_restore(&root.0, KEY).unwrap();
            let (loaded, valid) = load_once(&root.0, KEY);
            assert!(valid);
            assert!(loaded.outbox.is_empty());
            assert_eq!(loaded.draft, draft.draft);
            let editor: Value =
                serde_json::from_slice(&fs::read(folder(&root.0, KEY).join("draft.json")).unwrap())
                    .unwrap();
            assert_eq!(editor["restored_queue_request"], ID);
        }
    }

    #[test]
    fn only_a_committed_queue_claim_consumes_the_exact_editor_snapshot() {
        let root = scratch();
        let draft = StoredDraft {
            draft: crate::attachments::Draft {
                text: "same".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let entry = Entry {
            request_id: ID.into(),
            queued_at: Some(1_793_000_000.0),
            delivery_in_composer: false,
            target: Target {
                computer: String::new(),
                name: "codex/example".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
            },
            catalog_key: "run:run".into(),
            draft_key: KEY.into(),
            text: draft.draft.text.clone(),
            attachments: Vec::new(),
            state: State::Waiting,
        };
        save_editable(&root.0, KEY, &draft, Some(ID)).unwrap();
        let (loaded, valid) = load_once(&root.0, KEY);
        assert!(valid);
        assert_eq!(loaded.draft.text, "same");
        assert!(loaded.outbox.is_empty());

        save(&root.0, KEY, &[entry], Some(ID)).unwrap();
        let (loaded, valid) = load_once(&root.0, KEY);
        assert!(valid);
        assert_eq!(loaded.outbox[0].request_id, ID);
        assert!(!loaded.outbox[0].delivery_in_composer);
        assert!(loaded.draft.text.is_empty());

        // A later same-text edit is independent, as is an old writer's
        // save, which does not know about the claim.
        save_editable(&root.0, KEY, &draft, None).unwrap();
        let (loaded, valid) = load_once(&root.0, KEY);
        assert!(valid);
        assert_eq!(loaded.draft.text, "same");
        assert_eq!(loaded.outbox[0].request_id, ID);
    }
}
