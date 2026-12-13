# Z.ai Coding Plan usage, delivery 1: Claude accounts Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Claude account whose settings point at Z.ai shows the GLM Coding
Plan's 5-hour and weekly windows in Accounts and in the session footer, and a
changed or removed key never leaves the old windows on screen.

**Architecture:** A new `zai_usage` module beside `claude_usage` keeps one
shared snapshot per plan key and makes the one allowed request. Claude
inspection reads the key from the account's own `settings.json`, attaches the
snapshot and names the key by a fingerprint in a `usage_binding` marker. The
GUI core uses that marker in two rules: the session footer replaces a retained
reply when the marker changes or disappears, and plan usage never makes an
account signed in.

**Tech Stack:** Rust (CLI crate in `src/`, `zerus-client-core` in
`client/core`), curl through a private stdin config, `cargo test`.

**Spec:** `docs/superpowers/specs/2026-12-11-zai-coding-plan-usage-design.md`.
This plan implements "Shared quota cache", "Request", "Reply to windows", "The
binding marker", "Claude accounts on Z.ai (delivery 1)" and the two GUI core
rules. Delivery 2 has its own plan.

## Global Constraints

- Host and path are exactly `https://api.z.ai` and
  `/api/monitor/usage/quota/limit`; the header is `Authorization: <key>`
  without `Bearer`, plus `Accept-Language: en-US,en`.
- A usable key is non-empty, at most 4096 bytes, and has no whitespace or
  control characters.
- The base URL's authority must equal `api.z.ai`; any other host, port or
  userinfo means no plan.
- Rows become windows only by `type` + `unit` + `number`: `five_hour` is 300
  minutes (unit 3, number 5), `seven_day` is 10080 minutes (unit 6, number 1),
  for `CREDIT_LIMIT` and `TOKENS_LIMIT`. Never by position.
- `used_percent` is `100 × currentValue ÷ usage` when both are finite and
  non-negative, `usage > 0` and `usage ≥ currentValue` (a row with nothing
  used has a share of 0); otherwise the row's `percentage`. `resets_at` is
  `nextResetTime` ÷ 1000 as whole seconds (rounded down) when those seconds
  are at least 1: every other provider sends whole seconds or an ISO 8601
  date, and the Teams launch writer reads seconds as integers.
- `identity.plan` is "GLM Coding Plan" plus ` Lite`, ` Pro` or ` Max` for
  `level` `lite`, `pro`, `max`; otherwise "GLM Coding Plan".
- Cache: fresh 300 s, failure retry 60 s, 300 s reserved before each request,
  `Retry-After` on 429 with a 60 s floor, at most 256 entries, eviction of
  expired entries only, private regular files only.
