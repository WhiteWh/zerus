//! GLM Coding Plan quota replies, a key's public fingerprints and its shared snapshot.
use super::*;

// The plan that a reply's `usage_binding` marker names.
pub(super) const SOURCE: &str = "zai";
// The one host that receives the key, never text a person or a tool supplies.
const HOST: &str = "https://api.z.ai";
const MAX_KEY: usize = 4096;
const MAX_DETAIL: usize = 160;
const PLAN: &str = "GLM Coding Plan";
// This cache's files are `account-status/<STEM>.json` and `<STEM>.lock`.
const STEM: &str = "zai-usage";

pub(super) fn usable(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY
        && !key.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// The key's public name: the start of this digest is in every reply's marker
// and the whole digest is part of the shared snapshot's cache key.
pub(super) fn fingerprint(key: &str) -> String {
    digest(key.as_bytes())
}

// On every reply about that plan, whatever the usage status.
pub(super) fn marker(key: &str) -> Value {
    json!({"source": SOURCE, "credential": &fingerprint(key)[..16]})
}

// One snapshot per key and host: another key or host never inherits it.
pub(super) fn cache_key(key: &str) -> String {
    digest(
        json!(["zai-usage-v1", HOST, fingerprint(key)])
            .to_string()
            .as_bytes(),
    )
}

pub(super) fn parse(body: &[u8]) -> Option<Value> {
    let reply: Value = serde_json::from_slice(body).ok()?;
    if reply["code"] != 200 || reply["success"] != true {
        return None;
    }
    let mut usage = json!({"plan": plan(&reply["data"])});
    for row in reply["data"]["limits"].as_array()? {
        // A later row for a window replaces nothing: the first one wins.
        let (id, used) = match (window_id(row), used_percent(row)) {
            (Some(id), Some(used)) if usage.get(id).is_none() => (id, used),
            _ => continue,
        };
        let mut window = json!({"used_percent": used});
        if let Some(reset) = resets_at(row) {
            window["resets_at"] = json!(reset);
        }
        usage[id] = window;
    }
    // No row became a window, so there is no usage to show.
    if usage.as_object()?.len() == 1 {
        return None;
    }
    Some(usage)
}

// Rows become windows only by type, unit and number, never by position.
fn window_id(row: &Value) -> Option<&'static str> {
    if !matches!(row["type"].as_str(), Some("CREDIT_LIMIT" | "TOKENS_LIMIT")) {
        return None;
    }
    match (row["unit"].as_u64(), row["number"].as_u64()) {
        (Some(3), Some(5)) => Some("five_hour"),
        (Some(6), Some(1)) => Some("seven_day"),
        _ => None,
    }
}

// 100 * currentValue / usage when both are finite and non-negative and
// usage >= currentValue; otherwise the row's percentage. Never NaN or
// negative: a row without such a share shows nothing.
fn used_percent(row: &Value) -> Option<f64> {
    match (number(&row["currentValue"]), number(&row["usage"])) {
        // The pool must be positive, so 0 / 0 is no share; nothing used is.
        (Some(current), Some(total)) if total > 0.0 && (0.0..=total).contains(&current) => {
            // Divides before it multiplies: `100 * current` could overflow to
            // infinity for a huge `currentValue`, while `current / total` is
            // at most 1.
            Some(100.0 * (current / total))
        }
        _ => number(&row["percentage"]),
    }
    .filter(|v| *v >= 0.0)
}

// nextResetTime / 1000 as whole seconds, rounded down, when it is a finite
// number of at least 1000: every other provider sends whole seconds or an ISO
// date, and the Teams launch writer reads seconds as integers. A positive
// count below that floors to the epoch, which is no reset time. A float has
// no `TryFrom` for `u64`, so the checked conversion is this range test.
fn resets_at(row: &Value) -> Option<u64> {
    let ms = number(&row["nextResetTime"])?;
    let seconds = (ms / 1000.0).floor();
    if (1.0..u64::MAX as f64).contains(&seconds) {
        Some(seconds as u64)
    } else {
        None
    }
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

// "GLM Coding Plan" plus the tier of a known level.
fn plan(data: &Value) -> String {
    let tier = match data["level"].as_str() {
        Some("lite") => " Lite",
        Some("pro") => " Pro",
        Some("max") => " Max",
        _ => "",
    };
    format!("{PLAN}{tier}")
}

// Body code 500 or 1001 says the key has no plan or was not accepted. The
// detail is bounded and carries no control characters.
pub(super) fn refusal(body: &[u8]) -> Option<String> {
    let reply: Value = serde_json::from_slice(body).ok()?;
    if !matches!(reply["code"].as_u64(), Some(500 | 1001)) {
        return None;
    }
    Some(
        reply["msg"]
            .as_str()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_DETAIL)
            .collect(),
    )
}

// What one request answered. `Refused` says the key has no plan or was not
// accepted, with the bounded detail of the service's reply.
#[derive(Debug, PartialEq)]
pub(super) enum Reply {
    Usage(Value),
    RateLimited(u64),
    Refused(String),
    Unavailable,
}

pub(super) fn url() -> String {
    format!("{HOST}/api/monitor/usage/quota/limit")
}

