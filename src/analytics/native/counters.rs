//! Native usages indexed by request, or by cumulative session snapshot.
//! Snapshot producers never wait for the ledger, and never enqueue a transcript.
use super::*;
use serde_json::json;
use std::sync::{mpsc, OnceLock};

pub(super) fn request(record: &Value, row: &Value, at: i64) -> Option<Event> {
    let provider = text(record, "agent")?;
    let (id, input, output, cache, reasoning) = match provider {
        "kimi"
            if row["type"] == "usage.record"
                && matches!(row["agentId"].as_str(), None | Some("" | "main")) =>
        {
            let n = &row["usage"];
            let cache = sum(
                number(&n["inputCacheRead"]),
                number(&n["inputCacheCreation"]),
            );
            let id = text(row, "uuid")
                .or_else(|| text(row, "requestId"))
                .map(String::from)
                .unwrap_or_else(|| {
                    format!(
                        "{at}:{:?}:{:?}:{cache:?}",
                        number(&n["inputOther"]),
                        number(&n["output"])
                    )
                });
            (
                id,
                sum(number(&n["inputOther"]), cache),
                number(&n["output"]),
                cache,
                None,
            )
        }
        "agy" if row["source"] == "MODEL" && row["type"] == "PLANNER_RESPONSE" => {
            let read = number(&row["cache_read_tokens"]);
            (
                row["step_index"].as_u64()?.to_string(),
                sum(number(&row["input_tokens"]), read),
                number(&row["output_tokens"]),
                read,
                None,
            )
        }
        "qwen" if row["type"] == "assistant" && row["sessionId"] == record["conversation_id"] => {
            let usage = &row["usageMetadata"];
            let input = number(&usage["promptTokenCount"]);
            let cache = number(&usage["cachedContentTokenCount"])
                .filter(|n| input.is_some_and(|i| *n <= i));
            let candidates = number(&usage["candidatesTokenCount"]);
            let reasoning = number(&usage["thoughtsTokenCount"]);
            let output = match (number(&usage["totalTokenCount"]), input) {
                (Some(total), Some(i)) => total
                    .checked_sub(i)
                    .filter(|n| Some(*n) == candidates || Some(*n) == sum(candidates, reasoning)),
                _ => candidates,
            };
            (
                text(row, "uuid")?.to_owned(),
                input,
                output,
                cache,
                reasoning.filter(|n| output.is_some_and(|o| *n <= o)),
            )
        }
        _ => return None,
    };
    if input.is_none() && output.is_none() {
        return None;
    }
    let counters = Tokens {
        input_tokens: input,
        output_tokens: output,
        cache_tokens: cache,
        reasoning_tokens: reasoning,
    };
    let mut e = event(
        record,
        &format!("request:{id}:{:?}", counters.values()),
        at,
        Kind::RequestUsage { counters },
        None,
        "",
    )?;
    e.scope = Identity::new(&[provider, text(record, "conversation_id")?, "request", &id]);
    Some(e)
}

struct Sample {
    root: std::path::PathBuf,
    record: Value,
    totals: Value,
    model: Value,
    at: i64,
}