- A reply with body `code` 500 or 1001 is a refusal, not an unknown outcome:
  its `msg`, without control characters and at most 160 characters, is kept
  as `detail` (never when the reply's body carries the key), and the request
  is repeated after 60 s. Any other failure is an unknown outcome and keeps
  the reservation.
- The marker is `{"source": "zai", "credential": "<first 16 hex of the SHA-256
  of the key>"}`; it is on every reply of that plan whatever the status.
- The key appears in no argv, cache file, listing or command output.
- Repository language is English. UI text never separates values with dots.
- Commit only with the owner's authorization; never push. Commit messages end
  with the co-author trailer the session's attribution reminder names.
- Build caches go to RAM, not to the nearly full disk: every command below sets
  `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli` for the CLI and
  `/tmp/zerus-dc0b9fdd-target/core` for the core.

## Review Focus

1. A reset time that is missing, a string, zero or negative: the window shows
   without a reset time and nothing else changes. (Task 1)
2. A row with a negative or non-numeric used share, or `currentValue` above
   `usage`: the row is dropped or falls back to `percentage`, never `NaN`.
   (Task 1)
3. `settings.json` unreadable, oversized or not JSON on a Claude account: no
   plan, no request, today's reply. (Task 3)
4. A corrupted `zai-usage.json`: `get` fails with an unreadable error and makes
   no request. (Task 2)
5. A reply that carries a marker for a source this version does not know: the
   footer treats it as a plan marker all the same, so rules 1 and 2 of Task 4
   hold for it. (Task 4)

---

### Task 1: `zai_usage` parsing, fingerprint and marker

**Files:**
- Create: `src/accounts/zai_usage.rs`
- Modify: `src/accounts.rs:4` (one `mod` line)

**Interfaces:**
- Consumes: nothing from earlier tasks.
- Produces:
  - `pub(super) const SOURCE: &str = "zai";`
  - `pub(super) fn usable(key: &str) -> bool`
  - `pub(super) fn fingerprint(key: &str) -> String` (64 hex characters)
  - `pub(super) fn marker(key: &str) -> Value`
  - `pub(super) fn cache_key(key: &str) -> String` (64 hex characters; the
    SHA-256 of the JSON array `["zai-usage-v1", "https://api.z.ai",
    fingerprint(key)]`)
  - `pub(super) fn parse(body: &[u8]) -> Option<Value>` with the value
    `{"five_hour": {"used_percent": f64, "resets_at": u64}, "seven_day": {…},
    "plan": String}`, either window absent when its row is, `resets_at`
    absent when unusable.
  - `pub(super) fn refusal(body: &[u8]) -> Option<String>`: `Some(detail)`
    only for body `code` 500 or 1001; the detail is the `msg` string without
    control characters, cut to 160 characters, empty when `msg` is not a
    string.

- [ ] **Step 1: Write the failing tests** in `src/accounts/zai_usage.rs`

```rust
#[cfg(test)]
mod tests {
    use super::*;

    const CREDIT_REPLY: &str = r#"{"code":200,"msg":"Operation successful","data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":28000,"currentValue":11941,"remaining":16058,"percentage":42,"nextResetTime":1796953417169},
 {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":140000,"currentValue":11941,"remaining":128058,"percentage":8,"nextResetTime":1797445989997}],"level":"max"},"success":true}"#;

    fn near(a: f64, b: f64) -> bool { (a - b).abs() < 1e-9 }

    #[test]
    fn parse_matches_rows_by_type_unit_and_number_never_by_position() {
        let value = parse(CREDIT_REPLY.as_bytes()).unwrap();
        assert!(near(value["five_hour"]["used_percent"].as_f64().unwrap(), 100.0 * 11941.0 / 28000.0));
        assert!(near(value["seven_day"]["used_percent"].as_f64().unwrap(), 100.0 * 11941.0 / 140000.0));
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
        assert!(near(value["seven_day"]["used_percent"].as_f64().unwrap(), 100.0 * 5000.0 / 60000.0));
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
        assert!(near(value["five_hour"]["used_percent"].as_f64().unwrap(), 5.0));
        assert_eq!(value["plan"], "GLM Coding Plan Lite");
        // Review Focus 1: a zero reset time is no reset time, and changes nothing else.
        let zero = br#"{"code":200,"success":true,"data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":100,"percentage":5,"nextResetTime":0}]}}"#;
        let value = parse(zero).unwrap();
        assert!(value["five_hour"].get("resets_at").is_none());
        assert!(near(value["five_hour"]["used_percent"].as_f64().unwrap(), 5.0));
        // No usable row is no usage.
        let unusable = br#"{"code":200,"success":true,"data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":0,"currentValue":0},
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":10,"currentValue":-1}]}}"#;
        assert!(parse(unusable).is_none(), "no usable row is no usage");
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
        assert_eq!(five_hour(r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":2600,"percentage":100}"#), Some(Some(100.0)));
        assert_eq!(five_hour(r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":2600}"#), None);
        // Numbers that are not numbers: the row's share, or nothing without one.
        assert_eq!(five_hour(r#"{"type":"TOKENS_LIMIT","unit":3,"number":5,"currentValue":"12","percentage":7}"#), Some(Some(7.0)));
        assert_eq!(five_hour(r#"{"type":"TOKENS_LIMIT","unit":3,"number":5,"usage":"x","currentValue":1,"percentage":"half"}"#), None);
        // A negative share is never shown; a share of zero is.
        assert_eq!(five_hour(r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":-1,"percentage":-3}"#), None);
        assert_eq!(five_hour(r#"{"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":2000,"currentValue":0,"percentage":0}"#), Some(Some(0.0)));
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
        assert_eq!(fingerprint("synthetic-zai-key"), "3e537c658aa2b8d184f8bf1947c473e46fadeb9082ff4cbe39b0a55e7920e639");
        assert_eq!(cache_key("synthetic-zai-key"), "cf624498e39c54e2b066833962462f54756483525625f2fd835546c724118323");
        let digest = fingerprint("synthetic-zai-key");
        let expected = &digest[..16];
        assert_eq!(marker("synthetic-zai-key"), json!({"source": SOURCE, "credential": expected}));
        assert!(!cache_key("synthetic-zai-key").contains("synthetic"));
        assert_ne!(cache_key("a"), cache_key("b"));
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs zai_usage </dev/null`
Expected: FAIL to compile, `unresolved module zai_usage`.

- [ ] **Step 3: Add the module** (`mod zai_usage;` after `mod claude_usage;` in `src/accounts.rs`) and implement in `src/accounts/zai_usage.rs`

`use super::*;`, the constants of Global Constraints, and the six functions
with the signatures in Interfaces. `parse` reads the body with
`serde_json::from_slice::<Value>`, requires `code == 200`, `success == true`
and an array `data.limits`, and returns `None` when no row became a window.
Rows are recognized by `type` in `["CREDIT_LIMIT", "TOKENS_LIMIT"]`; a second
row for one window replaces nothing, the first wins. `refusal` reads the
same body and answers only for `code` 500 or 1001: the `msg` string without
control characters, its first 160 characters, an empty string when `msg` is
not a string. The share is computed as `100.0 × (currentValue ÷ usage)`:
that order cannot overflow for a `currentValue` above about 1.8 × 10³⁰⁶,
where multiplying first would give an infinite share.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs zai_usage </dev/null`
Expected: PASS, 7 tests.

- [ ] **Step 5: Commit**

```bash
git add src/accounts.rs src/accounts/zai_usage.rs
git commit -m "feat(accounts): parse GLM Coding Plan replies"
```

---

### Task 2: The shared snapshot and the request

**Files:**
- Modify: `src/accounts/zai_usage.rs`
- Modify: `src/accounts/inspection.rs:156-231` (`claude_http`)
- Modify: `src/accounts/claude_usage.rs:91-104` (`open_regular` becomes `pub(super)`)

**Interfaces:**
- Consumes: Task 1's `parse`, `refusal`, `cache_key`, `usable`.
- Produces:
  - `pub(super) enum Reply { Usage(Value), RateLimited(u64), Refused(String), Unavailable }`, deriving `Debug, PartialEq`: `Refused` is a reply that says the key has no plan or was not accepted, with the bounded detail.
  - `pub(super) fn url() -> String` (`https://api.z.ai/api/monitor/usage/quota/limit`)
  - `pub(super) fn get(config_dir: &Path, key: &str, seed: &Value, clock: impl FnOnce() -> u64, fetch: impl FnOnce() -> Reply) -> Result<Value>` answering `{"status": "ok" | "rate_limited" | "unavailable", "windows": [window], "plan": String | null, "detail": String | null, "checked_at", "attempted_at", "retry_at"}`; cache files `account-status/zai-usage.json` and `account-status/zai-usage.lock`; entries keyed by `cache_key(key)`.
  - `pub(super) fn http(url: &str, key: &str) -> Reply`
  - In `inspection.rs`: `enum HttpReply { Body(Vec<u8>), RateLimited(u64), Failed }` and `fn quota_http(url: &str, headers: &[String]) -> HttpReply`, both `pub(super)` in `inspection`: `zai_usage::http` calls them.

- [ ] **Step 1: Write the failing tests** in the `tests` module of `src/accounts/zai_usage.rs`

The module starts with `use super::*; use std::io::Write;`.

```rust
    fn usage() -> Reply { Reply::Usage(parse(CREDIT_REPLY.as_bytes()).unwrap()) }

    #[test]
    fn one_key_shares_a_snapshot_and_other_keys_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        assert_eq!(first["status"], "ok");
        assert_eq!(first["checked_at"], 100);
        assert_eq!(first["plan"], "GLM Coding Plan Max");
        let windows = first["windows"].as_array().unwrap();
        assert_eq!((windows[0]["id"].as_str(), windows[0]["window_minutes"].as_u64()), (Some("five_hour"), Some(300)));
        assert_eq!((windows[1]["id"].as_str(), windows[1]["window_minutes"].as_u64()), (Some("seven_day"), Some(10080)));
        assert_eq!(windows[0]["resets_at"], 1796953417);
        assert_eq!(get(dir.path(), "key-a", &Value::Null, || 399, || panic!("fresh sample fetched again")).unwrap(), first);
        assert_eq!(get(dir.path(), "key-b", &Value::Null, || 200, usage).unwrap()["checked_at"], 200);
        assert_eq!(get(dir.path(), "key-a", &Value::Null, || 501, usage).unwrap()["checked_at"], 501);
    }

    #[test]
    fn a_rate_limited_reply_keeps_the_last_windows_and_their_age() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        let limited = get(dir.path(), "key-a", &Value::Null, || 700, || Reply::RateLimited(760)).unwrap();
        assert_eq!(limited["status"], "rate_limited");
        assert_eq!(limited["checked_at"], 100);
        assert_eq!(limited["retry_at"], 760);
        assert_eq!(limited["windows"], first["windows"]);
        assert_eq!(limited["plan"], first["plan"]);
        assert_eq!(get(dir.path(), "key-a", &Value::Null, || 720, || panic!("cooldown bypassed")).unwrap(), limited);
        assert_eq!(get(dir.path(), "key-a", &Value::Null, || 760, usage).unwrap()["status"], "ok");
    }

    #[test]
    fn a_failed_request_keeps_the_last_plan_under_its_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        let failed = get(dir.path(), "key-a", &Value::Null, || 700, || Reply::Unavailable).unwrap();
        assert_eq!(failed["status"], "unavailable");
        assert_eq!(failed["windows"], first["windows"]);
        assert_eq!(failed["plan"], first["plan"]);
        assert_eq!(failed["checked_at"], 100);
        // The outcome is unknown, so the reservation made before the request stands.
        assert_eq!(failed["retry_at"], 1000);
        assert_eq!(get(dir.path(), "key-a", &Value::Null, || 999, || panic!("an unknown request was repeated")).unwrap(), failed);
        assert_eq!(get(dir.path(), "key-a", &Value::Null, || 1000, usage).unwrap()["status"], "ok");
    }

    #[test]
    fn a_refused_key_keeps_the_last_windows_says_why_and_waits_a_minute() {
        let dir = tempfile::tempdir().unwrap();
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        assert!(first["detail"].is_null());
        let refused = get(dir.path(), "key-a", &Value::Null, || 700, || Reply::Refused("no coding plan".into())).unwrap();
        assert_eq!(refused["status"], "unavailable");
        assert_eq!(refused["detail"], "no coding plan");
        assert_eq!(refused["windows"], first["windows"]);
        assert_eq!(refused["retry_at"], 760);
        assert_eq!(get(dir.path(), "key-a", &Value::Null, || 759, || panic!("a refusal was repeated")).unwrap(), refused);
        let back = get(dir.path(), "key-a", &Value::Null, || 760, usage).unwrap();
        assert_eq!(back["status"], "ok");
        assert!(back["detail"].is_null());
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
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        fs::write(&path, "[]").unwrap();
        let error = get(dir.path(), "key-a", &Value::Null, || 900, || panic!("request behind a corrupted cache")).unwrap_err();
        assert!(error.to_string().contains("unreadable"), "{error}");
    }

    #[test]
    fn the_cache_is_bounded_and_never_evicts_an_active_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("account-status");
        private_dir(&cache).unwrap();
        let mut entries = serde_json::Map::new();
        for i in 0..256 {
            entries.insert(i.to_string(), json!({"status": "unavailable", "retry_at": 300, "attempted_at": 100}));
        }
        let path = cache.join("zai-usage.json");
        let mut file = tempfile::NamedTempFile::new_in(&cache).unwrap();
        platform::make_private(file.as_file()).unwrap();
        file.write_all(Value::Object(entries).to_string().as_bytes()).unwrap();
        platform::persist(file, &path).unwrap();
        assert!(get(dir.path(), "extra", &Value::Null, || 200, || panic!("cache overflow request")).is_err());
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

    #[test]
    fn http_sends_the_key_without_bearer_and_honors_retry_after() {
        use std::net::TcpListener;
        let _lock = crate::accounts::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/monitor/usage/quota/limit", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for (status, headers, body) in [
                ("200 OK", "", CREDIT_REPLY),
                ("429 Too Many Requests", "Retry-After: 100\r\n", r#"{"code":1302,"success":false}"#),
                ("200 OK", "", r#"{"code":500,"msg":"no coding plan","success":false}"#),
                ("200 OK", "", "not json"),
            ] {
                let (mut stream, _) = server.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8];
                    if stream.read_exact(&mut byte).is_err() { break; }
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /api/monitor/usage/quota/limit "), "{request}");
                assert!(request.contains("Authorization: synthetic-zai-key\r\n"), "{request}");
                assert!(!request.contains("Bearer"), "{request}");
                assert!(request.contains("Accept-Language: en-US,en\r\n"), "{request}");
                write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let before = now();
        assert!(matches!(http(&url, "synthetic-zai-key"), Reply::Usage(_)));
        assert!(matches!(http(&url, "synthetic-zai-key"), Reply::RateLimited(t) if t >= before + 100));
        assert_eq!(http(&url, "synthetic-zai-key"), Reply::Refused("no coding plan".into()));
        assert!(matches!(http(&url, "synthetic-zai-key"), Reply::Unavailable));
        worker.join().unwrap();
        assert!(matches!(http(&url, ""), Reply::Unavailable));
        assert!(matches!(http(&url, "bad\nkey"), Reply::Unavailable));
    }
```

`Duration`, `Read`, `Write` and `now` come from `super::*` through the
module's own imports; add the ones the compiler reports missing.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs zai_usage </dev/null`
Expected: FAIL to compile, no `Reply`, `get` or `http`.

- [ ] **Step 3: Extract `quota_http` from `claude_http` in `src/accounts/inspection.rs`**

`quota_http` is the body of `claude_http` from the temp directory to the
status split: the same curl arguments and the same private header file, with
`headers` written as one `header = "…"` line each after `url = …`. It answers
`RateLimited` for a final 429, `Body` for 200 and `Failed` otherwise.
`claude_http` keeps its own empty-token check and its `Reply` mapping, and its
two existing tests must still pass. The one edit to Claude's tests is the
`store` call in `claude_usage.rs`, which now takes the stem. The shared helpers
word their errors for both caches ("Account usage …"), as the per-account
cache already does ("Account cache …").

- [ ] **Step 4: Share the cache mechanics and implement `Reply`, `url`, `get` and `http`**

In `src/accounts/claude_usage.rs`, extract from `get` four helpers that
both caches use, and make `get` call them with the stem `claude-usage`
(Claude's tests must stay green and unchanged):

- `pub(super) fn lock(dir: &Path, stem: &str) -> Result<platform::FileLock>`:
  the bounded 8 s wait on `<stem>.lock`.
- `pub(super) fn entries(dir: &Path, stem: &str) -> Result<serde_json::Map<String, Value>>`:
  the private `<stem>.json`, empty when absent, refused when too large or
  unreadable.
- `pub(super) fn admit(entries: &mut serde_json::Map<String, Value>, key: &str, now: u64) -> Result<()>`:
  the 256-entry limit with eviction of the oldest expired entry only.
- `pub(super) fn ready_at(data: &Value) -> u64`: today's private `ready_at`,
  made `pub(super)` unchanged.
- `pub(super) fn store(dir: &Path, stem: &str, entries: &serde_json::Map<String, Value>) -> Result<()>`.

In `src/accounts/zai_usage.rs`, `get` uses them with the stem `zai-usage`
and keeps only what is its own: the entry key `cache_key(key)`, the same
intervals, and windows built by `inspection::window(id, "", used,
Some(minutes), reset)` from the `Reply::Usage` value. Before an entry is
used or stored it is projected to `{status, windows, plan, detail,
checked_at, attempted_at, retry_at}` as Claude's `snapshot` does for its
entries: the two window ids with a finite `used_percent` of at least 0 and a
`resets_at` that is a whole number of at least 0 or absent, `checked_at` only with
windows, `plan` and `detail` strings of at most 160 characters without
control characters or `null`. The reserved `attempted_at` and `retry_at`
are written before the request, as in Claude. Then:

- `Usage` sets the windows, `plan`, `checked_at`, `status` `ok` and clears
  `detail` and `retry_at`.
- `RateLimited(seconds)` sets `status` `rate_limited` and `retry_at` to the
  later of `seconds` and now plus 60; windows, plan and detail stay.
- `Refused(detail)` sets `status` `unavailable` and `detail`, and `retry_at`
  to now plus 60: the service answered, so only the failure interval applies;
  windows and plan stay.
- `Unavailable` changes nothing after the reservation: the outcome is
  unknown, so the request is not repeated for 300 s.

`http` returns `Unavailable` unless `usable(key)`, then calls `quota_http`
with the headers of Global Constraints and maps its answer: `Body` to
`Usage` when `parse` answers, else to `Refused` when `refusal` answers, else
`Unavailable`; `RateLimited(seconds)` to `Reply::RateLimited(seconds)`;
`Failed` to `Unavailable`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- accounts::zai_usage accounts::inspection::tests::claude_http accounts::inspection::tests::claude_429_headers accounts::claude_usage </dev/null`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/accounts/zai_usage.rs src/accounts/inspection.rs src/accounts/claude_usage.rs
git commit -m "feat(accounts): share one GLM Coding Plan snapshot per key"
```

---

### Task 3: Claude accounts on Z.ai

**Files:**
- Modify: `src/accounts/inspection.rs:353-421` (`claude`), `:651-701` (`signature_for`), `:765-836` (`catalog_status`)
- Modify: `src/desktop/teams/native/arguments.rs:87-92` (`usage`, the Teams launch writer's `signed_in`)
- Modify: `src/desktop/teams/native/tests.rs` (beside `usage_inspection_checks_identity_authentication_and_reset_units`)
- Modify: `docs/reference.md:7460-7470` (Claude usage paragraphs)

**Interfaces:**
- Consumes: Task 1's `usable`, `fingerprint`, `marker`; Task 2's `get`, `http`, `url`.
- Produces, all in `inspection.rs`:
  - `fn zai_route(home: &Path) -> Option<String>`: the key of a Claude profile whose `settings.json` `env` has an authority-equals-`api.z.ai` `ANTHROPIC_BASE_URL` and a usable `ANTHROPIC_AUTH_TOKEN`, or else `ANTHROPIC_API_KEY`.
  - `fn attach_zai(config: &Config, result: &mut Value, seed: &Value, key: &str) -> Result<()>`: copies `windows`, `status`, `checked_at`, `attempted_at`, `retry_at` and a non-empty `detail` from the snapshot, sets `identity.plan` when the snapshot has one and `usage_binding` to `marker(key)`. It adds no private field: the marker is public and names the key well enough to match a seed.
  - On every reply of that plan: `source` "Claude Code", `status` = the snapshot's, `auth_status` = Claude's, `identity.plan` = the plan, `usage_binding`.
  - `signature_for` for provider `claude` mixes in `b"zai"` and the key's fingerprint when `zai_route` finds a key.
  - `catalog_status` copies a well-formed `usage_binding` (object with `source` and a 16-hex `credential`) into the listed status.
  - In the Teams launch writer `usage` (`src/desktop/teams/native/arguments.rs`): a reply that carries a plan marker (`usage_binding` is an object) counts as signed in by `auth_status == "signed_in"` alone, as the GUI core's `member` does; every other reply keeps today's rule, so the member picker and the launch writer keep agreeing. A plan window's reset time reaches the writer as whole seconds (Task 1), so the writer's reading of `resets_at` is not changed.

- [ ] **Step 1: Write the failing tests** in the `tests` module of `src/accounts/inspection.rs`

```rust
    #[cfg(unix)]
    const ZAI_SETTINGS_REPLY: &str = /* the same JSON as CREDIT_REPLY in zai_usage's tests */;

    fn zai_home(base_url: &str, token: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("settings.json"), json!({"env": {
            "ANTHROPIC_BASE_URL": base_url, "ANTHROPIC_AUTH_TOKEN": token}}).to_string()).unwrap();
        home
    }

    #[test]
    fn zai_route_reads_only_the_account_settings() {
        assert_eq!(zai_route(zai_home("https://api.z.ai/api/anthropic", "k").path()).as_deref(), Some("k"));
        assert_eq!(zai_route(zai_home("https://API.Z.AI/api/anthropic", "k").path()).as_deref(), Some("k"));
        let api_key = tempfile::tempdir().unwrap();
        fs::write(api_key.path().join("settings.json"), json!({"env": {
            "ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic", "ANTHROPIC_API_KEY": "fallback"}}).to_string()).unwrap();
        assert_eq!(zai_route(api_key.path()).as_deref(), Some("fallback"));
        for other in ["https://api.anthropic.com", "https://api.z.ai.evil.example/api", "https://api.z.ai@evil.example/api", "https://api.z.ai:8443/api", ""] {
            assert!(zai_route(zai_home(other, "k").path()).is_none(), "{other}");
        }
        assert!(zai_route(zai_home("https://api.z.ai/api/anthropic", "bad key").path()).is_none());
        assert!(zai_route(zai_home("https://api.z.ai/api/anthropic", "bad\nkey").path()).is_none());
        let broken = tempfile::tempdir().unwrap();
        fs::write(broken.path().join("settings.json"), "{not json").unwrap();
        assert!(zai_route(broken.path()).is_none());
        assert!(zai_route(tempfile::tempdir().unwrap().path()).is_none());
    }

    #[test]
    fn claude_signature_follows_the_zai_key() {
        let home = zai_home("https://api.anthropic.com", "first");
        let plain = signature_for(home.path(), "claude", None);
        fs::write(home.path().join("settings.json"), json!({"env": {
            "ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic", "ANTHROPIC_AUTH_TOKEN": "first"}}).to_string()).unwrap();
        let on_zai = signature_for(home.path(), "claude", None);
        assert_ne!(on_zai, plain);
        fs::write(home.path().join("settings.json"), json!({"env": {
            "ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic", "ANTHROPIC_AUTH_TOKEN": "second"}}).to_string()).unwrap();
        assert_ne!(on_zai, signature_for(home.path(), "claude", None));
    }

    #[cfg(unix)]
    fn fake_curl(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("curl");
        // Stands in for curl's `--write-out "\n%{http_code}"`: the body, then the status line.
        fs::write(&script, r#"#!/bin/sh
i=0
while [ -e "$CURL_RECORD_DIR/zai.argv.$i" ]; do i=$((i+1)); done
printf '%s\n' "$@" > "$CURL_RECORD_DIR/zai.argv.$i"
cat > "$CURL_RECORD_DIR/zai.stdin.$i"
printf '%s\n200' "$ZAI_REPLY"
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    fn fake_claude(dir: &Path, status: &str, code: i32) {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("claude");
        fs::write(&script, format!("#!/bin/sh\nprintf '%s' '{status}'\nexit {code}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn inspection_config(root: &Path) -> Config {
        Config {
            home: root.to_string_lossy().into(),
            dir: root.join("config"),
            state: root.join("state"),
            selves: vec!["fixture".into()],
            peers: vec![],
            base_peers: vec![],
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_account_on_zai_shows_the_plan_whatever_claude_reports_about_sign_in() {
        let _lock = curl_lock();
        let record = tempfile::tempdir().unwrap();
        let _record = EnvVars::set(&[
            ("CURL_RECORD_DIR", Some(record.path().to_str().unwrap())),
            ("ZAI_REPLY", Some(ZAI_SETTINGS_REPLY)),
        ]);
        let digest = zai_usage::fingerprint("synthetic-zai-key");
        // One configuration, so the three accounts share the plan cache.
        let root = tempfile::tempdir().unwrap();
        let config = inspection_config(root.path());
        // Signed in beside a claude.ai OAuth credential, signed out, and a `claude` that cannot run.
        for (status, code, auth) in [
            (r#"{"loggedIn":true,"authMethod":"oauth_token"}"#, 0, "signed_in"),
            (r#"{"loggedIn":false}"#, 1, "signed_out"),
            ("", 127, ""),
        ] {
            let bin = tempfile::tempdir().unwrap();
            fake_curl(bin.path());
            fake_claude(bin.path(), status, code);
            let _path = PathEnv::prepend(bin.path());
            let home = zai_home("https://api.z.ai/api/anthropic", "synthetic-zai-key");
            if code == 0 {
                fs::write(home.path().join(".credentials.json"), json!({"claudeAiOauth": {
                    "accessToken": "synthetic-oauth", "expiresAt": (now() + 3600) * 1000}}).to_string()).unwrap();
            }
            let result = claude(&config, home.path(), false, &Value::Null).unwrap();
            assert_eq!(result["status"], "ok", "{result}");
            assert_eq!(result["auth_status"], auth);
            assert_eq!(result["source"], "Claude Code");
            assert_eq!(result["identity"]["plan"], "GLM Coding Plan Max");
            assert_eq!(result["windows"].as_array().unwrap().len(), 2);
            assert_eq!(result["usage_binding"], json!({"source": "zai", "credential": &digest[..16]}));
            assert!(!result.to_string().contains("synthetic-zai-key"));
            assert!(!result.to_string().contains("synthetic-oauth"));
        }
        // One request for the one key, although three accounts were inspected.
        let stdin = fs::read_to_string(record.path().join("zai.stdin.0")).unwrap();
        assert!(stdin.contains("url = \"https://api.z.ai/api/monitor/usage/quota/limit\""), "{stdin}");
        assert!(stdin.contains("Authorization: synthetic-zai-key"), "{stdin}");
        assert!(!stdin.contains("Bearer"), "{stdin}");
        assert!(!stdin.contains("api.anthropic.com"), "{stdin}");
        assert!(!record.path().join("zai.stdin.1").exists());
        for entry in fs::read_dir(record.path()).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap().to_string_lossy().starts_with("zai.argv.") {
                assert!(!fs::read_to_string(&path).unwrap().contains("synthetic-zai-key"), "{}", path.display());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_key_without_a_plan_says_so_and_keeps_its_marker() {
        let _lock = curl_lock();
        let record = tempfile::tempdir().unwrap();
        let _record = EnvVars::set(&[
            ("CURL_RECORD_DIR", Some(record.path().to_str().unwrap())),
            ("ZAI_REPLY", Some(r#"{"code":500,"msg":"The user has no coding plan","success":false}"#)),
        ]);
        let root = tempfile::tempdir().unwrap();
        let config = inspection_config(root.path());
        let bin = tempfile::tempdir().unwrap();
        fake_curl(bin.path());
        fake_claude(bin.path(), r#"{"loggedIn":false}"#, 1);
        let _path = PathEnv::prepend(bin.path());
        let result = claude(&config, zai_home("https://api.z.ai/api/anthropic", "synthetic-zai-key").path(), false, &Value::Null).unwrap();
        assert_eq!(result["status"], "unavailable");
        assert_eq!(result["detail"], "The user has no coding plan");
        assert!(result["windows"].as_array().unwrap().is_empty());
        assert!(result["identity"]["plan"].as_str().unwrap_or("").is_empty());
        let digest = zai_usage::fingerprint("synthetic-zai-key");
        assert_eq!(result["usage_binding"], json!({"source": "zai", "credential": &digest[..16]}));
        assert_eq!(result["auth_status"], "signed_out");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_refresh_keeps_the_previous_plan_of_the_same_key_only() {
        let _lock = curl_lock();
        let record = tempfile::tempdir().unwrap();
        // Not a success and not a known refusal: the outcome is unknown.
        let _record = EnvVars::set(&[
            ("CURL_RECORD_DIR", Some(record.path().to_str().unwrap())),
            ("ZAI_REPLY", Some(r#"{"code":1302,"msg":"Too many requests","success":false}"#)),
        ]);
        let bin = tempfile::tempdir().unwrap();
        fake_curl(bin.path());
        fake_claude(bin.path(), r#"{"loggedIn":false}"#, 1);
        let _path = PathEnv::prepend(bin.path());
        let home = zai_home("https://api.z.ai/api/anthropic", "synthetic-zai-key");
        let digest = zai_usage::fingerprint("synthetic-zai-key");
        let previous = |credential: &str| json!({"status": "ok", "identity": {"plan": "GLM Coding Plan Max"},
            "windows": [{"id": "five_hour", "label": "", "used_percent": 20.0, "window_minutes": 300}],
            "usage_binding": {"source": "zai", "credential": credential}});
        // A fresh configuration each time: the seed is read only when the shared cache has no entry.
        let inspect = |seed: &Value| {
            let root = tempfile::tempdir().unwrap();
            claude(&inspection_config(root.path()), home.path(), false, seed).unwrap()
        };
        let other = inspect(&previous("0000000000000000"));
        assert_eq!(other["status"], "unavailable");
        assert!(other["windows"].as_array().unwrap().is_empty());
        assert!(other["identity"]["plan"].as_str().unwrap_or("").is_empty());
        let same = inspect(&previous(&digest[..16]));
        assert_eq!(same["status"], "unavailable");
        assert_eq!(same["windows"], previous(&digest[..16])["windows"]);
        assert_eq!(same["identity"]["plan"], "GLM Coding Plan Max");
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_account_on_another_base_url_never_calls_zai() {
        let _lock = curl_lock();
        let record = tempfile::tempdir().unwrap();
        let _record = EnvVars::set(&[("CURL_RECORD_DIR", Some(record.path().to_str().unwrap()))]);
        for base in ["https://api.anthropic.com", "https://api.z.ai.evil.example/api", "https://api.z.ai@evil.example/api"] {
            let root = tempfile::tempdir().unwrap();
            let config = inspection_config(root.path());
            let bin = tempfile::tempdir().unwrap();
            fake_curl(bin.path());
            fake_claude(bin.path(), r#"{"loggedIn":false}"#, 1);
            let _path = PathEnv::prepend(bin.path());
            let result = claude(&config, zai_home(base, "synthetic-zai-key").path(), false, &Value::Null).unwrap();
            assert_ne!(result["status"], "ok");
            assert!(result.get("usage_binding").is_none());
        }
        assert!(!fs::read_dir(record.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("zai.stdin")));
    }

    #[test]
    fn listing_projects_the_plan_and_the_binding_marker() {
        // Follow claude_signature_follows_the_signed_in_account below for the cache write.
        let root = tempfile::tempdir().unwrap();
        let config = inspection_config(root.path());
        let home = zai_home("https://api.z.ai/api/anthropic", "synthetic-zai-key");
        let data = json!({"status": "ok", "identity": {"plan": "GLM Coding Plan Max", "email": "person@example.test"},
            "windows": [{"id": "five_hour", "used_percent": 42, "window_minutes": 300}],
            "usage_binding": {"source": "zai", "credential": "7777aaaa3333ffff"},
            "api_key": "private"});
        let signature = signature_for(home.path(), "claude", None);
        let cache = config.dir.join("account-status");
        private_dir(&cache).unwrap();
        // The cache refuses a file that is not private, so write it as the code does.
        let mut file = tempfile::NamedTempFile::new_in(&cache).unwrap();
        platform::make_private(file.as_file()).unwrap();
        file.write_all(json!({"signature": signature, "data": data}).to_string().as_bytes()).unwrap();
        platform::persist(file, cache_path(&config, "work", home.path())).unwrap();
        let (status, _, _) = catalog_snapshot(&config, "work", "claude", home.path());
        assert_eq!(status["identity"]["plan"], "GLM Coding Plan Max");
        assert_eq!(status["windows"][0]["used_percent"], 42);
        assert_eq!(status["usage_binding"], json!({"source": "zai", "credential": "7777aaaa3333ffff"}));
        assert!(!status.to_string().contains("private"));
    }
```

In `src/desktop/teams/native/tests.rs`:

```rust
#[test]
fn a_plan_reply_is_signed_in_only_as_its_own_sign_in_says() {
    let marker = json!({"source":"zai","credential":"7777aaaa3333ffff"});
    let mut data = json!({"id":"a","provider":"claude","status":"ok","auth_status":"",
        "windows":[{"used_percent":20,"window_minutes":300,"resets_at":1796953417}],"usage_binding":marker});
    // Plan usage alone never signs an account in; Accounts follows auth_status alone.
    assert!(!arguments::usage(&data, "claude", "a").unwrap().signed_in);
    // A plan window keeps its reset time: whole seconds, as every provider sends them.
    assert_eq!(arguments::usage(&data, "claude", "a").unwrap().windows[0].resets_at, Some(1796953417));
    data["auth_status"] = json!("signed_out");
    assert!(!arguments::usage(&data, "claude", "a").unwrap().signed_in);
    data["auth_status"] = json!("signed_in");
    assert!(arguments::usage(&data, "claude", "a").unwrap().signed_in);
    // A reply about no plan keeps today's rule.
    data["auth_status"] = json!("");
    data.as_object_mut().unwrap().remove("usage_binding");
    assert!(arguments::usage(&data, "claude", "a").unwrap().signed_in);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- zai_route zai_shows_the_plan keeps_its_marker never_calls_zai a_failed_refresh_keeps listing_projects_the_plan claude_signature_follows_the_zai a_plan_reply_is_signed_in </dev/null`
Expected: FAIL to compile, no function `zai_route`.

- [ ] **Step 3: Implement in `src/accounts/inspection.rs`**

`zai_route` reads `home/settings.json` with `read_json`. The authority is the
text between `://` and the next `/`, compared case-insensitively with
`api.z.ai`; a URL without `://` is no plan. In `claude`, the branch must run
on both exits that depend on Claude's sign-in. Bind the route once, above the
`auth status` block:

```rust
    let zai = zai_route(home);
```

Inside that block, on the signed-out exit, attach before returning:

```rust
            if a["loggedIn"] == false {
                result["status"] = json!(claude::missing_login_status(home, native));
                result["auth_status"] = result["status"].clone();
                if result["status"] != "signed_out" {
                    result["identity"] = claude::saved_identity(home, native);
                    result["identity_cached"] = json!(true);
                }
                // The account's settings say what its sessions spend, whatever
                // Claude reports about a claude.ai sign-in: one read of the
                // person's own plan usage, never a refresh or an inference.
                if let Some(key) = &zai {
                    attach_zai(config, &mut result, seed, key)?;
                }
                return Ok(result);
            }
```

And directly after the block, before the credentials are read:

```rust
    if let Some(key) = &zai {
        attach_zai(config, &mut result, seed, key)?;
        return Ok(result);
    }
```

In the Teams launch writer `usage`, `let plan_bound = data["usage_binding"].is_object();` and the three
reasons that depend on `status` or on `native_auth` apply only when the reply is
not plan-bound; `auth_status == "signed_in"` still signs in.

`attach_zai` passes a seed to `zai_usage::get` only when
`seed["usage_binding"]` equals `marker(key)`: the previous reply of the same
key, as `claude` matches its own seed. The seed is a copy of that reply with its
`identity.plan` copied to a top-level `plan`: the snapshot keeps the plan at
the top, a reply keeps it under `identity`, and without the copy a failed
refresh would lose the plan name when the shared cache holds no entry.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- accounts:: a_plan_reply_is_signed_in </dev/null`
Expected: PASS.

- [ ] **Step 5: Document the behavior** in `docs/reference.md`, after the paragraph on HTTP 429 (around line 7470)

Three or four sentences: a Claude account whose `settings.json` points
`ANTHROPIC_BASE_URL` at `api.z.ai` shows the GLM Coding Plan's 5-hour and
weekly windows read from Z.ai's usage monitor with the account's own token;
one snapshot per key is shared with other accounts and harnesses; `status`
describes the plan and `auth_status` Claude's own sign-in, which alone
decides whether the account counts as signed in, in Accounts and in the
Teams launch writer; `usage_binding`
names the key by a fingerprint start, and the session footer drops its values
when it changes or disappears.

- [ ] **Step 6: Commit**

```bash
git add src/accounts/inspection.rs src/desktop/teams/native/arguments.rs src/desktop/teams/native/tests.rs docs/reference.md
git commit -m "feat(accounts): show the GLM Coding Plan for Claude accounts on Z.ai"
```

---

### Task 4: The two GUI core rules

**Files:**
- Modify: `client/core/src/views/usage.rs:17-32` (`changed_claude_account` neighbourhood), `:194-240` (`Usage`)
- Modify: `client/core/src/views/session_usage.rs:107-137` (`finish`)
- Modify: `client/core/src/views/accounts.rs:436-469` (`member`)

**Interfaces:**
- Consumes: the `usage_binding` field of Task 3's replies.
- Produces:
  - In `usage.rs`: `pub(super) enum Binding { Plan(Value), None, Unknown }` and `pub(super) fn binding(value: &Value) -> Binding`: the object, the absent field and `null`; `Usage` gains `#[serde(skip)] pub plan_bound: bool`, set by `usage()` when `binding` is `Plan`.
  - In `usage.rs`: `pub(super) fn replaces_plan(previous: &Value, current: &Value) -> bool`: true when `previous` holds `Plan(m)` and `current` holds `Plan(m′)` with `m′ ≠ m` or `None`; false for every other pair, so `Unknown` replaces nothing and a same-plan reply stays a failed refresh.
  - In `session_usage.rs`: `finish` keeps today's rule and adds one reason to replace the retained reply: `replaces_plan(old, new)`, even when the new reply is unavailable.
  - In `accounts.rs`: for a plan-bound reply `member` takes the row's state and text from `auth_status` and counts the account signed in by `auth_status` alone; a reply without a marker keeps today's rules.

- [ ] **Step 1: Write the failing tests**

In `client/core/src/views/usage.rs` tests:

```rust
    #[test]
    fn binding_reads_three_states_and_flags_the_usage_without_sending_it() {
        let marker = json!({"source": "zai", "credential": "7777aaaa3333ffff"});
        assert!(matches!(binding(&json!({"usage_binding": marker})), Binding::Plan(_)));
        assert!(matches!(binding(&json!({"usage_binding": null})), Binding::Unknown));
        assert!(matches!(binding(&json!({"usage_binding": "zai"})), Binding::None));
        assert!(matches!(binding(&json!({})), Binding::None));
        let bound = usage(&json!({"status": "unavailable", "usage_binding": marker}));
        assert!(bound.plan_bound);
        assert!(!serde_json::to_string(&bound).unwrap().contains("7777aaaa3333ffff"));
        assert!(!usage(&json!({"status": "ok"})).plan_bound);
    }
```

In `client/core/src/views/session_usage.rs` tests:

```rust
    fn zai() -> Value { json!({"source": "zai", "credential": "7777aaaa3333ffff"}) }

    fn plan_reply() -> Value {
        json!({"status": "ok", "provider": "claude", "usage_binding": zai(),
            "windows": [{"id": "five_hour", "used_percent": 20}]})
    }

    #[test]
    fn another_plan_or_no_plan_replaces_the_retained_plan_even_when_unavailable() {
        // No binding, another key, and a source this version does not know.
        for reply in [
            json!({"status": "unavailable", "provider": "claude"}),
            json!({"status": "unavailable", "provider": "claude", "usage_binding": {"source": "zai", "credential": "ffffffffffffffff"}}),
            json!({"status": "unavailable", "provider": "claude", "usage_binding": {"source": "other-vendor", "credential": "7777aaaa3333ffff"}}),
        ] {
            let mut state = SessionUsageState::default();
            let mut slots = AccountsState::default();
            let target = target("run-1");
            state.follow(Some(target.clone()));
            state.finish(&target, Some(plan_reply()), &mut slots);
            state.finish(&target, Some(reply), &mut slots);
            let view = state.view(true);
            assert!(view.windows.is_empty() && view.refresh_error);
        }
    }

    #[test]
    fn the_same_plan_keeps_last_good_values_and_an_undetermined_binding_changes_nothing() {
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        let target = target("run-1");
        state.follow(Some(target.clone()));
        state.finish(&target, Some(plan_reply()), &mut slots);
        state.finish(&target, Some(json!({"status": "unavailable", "provider": "claude", "usage_binding": zai()})), &mut slots);
        assert_eq!(state.view(true).windows.len(), 1);
        assert!(state.view(true).refresh_error);
        state.finish(&target, Some(json!({"status": "unavailable", "provider": "opencode", "usage_binding": null})), &mut slots);
        assert_eq!(state.view(true).windows.len(), 1);
        assert!(state.view(true).refresh_error);
    }
```

In `client/core/src/views/accounts.rs` tests, beside the test that calls
`member(&view, "claude-studio")` near line 1505:

```rust
    #[test]
    fn plan_usage_does_not_make_a_signed_out_account_signed_in() {
        let marker = json!({"source": "zai", "credential": "7777aaaa3333ffff"});
        let bound = usage::usage(&json!({"status": "ok", "auth_status": "signed_out", "usage_binding": marker}));
        assert!(bound.plan_bound);
        let row = member(true, true, "claude", &bound, "studio");
        assert_eq!(row.0, MemberState::SignedOut);
        assert!(!row.2);
        let signed_in = usage::usage(&json!({"status": "ok", "auth_status": "signed_in", "usage_binding": marker}));
        assert_eq!(member(true, true, "claude", &signed_in, "studio").0, MemberState::Ready);
        assert!(member(true, true, "claude", &signed_in, "studio").2);
        let other = usage::usage(&json!({"status": "ok", "provider": "kimi"}));
        assert!(!other.plan_bound);
        assert!(member(true, true, "kimi", &other, "studio").2, "unchanged for every other provider");
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked -- binding replaces_the_retained plan_usage </dev/null`
Expected: FAIL to compile, no `binding`, no `plan_bound`.

- [ ] **Step 3: Implement `Binding`, `binding`, `replaces_plan`, `plan_bound`, the `finish` rule and the `member` rule**

In `finish`, the retained reply is replaced when today's rule says so or when
`replaces_plan(old, new)` says so; a failed refresh whose binding is
`Unknown` therefore still leaves it. In `member`, `signed_in` and the `match`
read `auth_status` for a plan-bound reply and `status` otherwise.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked </dev/null`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add client/core/src/views/usage.rs client/core/src/views/session_usage.rs client/core/src/views/accounts.rs
git commit -m "feat(core): drop a plan's usage when its key changes; plan usage never signs in"
```

---

### Task 5: Whole-change checks

**Files:** none new.

- [ ] **Step 1: Lint and format**

Run: `rustfmt --edition 2021 --check src/accounts/zai_usage.rs src/accounts/claude_usage.rs` and `cd client/core && cargo +1.100.1 fmt --check`, then `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo +1.100.1 clippy --locked --all-targets -- -D warnings </dev/null`
Expected: no output from the formatter, no warnings from clippy. The two named
CLI files are formatted at `main` and must stay so. `src/accounts.rs` and
`src/accounts/inspection.rs` are not formatted at `main` and CI does not run
the formatter on this crate, so they are not formatted here; the change must
not add to their formatter differences (40 and 33 at `main`, counted with
`rustfmt --edition 2021 --check --config skip_children=true <file> | grep -c '^Diff in'`).

- [ ] **Step 2: The source guard**

Run: `python3 scripts/ci/check-source.py`
Expected: exit 0.

- [ ] **Step 3: The CLI's own account tests**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked -- accounts:: </dev/null`
Expected: PASS.

- [ ] **Step 4: Free the RAM caches**

Run: `rm -rf -- /tmp/zerus-dc0b9fdd-target`
Expected: the directory is gone.
