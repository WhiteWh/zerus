//! Catalog rows: keys, change detection with volatile observation fields
//! masked, removal reasons and paging.
use serde_json::{json, Value};
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use zerus_watch_protocol::{self as protocol, reason};

mod blocks;
pub(super) use blocks::{Builder, Reader};

/// Observation timestamps that change on every listing without any change in
/// the session. Change detection ignores them; the rows still carry them.
pub(super) const VOLATILE_ROW: [&[&str]; 2] = [&["goal_observed_at"], &["process_work", "sampled_at"]];
/// Meta fields that change on every listing; sent at most every 10 s.
pub(super) const VOLATILE_META: [&[&str]; 2] = [&["metrics"], &["desktop_presence"]];

pub(super) type Digest32 = [u8; 32];

/// `value` without the fields at `paths`.
pub(super) fn masked(value: &Value, paths: &[&[&str]]) -> Value {
    let mut value = value.clone();
    for path in paths {
        let Some((last, parents)) = path.split_last() else { continue };
        let mut node = Some(&mut value);
        for parent in parents {
            node = node.and_then(|node| node.get_mut(*parent));
        }
        if let Some(object) = node.and_then(Value::as_object_mut) {
            object.remove(*last);
        }
    }
    value
}

pub(super) fn digest(value: &Value) -> Digest32 {
    Sha256::digest(value.to_string().as_bytes()).into()
}

/// The parent states of every row again, after some rows were derived on
/// their own: a derived subset reads each parent outside it as missing, so a
/// supervised child would flap between live and missing until the next whole
/// listing (zerus-sa9qn.16). Digests change only where a row was `updated`
/// or its parent state changed.
pub(super) fn redecorate(rows: &mut [(String, Value)], digests: &mut [Digest32], updated: &BTreeSet<usize>) {
    let state = |row: &Value| row.get("parent").and_then(|link| link.get("state")).cloned();
    let before: Vec<Option<Value>> = rows.iter().map(|(_, row)| state(row)).collect();
    let mut values: Vec<Value> = rows.iter_mut().map(|(_, row)| std::mem::take(row)).collect();
    crate::state::parent_link::decorate(&mut values);
    for (index, ((_, slot), row)) in rows.iter_mut().zip(values).enumerate() {
        *slot = row;
        if updated.contains(&index) || state(slot) != before[index] {
            digests[index] = row_digest(slot);
        }
    }
}

/// A row's digest with its volatile fields masked.
pub(super) fn row_digest(row: &Value) -> Digest32 {
    digest(&masked(row, &VOLATILE_ROW))
}

/// A row's key: its run, or its durable session ID when there is no run.
/// Only legacy records without either identity fall back to the display name.
pub(super) fn key(row: &Value) -> String {
    let key = protocol::catalog_key(row).unwrap_or_else(|| format!("name:{}", row.get("name").and_then(Value::as_str).unwrap_or("")));
    if row.get("run_id").and_then(Value::as_str).is_some_and(|run| !run.is_empty()) {
        return key;
    }
    row.get("session_id")
        .and_then(Value::as_str)
        .filter(|id| zerus_client_core::creation::canonical_uuid(id))
        .map_or(key, |id| format!("id:{id}"))
}

/// The listing's rows with their keys, and its other fields. Two rows with the
/// same key (never expected) keep apart: the later one falls back to its name,
/// then to its position.
pub(super) fn split(mut listing: Value) -> (Vec<(String, Value)>, Value) {
    let sessions = listing
        .as_object_mut()
        .and_then(|object| object.remove("sessions"))
        .and_then(|sessions| match sessions {
            Value::Array(rows) => Some(rows),
            _ => None,
        })
        .unwrap_or_default();
    let mut seen = BTreeSet::new();
    let mut rows = Vec::with_capacity(sessions.len());
    for (index, row) in sessions.into_iter().enumerate() {
        let name = row.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut key = key(&row);
        if seen.contains(&key) {
            key = protocol::key_for(None, &name);
        }
        if seen.contains(&key) {
            key = format!("name:{name}#{index}");
        }
        seen.insert(key.clone());
        rows.push((key, row));
    }
    // Empty is explicit: clients distinguish launch-capable watch metadata
    // from older peers, which omitted this field when nobody had launched.
    if let Some(meta) = listing.as_object_mut() {
        meta.entry("ended_launches").or_insert_with(|| json!([]));
    }
    (rows, listing)
}

