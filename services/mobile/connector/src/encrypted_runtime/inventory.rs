//! A tiered snapshot and its retained complete listing share one revision.
use super::{alerts, crypto, encoded, snapshot_budget, Failure, Result, Value};
use serde_json::json;

pub(super) const RETAINED_BYTES: usize = 32 * 1024 * 1024;
const TIER_BYTES: usize = super::snapshot_budget::PLAIN_BYTES - 64 * 1024;
const PAGE_BYTES: usize = 256 * 1024;
const PAGE_ROWS: usize = 64;
const REVISION_BYTES: usize = 64;
const LIGHT_FIELDS: &[&str] = &[
    "name",
    "run_id",
    "conversation_id",
    "phase",
    "activity",
    "reply_id",
    "mobile_unread_reply",
    "allowed_actions",
    "relay_scope_id",
];
pub(super) const READER: &str = "inventory_reader";
pub(super) const ROWS: &str = "inventory_rows";
pub(super) const UNAVAILABLE: &str = "Inventory is unavailable until the next complete listing";
const REVISION_CHANGED: &str = "Inventory revision changed";
const ROW_TOO_LARGE: &str = "Inventory row exceeds the page bound";
const INVALID_CURSOR: &str = "Inventory cursor is invalid";
const INVALID_PAYLOAD: &str = "Invalid inventory request";

pub(super) struct Snapshot {
    pub(super) listing_digest: String,
    legacy: Option<Vec<u8>>,
    tiered: Option<Vec<u8>>,
    pub(super) retained: Option<Retained>,
}

