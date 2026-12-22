//! Public-dispatch admission and bounded data for one pending-before-message
//! operation. None of these decoded values grants a native effect.
use super::*;
use crate::state::{repositories::directory::Directory, storage::native_domain::KindProof};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, io::Read};

pub(in crate::state) const REPLY_BYTES: usize = 1 << 20;
pub(in crate::state) const RAW_BYTES: usize = MAX_JSON;
pub(in crate::state) const ERROR_BYTES: usize = 16 << 10;
// Admission follows the measured costs: text keeps its ordinary limit;
// attachment publication count and decoded bytes have separate bounds.
pub(in crate::state) const PENDING_ATTACHMENTS: usize = 1;
pub(in crate::state) const PENDING_ATTACHMENT_BYTES: usize = 1 << 20;

#[derive(Deserialize)]
struct AttachmentSize<'a> {
    #[serde(borrow)]
    data_base64: Cow<'a, str>,
}

#[derive(Deserialize)]
struct Guard<'a> {
    #[serde(borrow)]
    request_id: Cow<'a, str>,
    #[serde(borrow)]
    expected_run_id: Cow<'a, str>,
    #[serde(default, borrow)]
    expected_conversation_id: Cow<'a, str>,
    #[serde(default, borrow)]
    expected_compaction_id: Cow<'a, str>,
    #[serde(default, borrow)]
    attachments: Vec<AttachmentSize<'a>>,
    #[serde(default)]
    only_when_idle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::state) struct Header {
    pub(in crate::state) dispatch_name: String,
    pub(in crate::state) agent: String,
    pub(in crate::state) request_id: String,
    pub(in crate::state) run: String,
    pub(in crate::state) conversation: String,
    pub(in crate::state) compaction: String,
    pub(in crate::state) raw_len: usize,
    pub(in crate::state) digest: String,
    pub(in crate::state) pending_id: String,
    pub(in crate::state) pending_digest: String,
    pub(in crate::state) machine: String,
}

fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn canonical(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|id| id.to_string() == s)
}
impl Header {
    pub(in crate::state) fn validate(&self) -> Result<()> {
        let bounded = |s: &str, n: usize| s.len() <= n && !s.chars().any(char::is_control);
        if self.raw_len == 0
            || self.raw_len > RAW_BYTES
            || !canonical(&self.request_id)
            || !canonical(&self.pending_id)
            || !hex(&self.digest)
            || !hex(&self.pending_digest)
            || self.dispatch_name.is_empty()
            || !bounded(&self.dispatch_name, 2048)
            || !matches!(self.agent.as_str(), "claude" | "codex" | "kimi")
            || self.run.is_empty()
            || !bounded(&self.run, 128)
            || !bounded(&self.conversation, 2048)
            || !bounded(&self.compaction, 128)
            || !uuid::Uuid::parse_str(&self.machine)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == self.machine)
        {
            return Err("Invalid original Send envelope".into());
        }
        Ok(())
    }

    /// Called once at each end of the transport, never by an owner check.
    pub(in crate::state) fn verify_raw(&self, raw: &[u8]) -> Result<Payload> {
        self.validate()?;
        if raw.len() != self.raw_len || format!("{:x}", Sha256::digest(raw)) != self.digest {
            return Err("Original Send payload length or digest changed".into());
        }
        let payload = Payload::parse(raw)?;
        self.verify_payload(&payload)?;
        Ok(payload)
    }

    pub(in crate::state) fn verify_payload(&self, payload: &Payload) -> Result<()> {
        let r = &payload.request;
        if uuid::Uuid::parse_str(&r.request_id)
            .map_err(|e| e.to_string())?
            .to_string()
            != self.request_id
            || r.expected_run_id != self.run
            || r.expected_conversation_id != self.conversation
            || r.expected_compaction_id != self.compaction
            || !payload.admitted_attachments()
        {
            return Err("Original Send payload and envelope disagree".into());
        }
        Ok(())
    }
}

pub(in crate::state) struct Candidate {
    pub(in crate::state) record: Value,
    pub(in crate::state) header: Header,
    pub(in crate::state) payload: Payload,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::state) enum Reply {
    Submitted {
        receipt: Value,
        analytics: Option<crate::analytics::adapters::DeliveryNotice>,
        index_repair: bool,
    },
    CacheReplay {
        uuid: String,
        version: Value,
        sha256: String,
    },
    Failed {
        message: String,
        analytics: Option<crate::analytics::adapters::DeliveryNotice>,
        index_repair: bool,
    },
}

/// Reserve the exact JSON shape and 24 bytes per refreshed finite f64 (the
/// pinned serde_json formatter's buffer bound). -f64::MAX itself is shorter.
/// Framing is the i32 outcome and u32 byte count; refresh cannot overflow it.
pub(in crate::state) fn check_reply_size(reply: &Reply) -> Result<()> {
    let value = serde_json::to_value(reply).map_err(|e| e.to_string())?;
    let mut bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?.len() + 8;
    let widest = 24usize;
    for timestamp in [&value["receipt"]["submitted_at"], &value["analytics"]["at"]] {
        if timestamp.is_number() {
            bytes += widest.saturating_sub(
                serde_json::to_vec(timestamp)
                    .map_err(|e| e.to_string())?
                    .len(),
            );
        }
    }
    if bytes > REPLY_BYTES {
        return Err("Send reply exceeds 1 MiB".into());
    }
    Ok(())
}

pub(in crate::state) fn file_version(file: &std::fs::File) -> Result<Value> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata().map_err(|e| e.to_string())?;
    Ok(json!([
        m.dev(),
        m.ino(),
        m.mode(),
        m.uid(),
        m.gid(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    ]))
}

fn cached_bytes(
    header: &Header,
    expected: Option<&Value>,
    nonblocking: bool,
) -> Result<Option<(Value, String, Value)>> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = crate::platform::canonical(root())
        .map_err(|e| e.to_string())?
        .join("input_receipts")
        .join(format!("{}.json", header.request_id));
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(_) => {}
    }
    // Intentionally follow symlinks and preserve existing()'s unbounded cache
    // schema/size semantics. No cached body goes through the bounded wire.
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    if nonblocking {
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options.open(path).map_err(|e| e.to_string())?;
    let before = file_version(&file)?;
    if expected.is_some_and(|version| *version != before) {
        return Err("Original cached Send receipt changed".into());
    }
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|e| e.to_string())?;
    if file_version(&file)? != before {
        return Err("Original cached Send receipt changed".into());
    }
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let sha = format!("{:x}", Sha256::digest(text.as_bytes()));
    Ok(Some((before, sha, value)))
}

pub(in crate::state) fn cached(header: &Header) -> Result<Option<Vec<u8>>> {
    // A raced FIFO must not park this keeper with its Root and shared slot.
    let Some((version, sha256, value)) = cached_bytes(header, None, true)? else {
        return Ok(None);
    };
    match existing_value(value, &header.digest, &header.dispatch_name) {
        Existing::Submitted(_) => serde_json::to_vec(&Reply::CacheReplay {
            uuid: header.request_id.clone(),
            version,
            sha256,
        })
        .map(Some)
        .map_err(|e| e.to_string()),
        Existing::Unknown(error) => Err(error),
        Existing::Absent => Err("Original cached Send receipt is unavailable".into()),
    }
}

pub(in crate::state) fn reconcile(header: &Header) -> Result<Option<Value>> {
    let Some((_, _, value)) = cached_bytes(header, None, true)? else {
        return Ok(None);
    };
    match existing_value(value, &header.digest, &header.dispatch_name) {
        Existing::Submitted(value) => Ok(Some(value)),
        Existing::Unknown(_) | Existing::Absent => Ok(None),
    }
}

pub(in crate::state) fn decode(
    header: &Header,
    bytes: &[u8],
    analytics_root: Option<&Path>,
) -> Result<Value> {
    let reply: Reply = serde_json::from_slice(bytes).map_err(|e| uncertain(e.to_string()))?;
    // The caller has settled the original keeper before decoding. A failed
    // registration must request repair even if invalidation failed too and
    // the old cache still claims complete coverage on a coarse clock.
    if analytics_root.is_some() {
        if matches!(
            &reply,
            Reply::Submitted {
                index_repair: true,
                ..
            } | Reply::Failed {
                index_repair: true,
                ..
            }
        ) {
            crate::state::receipt_index::request_migration();
        } else {
            crate::state::receipt_index::request_committed_reconciliation();
        }
    }
    match reply {
        Reply::Submitted {
            receipt, analytics, ..
        } => {
            if let (Some(root), Some(notice)) = (analytics_root, analytics) {
                crate::analytics::adapters::emit_delivery_notice(root, notice);
            }
            Ok(receipt)
        }
        Reply::CacheReplay {
            uuid,
            version,
            sha256,
        } => {
            if uuid != header.request_id {
                return Err(uncertain("Original cached request changed".into()));
            }
            let Some((now, hash, value)) =
                cached_bytes(header, Some(&version), true).map_err(uncertain)?
            else {
                return Err(uncertain("Original cached Send receipt disappeared".into()));
            };
            if now != version || hash != sha256 {
                return Err(uncertain("Original cached Send receipt changed".into()));
            }
            match existing_value(value, &header.digest, &header.dispatch_name) {
                Existing::Submitted(value) => Ok(value),
                Existing::Unknown(error) => Err(uncertain(error)),
                Existing::Absent => Err(uncertain(
                    "Original cached Send receipt is unavailable".into(),
                )),
            }
        }
        Reply::Failed {
            message, analytics, ..
        } => {
            if let (Some(root), Some(notice)) = (analytics_root, analytics) {
                crate::analytics::adapters::emit_delivery_notice(root, notice);
            }
            Err(uncertain(message))
        }
    }
}