/// What the client holds of one row.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sent {
    pub name: String,
    pub run_id: String,
    pub digest: Digest32,
}

pub(super) struct Slot {
    pub index: usize,
    pub saved_source: Option<String>,
}

pub(super) fn slots(rows: &mut [(String, Value)]) -> BTreeMap<String, Slot> {
    let mut slots: BTreeMap<String, Slot> = BTreeMap::new();
    for (index, (key, row)) in rows.iter_mut().enumerate() {
        let preferred = self::key(row);
        let mut saved_source = row.as_object_mut()
            .and_then(|row| row.remove(crate::state::WATCH_SAVED_SOURCE))
            .and_then(|source| source.as_str().map(str::to_owned));
        if preferred != *key {
            if let Some(first) = slots.get_mut(&preferred) {
                first.saved_source = None;
            }
            saved_source = None;
        }
        slots.insert(key.clone(), Slot { index, saved_source });
    }
    slots
}

/// Keep the large display payload of a certified saved row serialized.
/// Its header remains available for sorting, keys, subscriptions, probes
/// and parent resolution. Children stay expanded because decoration can
/// mutate them. Only locally encoded, round-trippable values enter this cache.
pub(super) struct Packed {
    wire: blocks::Wire,
    pub digest: Digest32,
    digest_masks_clocks: bool,
    pub workspace_missing: bool,
}

// A Value contains valid UTF-8 and finite numbers, and serde_json builds
// here with float_roundtrip. Only deep nesting and serde_json's reserved
// object keys need the more expensive decode-and-compare check.
fn simple_json(value: &Value, depth: usize) -> bool {
    if depth >= 64 {
        return false;
    }
    match value {
        Value::Array(values) => values.iter().all(|v| simple_json(v, depth + 1)),
        Value::Object(fields) => fields.iter().all(|(key, v)| {
            !key.starts_with("$serde_json::") && simple_json(v, depth + 1)
        }),
        _ => true,
    }
}

impl Packed {
    pub fn new(row: &mut Value) -> Option<Self> {
        Self::pack(row, None)
    }

    pub fn pack(row: &mut Value, encoded: Option<Box<RawValue>>) -> Option<Self> {
        if row["parent"].is_object() || row["cwd_source"] != "saved"
            || !matches!(row["state"].as_str(), Some("stopped" | "paused"))
            || !matches!(row["backend"].as_str(), None | Some("" | "tmux"))
        {
            return None;
        }
        let wire = encoded.or_else(|| to_raw_value(row).ok())?;
        if !simple_json(row, 0) && serde_json::from_str::<Value>(wire.get()).ok().as_ref() != Some(row) {
            return None;
        }
        // Most stopped rows have no observation clocks. Their exact wire
        // bytes are already the masked digest input, including key order.
        let digest_masks_clocks = VOLATILE_ROW.iter().any(|path| {
            path.iter().try_fold(&*row, |value, field| value.get(*field)).is_some()
        });
        let digest = if digest_masks_clocks {
            row_digest(row)
        } else {
            Sha256::digest(wire.get().as_bytes()).into()
        };
        let workspace_missing = row["git_metadata_state"] == "unavailable";
        row.as_object_mut()?.retain(|field, _| matches!(field.as_str(),
            "name" | "run_id" | "session_id" | "conversation_id" | "launch_id" |
            "state" | "process_state" | "parent" | "backend" | "tracked" | "activity" |
            "cwd" | "cwd_source" | "cwd_canonical" | "git_root" |
            "runtime_state" | "attached" | "process_work" | "phase" |
            "terminal_supported" | "schedules" | "native_readiness"
        ));
        Some(Self { wire: blocks::Wire::Plain(wire), digest, digest_masks_clocks, workspace_missing })
    }

    // The change detector can ignore clocks. Staging must include every
    // byte of the immutable wire, even when only a clock changed.
    pub fn wire_digest(&self, reader: &mut Reader) -> Digest32 {
        if self.digest_masks_clocks {
            Sha256::digest(reader.bytes(&self.wire)).into()
        } else {
            self.digest
        }
    }

    pub fn expand(&self) -> Value {
        serde_json::from_slice(Reader::default().bytes(&self.wire)).expect("immutable verified catalog JSON")
    }
}