impl Snapshot {
    pub(super) fn fit(
        mut row: Value,
        plain: Vec<u8>,
        opted_in: bool,
        signals: &[bool],
    ) -> Result<Self> {
        let retainable = opted_in && plain.len() <= RETAINED_BYTES;
        match snapshot_budget::fit(&mut row, plain) {
            Ok(plain) => Ok(Self {
                listing_digest: super::publication::listing_digest(&mut row)?,
                legacy: Some(plain),
                tiered: None,
                retained: retainable.then(|| Retained::complete(row)).flatten(),
            }),
            Err(Failure::Retry) if retainable => {
                let (plain, retained) = tier(row, signals)?;
                Ok(Self {
                    // A tiered packet is inseparable from the exact retained revision.
                    listing_digest: zerus_relay::json::digest(&plain),
                    legacy: None,
                    tiered: Some(plain),
                    retained: Some(retained),
                })
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn for_reader(&self, opted_in: bool) -> Option<(&[u8], bool)> {
        if let Some(legacy) = &self.legacy {
            Some((legacy, false))
        } else if opted_in {
            self.tiered.as_deref().map(|bytes| (bytes, true))
        } else {
            None
        }
    }
}

pub(super) enum Request<'a> {
    Reader,
    Rows {
        revision: &'a str,
        after: Option<&'a str>,
    },
}

impl<'a> Request<'a> {
    pub(super) fn parse(operation: &str, body: &'a Value) -> Option<Self> {
        let payload = body.get("payload")?.as_object()?;
        if body["session"] != ""
            || payload.get("schema")?.as_u64() != Some(1)
            || payload.get("request_id")? != &body["request_id"]
        {
            return None;
        }
        match operation {
            READER if payload.len() == 2 => Some(Self::Reader),
            ROWS if payload.len() == 4 => {
                let revision = payload.get("revision")?.as_str().filter(|s| {
                    s.len() == REVISION_BYTES
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })?;
                let after = match payload.get("after")? {
                    Value::Null => None,
                    Value::String(value) if crypto::decode_fixed::<32>(value).is_ok() => {
                        Some(value.as_str())
                    }
                    _ => return None,
                };
                Some(Self::Rows { revision, after })
            }
            _ => None,
        }
    }
}

pub(super) fn refuse(error: &'static str) -> Value {
    crate::request::receipt("failed", Value::Null, Some(error))
}

pub(super) fn invalid_request() -> Value {
    refuse(INVALID_PAYLOAD)
}

pub(super) struct Retained {
    revision: String,
    rows: Vec<Value>,
    // Positions of the light rows, sorted by verified relay scope identity.
    light: Vec<usize>,
}

fn scope(row: &Value) -> &str {
    row["relay_scope_id"].as_str().unwrap_or_default()
}

fn recent(row: &Value) -> f64 {
    ["last_event_at", "last_reply_at", "started_at"]
        .into_iter()
        .filter_map(|field| row[field].as_f64())
        .fold(f64::NEG_INFINITY, f64::max)
}

fn light(row: &Value) -> Option<Value> {
    let row = row.as_object()?;
    Some(Value::Object(
        LIGHT_FIELDS
            .iter()
            .filter_map(|field| {
                row.get(*field)
                    .map(|value| ((*field).into(), value.clone()))
            })
            .collect(),
    ))
}

fn manifest(revision: &str, total: usize, full: usize) -> Value {
    json!({"schema": 1, "revision": revision, "total": total, "full": full, "light": total - full})
}

fn tier(mut row: Value, signals: &[bool]) -> Result<(Vec<u8>, Retained)> {
    let Value::Array(rows) = row["snapshot"]["sessions"].take() else {
        return Err(Failure::Retry);
    };
    if signals.len() != rows.iter().filter(|row| !alerts::archived(row)).count() {
        return Err(Failure::Retry);
    }
    let mut current = Vec::new();
    let mut archives = Vec::new();
    let mut full = Vec::new();
    let mut candidates = Vec::new();
    let mut projected = Vec::new();
    for row in rows {
        if alerts::archived(&row) {
            archives.push(row);
            continue;
        }
        let index = current.len();
        // A live input need keeps its details even when its notification was
        // muted or acknowledged. This also covers pending question cards.
        if signals[index] || alerts::native_need(&row, "input") {
            full.push(index);
            projected.push(row.clone());
        } else {
            candidates.push(index);
            projected.push(light(&row).ok_or(Failure::Retry)?);
        }
        current.push(row);
    }
    let total = current.len();
    candidates.sort_unstable_by(|&a, &b| {
        recent(&current[b])
            .total_cmp(&recent(&current[a]))
            .then_with(|| scope(&current[a]).cmp(scope(&current[b])))
    });

    // Encode the smallest complete roster once. Subsequent tier changes
    // replace one array element and the two counts, with exact encoded sizes.
    let placeholder = "0".repeat(REVISION_BYTES);
    row["snapshot"]["inventory"] = manifest(&placeholder, total, full.len());
    row["snapshot"]["sessions"] = json!([]);
    let mut manifest_bytes = encoded(&row["snapshot"]["inventory"])?.len();
    let mut size = encoded(&row)?.len();
    for value in projected.iter().chain(&archives) {
        size += encoded(value)?.len();
    }
    let rows = total + archives.len();
    size += rows.saturating_sub(1);
    if size > TIER_BYTES {
        return Err(Failure::Retry);
    }
    let mut upgrades = 0;
    for &index in &candidates {
        let next_manifest =
            encoded(&manifest(&placeholder, total, full.len() + upgrades + 1))?.len();
        let next = size - manifest_bytes - encoded(&projected[index])?.len()
            + next_manifest
            + encoded(&current[index])?.len();
        if next > TIER_BYTES {
            break;
        }
        size = next;
        manifest_bytes = next_manifest;
        upgrades += 1;
    }
    let (upgraded, remaining) = candidates.split_at(upgrades);
    let mut is_light = vec![false; total];
    for &index in remaining {
        is_light[index] = true;
    }
    let (revision, light) = Retained::identity(&current, &is_light)?;
    row["snapshot"]["inventory"] = manifest(&revision, total, full.len() + upgrades);
    row["snapshot"]["sessions"] = Value::Array(
        full.into_iter()
            .chain((0..total).filter(|&index| is_light[index]))
            .map(|index| std::mem::take(&mut projected[index]))
            .chain(upgraded.iter().map(|&index| current[index].clone()))
            .chain(archives)
            .collect(),
    );
    let plain = encoded(&row)?;
    if plain.len() != size || plain.len() > TIER_BYTES {
        return Err(Failure::Retry);
    }
    Ok((
        plain,
        Retained {
            revision,
            rows: current,
            light,
        },
    ))
}

impl Retained {
    fn identity(rows: &[Value], is_light: &[bool]) -> Result<(String, Vec<usize>)> {
        if rows.iter().any(|row| {
            row["name"].as_str().is_none_or(str::is_empty)
                || crypto::decode_fixed::<32>(scope(row)).is_err()
        }) {
            return Err(Failure::Retry);
        }
        let mut order: Vec<_> = (0..rows.len()).collect();
        order.sort_unstable_by_key(|&index| scope(&rows[index]));
        if order
            .windows(2)
            .any(|p| scope(&rows[p[0]]) == scope(&rows[p[1]]))
        {
            return Err(Failure::Retry);
        }
        let cut: Vec<_> = order.iter().map(|&i| (&rows[i], is_light[i])).collect();
        let revision = zerus_relay::json::digest(encoded(&cut)?);
        Ok((
            revision,
            order.into_iter().filter(|&i| is_light[i]).collect(),
        ))
    }

    fn complete(mut row: Value) -> Option<Self> {
        let Value::Array(mut rows) = row["snapshot"]["sessions"].take() else {
            return None;
        };
        rows.retain(|row| !alerts::archived(row));
        let (revision, light) = Self::identity(&rows, &vec![false; rows.len()]).ok()?;
        Some(Self {
            revision,
            rows,
            light,
        })
    }

    pub(super) fn page(
        &self,
        revision: &str,
        after: Option<&str>,
        request_id: &str,
    ) -> Result<Value> {
        let mut result =
            json!({"schema": 1, "revision": self.revision, "rows": [], "next_after": null});
        if revision != self.revision {
            return Ok(crate::request::receipt(
                "failed",
                result,
                Some(REVISION_CHANGED),
            ));
        }
        let from = if let Some(after) = after {
            match self
                .light
                .binary_search_by(|&index| scope(&self.rows[index]).cmp(after))
            {
                Ok(index) => index + 1,
                Err(_) => return Ok(refuse(INVALID_CURSOR)),
            }
        } else {
            0
        };
        let remaining = &self.light[from..];
        // Charge the actual receipt framing and a longest possible cursor.
        let mut empty = crate::request::receipt("completed", result.clone(), None);
        empty["request_id"] = json!(request_id);
        empty["result"]["next_after"] = json!(crypto::encode(&[0; 32]));
        let mut size = encoded(&empty)?.len();
        let mut rows = Vec::new();
        for &index in remaining.iter().take(PAGE_ROWS) {
            let row = &self.rows[index];
            size += encoded(row)?.len() + usize::from(!rows.is_empty());
            if size > PAGE_BYTES {
                if rows.is_empty() {
                    return Ok(refuse(ROW_TOO_LARGE));
                }
                break;
            }
            rows.push(row.clone());
        }
        if rows.len() < remaining.len() {
            result["next_after"] = json!(scope(rows.last().ok_or(Failure::Retry)?));
        }
        result["rows"] = Value::Array(rows);
        Ok(crate::request::receipt("completed", result, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn listing(count: usize, details: usize) -> Value {
        let rows: Vec<_> = (0..count)
            .map(|index| {
                let id = (index as u64).to_be_bytes();
                let mut scope = [0; 32];
                scope[..id.len()].copy_from_slice(&id);
                json!({
                    "name": format!("codex/fixture/{index:05}"),
                    "run_id": format!("00000000-0000-4000-8000-{index:012}"),
                    "conversation_id": format!("00000000-0001-4000-8000-{index:012}"),
                    "phase": "ready", "activity": "idle", "reply_id": null,
                    "mobile_unread_reply": false, "allowed_actions": ["inspect", "send"],
                    "relay_scope_id": crypto::encode(&scope),
                    "last_event_at": index, "state": "running", "details": "x".repeat(details),
                })
            })
            .collect();
        json!({"snapshot": {"sessions": rows, "mobile_accounts": {"accounts": []}}, "online": true})
    }

    fn fit(row: Value, opted_in: bool, signals: &[bool]) -> Result<Snapshot> {
        let plain = encoded(&row).unwrap();
        Snapshot::fit(row, plain, opted_in, signals)
    }

    #[test]
    fn fitting_legacy_bytes_are_identical_even_for_an_opted_in_phone() {
        let row = listing(15, 250);
        let bytes = encoded(&row).unwrap();
        let prepared = fit(row, true, &[]).unwrap();
        assert_eq!(prepared.for_reader(true), Some((bytes.as_slice(), false)));
        assert_eq!(prepared.for_reader(false), Some((bytes.as_slice(), false)));
        assert!(prepared.retained.is_some());
    }

    #[test]
    fn tiers_keep_signals_and_suppressed_questions_full_with_most_recent_upgrades() {
        let mut row = listing(600, 4000);
        row["snapshot"]["sessions"][3]["pending_question_count"] = json!(1);
        row["snapshot"]["sessions"][3]["notification_preferences"] = json!({"muted": true});
        row["snapshot"]["sessions"][4]["mobile_attention"] = json!([{"question_id": "waiting"}]);
        let original = row["snapshot"]["sessions"].as_array().unwrap().clone();
        let mut signals = vec![false; original.len()];
        signals[..3].fill(true);
        let prepared = fit(row, true, &signals).unwrap();
        assert!(prepared.for_reader(false).is_none());
        let (bytes, tiered) = prepared.for_reader(true).unwrap();
        assert!(tiered && bytes.len() <= TIER_BYTES);
        let packet: Value = serde_json::from_slice(bytes).unwrap();
        let rows = packet["snapshot"]["sessions"].as_array().unwrap();
        let full = rows
            .iter()
            .filter(|row| row.get("details").is_some())
            .count();
        assert_eq!(rows.len(), 600);
        assert!(full > 5 && full < rows.len());
        let manifest = &packet["snapshot"]["inventory"];
        assert_eq!(
            manifest,
            &super::manifest(&prepared.retained.unwrap().revision, 600, full)
        );
        assert_eq!(rows[..5], original[..5]);
        assert_eq!(rows[5]["name"], original[5]["name"]);
        assert_eq!(rows[5].as_object().unwrap().len(), LIGHT_FIELDS.len());
        for field in LIGHT_FIELDS {
            assert_eq!(rows[5][field], original[5][field]);
        }
        assert_eq!(
            rows[rows.len() - (full - 5)..].iter().collect::<Vec<_>>(),
            original.iter().rev().take(full - 5).collect::<Vec<_>>()
        );
    }

    #[test]
    fn fixture_inventory_accounting_and_the_retained_bound_fail_closed() {
        for count in [231, 600, 5000] {
            let row = listing(count, 4100);
            let legacy_bytes = encoded(&row).unwrap().len();
            let (opted, legacy) = (
                fit(row.clone(), true, &vec![false; count]),
                fit(row, false, &[]),
            );
            let output = opted
                .as_ref()
                .ok()
                .and_then(|packet| packet.for_reader(true));
            println!(
                "rows={count} legacy_bytes={legacy_bytes} opted_bytes={:?}",
                output.map(|(bytes, _)| bytes.len())
            );
            match count {
                231 => {
                    let (plain, tiered) = output.unwrap();
                    assert!(!tiered);
                    assert_eq!(legacy.unwrap().for_reader(false).unwrap().0, plain);
                }
                600 => {
                    assert!(output.unwrap().1);
                    assert!(matches!(legacy, Err(Failure::Retry)));
                }
                _ => {
                    assert!(matches!(opted, Err(Failure::Retry)));
                    assert!(matches!(legacy, Err(Failure::Retry)));
                }
            }
        }
        let mut oversized = listing(1, 0);
        oversized["snapshot"]["sessions"][0]["details"] = json!("x".repeat(RETAINED_BYTES));
        assert!(matches!(
            fit(oversized, true, &[false]),
            Err(Failure::Retry)
        ));
        let signal = listing(1, 1024 * 1024);
        assert!(matches!(fit(signal, true, &[true]), Err(Failure::Retry)));

        let mut reserve = listing(2, 0);
        reserve["snapshot"]["sessions"][0]["details"] =
            json!("x".repeat(snapshot_budget::PLAIN_BYTES - 64 * 1024 - 128));
        reserve["snapshot"]["sessions"][1]["details"] = json!("x".repeat(96 * 1024));
        assert!(matches!(
            fit(reserve, true, &[true, false]),
            Err(Failure::Retry)
        ));
    }

    #[test]
    fn pages_return_exact_light_rows_in_scope_order_with_byte_and_count_bounds() {
        let request_id = "00000000-0000-4000-8000-000000000001";
        for details in [1, 4500] {
            let listing = listing(160, details);
            let rows = listing["snapshot"]["sessions"].as_array().unwrap().clone();
            let is_light = vec![true; rows.len()];
            let (revision, light) = Retained::identity(&rows, &is_light).unwrap();
            let retained = Retained {
                revision,
                rows,
                light,
            };
            let mut cursor = None::<String>;
            let mut observed = BTreeMap::new();
            let mut previous = None::<String>;
            loop {
                let mut receipt = retained
                    .page(&retained.revision, cursor.as_deref(), request_id)
                    .unwrap();
                receipt["request_id"] = json!(request_id);
                assert!(encoded(&receipt).unwrap().len() <= PAGE_BYTES);
                assert_eq!(receipt["state"], "completed");
                let page = receipt["result"]["rows"].as_array().unwrap();
                assert!(!page.is_empty() && page.len() <= PAGE_ROWS);
                for row in page {
                    let id = scope(row).to_owned();
                    assert!(previous.as_ref().is_none_or(|old| old < &id));
                    previous = Some(id.clone());
                    assert!(observed.insert(id, row.clone()).is_none());
                }
                cursor = receipt["result"]["next_after"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
                assert_eq!(cursor, previous);
            }
            assert_eq!(
                observed,
                retained
                    .rows
                    .iter()
                    .map(|row| (scope(row).to_owned(), row.clone()))
                    .collect()
            );
            let refused = retained
                .page(&"0".repeat(REVISION_BYTES), None, request_id)
                .unwrap();
            assert_eq!(refused["state"], "failed");
            assert_eq!(refused["result"]["revision"], retained.revision);
            assert_eq!(refused["result"]["rows"], json!([]));
        }
    }

    #[test]
    fn a_single_oversized_row_is_refused_without_advancing_or_returning_rows() {
        let row = listing(1, PAGE_BYTES);
        let rows = row["snapshot"]["sessions"].as_array().unwrap().clone();
        let (revision, light) = Retained::identity(&rows, &[true]).unwrap();
        let retained = Retained {
            revision,
            rows,
            light,
        };
        let id = "00000000-0000-4000-8000-000000000001";
        let receipt = retained.page(&retained.revision, None, id).unwrap();
        assert_eq!(receipt, refuse(ROW_TOO_LARGE));
    }
}