/// Fully validated original input, including today's decoded attachment bounds.
pub(in crate::state) struct Payload {
    request: Request,
    files: Vec<Vec<u8>>,
}
impl Payload {
    fn admitted_attachments(&self) -> bool {
        if self.files.len() > PENDING_ATTACHMENTS {
            return false;
        }
        self.files
            .iter()
            .try_fold(0usize, |size, bytes| size.checked_add(bytes.len()))
            .is_some_and(|size| size <= PENDING_ATTACHMENT_BYTES)
    }

    pub(in crate::state) fn parse(raw: &[u8]) -> Result<Self> {
        if raw.len() > RAW_BYTES {
            return Err("message payload exceeds 29 MiB".into());
        }
        let request: Request =
            serde_json::from_slice(raw).map_err(|e| format!("invalid send payload: {e}"))?;
        let files = validate(&request)?;
        Ok(Self { request, files })
    }

    pub(in crate::state) fn files(&self) -> impl Iterator<Item = (&str, &str, &str, &[u8])> {
        self.request
            .attachments
            .iter()
            .zip(&self.files)
            .map(|(a, bytes)| {
                (
                    a.name.as_str(),
                    a.mime.as_str(),
                    a.reference.as_str(),
                    bytes.as_slice(),
                )
            })
    }

    pub(in crate::state) fn terminal_text(&self, paths: &[Value], agent: &str) -> (String, String) {
        let text = attachments::terminal_text(self.request.text.trim(), paths);
        let pasted = if (matches!(agent, "claude" | "kimi") && text.ends_with('\\'))
            || (agent == "codex"
                && text
                    .split_whitespace()
                    .next_back()
                    .is_some_and(|s| s.starts_with('@')))
        {
            format!("{text}\n")
        } else {
            text.clone()
        };
        (text, pasted)
    }

    pub(in crate::state) fn receipt(
        &self,
        header: &Header,
        record: &Value,
        paths: &[Value],
        text: &str,
        at: f64,
    ) -> Value {
        let mut value = json!({"request_id":header.request_id,"name":header.dispatch_name,"run_id":self.request.expected_run_id,
            "conversation_id":string(record,"conversation_id"),"first_message":string(record,"conversation_id").is_empty(),
            "digest":header.digest,"status":"in_progress","submitted_at":at,"submitted_text":text,
            "text":self.request.text.trim(),"attachments":paths,"transport":"terminal"});
        if let Some(target) = session_graph::target_receipt_for_machine(record, &header.machine) {
            value["graph_target"] = target;
        }
        value
    }
}

pub(in crate::state) fn pending_digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

/// Pure metadata rule, deliberately identical to pending_applies readiness.
/// In particular Background work never enters this pending-only lane.
pub(in crate::state) fn ready(record: &Value) -> bool {
    // A malformed group sum must select legacy, never panic in disposition.
    if record["kimi_native_roster"] != true
        && record["subagent_groups"].as_object().is_some_and(|groups| {
            groups
                .values()
                .try_fold(0u64, |sum, group| {
                    sum.checked_add(group["active_count"].as_u64().unwrap_or(0))
                })
                .is_none()
        })
    {
        return false;
    }
    telemetry::settled(record) || first_message_ready(record)
}

/// Nullable native CID correlation never coerces malformed JSON into an
/// unprimed conversation. The retained record still compares its raw value.
pub(in crate::state) fn cid_matches(value: &Value, expected: &str) -> bool {
    match value {
        Value::Null => expected.is_empty(),
        Value::String(cid) => cid == expected,
        _ => false,
    }
}

fn candidate(record: &Value, guard: &Guard<'_>, pending_receipt: &Value) -> bool {
    let pending = &record["pending_settings"];
    let id = string(pending, "request_id");
    crate::state::storage::in_id_layout(record)
        && matches!(string(record, "agent"), "claude" | "codex" | "kimi")
        && !codex_tasks::multiple(record)
        // Codex's unprimed startup-dialog checks and exact Settings walk do
        // not leave the measured margin. Preserve its ordinary send path.
        && (string(record, "agent") != "codex" || !string(record, "conversation_id").is_empty())
        && matches!(string(record, "backend"), "" | "tmux")
        && record["state"] != "archived"
        && record.get("archive_id").is_none()
        && record["creation_pending"] != true
        && record.get("pausing").is_none()
        && (record["conversation_id"].is_null() || record["conversation_id"].is_string())
        && !terminating::pending(record)
        && string(record, "error").is_empty()
        && !resume_input::pending(record)
        && string(record, "expected_id").is_empty()
        && string(record, "requested_id").is_empty()
        && !record
            .get("input_pending_at")
            .and_then(Value::as_f64)
            .is_some_and(|pending| record["last_event_at"].as_f64().unwrap_or(0.0) <= pending)
        && !settings_unconfirmed_metadata(record)
        && ready(record)
        && compact_context::check_continuation(record, &guard.expected_compaction_id).is_ok()
        && string(record, "run_id") == guard.expected_run_id
        && string(record, "conversation_id") == guard.expected_conversation_id
        && pending.is_object()
        && canonical(id)
        && string(pending, "run_id") == guard.expected_run_id
        && cid_matches(&pending["conversation_id"], &guard.expected_conversation_id)
        && pending_receipt["request_id"] == id
        && pending_receipt["status"] == "scheduled"
        && pending_receipt["model"] == pending["model"]
        && pending_receipt["effort"] == pending["effort"]
        && pending_receipt["name"] == pending["receipt_name"]
        && pending_receipt["run_id"] == pending["receipt_run_id"]
        && cid_matches(
            &pending_receipt["conversation_id"],
            &guard.expected_conversation_id,
        )
}