pub(super) fn wire_item(
    key: &str,
    row: &Value,
    wire: Option<&RawValue>,
) -> serde_json::Result<Box<RawValue>> {
    #[derive(serde::Serialize)]
    struct Entry<'a, T: ?Sized> {
        key: &'a str,
        row: &'a T,
    }
    match wire {
        Some(body) => to_raw_value(&Entry { key, row: body }),
        None => to_raw_value(&Entry { key, row }),
    }
}

pub(super) fn refreshable(row: &Value) -> bool {
    // Terminal rows from tmux omit the default running state. An explicit
    // null or an absent state on another source is still ambiguous.
    row["tracked"] == true && (row["state"] == "running"
        || (row.get("state").is_none() && row["cwd_source"] == "tmux"))
}

/// A mixed catalog can sample its tracked runs during replacement, but
/// cannot skip full terminal probes or defer the safety listing.
#[derive(Debug, PartialEq)]
pub(super) enum LiveSubset {
    Complete(Vec<usize>),
    Checked(Vec<usize>, std::sync::Arc<crate::state::SavedChecks>),
    Mixed(Vec<usize>),
}

impl LiveSubset {
    pub(super) fn indices(&self) -> &[usize] {
        match self {
            Self::Complete(indices) | Self::Mixed(indices) | Self::Checked(indices, _) => indices,
        }
    }

    pub(super) fn complete(&self) -> Option<&[usize]> {
        match self {
            Self::Complete(indices) => Some(indices),
            Self::Mixed(_) | Self::Checked(..) => None,
        }
    }
}

pub(super) fn live_subset(
    rows: &[(String, Value)],
    slots: &BTreeMap<String, Slot>,
    by_name: &BTreeMap<String, Vec<usize>>,
    mut checks: crate::state::SavedChecks,
) -> Option<LiveSubset> {
    let mut live = Vec::new();
    let mut mixed = false;
    let mut checked = false;
    if !slots.values().any(|slot| slot.saved_source.is_some()) {
        return None;
    }
    for (index, (key, row)) in rows.iter().enumerate() {
        if slots.get(key)?.saved_source.is_some() {
            continue;
        }
        let name = row["name"].as_str()?;
        if name.is_empty() || by_name.get(name)?.len() != 1 {
            return None;
        }
        if row["cwd_source"] == "saved" {
            if !checks.bind(key, row, index) {
                return None;
            }
            checked = true;
            continue;
        }
        // A plain terminal has no binding to refresh. Never publish it
        // from the live read. The full structure check still includes it.
        if key.strip_prefix("name:") == Some(name) && row["cwd_source"] == "tmux"
            && row["tracked"].is_null() && row["run_id"].is_null() && row["state"].is_null()
        {
            mixed = true;
            continue;
        }
        if live.len() >= 128 || !refreshable(row) || super::source::native(name) {
            return None;
        }
        live.push(index);
    }
    if checked {
        return (!mixed && checks.complete()).then(|| LiveSubset::Checked(live, checks.into()));
    }
    if mixed {
        (1..=super::LIVE_REFRESH_LIMIT).contains(&live.len()).then_some(LiveSubset::Mixed(live))
    } else {
        Some(LiveSubset::Complete(live))
    }
}

impl Sent {
    pub(super) fn of(row: &Value, digest: Digest32) -> Self {
        let text = |key| row.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
        Self { name: text("name"), run_id: text("run_id"), digest }
    }
}

/// Rows to upsert (indices into the current rows) and keys to remove.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Change {
    pub upsert: Vec<usize>,
    pub remove: Vec<String>,
}

impl Change {
    pub(super) fn is_empty(&self) -> bool {
        self.upsert.is_empty() && self.remove.is_empty()
    }
}

pub(super) fn diff(sent: &BTreeMap<String, Sent>, rows: &[(String, Value)], digests: &[Digest32]) -> Change {
    let mut change = Change::default();
    for (index, ((key, _), digest)) in rows.iter().zip(digests).enumerate() {
        if sent.get(key).is_none_or(|old| old.digest != *digest) {
            change.upsert.push(index);
        }
    }
    let current: BTreeSet<&str> = rows.iter().map(|(key, _)| key.as_str()).collect();
    change.remove = sent.keys().filter(|key| !current.contains(key.as_str())).cloned().collect();
    change
}

