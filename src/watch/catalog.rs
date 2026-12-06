//! Catalog rows: keys, change detection with volatile observation fields
//! masked, removal reasons and paging.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use zerus_watch_protocol::{self as protocol, reason};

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