fn read_json(parent: &Directory, name: &str, limit: u64) -> Result<Value> {
    let mut file = parent.read_private(name)?;
    let before = crate::platform::FileIdentity::of(&file).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit
        || before != crate::platform::FileIdentity::of(&file).map_err(|e| e.to_string())?
    {
        return Err("Send disposition metadata changed".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn snapshot(name: &str, raw: &[u8]) -> Option<Candidate> {
    if raw.len() > RAW_BYTES {
        return None;
    }
    let guard: Guard<'_> = serde_json::from_slice(raw).ok()?;
    // This coarse pure gate avoids decoding requests that cannot fit. Exact
    // decoded sizes are checked on the validated Payload before selection.
    if guard.only_when_idle || guard.attachments.len() > PENDING_ATTACHMENTS
        || guard.attachments.iter().any(|attachment| {
            attachment.data_base64.len() > PENDING_ATTACHMENT_BYTES.div_ceil(3) * 4
        })
    {
        return None;
    }
    let request_id = uuid::Uuid::parse_str(&guard.request_id).ok()?.to_string();
    let deferred = session_id::has_deferred(name);
    let selected = session_id::selected();
    // An unselected shared label would refuse this optional read and leave
    // an ambiguity report that overrides Send's later request-guard result.
    let direct = if deferred && selected.as_ref().is_none_or(|route| route.name != name) {
        None
    } else {
        storage::read_metadata(name).ok()
    };
    if direct.as_ref().is_some_and(|r| {
        string(r, "run_id") == guard.expected_run_id
            && string(r, "conversation_id") == guard.expected_conversation_id
            && (string(r, "agent") == "agy" || !r["pending_settings"].is_object() || !ready(r))
    }) {
        return None;
    }
    let mut records = if !deferred && selected.is_some() {
        vec![direct?]
    } else {
        let candidates = labels::candidates_metadata(name).ok()?;
        let mut records = candidates.by_id;
        if candidates.first {
            let first = direct?;
            if !crate::state::storage::in_id_layout(&first) {
                records.push(first);
            }
        }
        records
    };
    records.retain(|r| {
        string(r, "name") == name
            && string(r, "run_id") == guard.expected_run_id
            && string(r, "conversation_id") == guard.expected_conversation_id
    });
    if records.len() != 1 {
        return None;
    }
    let record = records.pop()?;
    // The common zero-pending case performs no proof, receipt or slot work.
    if string(&record, "agent") == "agy" || !record["pending_settings"].is_object() || !ready(&record) {
        return None;
    }
    if !std::fs::symlink_metadata(
        crate::platform::canonical(root())
            .ok()?
            .join("input_receipts")
            .join(format!("{request_id}.json")),
    )
    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    {
        return None;
    }
    let state = Directory::open(&crate::platform::canonical(root()).ok()?).ok()?;
    let inputs = state.child("native-input").ok()?;
    let proof = KindProof::open(&state, &inputs, string(&record, "session_id")).ok()?;
    proof.verify(&state, &inputs).ok()?;
    let receipts = state.child("settings_receipts").ok()?;
    let pending_receipt = read_json(
        &receipts,
        &format!("{}.json", string(&record["pending_settings"], "request_id")),
        storage::ID_RECORD_BYTES,
    )
    .ok()?;
    if !candidate(&record, &guard, &pending_receipt) {
        return None;
    }
    let payload = Payload::parse(raw).ok()?;
    if !payload.admitted_attachments() {
        return None;
    }
    let home = crate::platform::home()?;
    let catalog = Directory::open(
        &crate::platform::canonical(crate::config::config_dir(&home).join("swarm")).ok()?,
    )
    .ok()?;
    let mut file = catalog.read_private("catalog.json").ok()?;
    let before = file_version(&file).ok()?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(128 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 128 * 1024 * 1024 {
        return None;
    }
    if file_version(&file).ok()? != before
        || file_version(&catalog.read_private("catalog.json").ok()?).ok()? != before
    {
        return None;
    }
    let machine = crate::swarm::existing_node_id(&bytes).ok()?;
    let header = Header {
        dispatch_name: name.into(),
        agent: string(&record, "agent").into(),
        request_id,
        run: guard.expected_run_id.into_owned(),
        conversation: guard.expected_conversation_id.into_owned(),
        compaction: guard.expected_compaction_id.into_owned(),
        raw_len: raw.len(),
        digest: format!("{:x}", Sha256::digest(raw)),
        pending_id: string(&record["pending_settings"], "request_id").into(),
        pending_digest: pending_digest(&record["pending_settings"]),
        machine,
    };
    header.validate().ok()?;
    Some(Candidate {
        record,
        header,
        payload,
    })
}

pub(super) fn front(public: &PublicSend, name: &str, raw: &[u8]) -> Option<Result<Value>> {
    let candidate = snapshot(name, raw)?;
    // An unavailable account catalog is knowable before selection/offer.
    // Preserve the ordinary path, including its pre-input-receipt refusal.
    if !effort::pending_catalog_available(&candidate.record) {
        return None;
    }
    effort::front_pending_send(public, candidate, raw)
}

pub(in crate::state) fn uncertain(reason: String) -> String {
    if reason
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("delivery uncertain")
    {
        format!(
            "delivery uncertain{}",
            &reason.trim_start()["delivery uncertain".len()..]
        )
    } else {
        format!("delivery uncertain: {reason}")
    }
}

pub(in crate::state) fn bounded_error(mut reason: String) -> String {
    if reason.len() > ERROR_BYTES {
        let mut end = ERROR_BYTES - 32;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
        reason.push_str("; further diagnostic omitted");
    }
    reason
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_reviewed_core_keeps_delivery_guards_and_exact_native_task_routing() {
        // Combined with #2055: the original core body's two atomic receipt
        // writes became receipt_index::persist. Batch 7 adds, besides that,
        // only these PRs' own lines: Claude's native proof (#2092, zerus-iitw8),
        // its lock-free proof window and typing marker (#2119, #2124,
        // zerus-iitw8.4-.8), Clear input's pending request id (#2110,
        // zerus-wkj9l.5) and the original receipt's persist (#2077,
        // zerus-a4mub.4). PR #2195 (zerus-cdhjm.3) adds Kimi's pre-send
        // compaction reservation, wait, identity recheck and receipt diagnostics.
        // Pin the complete resulting core, including ordinary delivery guards.
        // Native multi-task Codex adds a request-reserved exact-thread queue
        // branch. Its real native test pins one offer and original UUID dedup;
        // this seal also covers the retained single-conversation PTY path.
        let source = include_str!("../input.rs");
        let body = source
            .split_once("fn submit_core(")
            .unwrap()
            .1
            .split_once("/// Codex on Windows reads console key events")
            .unwrap()
            .0;
        // Teams adds only its typed pre-input refusal witness here. Undo
        // those four exact, uniquely present edits before checking main's
        // 9875d263b core (including pre-send compaction); changing or dropping
        // any gate also fails this guard. before_input owns the common
        // post-publication refusal persistence for both kinds of gate.
        let mut original = format!("fn submit_core({body}");
        // Project the exact Queue wait and Qwen focus, delivery and leftover
        // guards back to their upstream forms before applying the existing seal.
        for (now, before) in [
            (r#"        let native_wait = (mode == SendMode::DesktopNativeAccept && waiting)
            || mode.waits_for_previous_input(name, &gate);
"#, r#"        let native_wait = mode == SendMode::DesktopNativeAccept
            && (waiting || matches!(gate, Gate::PendingInput(_)));
"#),
            (r#"    if let Err(gate) = mode.check_send_gate(&record) {
        // Only an admitted ordinary send may refocus. Readiness probes,
        // terminal actions and approval routing must stay observation-only.
        let restore = cfg!(windows) && mode == SendMode::Ordinary && !typed
            && matches!(origin, Origin::Person | Origin::Held)
            && matches!(gate, Gate::Waiting { dialog: None, .. })
            && record["agent"] == "qwen" && request.expected_compaction_id.is_empty();
        let Some(row) = restore.then(|| qwen::unfocused_prompt(&record, backend::current())).flatten() else {
            return Err(gated(typed, gate));
        };
        if retain_refusal {
            refusal::prepare(&witness(String::new(), false, None)).map_err(unknown)?;
        }
        typed = true;
        qwen::restore_focus(&record, backend::current(), row).map_err(unknown)?;
        let current = checked_record_gate(name, &request, &mut process, mode).map_err(|gate| gated(typed, gate))?;
        if qwen::binding(&current) != qwen::binding(&record) || !qwen::focus_eligible(&current) {
            return Err(unknown("Qwen changed while refocusing. Nothing was pasted.".into()));
        }
        mode.check_send_gate(&current).map_err(|gate| gated(typed, gate))?;
        record = current;
    }
"#, "    mode.check_send_gate(&record).map_err(|gate| gated(typed, gate))?;\n"),
            (r#"    let qwen_send = agent == "qwen";
    if qwen_send {
        receipt["qwen_binding"] = qwen::binding(&record);
    }
"#, ""),
            (r#"    if qwen_send {
        record["qwen_input_request"] = json!(request_id);
    }
"#, ""),
            ("    let native = qwen_send || settle::applies(string(&record, \"agent\"));\n", "    let native = settle::applies(string(&record, \"agent\"));\n"),
            ("    let mut transcript = (!qwen_send && native).then(|| settle::Transcript::of(&record)).flatten();\n", "    let mut transcript = native.then(|| settle::Transcript::of(&record)).flatten();\n"),
            (r#"                if qwen_send {
                    return Err("Qwen's composer could not be verified empty right before the paste".into());
                }
"#, ""),
            (r#"        if qwen_send {
            checked_terminal(&record, true)?;
        }
"#, ""),
            (r#"        if qwen_send {
            receipt["qwen_pasted_at"] = json!(pasted_at);
            receipt_index::persist(&receipt_path, &receipt)?;
        }
"#, ""),
            (r#"                    if qwen_send {
                        return "Qwen did not show the complete pasted message; no Enter was pressed".to_string();
                    }
"#, ""),
            (r#"        if qwen_send && !qwen::still_pasted(&record, terminal, &pasted) {
            return Err("Qwen's composer changed after the paste; no Enter was pressed".into());
        }
"#, ""),
            (r#"        if qwen_send {
            receipt["qwen_enter_at"] = json!(enter_at);
            receipt_index::persist(&receipt_path, &receipt)?;
        }
"#, ""),
            (r#"        if qwen_send {
            if let Some(accepted) = qwen::submitted(&receipt_path) {
                end_typing(name, &record, &request_id, submitted_at, true);
                crate::analytics::adapters::delivery(&root, &record, &accepted, crate::analytics::adapters::Delivery::Submitted);
                return Ok(accepted);
            }
        }
"#, ""),
            ("        if !qwen_send && pasted_draft.is_none() && error.contains(\"no Enter was pressed\") {\n", "        if pasted_draft.is_none() && error.contains(\"no Enter was pressed\") {\n"),
            (r#"        if qwen_send {
            if receipt["qwen_pasted_at"].is_number() {
                if let Some(hash) = qwen::remaining_draft(name, &receipt, terminal, &pasted) {
                    record_unsent_paste(name, &receipt_path, &mut receipt, &request_id, &hash);
                }
            }
        } else if let Some(hash) = &pasted_draft {
"#, "        if let Some(hash) = &pasted_draft {\n"),
            (r#"    if qwen_send {
        drop(guard.take());
        qwen::wait(&receipt_path, deadline);
        let _guard = lock(None).map_err(unknown)?;
        let accepted = qwen::submitted(&receipt_path);
        end_typing(name, &record, &request_id, submitted_at, accepted.is_some());
        if let Some(accepted) = accepted {
            crate::analytics::adapters::delivery(&root, &record, &accepted, crate::analytics::adapters::Delivery::Submitted);
            return Ok(accepted);
        }
        if let Some(hash) = qwen::remaining_draft(name, &receipt, terminal, &pasted) {
            if pasted_draft.as_deref() == Some(hash.as_str()) {
                record_unsent_paste(name, &receipt_path, &mut receipt, &request_id, &hash);
            }
        }
        return Err(uncertain(&mut receipt, qwen::UNCERTAIN.into(), None));
    }
"#, ""),
            (r#"    if record["agent"] == "qwen" {
        return Err(qwen::WAITING.into());
    }
"#, ""),
        ] {
            assert_eq!(original.matches(now).count(), 1, "{now}");
            original = original.replacen(now, before, 1);
        }
        // Cursor has its own request-bound ACP route. Project away only this
        // exact provider branch; the reviewed terminal route remains identical.
        let cursor_route = r#"    // A shared label is resolved by the request's exact identities in the
    // input gate. Probing metadata earlier records a final ambiguity even
    // when the gate can select one holder or return a stale-send receipt.
    // Cursor still rechecks the target under its own lock before enqueueing.
    if record["agent"] == "cursor" {
        drop(guard.take());
        let mut admission = || {
            check_namespace_request(name, &request, &mut process)?;
            let record = checked_record_gate(name, &request, &mut process, mode)
                .map_err(|gate| gate.reason())?;
            match origin {
                Origin::Recovery(id) => recovery::check_submission(&record, id)?,
                Origin::KeepWarm(id) => keep_warm::check_submission(&record, id)?,
                _ => {}
            }
            if let Some(admit) = admit { admit()?; }
            Ok(())
        };
        return cursor::send(name, input, &mut admission).map_err(unknown);
    }
"#;
        assert_eq!(original.matches(cursor_route).count(), 1);
        assert!(original.split_once(cursor_route).unwrap().0.ends_with(
            "    let record = checked_record_gate(name, &request, &mut process, mode).map_err(|gate| gated(typed, gate))?;\n"
        ));
        original = original.replacen(cursor_route, "", 1);
        // Project only the exact additional Clear checks and scoped receipt
        // fields away before checking the pre-existing input body's seal.
        for addition in [
            "    let codex = clear_context::send::ENABLED && agent == \"codex\";\n",
            r#"    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let ProcessCheck::Fresh(input) = &process {
        receipt["fresh_clear_id"] = json!(input.clear.id);
        receipt["conversation_id"] = json!("");
        clear_context::send::reserve(&mut record, &request_id);
    }
"#,
            r#"            if codex {
                clear_context::send::check(&read(name)?)?;
            }
"#,
            r#"        if codex && !process.fresh_clear() {
            clear_context::send::check(&read(name)?)?;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let ProcessCheck::Fresh(input) = &process {
            if !input.ready(&read(name)?) || !admit.is_some_and(|check| check().is_ok()) {
                return Err(clear_context::send::WAIT.into());
            }
        }
"#,
            r#"        if codex && !process.fresh_clear() && clear_context::send::pending(&read(name)?) {
            return Err(clear_context::send::WAIT.into());
        }
"#,
            r#"        if process.fresh_clear() && !admit.is_some_and(|check| check().is_ok()) {
            return Err("The native desktop fresh-send authority expired before Enter".into());
        }
"#,
        ] {
            assert_eq!(original.matches(addition).count(), 1);
            original = original.replacen(addition, "", 1);
        }
        for (now, before) in [
            ("if let Some(target) = (!process.fresh_clear()).then(|| session_graph::target_receipt(&record)).flatten() {",
             "if let Some(target) = session_graph::target_receipt(&record) {"),
            ("let codex_activity = (matches!(origin, Origin::Person) && !process.fresh_clear())",
             "let codex_activity = matches!(origin, Origin::Person)"),
            (r#"            if process.fresh_clear() {
                receipt["fresh_clear_entered"] = json!(true);
            } else {
                receipt["status"] = json!("submitted");
            }"#, r#"            receipt["status"] = json!("submitted");"#),
            (r#"        if !process.fresh_clear() {
            crate::analytics::adapters::delivery(&root, &record, receipt, crate::analytics::adapters::Delivery::Uncertain);
        }"#, r#"        crate::analytics::adapters::delivery(&root, &record, receipt, crate::analytics::adapters::Delivery::Uncertain);"#),
            (r#"    if !process.fresh_clear() {
        crate::analytics::adapters::delivery(&root, &record, &receipt, crate::analytics::adapters::Delivery::Submitted);
    }"#, r#"    crate::analytics::adapters::delivery(&root, &record, &receipt, crate::analytics::adapters::Delivery::Submitted);"#),
        ] {
            assert_eq!(original.matches(now).count(), 1);
            original = original.replacen(now, before, 1);
        }
        // Restore the two original exhaustive arms before the earlier
        // technical-review projection checks them by their exact spelling.
        let local_origin = "Origin::Person | Origin::NamespaceLocal | Origin::Answer";
        assert_eq!(original.matches(local_origin).count(), 2);
        original = original.replace(local_origin, "Origin::Person | Origin::Answer");
        // The opt-in route and the passive Codex Activity witness contribute
        // only these additions. The ordinary delivery body retains its seal.
        for addition in [
            "        native_accept: mode == SendMode::DesktopNativeAccept,\n",
            r#"    if prior_refusal && matches!(mode, SendMode::DesktopNativeAccept | SendMode::DesktopOutbox)
        && matches!(agent, "claude" | "kimi")
    {
        receipt["terminal_native_after_refusal"] = json!(true);
    }
"#,
            "        let native_wait = mode == SendMode::DesktopNativeAccept\n            && (waiting || matches!(gate, Gate::PendingInput(_)));\n",
            "        witness.idle_refusal |= native_wait;\n",
            r#"    let kimi_turn_floor = if agent == "kimi" && mode == SendMode::DesktopNativeAccept {
        match acceptance::kimi_outbox_floor(&record) {
            Some(floor) => Some(floor),
            None => {
                cleanup();
                return Err(gated(typed, Gate::Waiting {
                    reason: "Kimi's earlier native turn could not be confirmed".into(),
                    dialog: None,
                }));
            }
        }
    } else {
        None
    };
"#,
            "    if let Some(floor) = kimi_turn_floor {\n        receipt[\"kimi_outbox\"] = json!(true);\n        receipt[\"kimi_activity_binding\"] = json!(true);\n        receipt[\"kimi_turn_floor\"] = json!(floor);\n    }\n",
            "    if receipt[\"kimi_outbox\"] == true {\n        record[\"input_pending_kimi_outbox\"] = json!(request_id);\n    }\n",
            "        if string(&record, \"agent\") == \"kimi\" && mode == SendMode::DesktopNativeAccept {\n            mode.check_send_gate(&record).map_err(Gate::reason)?;\n        }\n",
            "    let previous_codex_input = journal::codex_busy::previous_input(&record, &receipt);\n",
            r#"        let codex_activity = matches!(origin, Origin::Person)
            .then(|| acceptance::codex_terminal::BeforeEnter::capture(&record))
            .flatten();
        let cutoff = now();
        let mut deferred = codex_activity.as_ref().and_then(|witness| witness.deferred(cutoff));
        let fenced = string(&record, "agent") == "codex"
            && journal::codex_busy::fence_before_enter(
                &record, &receipt, cutoff, deferred.as_ref(), previous_codex_input.as_ref(),
            )
                .unwrap_or(false);
        let enter_clock = std::time::Instant::now();
        let enter_at = now();
        if let Some(witness) = &mut deferred {
            witness.enter_at = enter_at;
        }
"#,
            "    let mut codex_append = None;\n",
            r#"            if let Some(mut witness) = codex_activity {
                if let Some(turn) = witness.turn_after(enter_at, enter_clock) {
                    receipt["codex_terminal_turn_id"] = turn;
                } else if let Some(turn) = witness.active_turn().filter(|_| fenced).cloned() {
                    codex_append = Some((witness, turn, enter_at, enter_clock));
                }
            }
"#,
            r#"            if codex_append.is_some() && !deferred.as_ref().is_some_and(|witness| {
                journal::codex_busy::remember(&record, &receipt, witness).unwrap_or(false)
            }) {
                codex_append = None;
            }
"#,
            r#"    if let Some((witness, turn, enter_at, enter_clock)) = codex_append {
        // Codex's prompt hook takes Root before the in-turn user row appears.
        // The submitted receipt is durable. The match only groups Activity.
        drop(guard.take());
        if let Some(append_at) = witness.append_after(&text, enter_at, enter_clock) {
            let _ = journal::codex_busy::record_match(&record, &receipt, &turn, enter_at, append_at);
        }
    }
"#,
        ] {
            assert_eq!(original.matches(addition).count(), 1, "native terminal route changed");
            original = original.replacen(addition, "", 1);
        }
        // Check the exact later admissions before projecting back to the
        // original body. The pending-settings refusal stays before any key,
        // and the ordered decision stays immediately before queue preparation.
        for (current, previous) in [
            // Only a question reply with its own admission check can join
            // ordinary sends here. Recheck it after the capability probes.
            (
                "        if matches!(origin, Origin::Answer) {\n            receipt[\"codex_answer\"] = json!(true);\n        }\n",
                "",
            ),
            (
                r#"        let answer = admit.filter(|_| matches!(origin, Origin::Answer) && mode == SendMode::CodexQueue);
        if !matches!(origin, Origin::Person) && answer.is_none() {"#,
                "        if !matches!(origin, Origin::Person) {",
            ),
            (
                r#"        let prepared = codex_queue::Queue::prepare(&record, &text, mode == SendMode::CodexQueue)
            .map_err(|e| if mode == SendMode::CodexQueue && answer.is_none() { gated(typed, Gate::NotIdle) } else { refused(typed, e) })?;
        if let Some(check) = answer {
            check().map_err(|e| refused(typed, e))?;
        }
        Some(prepared)"#,
                r#"        Some(codex_queue::Queue::prepare(&record, &text, mode == SendMode::CodexQueue)
            .map_err(|e| if mode == SendMode::CodexQueue { gated(typed, Gate::NotIdle) } else { refused(typed, e) })?)"#,
            ),
            (
                r#"    if matches!(origin, Origin::TechnicalReview) && effort::pending_applies(&record) {
        return Err(refused(typed, "Review notice withheld while settings are pending.".into()));
    }
    if matches!(origin, Origin::Answer) && effort::pending_applies(&record) {
"#,
                "    if matches!(origin, Origin::Answer) && effort::pending_applies(&record) {\n",
            ),
            (
                "        Origin::Person | Origin::Answer | Origin::TechnicalReview => {}\n",
                "        Origin::Person | Origin::Answer => {}\n",
            ),
            (
                "        Origin::Person | Origin::Answer | Origin::TechnicalReview => Ok(()),\n",
                "        Origin::Person | Origin::Answer => Ok(()),\n",
            ),
            (
                r#"    let terminal = backend::current();
    // The original input lock still protects this decision from another
    // Desktop Send. A matching duplicate returned its receipt before here.
    let mode = if mode == SendMode::CodexOrderedTurn {
        if codex_tasks::multiple(&record) {
            return Err(refused(typed, "Codex task bindings changed before the ordered Send".into()));
        }
        match codex_queue::has_earlier(&record) {
            Ok(true) => SendMode::CodexQueue,
            Ok(false) => SendMode::CodexOrderedTurn,
            Err(_) => return Err(gated(typed, Gate::NotIdle)),
        }
    } else { mode };
    let mut queue = if mode == SendMode::CodexQueue || codex_tasks::multiple(&record) {
"#,
                r#"    let terminal = backend::current();
    let mut queue = if mode == SendMode::CodexQueue || codex_tasks::multiple(&record) {
"#,
            ),
        ] {
            assert_eq!(original.matches(current).count(), 1, "{current}");
            original = original.replacen(current, previous, 1);
        }
        let retained_admission = r#"    let (existing, prior_refusal) =
        refusal::admit(&receipt_path, &digest, name, &request_id, &request, retain_refusal);
    match existing {"#;
        assert_eq!(original.matches(retained_admission).count(), 1);
        original = original.replacen(retained_admission,
            "    match refusal::admit(&receipt_path, &digest, name, &request_id, &request, retain_refusal) {", 1);
        assert_eq!(original.matches("mode.check_send_gate(").count(), 3);
        original = original.replace("mode.check_send_gate(", "checked_send_gate(");
        for (new, prior) in [
            (r#"Some(codex_queue::Queue::prepare(&record, &text, mode == SendMode::CodexQueue)
            .map_err(|e| if mode == SendMode::CodexQueue { gated(typed, Gate::NotIdle) } else { refused(typed, e) })?)"#,
             "Some(codex_queue::Queue::prepare(&record, &text).map_err(|e| refused(typed, e))?)"),
            ("mode == SendMode::CodexQueue || codex_tasks::multiple(&record)", "codex_tasks::multiple(&record)"),
            ("    if mode == SendMode::CodexQueue { receipt[\"codex_outbox\"] = json!(true); }\n", ""),
        ] {
            assert_eq!(original.matches(new).count(), 1);
            original = original.replace(new, prior);
        }
        // Codex queue receipts now also retain their exact native client ID.
        let client_id = r#"            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if mode == SendMode::CodexQueue {
                if let Some(client_id) = queue.client_id(&id) { receipt["codex_client_id"] = json!(client_id); }
            }
"#;
        assert_eq!(original.matches(client_id).count(), 1);
        original = original.replacen(client_id, "", 1);
        // Desktop's outbox can verify an empty interrupted Codex prompt. The
        // ordinary and Team entry points continue to use their own idle guard.
        for (new, prior, count) in [
            ("    mode: SendMode,\n", "    terminal_outcome: bool,\n", 1),
            ("    let terminal_outcome = mode == SendMode::TerminalOutcome;\n", "", 1),
            ("checked_record_gate(name, &request, &mut process, mode)", "checked_record_gate(name, &request, &mut process)", 2),
            ("checked_record_gate(name,&request,&mut process,mode)", "checked_record_gate(name,&request,&mut process)", 1),
            ("!mode.idle_input_ready(&read(name)?)", "!idle_reminder_ready(&read(name)?)", 2),
        ] {
            assert_eq!(original.matches(new).count(), count, "interrupted outbox guard changed");
            original = original.replace(new, prior);
        }
        // Namespace checks also scope acknowledgement replay under Root.
        let namespace_guard =
            "    check_namespace_request(name, &request, &mut process).map_err(unknown)?;\n";
        assert_eq!(original.matches(namespace_guard).count(), 1);
        original = original.replacen(namespace_guard, "", 1);
        let namespace_recheck = "        recheck_namespace_target(name, &request, &process)?;\n";
        assert_eq!(original.matches(namespace_recheck).count(), 2);
        original = original.replace(namespace_recheck, "");
        // The ordinary launch proof now covers Linux and macOS (#3158).
        // Keep the entire composer, receipt and Enter seal unchanged.
        for (new, prior) in [
            ("    mut process: ProcessCheck,\n", ""),
            (r#"    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(process, ProcessCheck::Verify)
        && (request.only_when_idle || !request.expected_compaction_id.is_empty())
    {
        return Err(refused(typed, "Verified send accepts only an ordinary message".into()));
    }
"#, ""),
            ("    let record = checked_record_gate(name, &request, &mut process)", "    let record = checked_record_gate(name, &request)"),
            ("    if let Err(gate) = checked_record_gate(name, &request, &mut process)", "    if let Err(gate) = checked_record_gate(name, &request)"),
            ("        record = checked_record_gate(name,&request,&mut process)", "        record = checked_record_gate(name,&request)"),
            (r#"        if process.pinned() {
            checked_terminal(&record, true)?;
            if !process.recheck(&record) {
                return Err("agent changed before paste".into());
            }
        }
"#, ""),
            ("        if !process.recheck(&record) || !matches(&record, panes_of(&live()?, &record)) {", "        if !process_alive(&record) || !matches(&record, panes_of(&live()?, &record)) {"),
            (r#"        if process.pinned() && !process.recheck(&record) {
            return Err("agent changed after paste".into());
        }
"#, ""),
        ] {
            assert_eq!(original.matches(new).count(), 1, "native readiness projection changed");
            original = original.replacen(new, prior, 1);
        }
        // Desktop's guarded wait distinguishes a known busy refusal from
        // other pre-input refusals. Keep the original submission seal.
        for (guarded, prior) in [
            ("        idle_refusal: false,\n", ""),
            ("        let idle_refusal = matches!(gate, Gate::NotIdle);\n", ""),
            (r#"        let mut witness = witness(gate.reason(), waiting, dialog);
        witness.idle_refusal = idle_refusal;
        remember_send_refusal(typed, witness, retain_refusal, terminal_outcome)
"#, "        remember_send_refusal(typed, witness(gate.reason(), waiting, dialog), retain_refusal, terminal_outcome)\n"),
        ] {
            assert_eq!(original.matches(guarded).count(), 1, "guarded wait projection changed");
            original = original.replacen(guarded, prior, 1);
        }
        // The public send's durable negative adds only a retention parameter
        // and routes the same two live witnesses through its publisher. Exact
        // negative retries re-enter the guards and retire before settings input. Keep
        // the previous complete core hash and all delivery guards unchanged.
        // The final Enter fence adds only this fresh-record check after the
        // unlocked settle. The actual-CLI interleaving test pins its behavior.
        // zerus-33caz hands the settle and its Enter fence the exact pasted
        // text, against which a composer taller than its view is proved.
        // zerus-7cq23 adds only Claude's empty-composer read right before the
        // paste; a composer found holding text fails the send as uncertain.
        // zerus-oz7cz keeps that read's own frame as its evidence and waits
        // for a moving frame without the lock, rechecking its marker after.
        // zerus-szz00 adds only Claude's send gate before pending settings.
        for (retained, previous) in [
            (r#"    // zerus-szz00: Claude's send gate, its short-pane refusal included, comes
    // before any pending settings key too; the gate after them stays.
    if effort::pending_applies(&record) && settle::applies(string(&record, "agent")) {
        checked_send_gate(&record).map_err(|gate| gated(typed, gate))?;
    }
"#, ""),
            (r#"        // zerus-7cq23: a person can type into the terminal after the gate read
        // the composer empty, and Claude keeps such text out of view above a
        // paste taller than its view. Read it empty again right before the
        // paste. The receipt is published, so this send is then uncertain,
        // with nothing pasted and the person's text left as it is.
        // zerus-oz7cz: a frame that moves while it is read is waited for
        // without the state lock, then read once more under it with this
        // send's marker checked again. A refusal's evidence is its own frame.
        if native {
            let mut before = settle::before_paste(terminal, &claim);
            if matches!(before, settle::Before::Moving) {
                guard = None;
                settle::hold_still(terminal, &claim);
                guard = writer_until(deadline)?;
                if guard.is_none() {
                    return Err("the state lock stayed busy until the window ended; nothing was pasted".into());
                }
                let current = read(name)?;
                if !typing_ours(&current, &request_id, string(&record, "run_id")) {
                    return Err("the session changed right before the paste; nothing was pasted".into());
                }
                terminating::check_mutation(&current)?;
                before = settle::before_paste(terminal, &claim);
            }
            if let Some((error, composer)) = before.refused() {
                residue = composer.or_else(|| settle::residue(terminal, &claim));
                return Err(error.into());
            }
        }
"#, ""),
            ("settle::settle(terminal, &claim, &pasted, deadline)", "settle::settle(terminal, &claim, deadline)"),
            ("settle::still(terminal, &claim, &pasted, &shown)", "settle::still(terminal, &claim, &shown)"),
            ("                let current = read(name)?;\n                if !typing_ours(&current, &request_id, string(&record, \"run_id\")) {", "                if !typing_ours(&read(name)?, &request_id, string(&record, \"run_id\")) {"),
            ("                // Root was released during settle: only this fresh record can\n                // fence the remaining Enter. Keep the writer through the key.\n                terminating::check_mutation(&current)?;\n", ""),
            ("match refusal::admit(&receipt_path, &digest, name, &request_id, &request, retain_refusal)", "match existing(&receipt_path, &digest, name)"),
            ("// From here no possible-input receipt existed for this ID.", "// From here no receipt existed for this ID."),
            ("    if retain_refusal && typed { refusal::prepare(&witness(String::new(), false, None)).map_err(unknown)?; }\n", ""),
            ("    origin: Origin,\n    retain_refusal: bool,\n", "    origin: Origin,\n"),
            ("remember_send_refusal(typed, witness(reason, false, None), retain_refusal, terminal_outcome)", "before_input(typed, witness(reason, false, None))"),
            ("remember_send_refusal(typed, witness(gate.reason(), waiting, dialog), retain_refusal, terminal_outcome)", "before_input(typed, witness(gate.reason(), waiting, dialog))"),
            ("    terminal_outcome: bool,\n", ""),
            ("    if terminal_outcome {\n        if let Some(value) = outcome::duplicate(&root, name, &request, &digest) {\n            return Err(Failure::TerminalRefusal(value));\n        }\n    }\n", ""),
        ] {
            assert_eq!(original.matches(retained).count(), 1, "refusal retention projection changed");
            original = original.replacen(retained, previous, 1);
        }
        for (teams, main) in [
            (r###"    let witness = |reason: String, waiting: bool, dialog: Option<&'static str>| NotOffered {
        request_id: request_id.clone(),
        name: name.to_owned(),
        run_id: request.expected_run_id.clone(),
        conversation_id: request.expected_conversation_id.clone(),
        digest: digest.clone(),
        receipts: receipt_path.clone(),
        reason,
        waiting,
        dialog,
    };
    let refused = |typed: bool, reason: String| before_input(typed, witness(reason, false, None));
    // The terminal gate's own refusal keeps its cause.
    let gated = |typed: bool, gate: Gate| {
        let waiting = matches!(gate, Gate::Waiting { .. });
        let dialog = gate.dialog().map(|d| d.name());
        before_input(typed, witness(gate.reason(), waiting, dialog))
    };
    let record = checked_record_gate(name, &request).map_err(|gate| gated(typed, gate))?;
"###, r###"    let refused = |typed: bool, reason: String| {
        let reason = if typed { kimi_expiry::refused(&receipt_path, reason) } else { reason };
        before_input(
            typed,
            NotOffered {
                request_id: request_id.clone(),
                name: name.to_owned(),
                run_id: request.expected_run_id.clone(),
                conversation_id: request.expected_conversation_id.clone(),
                digest: digest.clone(),
                receipts: receipt_path.clone(),
                reason,
            },
        )
    };
    let record = checked_record(name, &request).map_err(|e| refused(typed, e))?;
"###),
            (r###"    checked_send_gate(&record).map_err(|gate| gated(typed, gate))?;
"###, r###"    checked_send_terminal(&record).map_err(|e| refused(typed, e))?;
"###),
            (r###"    if let Err(gate) = checked_record_gate(name, &request).and_then(|r| checked_send_gate(&r)) {
        cleanup();
        return Err(gated(typed, gate));
    }
"###, r###"    if let Err(error) = checked_record(name, &request).and_then(|r| checked_send_terminal(&r)) {
        cleanup();
        return Err(refused(typed, error));
    }
"###),
            (r###"        record = checked_record_gate(name,&request).map_err(|gate| gated(typed,gate))?;
        checked_send_gate(&record).map_err(|gate| gated(typed,gate))?;
"###, r###"        record = checked_record(name,&request).map_err(|e| refused(typed,e))?;
        checked_send_terminal(&record).map_err(|e| refused(typed,e))?;
"###),
        ] {
            assert_eq!(original.matches(teams).count(), 1, "Teams gate projection changed");
            original = original.replacen(teams, main, 1);
        }
        // Teams inbox reminders skip compaction and recheck idleness before
        // paste and Enter. Require each exact opt-in change before checking
        // the original ordinary-send body against its retained seal.
        for (reminder, ordinary) in [
            (
                "    let decision = (!request.only_when_idle && matches!(origin, Origin::Person) && request.expected_compaction_id.is_empty())\n",
                "    let decision = (matches!(origin, Origin::Person) && request.expected_compaction_id.is_empty())\n",
            ),
            (
                r#"        if request.only_when_idle && !idle_reminder_ready(&read(name)?) {
            return Err("The agent began work before the team reminder could be pasted.".into());
        }
"#,
                "",
            ),
            (
                r#"        if request.only_when_idle && !idle_reminder_ready(&read(name)?) {
            return Err("The agent began work before the team reminder could be submitted.".into());
        }
"#,
                "",
            ),
        ] {
            assert_eq!(original.matches(reminder).count(), 1, "{reminder}");
            original = original.replacen(reminder, ordinary, 1);
        }
        // wvzyk adds original receipt/text fences and a request-bound native
        // ordering snapshot. Project only those metadata additions away;
        // the original body seal, admission and native keys stay unchanged.
        let context_binding = "    acceptance::bind_native_context(&mut record, &receipt);\n";
        assert_eq!(original.matches(context_binding).count(), 1);
        original = original.replacen(context_binding, "", 1);
        let acceptance_fences = r###"    record["input_pending_digest"] = receipt["digest"].clone();
    record["input_pending_text_sha256"] = json!(format!("{:x}", Sha256::digest(string(&receipt, "submitted_text").as_bytes())));
"###;
        assert_eq!(original.matches(acceptance_fences).count(), 1);
        original = original.replacen(acceptance_fences, "", 1);
        // zerus-46l1q ends the person turn at every receipt: project that one
        // metadata addition away; the original body seal stays unchanged.
        let person_turn = "    // Any input from anyone ends the person turn; the person's own next\n    // message starts a new one at its own prompt (zerus-46l1q).\n    super::person_turn::end(&mut record);\n";
        assert_eq!(original.matches(person_turn).count(), 1);
        original = original.replacen(person_turn, "", 1);
        // zerus-46l1q review R3-1: Claude's proof also records the exact row
        // it saw; project that addition back to the reviewed lines.
        for (witnessed, reviewed) in [
            ("settle::confirm_witnessed(terminal", "settle::confirm(terminal"),
            (
                "matches!(proof, Ok((proof, _)) if proof.recorded())",
                "matches!(proof, Ok(proof) if proof.recorded())",
            ),
            ("            Ok((proof, witnessed)) => {\n", "            Ok(proof) => {\n"),
            (
                "                // The exact native input this send saw (zerus-46l1q, R3-1).\n                if !witnessed.is_null() {\n                    receipt[\"native_input\"] = witnessed;\n                }\n",
                "",
            ),
        ] {
            assert_eq!(original.matches(witnessed).count(), 1, "{witnessed}");
            original = original.replacen(witnessed, reviewed, 1);
        }
        let claude_outbox = r#"    if agent == "claude" && request.only_when_idle {
        receipt["claude_outbox"] = json!(true);
    }
"#;
        assert_eq!(original.matches(claude_outbox).count(), 1);
        original = original.replacen(claude_outbox, "", 1);
        // zerus-36zyb stores the Enter window on uncertain Claude outbox
        // receipts. Project only those metadata writes away. The original
        // terminal send and live proof stay covered by the body seal.
        for metadata in [
            r#"    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut claude_outbox_window = None;
"#,
            r#"        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if receipt["claude_outbox"] == true {
            // Put the existing monotonic proof deadline on Claude's clock
            // using the wall-clock observation taken at this Enter.
            claude_outbox_window = deadline.checked_duration_since(enter_clock)
                .map(|remaining| (enter_at, enter_at + remaining.as_secs_f64()));
        }
"#,
            r#"                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if let Some(anchor) = claude_outbox_window.and_then(|(enter_at, deadline_at)| {
                    transcript.as_ref()?.outbox_anchor(enter_at, deadline_at)
                }) {
                    receipt["claude_outbox_transcript"] = anchor;
                }
"#,
        ] {
            assert_eq!(original.matches(metadata).count(), 1);
            original = original.replacen(metadata, "", 1);
        }
        let uncertain_reason = "settle::NO_SUBMISSION.into()";
        assert_eq!(original.matches(uncertain_reason).count(), 1);
        original = original.replacen(
            uncertain_reason,
            r#""Claude recorded no submission of this message".into()"#,
            1,
        );
        // zerus-46l1q review D2: a writer at the person's request checks it
        // under Root before anything is typed; project that addition away.
        let admit = "    admit: Option<&dyn Fn() -> std::result::Result<(), String>>,\n";
        assert_eq!(original.matches(admit).count(), 1);
        original = original.replacen(admit, "", 1);
        let admitted = "    // A writer acting at the person's request checks it here, under Root and\n    // before anything is typed (zerus-46l1q, review D2): every revocation\n    // comes before this send's admission (nothing is sent) or after it.\n    if let Some(Err(why)) = admit.map(|admit| admit()) {\n        return Err(refused(typed, why));\n    }\n";
        assert_eq!(original.matches(admitted).count(), 1);
        original = original.replacen(admitted, "", 1);
        // zerus-46l1q review R3-2: a debug-only pause under Root, for the
        // lock-order test; project it away.
        let pause =
            "    #[cfg(any(test, debug_assertions))]\n    session_graph::receipt_pause();\n";
        assert_eq!(original.matches(pause).count(), 1);
        original = original.replacen(pause, "", 1);
        // Advisor attribution adds receipt metadata after the input guards.
        let sender_identity = "    delivery::bind_sender(&mut receipt);\n";
        assert_eq!(original.matches(sender_identity).count(), 1);
        original = original.replacen(sender_identity, "", 1);
        assert_eq!(
            format!("{:x}", Sha256::digest(original.as_bytes())),
            "59613e90dd2487deb1c88ce9820f0194714dcbab6ea0f7b580cf9f50598f36bd"
        );
    }
    fn fixture() -> (Value, Value, Guard<'static>) {
        let pending = uuid::Uuid::new_v4().to_string();
        let record = json!({"session_id":uuid::Uuid::new_v4().to_string(),"layout":"id","agent":"kimi",
            "name":"kimi/example/ready","run_id":"run","conversation_id":"cid","activity":"idle","phase":"idle",
            "pending_settings":{"request_id":pending,"run_id":"run","conversation_id":"cid","model":"model","effort":"high","receipt_name":"kimi/example/ready","receipt_run_id":"run"}});
        let receipt = json!({"request_id":pending,"status":"scheduled","model":"model","effort":"high","name":"kimi/example/ready","run_id":"run","conversation_id":"cid"});
        let guard = Guard {
            request_id: Cow::Owned(uuid::Uuid::new_v4().to_string()),
            expected_run_id: Cow::Borrowed("run"),
            expected_conversation_id: Cow::Borrowed("cid"),
            expected_compaction_id: Cow::Borrowed(""),
            only_when_idle: false,
            attachments: Vec::new(),
        };
        (record, receipt, guard)
    }
    #[test]
    fn disposition_admits_only_one_scheduled_exact_target() {
        let (record, receipt, guard) = fixture();
        assert!(candidate(&record, &guard, &receipt));
        for (key, value) in [
            ("pending_settings", Value::Null),
            ("agent", json!("dsh")),
            ("backend", json!("api")),
            ("layout", json!("legacy")),
            ("state", json!("archived")),
            ("archive_id", json!("saved")),
            ("creation_pending", json!(true)),
            ("pausing", Value::Null),
            ("error", json!("failed")),
            ("run_id", json!("other")),
            ("conversation_id", json!("other")),
            ("activity", json!("busy")),
            ("phase", json!("working")),
            ("input_pending_at", json!(5.0)),
            ("settings_unconfirmed_at", json!(5.0)),
        ] {
            let mut other = record.clone();
            other[key] = value;
            assert!(!candidate(&other, &guard, &receipt), "record gate: {key}");
        }
        for (key, value) in [
            ("request_id", json!(uuid::Uuid::new_v4().to_string())),
            ("status", json!("applied")),
            ("model", json!("other")),
            ("effort", json!("low")),
            ("name", json!("other")),
            ("run_id", json!("other")),
            ("conversation_id", json!("other")),
        ] {
            let mut other = receipt.clone();
            other[key] = value;
            assert!(!candidate(&record, &guard, &other), "receipt gate: {key}");
        }
        for value in [
            Value::Null,
            json!([]),
            json!(0),
            json!(true),
            json!("record"),
        ] {
            assert!(!candidate(&value, &guard, &receipt));
        }
    }

    #[test]
    fn separate_codex_tasks_never_enter_the_pending_settings_lane() {
        let (mut record, receipt, guard) = fixture();
        record["agent"] = json!("codex");
        assert!(candidate(&record, &guard, &receipt));
        record["codex_native_tasks"] = json!({"parent":"cid","run":"run",
            "pending":{"native-create":1},"threads":{}});
        assert!(!candidate(&record, &guard, &receipt));
        record["codex_native_tasks"]["pending"] = json!({});
        record["codex_native_tasks"]["threads"] = json!({uuid::Uuid::new_v4().to_string():true});
        assert!(!candidate(&record, &guard, &receipt));
        assert!(super::super::checked_send_terminal(&record).is_err());
    }
    #[test]
    fn background_with_one_pending_keeps_the_legacy_route() {
        let (record, receipt, guard) = fixture();
        for (key, value) in [
            ("active_tools", json!({"one":{}})),
            ("subagents", json!({"one":{"state":"working"}})),
            ("subagent_groups", json!({"one":{"active_count":1}})),
            (
                "subagent_groups",
                json!({"one":{"active_count":u64::MAX},"two":{"active_count":u64::MAX}}),
            ),
        ] {
            let mut record = record.clone();
            record[key] = value;
            assert!(
                !candidate(&record, &guard, &receipt),
                "Background gate: {key}"
            );
        }
    }
    #[test]
    fn unprimed_raw_null_and_empty_cids_are_not_fabricated() {
        let (mut record, mut receipt, mut guard) = fixture();
        record["run_identity_version"] = json!(1);
        record["supervisor"] = json!({});
        guard.expected_conversation_id = Cow::Borrowed("");
        receipt["conversation_id"] = json!("");
        record["pending_settings"]["conversation_id"] = json!("");
        for raw in [Value::Null, json!("")] {
            record["conversation_id"] = raw.clone();
            assert!(candidate(&record, &guard, &receipt));
            assert_eq!(record["conversation_id"], raw);
        }
        for raw in [json!(1), json!({}), json!([]), json!(true)] {
            record["conversation_id"] = raw;
            assert!(!candidate(&record, &guard, &receipt));
        }
    }
    #[test]
    fn unprimed_codex_keeps_legacy_while_unprimed_kimi_remains_eligible() {
        let (mut record, mut receipt, mut guard) = fixture();
        record["run_identity_version"] = json!(1);
        record["supervisor"] = json!({});
        guard.expected_conversation_id = Cow::Borrowed("");
        receipt["conversation_id"] = json!("");
        record["pending_settings"]["conversation_id"] = json!("");
        for cid in [Value::Null, json!("")] {
            record["conversation_id"] = cid;
            record["agent"] = json!("codex");
            assert!(!candidate(&record, &guard, &receipt));
            record["agent"] = json!("kimi");
            assert!(candidate(&record, &guard, &receipt));
        }
    }

    #[test]
    fn pending_and_scheduled_receipt_cids_reject_malformed_json_types() {
        let (mut record, mut receipt, mut guard) = fixture();
        record["run_identity_version"] = json!(1);
        record["supervisor"] = json!({});
        record["conversation_id"] = Value::Null;
        guard.expected_conversation_id = Cow::Borrowed("");
        for pending in [Value::Null, json!("")] {
            for scheduled in [Value::Null, json!("")] {
                record["pending_settings"]["conversation_id"] = pending.clone();
                receipt["conversation_id"] = scheduled;
                assert!(candidate(&record, &guard, &receipt));
            }
        }
        for malformed in [json!(1), json!({}), json!([]), json!(true)] {
            record["pending_settings"]["conversation_id"] = malformed.clone();
            receipt["conversation_id"] = Value::Null;
            assert!(
                !candidate(&record, &guard, &receipt),
                "pending CID: {malformed}"
            );
            record["pending_settings"]["conversation_id"] = Value::Null;
            receipt["conversation_id"] = malformed.clone();
            assert!(
                !candidate(&record, &guard, &receipt),
                "scheduled CID: {malformed}"
            );
        }
    }

    #[test]
    fn pending_send_admission_counts_files_and_decoded_bytes_without_limiting_text() {
        let mut request = json!({"request_id":uuid::Uuid::new_v4().to_string(),
            "expected_run_id":"r","text":"x".repeat(MAX_TEXT)});
        let raw = serde_json::to_vec(&request).unwrap();
        assert!(Payload::parse(&raw).unwrap().admitted_attachments());
        let file = |bytes: usize| {
            json!({"name":"a","mime":"",
            "data_base64":STANDARD.encode(vec![b'x';bytes])})
        };
        request["attachments"] = json!([file(PENDING_ATTACHMENT_BYTES)]);
        let raw = serde_json::to_vec(&request).unwrap();
        assert!(Payload::parse(&raw).unwrap().admitted_attachments());
        request["attachments"] = json!([file(PENDING_ATTACHMENT_BYTES + 1)]);
        let raw = serde_json::to_vec(&request).unwrap();
        assert!(!Payload::parse(&raw).unwrap().admitted_attachments());
        request["attachments"] = json!(vec![file(1); PENDING_ATTACHMENTS + 1]);
        let raw = serde_json::to_vec(&request).unwrap();
        assert!(!Payload::parse(&raw).unwrap().admitted_attachments());
        // The count gate precedes state reads and selection, even without a root.
        assert!(snapshot("codex/example/size", &raw).is_none());
        assert!(snapshot("codex/example/size", &vec![b' '; RAW_BYTES + 1]).is_none());
    }

    #[test]
    fn send_payload_preserves_raw_digest_and_existing_attachment_limits() {
        let raw=br#"{ "request_id":"00000000-0000-0000-0000-000000000000", "expected_run_id":"run", "text":"ordinary message\\" }"#;
        let payload = Payload::parse(raw).unwrap();
        let h = Header {
            dispatch_name: "claude/example/a".into(),
            agent: "claude".into(),
            request_id: "00000000-0000-0000-0000-000000000000".into(),
            run: "run".into(),
            conversation: String::new(),
            compaction: String::new(),
            raw_len: raw.len(),
            digest: format!("{:x}", Sha256::digest(raw)),
            pending_id: uuid::Uuid::new_v4().to_string(),
            pending_digest: "a".repeat(64),
            machine: uuid::Uuid::new_v4().to_string(),
        };
        assert!(h.verify_raw(raw).is_ok());
        for (key, value) in [
            ("request_id", json!(uuid::Uuid::new_v4().to_string())),
            ("expected_run_id", json!("other")),
            ("expected_conversation_id", json!("other")),
            ("expected_compaction_id", json!("other")),
        ] {
            let mut request: Value = serde_json::from_slice(raw).unwrap();
            request[key] = value;
            let payload = Payload::parse(&serde_json::to_vec(&request).unwrap()).unwrap();
            assert!(h.verify_payload(&payload).is_err(), "envelope gate: {key}");
        }
        let mut changed = raw.to_vec();
        changed.push(b' ');
        assert!(h.verify_raw(&changed).is_err());
        let (text, pasted) = payload.terminal_text(&[], "claude");
        assert_eq!(pasted, format!("{text}\n"));
        let receipt = payload.receipt(&h, &json!({"conversation_id":null}), &[], &text, 1.0);
        assert_eq!(receipt["digest"], h.digest);
        assert!(receipt["first_message"].as_bool().unwrap());
    }
    #[test]
    fn maximum_legal_payload_expands_each_hostile_attachment_path_once() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let encoded = STANDARD.encode(vec![b'x'; MAX_TOTAL / MAX_ATTACHMENTS]);
        let references: Vec<_> = (1..=MAX_ATTACHMENTS).map(|i| format!("[File #{i}]")).collect();
        let label_text = references.join(" ");
        let mut text = label_text.repeat(MAX_TEXT / label_text.len() + 1);
        text.truncate(MAX_TEXT);
        let files: Vec<_> = references.iter().enumerate().map(|(i, reference)| json!({
            "name":format!("file-{i}.txt"),"mime":"text/plain","reference":reference,"data_base64":encoded,
        })).collect();
        let mut request = json!({"request_id":uuid::Uuid::new_v4().to_string(),"expected_run_id":"run",
            "expected_conversation_id":"cid","text":text,"attachments":files});
        let raw = serde_json::to_vec(&request).unwrap();
        assert!(raw.len() <= RAW_BYTES);
        let payload = Payload::parse(&raw).unwrap();
        assert_eq!(
            payload
                .files()
                .map(|(_, _, _, bytes)| bytes.len())
                .sum::<usize>(),
            MAX_TOTAL
        );
        let paths: Vec<_> = references.iter().enumerate().map(|(i, reference)|json!({
            "name":format!("file-{i}.txt"),"mime":"text/plain","reference":reference,
            "path":format!("/private/{}file-{i}.txt", "\\\"".repeat(1900)),"bytes":MAX_TOTAL/MAX_ATTACHMENTS,
        })).collect();
        let (submitted, _) = payload.terminal_text(&paths, "codex");
        for agent in crate::state::AGENTS {
            let (text, pasted) = payload.terminal_text(&paths, agent);
            assert_eq!(text, submitted, "{agent}");
            assert!(pasted.len() <= 1 << 20, "{agent}");
        }
        for path in &paths {
            let escaped = serde_json::to_string(&path["path"]).unwrap();
            assert_eq!(submitted.matches(&escaped).count(), 1);
        }
        let header = Header {
            dispatch_name: "codex/example/max".into(),
            agent: "codex".into(),
            request_id: request["request_id"].as_str().unwrap().into(),
            run: "run".into(),
            conversation: "cid".into(),
            compaction: String::new(),
            raw_len: raw.len(),
            digest: format!("{:x}", Sha256::digest(&raw)),
            pending_id: uuid::Uuid::new_v4().to_string(),
            pending_digest: "a".repeat(64),
            machine: uuid::Uuid::new_v4().to_string(),
        };
        let receipt = payload.receipt(
            &header,
            &json!({"conversation_id":"cid","agent":"codex"}),
            &paths,
            &submitted,
            1.0,
        );
        check_reply_size(&Reply::Submitted {
            receipt,
            analytics: None,
            index_repair: false,
        })
        .unwrap();
        request["text"] = json!("x".repeat(MAX_TEXT + 1));
        assert!(Payload::parse(&serde_json::to_vec(&request).unwrap()).is_err());
        request["text"] = json!("");
        request["attachments"][MAX_ATTACHMENTS - 1]["data_base64"] =
            json!(STANDARD.encode(vec![b'x'; MAX_TOTAL / MAX_ATTACHMENTS + 1]));
        assert!(Payload::parse(&serde_json::to_vec(&request).unwrap()).is_err());
        request["attachments"] = json!([]);
        request["text"] = json!("x");
        let mut oversized = serde_json::to_vec(&request).unwrap();
        oversized.resize(RAW_BYTES + 1, b' ');
        assert!(Payload::parse(&oversized).is_err());
    }

    #[test]
    fn reply_size_counts_framing_escaping_and_refreshed_timestamps() {
        let mut reply = Reply::Failed {
            message: String::new(),
            analytics: None,
            index_repair: false,
        };
        let overhead = serde_json::to_vec(&reply).unwrap().len() + 8;
        if let Reply::Failed { message, .. } = &mut reply {
            *message = "x".repeat(REPLY_BYTES - overhead);
        }
        assert_eq!(serde_json::to_vec(&reply).unwrap().len() + 8, 1 << 20);
        assert!(check_reply_size(&reply).is_ok());
        if let Reply::Failed { message, .. } = &mut reply {
            message.push('x');
        }
        assert_eq!(serde_json::to_vec(&reply).unwrap().len() + 8, (1 << 20) + 1);
        assert!(check_reply_size(&reply).is_err());
        if let Reply::Failed { message, .. } = &mut reply {
            *message = "\u{1}".repeat((REPLY_BYTES - overhead) / 6 + 1);
        }
        assert!(check_reply_size(&reply).is_err());
        let receipt = json!({"submitted_at":1.0,"status":"submitted","padding":""});
        let analytics = Some(crate::analytics::adapters::DeliveryNotice::Event {
            request_id: "id".into(),
            agent: "claude".into(),
            conversation: "cid".into(),
            child: String::new(),
            at: 1.0,
            outcome: crate::analytics::adapters::Delivery::Submitted,
        });
        let reply = Reply::Submitted {
            receipt,
            analytics,
            index_repair: false,
        };
        assert!(check_reply_size(&reply).is_ok());
        // Pin the exact boundary with both refreshed timestamp spellings.
        let mut value = serde_json::to_value(&reply).unwrap();
        let widest = serde_json::to_vec(&json!(-f64::MIN_POSITIVE))
            .unwrap()
            .len();
        assert_eq!(widest, 24);
        let reserved = serde_json::to_vec(&value).unwrap().len() + 8 + 2 * (widest - 3);
        value["receipt"]["padding"] = json!("x".repeat(REPLY_BYTES - reserved));
        let boundary: Reply = serde_json::from_value(value.clone()).unwrap();
        assert!(check_reply_size(&boundary).is_ok());
        let mut repairing = value.clone();
        repairing["index_repair"] = json!(true);
        assert_eq!(
            serde_json::to_vec(&repairing).unwrap().len() + 1,
            serde_json::to_vec(&value).unwrap().len()
        );
        assert!(check_reply_size(&serde_json::from_value(repairing).unwrap()).is_ok());
        let mut over = value.clone();
        over["receipt"]["padding"] = json!(format!(
            "{}x",
            value["receipt"]["padding"].as_str().unwrap()
        ));
        assert!(check_reply_size(&serde_json::from_value(over).unwrap()).is_err());
        value["receipt"]["submitted_at"] = json!(-f64::MIN_POSITIVE);
        value["analytics"]["at"] = json!(-f64::MIN_POSITIVE);
        assert_eq!(serde_json::to_vec(&value).unwrap().len() + 8, REPLY_BYTES);
        assert!(check_reply_size(&serde_json::from_value(value).unwrap()).is_ok());
    }

    #[test]
    fn uncertain_prefix_and_error_reply_bound_are_stable() {
        assert_eq!(
            uncertain("delivery uncertain: draft".into()),
            "delivery uncertain: draft"
        );
        assert_eq!(
            uncertain("Delivery uncertain: draft".into()),
            "delivery uncertain: draft"
        );
        assert!(uncertain("draft".into()).starts_with("delivery uncertain:"));
        let error = bounded_error("界".repeat(ERROR_BYTES));
        assert!(error.len() <= ERROR_BYTES);
        let bytes = serde_json::to_vec(&Reply::Failed {
            message: error,
            analytics: None,
            index_repair: false,
        })
        .unwrap();
        assert!(bytes.len() + 8 <= REPLY_BYTES);
    }
}