pub(crate) fn observe(
    root: std::path::PathBuf,
    record: &Value,
    totals: &Value,
    model: &Value,
    updated: &Value,
) {
    let Some(at) = updated.as_f64().filter(|t| t.is_finite()).map(|t| t as i64) else {
        return;
    };
    let now = Utc::now().timestamp_millis();
    if !(now - 300_000..=now + 300_000).contains(&at) {
        return;
    }
    let (Some(provider @ ("opencode" | "dsh")), Some(id)) =
        (text(record, "agent"), text(record, "conversation_id"))
    else {
        return;
    };
    static SENDER: OnceLock<mpsc::SyncSender<Sample>> = OnceLock::new();
    let queue = SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Sample>(128);
        let _ = std::thread::Builder::new()
            .name("token-observer".into())
            .spawn(move || {
                let mut recent = std::collections::HashMap::new();
                for s in rx {
                    let key = (
                        s.root.clone(),
                        s.record["agent"].to_string(),
                        s.record["conversation_id"].to_string(),
                    );
                    if recent.get(&key) == Some(&s.totals) {
                        continue;
                    }
                    let Ok(Some(mut db)) = Store::open_observer(&s.root.join("analytics")) else {
                        continue;
                    };
                    if save(
                        &mut db,
                        &s.record,
                        &s.totals,
                        &s.model,
                        s.at,
                        Utc::now().timestamp_millis(),
                    )
                    .is_ok()
                    {
                        if recent.len() >= 1024 {
                            recent.clear();
                        }
                        recent.insert(key, s.totals);
                    }
                }
            });
        tx
    });
    let profile = text(record, "account_id").unwrap_or(if provider == "dsh" {
        "native-dsh"
    } else {
        "native-opencode"
    });
    let _ = queue.try_send(Sample {
        root,
        record: json!({"agent":provider,"conversation_id":id,"account_id":profile}),
        totals: totals.clone(),
        model: json!(model.as_str().filter(|s| s.len() <= 96)),
        at,
    });
}