// The public projection of an entry, the only shape this module answers or
// writes to disk. A seed reply contributes nothing but these fields, and a
// plan that carries the key is no plan.
fn snapshot(value: &Value, secret: &str) -> Value {
    let windows: Vec<_> = value["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let id = w["id"].as_str()?;
            let minutes = match id {
                "five_hour" => 300,
                "seven_day" => 10080,
                _ => return None,
            };
            let used = w["used_percent"]
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)?;
            let mut window =
                json!({"id":id,"label":"","used_percent":used,"window_minutes":minutes});
            // Whole seconds only, as `parse` writes them: the readers of a
            // reply take integers, so a float is no reset time.
            if let Some(reset) = w["resets_at"].as_u64() {
                window["resets_at"] = json!(reset);
            }
            Some(window)
        })
        // The two windows this module knows, at most, as Claude's snapshot
        // bounds its own.
        .take(2)
        .collect();
    let status = match value["status"].as_str() {
        Some("ok") => "ok",
        Some("rate_limited") => "rate_limited",
        _ => "unavailable",
    };
    let checked_at = (!windows.is_empty())
        .then(|| value["checked_at"].as_u64())
        .flatten();
    json!({"status":status,"windows":windows,"plan":stored_plan(&value["plan"], secret),
        "detail":bounded(&value["detail"]),"checked_at":checked_at,
        "attempted_at":value["attempted_at"].as_u64(),"retry_at":value["retry_at"].as_u64()})
}

// A public string of at most MAX_DETAIL characters and no control character;
// anything else is no value at all.
fn bounded(value: &Value) -> Value {
    match value.as_str() {
        Some(text) => json!(text
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_DETAIL)
            .collect::<String>()),
        None => Value::Null,
    }
}

// The plan of an entry as it is stored, or no plan when the key is in its
// text: server text never reaches the cache with the key in it, for the plan
// as for the detail. The key is looked for in the whole text, so a key that
// the cut of `bounded` would shorten leaves no start of itself, and in the
// stored text, where no control character splits it any more.
fn stored_plan(value: &Value, secret: &str) -> Value {
    let stored = bounded(value);
    let carries = |text: &Value| text.as_str().is_some_and(|text| text.contains(secret));
    if carries(value) || carries(&stored) {
        Value::Null
    } else {
        stored
    }
}

/// One snapshot per key on this computer, with the intervals, the lock and the
/// entry limit of the Claude cache: every account that shows the plan shares
/// it, so the key is asked once. No history grows.
pub(super) fn get(
    config_dir: &Path,
    key: &str,
    seed: &Value,
    clock: impl FnOnce() -> u64,
    fetch: impl FnOnce() -> Reply,
) -> Result<Value> {
    let dir = config_dir.join("account-status");
    private_dir(&dir)?;
    let _lock = claude_usage::lock(&dir, STEM)?;
    let now = clock();
    // The key stays at hand under its own name, to keep it out of a detail or
    // a plan that carries it; the entry is named by its cache key.
    let secret = key;
    let key = cache_key(key);
    let mut entries = claude_usage::entries(&dir, STEM)?;
    let mut data = snapshot(entries.get(&key).unwrap_or(seed), secret);
    if claude_usage::ready_at(&data) > now {
        return Ok(data);
    }
    claude_usage::admit(&mut entries, &key, now)?;
    // Reserve a conservative cooldown before the request, as the Claude cache
    // does. A killed inspector cannot cause another process to repeat a
    // request whose outcome is unknown.
    data["attempted_at"] = json!(now);
    data["retry_at"] = json!(now.saturating_add(claude_usage::UNKNOWN_RETRY));
    data["status"] = json!("unavailable");
    entries.insert(key.clone(), data.clone());
    claude_usage::store(&dir, STEM, &entries)?;
    match fetch() {
        Reply::Usage(usage) => {
            let mut windows = Vec::new();
            for (id, minutes) in [("five_hour", 300), ("seven_day", 10080)] {
                let w = &usage[id];
                if let Some(window) = inspection::window(
                    id,
                    "",
                    w["used_percent"].as_f64(),
                    Some(minutes),
                    w["resets_at"].clone(),
                ) {
                    windows.push(window);
                }
            }
            data["windows"] = json!(windows);
            data["plan"] = usage["plan"].clone();
            data["checked_at"] = json!(now);
            data["status"] = json!("ok");
            data["detail"] = Value::Null;
            data["retry_at"] = Value::Null;
        }
        Reply::RateLimited(seconds) => {
            data["status"] = json!("rate_limited");
            data["retry_at"] = json!(seconds.max(now.saturating_add(claude_usage::INTERVAL)));
        }
        // The service answered and said why: only the failure interval
        // applies, and the last windows and plan stay. The detail is text the
        // service sent, and a changed endpoint could echo the key in it: such
        // a detail is stored empty, so no reply and no cache file keeps it.
        Reply::Refused(detail) => {
            data["status"] = json!("unavailable");
            let detail = if detail.contains(secret) {
                String::new()
            } else {
                detail
            };
            data["detail"] = json!(detail);
            data["retry_at"] = json!(now.saturating_add(claude_usage::INTERVAL));
        }
        // The outcome is unknown, so the reservation stands and nothing else
        // changes.
        Reply::Unavailable => {}
    }
    data = snapshot(&data, secret);
    entries.insert(key, data.clone());
    claude_usage::store(&dir, STEM, &entries)?;
    Ok(data)
}

/// A listing reads the bounded usage cache once, even with several keys.
/// Nothing is written and no quota request is made.
pub(super) fn cached_snapshots(config_dir: &Path) -> impl Fn(&str) -> Option<Value> {
    let entries = claude_usage::entries(&config_dir.join("account-status"), STEM).ok();
    move |key| {
        entries
            .as_ref()?
            .get(&cache_key(key))
            .filter(|v| v.is_object())
            .cloned()
    }
}

#[cfg(test)]
pub(super) fn cached(config_dir: &Path, key: &str) -> Option<Value> {
    cached_snapshots(config_dir)(key)
}