/// Why `old` left the catalog: its name lists under another run (replaced),
/// its run is archived, its binding is gone (forgotten), or it ended.
pub(super) fn removal_reason(
    old: &Sent,
    listed_names: &BTreeSet<&str>,
    archived: impl Fn(&str) -> bool,
    saved: impl Fn(&str) -> bool,
) -> &'static str {
    if listed_names.contains(old.name.as_str()) {
        return reason::REPLACED;
    }
    if old.run_id.is_empty() {
        return reason::ENDED;
    }
    if archived(&old.run_id) {
        return reason::ARCHIVED;
    }
    if !saved(&old.name) {
        return reason::FORGOTTEN;
    }
    reason::ENDED
}

/// Splits `items` into pages of at most `limit` bytes by `size`. A single item
/// larger than `limit` gets a page of its own.
pub(super) fn pages<T>(items: Vec<T>, size: impl Fn(&T) -> usize, limit: usize) -> Vec<Vec<T>> {
    let mut pages = Vec::new();
    let mut page = Vec::new();
    let mut bytes = 0;
    for item in items {
        let item_bytes = size(&item) + 1;
        if !page.is_empty() && bytes + item_bytes > limit {
            pages.push(std::mem::take(&mut page));
            bytes = 0;
        }
        bytes += item_bytes;
        page.push(item);
    }
    if !page.is_empty() || pages.is_empty() {
        pages.push(page);
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_derived_child_reads_its_listed_parent_live_again() {
        // zerus-sa9qn.16: a child derived on its own read its parent as
        // missing, so its supervised mark and quiet attention flapped.
        let lead = "22222222-2222-4222-8222-222222222222";
        let link = |state: &str| json!({"machine":"11111111-1111-4111-8111-111111111111","session_id":lead,
            "name":"claude/p/lead","conversation_id":"c","run_id":"r","source":"adopt","at":1,"state":state});
        let mut rows = vec![
            ("run:lead".to_owned(), json!({"name":"claude/p/lead","run_id":"lead","session_id":lead,"state":"running"})),
            ("run:kid".to_owned(), json!({"name":"claude/p/kid","run_id":"kid","parent":link("live")})),
            ("run:other".to_owned(), json!({"name":"codex/p/other","run_id":"other"})),
            ("run:codex-kid".to_owned(), json!({"name":"codex/p/kid","run_id":"codex-kid","parent":link("live")})),
        ];
        let mut digests: Vec<Digest32> = rows.iter().map(|(_, row)| row_digest(row)).collect();
        let listed = digests.clone();
        // The derived subset (each child alone, a Claude and a Codex one)
        // read its parent as missing.
        rows[1].1["parent"] = link("missing");
        rows[3].1["parent"] = link("missing");
        redecorate(&mut rows, &mut digests, &BTreeSet::from([1, 3]));
        assert_eq!((&rows[1].1["parent"]["state"], &rows[3].1["parent"]["state"]), (&json!("live"), &json!("live")));
        assert_eq!(digests, listed, "the same row as listed: nothing to send");
        // The parent exits: its children follow at once.
        rows[0].1["process_state"] = json!("exited");
        redecorate(&mut rows, &mut digests, &BTreeSet::from([0]));
        assert_eq!(rows[1].1["parent"]["state"], "saved");
        assert_eq!(rows[3].1["parent"]["state"], "saved");
        assert_ne!(digests[1], listed[1]);
        assert_eq!(digests[2], listed[2]);
    }

    fn row(name: &str, run: &str, phase: &str, observed: f64) -> Value {
        json!({"name":name,"run_id":run,"phase":phase,"goal_observed_at":observed,
            "process_work":{"count":0,"sampled_at":observed}})
    }

    fn sent_of(rows: &[(String, Value)]) -> BTreeMap<String, Sent> {
        rows.iter().map(|(key, row)| (key.clone(), Sent::of(row, row_digest(row)))).collect()
    }

    #[test]
    fn observation_timestamps_alone_change_nothing() {
        let a = row("codex/p/t", "r1", "idle", 1.0);
        let b = row("codex/p/t", "r1", "idle", 2.0);
        assert_ne!(a, b);
        assert_eq!(row_digest(&a), row_digest(&b));
        assert_ne!(row_digest(&a), row_digest(&row("codex/p/t", "r1", "working", 1.0)));
        // The rows themselves keep the fields.
        assert_eq!(masked(&a, &VOLATILE_ROW)["process_work"], json!({"count":0}));
        assert_eq!(a["process_work"]["sampled_at"], 1.0);
        assert_eq!(masked(&json!({"process_work":null}), &VOLATILE_ROW), json!({"process_work":null}));
    }

    #[test]
    fn rows_key_by_run_then_name_and_duplicates_stay_apart() {
        let listing = json!({"host":"h","ok":true,"sessions":[
            {"name":"codex/p/a","run_id":"r1"},{"name":"sh/p"},{"name":"codex/p/b","run_id":"r1"},{"name":"sh/p"}]});
        let (rows, meta) = split(listing);
        let keys: Vec<_> = rows.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["run:r1", "name:sh/p", "name:codex/p/b", "name:sh/p#3"]);
        assert_eq!(meta, json!({"host":"h","ok":true,"ended_launches":[]}));
        assert_eq!(split(json!({"ok":false})).0, vec![]);
    }

    #[test]
    fn a_duplicate_preferred_key_cannot_supply_a_saved_replacement_slot() {
        let listing = json!({"sessions":[
            {"name":"codex/p/a","run_id":"r1","_watch_saved_source":"a.json"},
            {"name":"codex/p/b","run_id":"r1","_watch_saved_source":"b.json"},
            {"name":"codex/p/c","run_id":"r2","_watch_saved_source":"c.json"},
        ]});
        let (mut rows, _) = split(listing);
        let slots = slots(&mut rows);
        assert!(slots["run:r1"].saved_source.is_none());
        assert!(slots["name:codex/p/b"].saved_source.is_none());
        assert_eq!(slots["run:r2"].saved_source.as_deref(), Some("c.json"));
        assert!(rows.iter().all(|(_, row)| row.get(crate::state::WATCH_SAVED_SOURCE).is_none()));
    }

    #[test]
    fn only_certified_saved_rows_can_skip_the_terminal_safety_read() {
        let (mut rows, _) = split(json!({"sessions":[
            {"name":"codex/p/live","run_id":"live","tracked":true,"state":"running"},
            {"name":"codex/p/old","run_id":"old","_watch_saved_source":"old.json"}
        ]}));
        let slots = slots(&mut rows);
        let mut names = BTreeMap::from([("codex/p/live".to_owned(), vec![0])]);
        assert_eq!(live_subset(&rows, &slots, &names, Default::default()), Some(LiveSubset::Complete(vec![0])));
        rows[0].1.as_object_mut().unwrap().remove("state");
        assert!(live_subset(&rows, &slots, &names, Default::default()).is_none());
        rows[0].1["cwd_source"] = json!("tmux");
        assert_eq!(live_subset(&rows, &slots, &names, Default::default()), Some(LiveSubset::Complete(vec![0])));
        for state in [Value::Null, json!("paused"), json!("stopped")] {
            rows[0].1["state"] = state;
            assert!(live_subset(&rows, &slots, &names, Default::default()).is_none());
        }
        rows[0].1.as_object_mut().unwrap().remove("state");
        names.get_mut("codex/p/live").unwrap().push(1);
        assert!(live_subset(&rows, &slots, &names, Default::default()).is_none());
        names.get_mut("codex/p/live").unwrap().pop();
        rows[0].1["tracked"] = false.into();
        assert!(live_subset(&rows, &slots, &names, Default::default()).is_none());
    }

    #[test]
    fn plain_terminals_allow_only_bounded_tracked_samples_with_a_saved_source() {
        let selection = |count: usize, plain: Value, certified: bool| {
            let mut sessions = vec![plain];
            for i in 0..count {
                sessions.push(json!({"name":format!("codex/p/live-{i}"), "run_id":format!("r{i}"),
                    "tracked":true, "cwd_source":"tmux"}));
            }
            if certified {
                sessions.push(json!({"name":"saved","run_id":"old","_watch_saved_source":"old.json"}));
            }
            let (mut rows, _) = split(json!({"sessions":sessions}));
            let slots = slots(&mut rows);
            let mut names = BTreeMap::<String, Vec<usize>>::new();
            for (i, (_, row)) in rows.iter().enumerate() {
                names.entry(row["name"].as_str().unwrap().to_owned()).or_default().push(i);
            }
            live_subset(&rows, &slots, &names, Default::default())
        };
        let plain = json!({"name":"shell","cwd_source":"tmux"});
        assert_eq!(selection(2, plain.clone(), true), Some(LiveSubset::Mixed(vec![1, 2])));
        assert!(selection(0, plain.clone(), true).is_none());
        assert!(selection(1, plain.clone(), false).is_none());
        assert!(selection(super::super::LIVE_REFRESH_LIMIT + 1, plain.clone(), true).is_none());
        for (field, value) in [("run_id", "foreign"), ("state", "paused"), ("cwd_source", "saved"),
                               ("name", "codex/p/live-0")] {
            let mut changed = plain.clone();
            changed[field] = json!(value);
            assert!(selection(1, changed, true).is_none());
        }
    }

    #[test]
    fn snapshot_items_match_regular_frames_for_packed_and_live_rows() {
        let key = "run:a\n\"\\";
        let mut saved = json!({"name":"codex/p/a","state":"paused","cwd_source":"saved",
            "unknown":{"items":["🚀",null,-0.0,1.23456789012345]}});
        let live = json!({"name":"codex/p/b","state":"running","clock":u64::MAX});
        let normal = protocol::Body::Snapshot(protocol::Snapshot {
            topic: protocol::topic::CATALOG.into(),
            key: None,
            items: Some(vec![json!({"key": key, "row": saved}), json!({"key":"run:b","row":live})]),
            value: None,
            page: 5,
            last: true,
            cursor: i64::MAX,
        });
        let packed = Packed::new(&mut saved).unwrap();
        let mut reader = Reader::default();
        let items = [
            reader.item(key, &saved, Some(&packed)).unwrap(),
            reader.item("run:b", &live, None).unwrap(),
        ];
        let wire = protocol::encode_catalog_snapshot(&items, 5, true, i64::MAX).unwrap();
        assert_eq!(wire, protocol::encode_body(&normal).unwrap());
        let line = protocol::envelope(9, &wire).unwrap();
        assert_eq!(protocol::decode(&line).unwrap().body, normal);
        let oversized = vec!["x".repeat(protocol::MAX_FRAME_BYTES)];
        assert!(protocol::encode_catalog_snapshot(&oversized, 0, true, 1).is_err());
    }

    #[test]
    fn packed_digests_match_expanded_rows_with_or_without_observation_clocks() {
        for clocks in [json!({}), json!({"process_work":{"sampled_at":null,"jobs":2}}),
                       json!({"goal_observed_at":null}), json!({"process_work":null})] {
            let mut row = json!({"state":"paused","cwd_source":"saved","summary":"a\\b\n\"z\"","busy":false});
            row.as_object_mut().unwrap().extend(clocks.as_object().unwrap().clone());
            let expected = row_digest(&row);
            assert_eq!(Packed::new(&mut row).unwrap().digest, expected);
        }
    }

    #[test]
    fn packing_preserves_numeric_edges_and_rejects_non_round_trippable_rows() {
        let mut row = json!({"state":"paused", "cwd_source":"saved",
            "numbers":[u64::MAX, i64::MIN, -0.0, f64::MAX, f64::from_bits(1)]});
        let original = row.clone();
        assert!(simple_json(&row, 0));
        assert_eq!(Packed::new(&mut row).unwrap().expand().to_string(), original.to_string());
        let mut reserved = original.clone();
        reserved["extra"] = json!({"$serde_json::private::RawValue":"null"});
        assert!(!simple_json(&reserved, 0));
        assert!(Packed::new(&mut reserved).is_none());
        let mut deep = original;
        deep["extra"] = (0..130).fold(Value::Null, |v, _| Value::Array(vec![v]));
        assert!(Packed::new(&mut deep).is_none());
    }

    #[test]
    fn packed_saved_rows_keep_exact_wire_data_and_parent_identity() {
        let original = json!({
            "name":"codex/p/old", "session_id":"parent", "launch_id":"launch",
            "state":"stopped", "cwd_source":"saved", "cwd":"/sample",
            "prompt":"escaped \" prompt", "goal_observed_at": 2.0,
            "unknown":{"items":[null, true, 0.0000000031439]}
        });
        let mut header = original.clone();
        let packed = Packed::new(&mut header).unwrap();
        assert!(header.get("prompt").is_none());
        assert_eq!(header["launch_id"], "launch");
        assert_eq!(packed.digest, row_digest(&original));
        assert_eq!(packed.expand(), original);
        let mut child = original.clone();
        child["session_id"] = json!("child");
        child["parent"] = json!({"session_id":"parent"});
        assert!(Packed::new(&mut child).is_none());
        let mut rows = vec![("a".into(), header), ("b".into(), child)];
        let mut digests = [packed.digest, row_digest(&rows[1].1)];
        redecorate(&mut rows, &mut digests, &BTreeSet::from([1]));
        assert_eq!(rows[1].1["parent"]["state"], "saved");
        assert_eq!(digests[0], row_digest(&original));
    }

    #[test]
    fn diff_upserts_changed_rows_and_removes_missing_keys() {
        let (before, _) = split(json!({"sessions":[row("codex/p/a","r1","idle",1.), row("codex/p/b","r2","idle",1.), row("codex/p/c","r3","idle",1.)]}));
        let sent = sent_of(&before);
        let (after, _) = split(json!({"sessions":[row("codex/p/a","r1","idle",9.), row("codex/p/renamed","r2","idle",9.), row("codex/p/d","r4","idle",9.)]}));
        let digests: Vec<_> = after.iter().map(|(_, row)| row_digest(row)).collect();
        let change = diff(&sent, &after, &digests);
        // r1 changed only its timestamps; a rename upserts the same run key.
        assert_eq!(change.upsert, [1, 2]);
        assert_eq!(after[1].0, "run:r2");
        assert_eq!(change.remove, ["run:r3"]);
        assert!(diff(&sent_of(&after), &after, &digests).is_empty());
    }

    #[test]
    fn removals_explain_replacement_archive_forgetting_and_ending() {
        let old = Sent { name: "codex/p/a".into(), run_id: "r1".into(), digest: [0; 32] };
        let none = BTreeSet::new();
        let listed: BTreeSet<&str> = ["codex/p/a"].into();
        assert_eq!(removal_reason(&old, &listed, |_| true, |_| true), reason::REPLACED);
        assert_eq!(removal_reason(&old, &none, |run| run == "r1", |_| true), reason::ARCHIVED);
        assert_eq!(removal_reason(&old, &none, |_| false, |_| false), reason::FORGOTTEN);
        assert_eq!(removal_reason(&old, &none, |_| false, |_| true), reason::ENDED);
        let untracked = Sent { name: "sh/p".into(), run_id: String::new(), digest: [0; 32] };
        assert_eq!(removal_reason(&untracked, &none, |_| true, |_| false), reason::ENDED);
    }

    #[test]
    fn a_no_run_row_uses_its_durable_id_across_rename_and_label_reuse() {
        let id = "11111111-1111-4111-8111-111111111111";
        let other = "22222222-2222-4222-8222-222222222222";
        let original = json!({"name":"claude/p/original","session_id":id});
        let renamed = json!({"name":"claude/p/renamed","session_id":id});
        let (before, _) = split(json!({"sessions":[original]}));
        let (after, _) = split(json!({"sessions":[renamed]}));
        assert_eq!(before[0].0, format!("id:{id}"));
        assert_eq!(after[0].0, before[0].0);
        let change = diff(&sent_of(&before), &after, &after.iter().map(|(_, row)| row_digest(row)).collect::<Vec<_>>());
        assert_eq!(change.upsert, [0]);
        assert!(change.remove.is_empty(), "a rename keeps the row's existing state slot");

        let (replacement, _) = split(json!({"sessions":[{"name":"claude/p/original","session_id":other}]}));
        assert_eq!(replacement[0].0, format!("id:{other}"));
        let change = diff(&sent_of(&after), &replacement, &replacement.iter().map(|(_, row)| row_digest(row)).collect::<Vec<_>>());
        assert_eq!(change.remove, [format!("id:{id}")]);
        let (legacy, _) = split(json!({"sessions":[{"name":"claude/p/original"}]}));
        assert_eq!(legacy[0].0, "name:claude/p/original");
    }

    #[test]
    fn pages_respect_the_byte_limit_and_isolate_oversized_items() {
        let pages = pages(vec![4, 4, 4, 20, 4], |n| *n, 10);
        assert_eq!(pages, vec![vec![4, 4], vec![4], vec![20], vec![4]]);
        let empty: Vec<Vec<usize>> = super::pages(Vec::new(), |n: &usize| *n, 10);
        assert_eq!(empty, vec![Vec::<usize>::new()]);
    }
}