pub(super) fn save(
    db: &mut Store,
    record: &Value,
    totals: &Value,
    model: &Value,
    at: i64,
    now: i64,
) -> Result<()> {
    let (Some(read), Some(write), Some(plain), Some(output)) = (
        number(&totals["cache_read"]),
        number(&totals["cache_write"]),
        number(&totals["uncached_input"]),
        number(&totals["output"]),
    ) else {
        return Ok(());
    };
    let cache = sum(Some(read), Some(write));
    let input = sum(Some(plain), cache).context("Invalid input")?;
    let counters = Tokens {
        input_tokens: Some(input),
        output_tokens: Some(output),
        cache_tokens: cache,
        reasoning_tokens: number(&totals["reasoning"]).filter(|n| *n <= output),
    };
    let key = Identity::new(&[
        text(record, "agent").context("provider")?,
        text(record, "conversation_id").context("conversation")?,
    ]);
    let epoch = Identity::new(&["session-counters-v1"]);
    let id = format!("totals:{:?}:{read}", counters.values());
    let Some(mut batch) = db.native_batch(&key, now)? else {
        return Ok(());
    };
    let previous = batch.cursor(&key)?;
    let fingerprint = Identity::new(&[&id]);
    if previous
        .as_ref()
        .is_some_and(|(last, _)| last.0 == fingerprint.0)
    {
        return batch.commit();
    }
    let id = format!("{id}:{at}");
    let mut detail = super::super::store::detail::Detail::begin(
        &batch,
        record,
        &key,
        &epoch,
        previous.is_some(),
    )?;
    if let Some(d) = &mut detail {
        d.snapshot(model, previous.and_then(|(_, old)| read.checked_sub(old)));
    }
    let e = event(
        record,
        &id,
        at,
        Kind::Usage {
            epoch: epoch.clone(),
            counters,
        },
        None,
        "",
    )
    .context("Missing identity")?;
    if batch.record_native(&e, now, detail.as_mut())? {
        // The cursor offset holds the last cumulative cache-read count. Move it
        // only with a matching admitted baseline, never for a late projection.
        if let Some(d) = detail {
            if !d.advanced() {
                return batch.commit();
            }
            d.save(&batch, now)?;
        }
        batch.save_cursor(&key, &fingerprint, read, now)?;
    }
    batch.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::store::detail::{handle, Detail};

    #[test]
    fn projections_use_deltas_split_cache_and_reject_duplicates_late_and_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now().timestamp_millis();
        handle(dir.path(), json!({"action":"initialize"}), now - 10000).unwrap();
        let mut db = Store::open_observer(&dir.path().join("analytics"))
            .unwrap()
            .unwrap();
        for agent in ["opencode", "dsh", "hermes"] {
            let record = json!({"agent":agent,"conversation_id":"cid","account_id":"account"});
            let mut sample = |n, at| {
                let t = json!({"cache_read":n,"cache_write":2*n,"uncached_input":3*n,"output":4*n,"reasoning":n});
                save(
                    &mut db,
                    &record,
                    &t,
                    &json!("deepseek-v4-pro"),
                    now + at,
                    now,
                )
                .unwrap();
            };
            sample(3, -1000);
            sample(3, -900);
            sample(7, -2000);
            sample(4, -800);
            sample(4, -600);
            save(
                &mut db,
                &record,
                &json!({"input":600}),
                &Value::Null,
                now,
                now,
            )
            .unwrap();
        }
        let page = handle(
            dir.path(),
            json!({"action":"read","from":now-5000,"until":now+1}),
            now,
        )
        .unwrap();
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (row, agent) in rows.iter().zip(["opencode", "dsh", "hermes"]) {
            assert_eq!(row[1], agent);
            assert_eq!(row[4], "deepseek-v4-pro");
            assert_eq!(
                &row.as_array().unwrap()[5..],
                &[
                    json!(3),
                    json!(4),
                    json!(1),
                    json!(2),
                    json!(1),
                    Value::Null
                ]
            );
        }
    }

    #[test]
    fn authoritative_request_rows_only_and_separate_other_providers() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now().timestamp_millis();
        handle(dir.path(), json!({"action":"initialize"}), now - 10000).unwrap();
        let mut db = Store::open_observer(&dir.path().join("analytics"))
            .unwrap()
            .unwrap();
        let stamp = DateTime::from_timestamp_millis(now).unwrap().to_rfc3339();
        for (provider, row) in [
            (
                "kimi",
                json!({"time":now,"agentId":"main","type":"usage.record","usage":{"inputOther":5,"inputCacheRead":7,"inputCacheCreation":2,"output":4}}),
            ),
            (
                "agy",
                json!({"created_at":stamp,"step_index":1,"type":"PLANNER_RESPONSE","source":"MODEL","model":"gemini-4-neon-high","input_tokens":5,"cache_read_tokens":7,"output_tokens":4}),
            ),
            (
                "qwen",
                json!({"timestamp":stamp,"sessionId":"sid","uuid":"1","type":"assistant","model":"qwen3-coder","usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":7,"candidatesTokenCount":3,"thoughtsTokenCount":1,"totalTokenCount":16}}),
            ),
        ] {
            let record = json!({"agent":provider,"conversation_id":"sid"});
            let key = Identity::new(&[provider, "sid"]);
            let mut batch = db.native_batch(&key, now).unwrap().unwrap();
            let mut detail = Detail::begin(&batch, &record, &key, &key, false)
                .unwrap()
                .unwrap();
            detail.row(&row);
            let e = rows(&record, &row, "Stop").pop().unwrap();
            assert!(batch.record_native(&e, now, Some(&mut detail)).unwrap());
            assert!(!batch.record_native(&e, now, Some(&mut detail)).unwrap());
            batch.commit().unwrap();
            let mut unrelated = row.clone();
            unrelated["sessionId"] = json!("foreign");
            unrelated["agentId"] = json!("child");
            unrelated["source"] = json!("USER");
            assert!(rows(&record, &unrelated, "Stop").is_empty());
        }
        let page = handle(
            dir.path(),
            json!({"action":"read","from":now-5000,"until":now+1}),
            now,
        )
        .unwrap();
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (row, agent) in rows.iter().zip(["kimi", "agy", "qwen"]) {
            assert_eq!(row[1], agent);
            assert_eq!(
                &row.as_array().unwrap()[5..8],
                &[json!(5), json!(4), json!(7)]
            );
            assert_eq!(
                row[8],
                if agent == "kimi" {
                    json!(2)
                } else {
                    Value::Null
                }
            );
            assert_eq!(
                row[9],
                if agent == "qwen" {
                    json!(1)
                } else {
                    Value::Null
                }
            );
        }
    }
}