/// What a listing shows of a snapshot: its status, windows and times, the
/// plan it names under `identity`, and the marker of `key`. An empty plan
/// names none. Nothing else of the snapshot leaves through here: never the
/// key, the stored `plan` field or the service's `detail`.
pub(super) fn public(snapshot: &Value, key: &str) -> Value {
    let mut shown = json!({});
    for field in [
        "status",
        "windows",
        "checked_at",
        "attempted_at",
        "retry_at",
    ] {
        if let Some(value) = snapshot.get(field) {
            shown[field] = value.clone();
        }
    }
    let mut identity = json!({});
    if let Some(plan) = snapshot["plan"].as_str().filter(|plan| !plan.is_empty()) {
        identity["plan"] = json!(plan);
    }
    shown["identity"] = identity;
    shown["usage_binding"] = marker(key);
    shown
}

// The one request this module makes, read by its own readers. The key travels
// only in curl's private stdin configuration, never in argv.
pub(super) fn http(url: &str, key: &str) -> Reply {
    http_from(url, key, parse, refusal)
}

/// `http` read through the two readers of a source table row in place of this
/// module's own. A row's readers keep the contract of `parse` and `refusal`:
/// usage is numbers only, and a refusal reader answers a detail it has already
/// cut and cleaned, as the one `get` compares with the whole key.
pub(super) fn http_from(
    url: &str,
    key: &str,
    parser: fn(&[u8]) -> Option<Value>,
    refusal: fn(&[u8]) -> Option<String>,
) -> Reply {
    use inspection::HttpReply;
    if !usable(key) {
        return Reply::Unavailable;
    }
    // Without `Bearer`, and in English so a detail reads the same everywhere.
    let headers = [
        format!("Authorization: {key}"),
        "Accept-Language: en-US,en".to_owned(),
    ];
    match inspection::quota_http(url, &headers) {
        // The service answered: its usage, else its reason for refusing the
        // key. Server text never reaches the cache with the key in it. The
        // detail is cut to MAX_DETAIL characters before `get` compares it with
        // the key, so a key past that cut, or longer than it, is looked for
        // here, in the whole body and by bytes: such a refusal keeps no detail
        // at all. Usage is numbers only, so a body that parses as usage is
        // unaffected.
        HttpReply::Body(body) => {
            let detail = refusal(&body).map(|detail| {
                if carries(&body, key) {
                    String::new()
                } else {
                    detail
                }
            });
            parser(&body)
                .map(Reply::Usage)
                .or_else(|| detail.map(Reply::Refused))
                .unwrap_or(Reply::Unavailable)
        }
        HttpReply::RateLimited(seconds) => Reply::RateLimited(seconds),
        HttpReply::Failed | HttpReply::Refused => Reply::Unavailable,
    }
}

// Whether `body` holds the key as bytes: a run of the key's length equal to
// it, whatever stands around it.
fn carries(body: &[u8], key: &str) -> bool {
    body.windows(key.len())
        .any(|window| window == key.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use crate::accounts::inspection::now;
    use std::io::Read;
    use std::time::Duration;

    const CREDIT_REPLY: &str = r#"{"code":200,"msg":"Operation successful","data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":28000,"currentValue":11941,"remaining":16058,"percentage":42,"nextResetTime":1796953417169},
 {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":140000,"currentValue":11941,"remaining":128058,"percentage":8,"nextResetTime":1797445989997}],"level":"max"},"success":true}"#;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn parse_matches_rows_by_type_unit_and_number_never_by_position() {
        let value = parse(CREDIT_REPLY.as_bytes()).unwrap();
        assert!(near(
            value["five_hour"]["used_percent"].as_f64().unwrap(),
            100.0 * 11941.0 / 28000.0
        ));
        assert!(near(
            value["seven_day"]["used_percent"].as_f64().unwrap(),
            100.0 * 11941.0 / 140000.0
        ));
        assert_eq!(value["five_hour"]["resets_at"], 1796953417);
        assert_eq!(value["plan"], "GLM Coding Plan Max");
        // The weekly row first, a monthly MCP pool and a 3-hour row in between.
        let reordered = br#"{"code":200,"success":true,"data":{"level":"pro","limits":[
 {"type":"TIME_LIMIT","unit":5,"number":1,"usage":4000,"currentValue":40,"percentage":1},
 {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":60000,"currentValue":5000,"percentage":8},
 {"type":"CREDIT_LIMIT","unit":3,"number":3,"usage":9000,"currentValue":9,"percentage":0}]}}"#;
        let value = parse(reordered).unwrap();
        assert_eq!(value["plan"], "GLM Coding Plan Pro");
        assert!(value.get("five_hour").is_none());
        assert!(near(
            value["seven_day"]["used_percent"].as_f64().unwrap(),
            100.0 * 5000.0 / 60000.0
        ));
    }

    #[test]
    fn parse_falls_back_to_the_reported_percentage_and_names_unknown_tiers() {
        let legacy = br#"{"code":200,"success":true,"data":{"level":"team","limits":[
 {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":42},
 {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":8,"nextResetTime":1786112351998},
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":2600,"percentage":100}]}}"#;
        let value = parse(legacy).unwrap();
        assert_eq!(value["five_hour"]["used_percent"].as_f64().unwrap(), 42.0);
        assert!(value["five_hour"].get("resets_at").is_none());
        assert_eq!(value["seven_day"]["resets_at"], 1786112351);
        assert_eq!(value["plan"], "GLM Coding Plan");
        // A row after the recognized ones still never wins by position.
        assert!(!value.to_string().contains("2600"));
    }

    #[test]
    fn parse_omits_a_bad_reset_time_and_needs_one_usable_row() {
        let reply = br#"{"code":200,"success":true,"data":{"level":"lite","limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":100,"percentage":5,"nextResetTime":"soon"},
 {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":10000,"currentValue":200,"percentage":2,"nextResetTime":-5}]}}"#;
        let value = parse(reply).unwrap();
        assert!(value["five_hour"].get("resets_at").is_none());
        assert!(value["seven_day"].get("resets_at").is_none());
        assert!(near(
            value["five_hour"]["used_percent"].as_f64().unwrap(),
            5.0
        ));
        assert_eq!(value["plan"], "GLM Coding Plan Lite");
        // Review Focus 1: a zero reset time is no reset time, and changes nothing else.
        let zero = br#"{"code":200,"success":true,"data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":100,"percentage":5,"nextResetTime":0}]}}"#;
        let value = parse(zero).unwrap();
        assert!(value["five_hour"].get("resets_at").is_none());
        assert!(near(
            value["five_hour"]["used_percent"].as_f64().unwrap(),
            5.0
        ));
        // No usable row is no usage.
        let unusable = br#"{"code":200,"success":true,"data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":0,"currentValue":0},
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":10,"currentValue":-1}]}}"#;
        assert!(parse(unusable).is_none(), "no usable row is no usage");
    }

    #[test]
    fn a_reset_time_below_one_whole_second_is_no_reset_time() {
        // A positive millisecond count under 1000 floors to the epoch, which
        // is no reset time: the window stays, and nothing else changes.
        let reply = br#"{"code":200,"success":true,"data":{"level":"max","limits":[
         {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":100,"nextResetTime":999},
         {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":10000,"currentValue":200,"nextResetTime":1}]}}"#;
        let value = parse(reply).unwrap();
        assert!(value["five_hour"].get("resets_at").is_none(), "{value}");
        assert!(value["seven_day"].get("resets_at").is_none(), "{value}");
        assert!(near(
            value["five_hour"]["used_percent"].as_f64().unwrap(),
            5.0
        ));
        assert!(near(
            value["seven_day"]["used_percent"].as_f64().unwrap(),
            2.0
        ));
        assert_eq!(value["plan"], "GLM Coding Plan Max");
        // A whole second, even the first, is a reset time.
        let whole = br#"{"code":200,"success":true,"data":{"limits":[
         {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":100,"nextResetTime":1000}]}}"#;
        assert_eq!(parse(whole).unwrap()["five_hour"]["resets_at"], 1);
    }

    #[test]
    fn a_reset_time_beyond_every_whole_second_is_no_reset_time() {
        let reply = br#"{"code":200,"success":true,"data":{"level":"pro","limits":[
         {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":100,"nextResetTime":1e300},
         {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":10000,"currentValue":500}]}}"#;
        let value = parse(reply).unwrap();
        let window = &value["five_hour"];
        assert!(window.get("resets_at").is_none(), "{value}");
        assert!(near(window["used_percent"].as_f64().unwrap(), 5.0));
        assert_eq!(value["plan"], "GLM Coding Plan Pro");
        // The other row of the reply is as it would be without it.
        assert!(value["seven_day"].get("resets_at").is_none());
        assert!(near(
            value["seven_day"]["used_percent"].as_f64().unwrap(),
            5.0
        ));
    }

    #[test]
    fn parse_drops_or_falls_back_for_a_row_that_is_alone_in_its_window() {
        // Review Focus 2: each row is the only one for its window, so its own
        // share decides; no row in front of it can hide it.
        let five_hour = |row: &str| {
            let body = format!(r#"{{"code":200,"success":true,"data":{{"limits":[{row}]}}}}"#);
            parse(body.as_bytes()).map(|value| value["five_hour"]["used_percent"].as_f64())
        };
        // More used than the pool holds: the row's share, or nothing without one.
        assert_eq!(
            five_hour(
                r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":2600,"percentage":100}"#
            ),
            Some(Some(100.0))
        );
        assert_eq!(
            five_hour(
                r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":2600}"#
            ),
            None
        );
        // Numbers that are not numbers: the row's share, or nothing without one.
        assert_eq!(
            five_hour(
                r#"{"type":"TOKENS_LIMIT","unit":3,"number":5,"currentValue":"12","percentage":7}"#
            ),
            Some(Some(7.0))
        );
        assert_eq!(
            five_hour(
                r#"{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":"x","currentValue":1,"percentage":"half"}"#
            ),
            None
        );
        // A negative share is never shown; a share of zero is.
        assert_eq!(
            five_hour(
                r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":-1,"percentage":-3}"#
            ),
            None
        );
        assert_eq!(
            five_hour(
                r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":0,"percentage":0}"#
            ),
            Some(Some(0.0))
        );
    }

    #[test]
    fn a_row_with_nothing_used_and_no_percentage_has_a_share_of_zero() {
        // Alone in its window, so nothing else can decide for it: `usage` at
        // least `currentValue`, both non-negative, is a share, also of 0.
        let idle = br#"{"code":200,"success":true,"data":{"limits":[
         {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":0}]}}"#;
        let value = parse(idle).unwrap();
        assert_eq!(value["five_hour"]["used_percent"].as_f64(), Some(0.0));
        assert!(value["five_hour"].get("resets_at").is_none());
        // 0 / 0 is no share: the row's `percentage`, or nothing without one.
        let empty = br#"{"code":200,"success":true,"data":{"limits":[
         {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":0,"currentValue":0,"percentage":4}]}}"#;
        assert_eq!(
            parse(empty).unwrap()["five_hour"]["used_percent"].as_f64(),
            Some(4.0)
        );
        // A negative share is no share either: the row's `percentage`.
        let negative = br#"{"code":200,"success":true,"data":{"limits":[
         {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":-1,"percentage":3}]}}"#;
        assert_eq!(
            parse(negative).unwrap()["five_hour"]["used_percent"].as_f64(),
            Some(3.0)
        );
    }

    #[test]
    fn refusal_keeps_a_bounded_detail_for_the_two_known_body_codes() {
        let long = format!(
            r#"{{"code":500,"msg":"{}","success":false}}"#,
            "é.\\u0007".repeat(200)
        );
        let detail = refusal(long.as_bytes()).unwrap();
        assert_eq!(detail.chars().count(), 160);
        assert!(!detail.contains('\u{7}'));
        assert_eq!(
            refusal(br#"{"code":1001,"msg":"Authentication parameter not received in Header","success":false}"#).as_deref(),
            Some("Authentication parameter not received in Header")
        );
        assert_eq!(
            refusal(br#"{"code":500,"message":"no plan"}"#),
            Some(String::new()),
            "only msg is read"
        );
        assert!(
            refusal(br#"{"code":1302,"msg":"Too many requests","success":false}"#).is_none(),
            "an unknown code is not a refusal"
        );
        assert!(refusal(CREDIT_REPLY.as_bytes()).is_none());
    }

    #[test]
    fn parse_refuses_replies_that_are_not_a_success_with_limits() {
        for body in [
            r#"{"code":500,"msg":"no coding plan","success":false}"#,
            r#"{"code":1001,"msg":"Authentication parameter not received in Header","success":false}"#,
            r#"{"code":200,"success":false,"data":{"limits":[{"type":"CREDIT_LIMIT","unit":3,"number":5,"percentage":42}]}}"#,
            r#"{"code":200,"success":true,"data":{"limits":{"unit":3}}}"#,
            r#"{"code":200,"success":true,"data":{"limits":[]}}"#,
            r#"{"code":200,"success":true}"#,
            "not json",
            "",
        ] {
            assert!(parse(body.as_bytes()).is_none(), "{body}");
        }
    }

    #[test]
    fn key_rules_fingerprints_and_markers_never_expose_the_key() {
        assert!(!usable(""));
        assert!(!usable("a b"));
        assert!(!usable("a\nb"));
        assert!(!usable(&"k".repeat(4097)));
        assert!(usable(&"k".repeat(4096)));
        assert_eq!(fingerprint("synthetic-zai-key").len(), 64);
        // The unsalted SHA-256 of the key, and of the compact array
        // ["zai-usage-v1", "https://api.z.ai", <fingerprint>].
        assert_eq!(
            fingerprint("synthetic-zai-key"),
            "3e537c658aa2b8d184f8bf1947c473e46fadeb9082ff4cbe39b0a55e7920e639"
        );
        assert_eq!(
            cache_key("synthetic-zai-key"),
            "cf624498e39c54e2b066833962462f54756483525625f2fd835546c724118323"
        );
        let digest = fingerprint("synthetic-zai-key");
        let expected = &digest[..16];
        assert_eq!(
            marker("synthetic-zai-key"),
            json!({"source": SOURCE, "credential": expected})
        );
        assert!(!cache_key("synthetic-zai-key").contains("synthetic"));
        assert_ne!(cache_key("a"), cache_key("b"));
    }

    fn usage() -> Reply {
        Reply::Usage(parse(CREDIT_REPLY.as_bytes()).unwrap())
    }

    #[test]
    fn one_key_shares_a_snapshot_and_other_keys_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        assert_eq!(first["status"], "ok");
        assert_eq!(first["checked_at"], 100);
        assert_eq!(first["plan"], "GLM Coding Plan Max");
        let windows = first["windows"].as_array().unwrap();
        assert_eq!(
            (
                windows[0]["id"].as_str(),
                windows[0]["window_minutes"].as_u64()
            ),
            (Some("five_hour"), Some(300))
        );
        assert_eq!(
            (
                windows[1]["id"].as_str(),
                windows[1]["window_minutes"].as_u64()
            ),
            (Some("seven_day"), Some(10080))
        );
        assert_eq!(windows[0]["resets_at"], 1796953417);
        assert_eq!(
            get(
                dir.path(),
                "key-a",
                &Value::Null,
                || 399,
                || panic!("fresh sample fetched again")
            )
            .unwrap(),
            first
        );
        assert_eq!(
            get(dir.path(), "key-b", &Value::Null, || 200, usage).unwrap()["checked_at"],
            200
        );
        assert_eq!(
            get(dir.path(), "key-a", &Value::Null, || 501, usage).unwrap()["checked_at"],
            501
        );
    }

    #[test]
    fn cached_reads_without_a_request_and_public_shapes_a_snapshot_for_listing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(cached(dir.path(), "key-a").is_none());
        assert!(
            !dir.path().join("account-status").exists(),
            "reading the cache creates nothing"
        );
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        assert_eq!(cached(dir.path(), "key-a"), Some(first.clone()));
        assert!(cached(dir.path(), "key-b").is_none());
        assert_eq!(
            public(&first, "key-a"),
            json!({
                "status": "ok", "windows": first["windows"].clone(),
                "identity": {"plan": "GLM Coding Plan Max"},
                "checked_at": 100, "attempted_at": 100, "retry_at": null,
                "usage_binding": {"source": SOURCE, "credential": &fingerprint("key-a")[..16]},
            })
        );
        let mut bare = first.clone();
        bare["plan"] = Value::Null;
        assert_eq!(public(&bare, "key-a")["identity"], json!({}));
        // An empty plan names none, as an absent one does.
        bare["plan"] = json!("");
        assert_eq!(public(&bare, "key-a")["identity"], json!({}), "{bare}");
        bare.as_object_mut().unwrap().remove("plan");
        assert_eq!(public(&bare, "key-a")["identity"], json!({}), "{bare}");
        assert!(!public(&first, "key-a").to_string().contains("key-a"));
        fs::write(dir.path().join("account-status/zai-usage.json"), "[]").unwrap();
        assert!(
            cached(dir.path(), "key-a").is_none(),
            "an unreadable cache is no snapshot and no error"
        );
        // An entry that is not a snapshot is no snapshot, like none at all.
        stored(dir.path(), "key-c", Value::Null);
        assert!(
            cached(dir.path(), "key-c").is_none(),
            "a stored null is no snapshot"
        );
    }

    #[test]
    fn a_rate_limited_reply_keeps_the_last_windows_and_their_age() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        let limited = get(
            dir.path(),
            "key-a",
            &Value::Null,
            || 700,
            || Reply::RateLimited(760),
        )
        .unwrap();
        assert_eq!(limited["status"], "rate_limited");
        assert_eq!(limited["checked_at"], 100);
        assert_eq!(limited["retry_at"], 760);
        assert_eq!(limited["windows"], first["windows"]);
        assert_eq!(limited["plan"], first["plan"]);
        assert_eq!(
            get(
                dir.path(),
                "key-a",
                &Value::Null,
                || 720,
                || panic!("cooldown bypassed")
            )
            .unwrap(),
            limited
        );
        assert_eq!(
            get(dir.path(), "key-a", &Value::Null, || 760, usage).unwrap()["status"],
            "ok"
        );
    }

    #[test]
    fn a_rate_limit_below_a_minute_waits_a_minute() {
        // `Retry-After` under 60 seconds reserves the floor of 60 all the same.
        let dir = tempfile::tempdir().unwrap();
        let limited = get(
            dir.path(),
            "key-a",
            &Value::Null,
            || 100,
            || Reply::RateLimited(7),
        )
        .unwrap();
        assert_eq!(limited["status"], "rate_limited");
        assert_eq!(limited["retry_at"], 160);
        assert_eq!(
            get(
                dir.path(),
                "key-a",
                &Value::Null,
                || 159,
                || panic!("the floor of a minute was not kept")
            )
            .unwrap(),
            limited
        );
        assert_eq!(
            get(dir.path(), "key-a", &Value::Null, || 160, usage).unwrap()["status"],
            "ok"
        );
    }

    #[test]
    fn a_failed_request_keeps_the_last_plan_under_its_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        let failed = get(
            dir.path(),
            "key-a",
            &Value::Null,
            || 700,
            || Reply::Unavailable,
        )
        .unwrap();
        assert_eq!(failed["status"], "unavailable");
        assert_eq!(failed["windows"], first["windows"]);
        assert_eq!(failed["plan"], first["plan"]);
        assert_eq!(failed["checked_at"], 100);
        // The outcome is unknown, so the reservation made before the request stands.
        assert_eq!(failed["retry_at"], 1000);
        assert_eq!(
            get(
                dir.path(),
                "key-a",
                &Value::Null,
                || 999,
                || panic!("an unknown request was repeated")
            )
            .unwrap(),
            failed
        );
        assert_eq!(
            get(dir.path(), "key-a", &Value::Null, || 1000, usage).unwrap()["status"],
            "ok"
        );
    }

    #[test]
    fn a_refused_key_keeps_the_last_windows_says_why_and_waits_a_minute() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        assert!(first["detail"].is_null());
        let refused = get(
            dir.path(),
            "key-a",
            &Value::Null,
            || 700,
            || Reply::Refused("no coding plan".into()),
        )
        .unwrap();
        assert_eq!(refused["status"], "unavailable");
        assert_eq!(refused["detail"], "no coding plan");
        assert_eq!(refused["windows"], first["windows"]);
        assert_eq!(refused["retry_at"], 760);
        assert_eq!(
            get(
                dir.path(),
                "key-a",
                &Value::Null,
                || 759,
                || panic!("a refusal was repeated")
            )
            .unwrap(),
            refused
        );
        let back = get(dir.path(), "key-a", &Value::Null, || 760, usage).unwrap();
        assert_eq!(back["status"], "ok");
        assert!(back["detail"].is_null());
    }

    #[test]
    fn a_refusal_detail_that_echoes_the_key_is_never_kept() {
        // The detail is text the service sent. An endpoint that changed could
        // hand the key back: neither the reply nor the cache then keeps it.
        let dir = tempfile::tempdir().unwrap();
        let key = "synthetic-echoed-key";
        let refused = get(
            dir.path(),
            key,
            &Value::Null,
            || 100,
            || Reply::Refused(format!("The key {key} has no coding plan")),
        )
        .unwrap();
        assert_eq!(refused["status"], "unavailable");
        assert!(
            refused["detail"].as_str().unwrap_or("").is_empty(),
            "{refused}"
        );
        assert_eq!(refused["retry_at"], 160);
        let path = dir.path().join("account-status/zai-usage.json");
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains(key));
        assert!(
            !saved.contains("has no coding plan"),
            "the text around the key is dropped with it"
        );
    }

    #[test]
    fn a_plan_that_carries_the_key_is_stored_as_no_plan() {
        // Server text never reaches the cache with the key in it, for the plan
        // as for the detail: from a reply, and from a seed, which is stored
        // before the request. The later replies put the key past the cut of
        // `bounded`, and behind a control character that `bounded` removes.
        let key = "synthetic-plan-key";
        for plan in [
            format!("GLM Coding Plan {key}"),
            format!("{}{key}", "x".repeat(150)),
            "GLM Coding Plan synthetic-\u{1}plan-key".to_owned(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut usage = parse(CREDIT_REPLY.as_bytes()).unwrap();
            usage["plan"] = json!(plan);
            let answer = get(
                dir.path(),
                key,
                &Value::Null,
                || 100,
                || Reply::Usage(usage),
            )
            .unwrap();
            assert_eq!(answer["status"], "ok");
            assert_eq!(answer["plan"], Value::Null, "{plan}");
            assert_eq!(public(&answer, key)["identity"], json!({}));
            let saved =
                fs::read_to_string(dir.path().join("account-status/zai-usage.json")).unwrap();
            assert!(!saved.contains(key), "the cache holds the key");
        }
        // A seed supplies a plan too, and is stored before the request: the
        // reservation is on disk while the request runs.
        let dir = tempfile::tempdir().unwrap();
        let seed = json!({"status": "unavailable", "plan": format!("GLM Coding Plan {key}")});
        let answer = get(
            dir.path(),
            key,
            &seed,
            || 100,
            || {
                let saved =
                    fs::read_to_string(dir.path().join("account-status/zai-usage.json")).unwrap();
                assert!(
                    !saved.contains(key),
                    "the cache holds the key while the request runs"
                );
                Reply::Unavailable
            },
        )
        .unwrap();
        assert_eq!(answer["plan"], Value::Null);
    }

    #[test]
    fn the_cache_holds_no_key_and_refuses_a_corrupted_file() {
        let dir = tempfile::tempdir().unwrap();
        get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        let path = dir.path().join("account-status/zai-usage.json");
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("key-a"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::write(&path, "[]").unwrap();
        let error = get(
            dir.path(),
            "key-a",
            &Value::Null,
            || 900,
            || panic!("request behind a corrupted cache"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("unreadable"), "{error}");
    }

    #[test]
    fn the_lock_file_is_named_after_the_cache_and_is_private() {
        // `claude_usage::lock` opens `<stem>.lock` for this cache's stem, as a
        // private regular file.
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("account-status/zai-usage.lock");
        assert!(!lock.exists());
        get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        assert!(lock.is_file(), "{}", lock.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn the_cache_is_bounded_and_never_evicts_an_active_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("account-status");
        private_dir(&cache).unwrap();
        let mut entries = serde_json::Map::new();
        for i in 0..256 {
            entries.insert(
                i.to_string(),
                json!({"status": "unavailable", "retry_at": 300, "attempted_at": 100}),
            );
        }
        let path = cache.join("zai-usage.json");
        let mut file = tempfile::NamedTempFile::new_in(&cache).unwrap();
        platform::make_private(file.as_file()).unwrap();
        file.write_all(Value::Object(entries).to_string().as_bytes())
            .unwrap();
        platform::persist(file, &path).unwrap();
        assert!(get(
            dir.path(),
            "extra",
            &Value::Null,
            || 200,
            || panic!("cache overflow request")
        )
        .is_err());
        assert!(get(dir.path(), "extra", &Value::Null, || 301, usage).is_ok());
    }

    #[test]
    fn a_stored_float_reset_time_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("account-status");
        private_dir(&cache).unwrap();
        // A stored entry that still carries a fractional reset time: the window
        // stays, and the reset time never reaches a reply as a float.
        let mut entries = serde_json::Map::new();
        entries.insert(cache_key("key-a"), json!({"status":"ok","checked_at":100,"attempted_at":100,
            "windows":[{"id":"five_hour","label":"","used_percent":30,"window_minutes":300,"resets_at":1796953417.169}]}));
        let mut file = tempfile::NamedTempFile::new_in(&cache).unwrap();
        platform::make_private(file.as_file()).unwrap();
        file.write_all(Value::Object(entries).to_string().as_bytes())
            .unwrap();
        platform::persist(file, cache.join("zai-usage.json")).unwrap();
        let read = get(
            dir.path(),
            "key-a",
            &Value::Null,
            || 200,
            || panic!("a fresh entry was requested again"),
        )
        .unwrap();
        assert_eq!(read["windows"][0]["id"], "five_hour");
        assert!(read["windows"][0].get("resets_at").is_none(), "{read}");
    }

    // A cache file with one stored entry for `key`, written as the code writes it.
    fn stored(dir: &std::path::Path, key: &str, entry: Value) {
        let cache = dir.join("account-status");
        private_dir(&cache).unwrap();
        let mut entries = serde_json::Map::new();
        entries.insert(cache_key(key), entry);
        let mut file = tempfile::NamedTempFile::new_in(&cache).unwrap();
        platform::make_private(file.as_file()).unwrap();
        file.write_all(Value::Object(entries).to_string().as_bytes())
            .unwrap();
        platform::persist(file, cache.join("zai-usage.json")).unwrap();
    }

    #[test]
    fn a_seed_or_a_stored_entry_contributes_the_two_known_windows_at_most() {
        let three = json!([
            {"id": "five_hour", "label": "", "used_percent": 30, "window_minutes": 300},
            {"id": "seven_day", "label": "", "used_percent": 10, "window_minutes": 10080},
            {"id": "five_hour", "label": "", "used_percent": 99, "window_minutes": 300}
        ]);
        // A stored entry that is still fresh is answered without a request.
        let dir = tempfile::tempdir().unwrap();
        stored(
            dir.path(),
            "key-a",
            json!({"status": "ok", "checked_at": 100, "attempted_at": 100, "windows": three}),
        );
        let read = get(
            dir.path(),
            "key-a",
            &Value::Null,
            || 200,
            || panic!("a fresh entry was requested again"),
        )
        .unwrap();
        let ids: Vec<_> = read["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["five_hour", "seven_day"], "{read}");
        // A seed, the previous reply of the same key, through a failed refresh.
        let seed = json!({"status": "ok", "checked_at": 100, "windows": three});
        let seeded = get(
            tempfile::tempdir().unwrap().path(),
            "key-b",
            &seed,
            || 200,
            || Reply::RateLimited(260),
        )
        .unwrap();
        assert_eq!(seeded["status"], "rate_limited");
        assert_eq!(seeded["windows"].as_array().unwrap().len(), 2, "{seeded}");
    }

    #[test]
    fn http_sends_the_key_without_bearer_and_honors_retry_after() {
        use std::net::TcpListener;
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/api/monitor/usage/quota/limit",
            server.local_addr().unwrap()
        );
        let worker = std::thread::spawn(move || {
            for (status, headers, body) in [
                ("200 OK", "", CREDIT_REPLY),
                (
                    "429 Too Many Requests",
                    "Retry-After: 100\r\n",
                    r#"{"code":1302,"success":false}"#,
                ),
                (
                    "200 OK",
                    "",
                    r#"{"code":500,"msg":"no coding plan","success":false}"#,
                ),
                ("200 OK", "", "not json"),
            ] {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8];
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(
                    request.starts_with("GET /api/monitor/usage/quota/limit "),
                    "{request}"
                );
                assert!(
                    request.contains("Authorization: synthetic-zai-key\r\n"),
                    "{request}"
                );
                assert!(!request.contains("Bearer"), "{request}");
                assert!(
                    request.contains("Accept-Language: en-US,en\r\n"),
                    "{request}"
                );
                write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let before = now();
        assert!(matches!(http(&url, "synthetic-zai-key"), Reply::Usage(_)));
        assert!(
            matches!(http(&url, "synthetic-zai-key"), Reply::RateLimited(t) if t >= before + 100)
        );
        assert_eq!(
            http(&url, "synthetic-zai-key"),
            Reply::Refused("no coding plan".into())
        );
        assert!(matches!(
            http(&url, "synthetic-zai-key"),
            Reply::Unavailable
        ));
        worker.join().unwrap();
        assert!(matches!(http(&url, ""), Reply::Unavailable));
        assert!(matches!(http(&url, "bad\nkey"), Reply::Unavailable));
    }

    #[test]
    fn http_from_reads_each_reply_through_the_readers_the_row_names() {
        use std::net::TcpListener;
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let refused = r#"{"code":500,"msg":"no coding plan","success":false}"#;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/api/monitor/usage/quota/limit",
            server.local_addr().unwrap()
        );
        let worker = std::thread::spawn(move || {
            for body in [CREDIT_REPLY, refused, CREDIT_REPLY, refused] {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8; 1];
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        // A row whose parser answers None: a body that `parse` accepts is no usage.
        assert_eq!(
            http_from(&url, "synthetic-zai-key", |_| None, refusal),
            Reply::Unavailable
        );
        // The same row still reads the service's reason through its refusal reader.
        assert_eq!(
            http_from(&url, "synthetic-zai-key", |_| None, refusal),
            Reply::Refused("no coding plan".into())
        );
        // The readers of the table's own row answer as `http` does.
        assert!(matches!(
            http_from(&url, "synthetic-zai-key", parse, refusal),
            Reply::Usage(_)
        ));
        // A row whose refusal reader answers None keeps no reason from a refusal.
        assert_eq!(
            http_from(&url, "synthetic-zai-key", parse, |_| None),
            Reply::Unavailable
        );
        worker.join().unwrap();
    }

    #[test]
    fn a_refusal_whose_body_carries_the_key_keeps_no_detail_at_any_length_or_place() {
        use std::net::TcpListener;
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let short = "synthetic-zai-key-of-a-common-shape-0123456789";
        let long = "synthetic-zai-key-".repeat(11);
        // Server text never reaches the cache with the key in it. Each refusal
        // message puts the key where the cut of the detail would keep a part
        // of it: after 128 characters, and as a key longer than the detail.
        // The third body is a usage reply that carries the key too: usage
        // keeps no text, so it is not affected.
        let mut usage: Value = serde_json::from_str(CREDIT_REPLY).unwrap();
        usage["echo"] = json!(short);
        let bodies = [
            json!({"code": 500, "msg": format!("{}{short}", "x".repeat(128)), "success": false})
                .to_string(),
            json!({"code": 500, "msg": long, "success": false}).to_string(),
            usage.to_string(),
        ];
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/api/monitor/usage/quota/limit",
            server.local_addr().unwrap()
        );
        let worker = std::thread::spawn(move || {
            for body in bodies {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8];
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let mut problems = Vec::new();
        let reads = [
            (short, "unavailable"),
            (long.as_str(), "unavailable"),
            (short, "ok"),
        ];
        for (at, (key, status)) in reads.into_iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let answer = get(dir.path(), key, &Value::Null, || 100, || http(&url, key)).unwrap();
            let saved =
                fs::read_to_string(dir.path().join("account-status/zai-usage.json")).unwrap();
            if answer["status"] != status {
                problems.push(format!("body {at}: the status is not {status}"));
            }
            if !answer["detail"].as_str().unwrap_or("").is_empty() {
                problems.push(format!("body {at}: the detail is not empty"));
            }
            for (name, text) in [("reply", answer.to_string()), ("cache", saved)] {
                if text.contains(key) {
                    problems.push(format!("body {at}: the {name} holds the key"));
                }
                if key
                    .as_bytes()
                    .windows(32)
                    .any(|piece| text.contains(std::str::from_utf8(piece).unwrap()))
                {
                    problems.push(format!(
                        "body {at}: the {name} holds a 32-character piece of the key"
                    ));
                }
            }
        }
        worker.join().unwrap();
        let problems = problems.join("; ");
        assert!(problems.is_empty(), "{problems}");
    }
}
