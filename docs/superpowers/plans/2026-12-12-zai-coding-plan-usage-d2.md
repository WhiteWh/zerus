# Z.ai Coding Plan usage, delivery 2: key store and subscriptions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Z.ai GLM Coding Plan key saved on a computer shows the plan's limits wherever a session there spends it — in a Subscriptions list on Accounts and in the footer of a bound OpenCode session — while the key stays in one private store and reaches `hgs` only on a child's stdin.

**Architecture:** A `usage_keys` module beside delivery 1's `zai_usage` keeps the store, the source table, the `subscriptions` listing rows and the two `usage-key` commands; saving asks Z.ai through the shared cache. An OpenCode session's model provider selects the source, and `inspect --session` attaches the plan under a cache entry and signature of its own. The GUI core turns listing rows into subscriptions and usage refs that share the existing slots, and adds two catalog-revision calls beside `set_key`. Tauri plans Add, Replace and Remove like its other edits; the webview gets the list, a detail pane and a dialog variant. The connector keeps reading `profiles` only.

**Tech Stack:** Rust (CLI `src/`, core `client/core`, Tauri `client/src-tauri`, connector `services/mobile/connector`), SolidJS, `cargo test`, vitest, Python fakes.

**Spec:** `docs/superpowers/specs/2026-12-11-zai-coding-plan-usage-design.md` — "The key store", "Commands", "Binding a session to a subscription", "GUI", the delivery 2 bullets of "Verification" and "Documentation". Delivery 1 (`docs/superpowers/plans/2026-12-12-zai-coding-plan-usage-d1.md`) lands on this branch first and is not re-planned.

## Global Constraints

- Store: `keys/usage/zai.json` under the hgs configuration directory, `{"api_key", "label"}`, private regular file, at most 8 KiB, in no profile home.
- Source table, one row: `zai` — "Z.ai GLM Coding Plan" from vendor "Z.ai", `https://api.z.ai`, reply parser and refusal reader `zai_usage::{parse, refusal}`, OpenCode provider `zai-coding-plan`.
- Commands: `hgs account usage-key set zai --json [--revision R]` (stdin that is not a terminal), `hgs account usage-key rm zai --revision R`; both take the catalog revision and print the listing. `hgs account inspect --usage-key zai [--refresh]` takes no account or session.
- `account ls` gains top-level `subscriptions`: `id`, `name`, `host`, `key_saved`, `label` when saved, `usage` (public snapshot or `null`). It makes no request. Amended while the plan ran (ruling D2-P32): a row with a saved key also carries `usage_binding`, the saved key's marker, whatever the usage status and whether or not a snapshot is cached.
- Binding outcomes: bound (plan usage, `source` "OpenCode"); another provider (today's reply, no marker); service silent (`status: "unavailable"`, `usage_binding: null`). The bound reply is cached under a key including the source, never in the OpenCode account's entry; signature includes source and the key's SHA-256.
- The key travels GUI → `hgs` child stdin only: in no argv, log, cache, listing, command output, connector projection or frontend payload.
- The catalog revision hashes `accounts.json` only (`src/accounts.rs:124-126`), and a usage key lives in `keys/usage/zai.json`: a key edit never moves the revision. Every guard on a usage-key edit therefore also checks the row's `key_saved`, in the GUI core and in Tauri, and the test fake of Task 8 behaves like the real CLI.
- GUI: Subscriptions list beside the agent accounts; Add key / Replace / Remove / the usual Refresh; Remove asks for confirmation. The five-minute refresh runs `account inspect --usage-key ID --refresh` through the existing slots.
- Delivery 1 interfaces, unchanged: `zai_usage::{SOURCE, usable, fingerprint, marker, cache_key, parse, refusal, Reply {Usage, RateLimited, Refused, Unavailable}, url, get, http}`; `claude_usage::entries(dir, stem)`; `inspection::{quota_http, zai_route, attach_zai}`; core `usage::{Binding, binding, replaces_plan}` and `Usage.plan_bound`.
- Repository language English; UI text never separates values with dots.
- Commit only with the owner's authorization; never push; messages end
  with the co-author trailer the session's attribution reminder names.
- Build caches in RAM: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli`, `/core`, `/tauri`, and `/connector` (added here under the same rule); npm cache `/tmp/zerus-dc0b9fdd-target/npm`. Frontend checks: `(cd client && npm run check && npm test)`.
- Line numbers are those of the worktree once delivery 1 and its review fixes have landed; where it moves `inspection.rs` or creates `zai_usage.rs`, the function name is the anchor.

## Review Focus

1. Z.ai unreachable or rate limiting while a key is saved: refused with a reason that is not "no plan", no file, previous key kept. (Task 2)
2. A replaced key whose cache entry is gone: revision `none` still drops the old windows and reads at once. (Tasks 2, 6)
3. An OpenCode 1 binding, or a session that is not the bound one: today's reply or unknown, never a plan. (Tasks 3, 4)
4. An older hgs without `subscriptions`, or malformed rows: no rows, no inspects, an edit that says to update hgs. (Tasks 6, 7, 8)
5. Remove without its confirmation, or against a catalog whose revision moved or whose row changed underneath it: refused before the key travels to any child; each handle consumed once. (Tasks 8, 9, 10, 11)

---
### Task 1: The key store and the source table

**Files:**
- Create: `src/accounts/usage_keys.rs`
- Modify: `src/accounts.rs:5` (one `mod` line after `mod zai_usage;`)
- Modify: `src/accounts/zai_usage.rs` (two read-only helpers)

**Interfaces:**
- Consumes (delivery 1): `zai_usage::{SOURCE, cache_key, marker, usable}`, `claude_usage::entries(dir, stem)`; `deepseek::{read_private, write_private}`; `private_dir` (`src/accounts.rs:232`).
- Produces:
  - In `zai_usage.rs`: `pub(super) fn cached(config_dir: &Path, key: &str) -> Option<Value>` — the stored snapshot of that key; `None` when the cache holds no object for the key or cannot be read. Makes no request and writes nothing.
  - `pub(super) fn public(snapshot: &Value, key: &str) -> Value` — `{status, windows, identity, checked_at, attempted_at, retry_at, usage_binding}`; `identity` is `{"plan": …}` only when the snapshot names a non-empty plan. Never the key, the raw `plan` field or `detail`.
  - In `usage_keys.rs`:
    - `pub(crate) struct Source { pub(super) id: &'static str, pub(super) name: &'static str, pub(super) vendor: &'static str, pub(super) host: &'static str, pub(super) parser: fn(&[u8]) -> Option<Value>, pub(super) refusal: fn(&[u8]) -> Option<String>, pub(super) providers: &'static [&'static str] }` (the fields are `pub(super)` because Task 4's `inspection.rs` reads `source.id`) and `static SOURCES: [Source; 1]`.
    - `pub(super) fn source(id: &str) -> Option<&'static Source>`
    - `pub(crate) fn any_saved(config: &Config) -> bool`
    - `pub(crate) fn bound_source(config: &Config, provider: &str) -> Option<&'static str>` — the source whose `providers` contain `provider`, only when its key is saved.
    - `pub(super) struct SavedKey { pub api_key: String, #[serde(default)] pub label: String }`, `Deserialize, Serialize`, `deny_unknown_fields`.
    - `pub(super) fn get(config: &Config, id: &str) -> Option<SavedKey>`, `set(config, id, key: &SavedKey) -> Result<()>`, `remove(config, id) -> Result<bool>` (false when none was saved; `get`, `set` and `remove` answer nothing or the source error for an id outside the table, and `remove` checks before it builds a path), `rows(config) -> Vec<Value>` (not `listing`: `use super::*` brings `accounts::listing` into the module, and a function of that name would hide it).

- [ ] **Step 1: Write the failing tests**

In `src/accounts/zai_usage.rs`, in the tests module delivery 1 created (it has `usage`, `CREDIT_REPLY`, `fingerprint` and `SOURCE` in scope):

```rust
    #[test]
    fn cached_reads_without_a_request_and_public_shapes_a_snapshot_for_listing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(cached(dir.path(), "key-a").is_none());
        let first = get(dir.path(), "key-a", &Value::Null, || 100, usage).unwrap();
        assert_eq!(cached(dir.path(), "key-a"), Some(first.clone()));
        assert!(cached(dir.path(), "key-b").is_none());
        assert_eq!(public(&first, "key-a"), json!({
            "status": "ok", "windows": first["windows"].clone(),
            "identity": {"plan": "GLM Coding Plan Max"},
            "checked_at": 100, "attempted_at": 100, "retry_at": null,
            "usage_binding": {"source": SOURCE, "credential": &fingerprint("key-a")[..16]},
        }));
        let mut bare = first.clone();
        bare["plan"] = Value::Null;
        assert_eq!(public(&bare, "key-a")["identity"], json!({}));
        assert!(!public(&first, "key-a").to_string().contains("key-a"));
        fs::write(dir.path().join("account-status/zai-usage.json"), "[]").unwrap();
        assert!(cached(dir.path(), "key-a").is_none(), "an unreadable cache is no snapshot and no error");
    }
```

In `src/accounts/usage_keys.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "synthetic-zai-key";
    const USAGE_REPLY: &str = r#"{"code":200,"success":true,"data":{"level":"max","limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":28000,"currentValue":11941,"percentage":42}]}}"#;
    /// The same JSON as `CREDIT_REPLY` in delivery 1's `zai_usage` tests.
    const CREDIT_REPLY: &str = r#"{"code":200,"msg":"Operation successful","data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":28000,"currentValue":11941,"remaining":16058,"percentage":42,"nextResetTime":1796953417169},
 {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":140000,"currentValue":11941,"remaining":128058,"percentage":8,"nextResetTime":1797445989997}],"level":"max"},"success":true}"#;

    fn config(root: &Path) -> Config {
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

    fn saved(label: &str) -> SavedKey {
        SavedKey { api_key: KEY.into(), label: label.into() }
    }

    #[test]
    fn the_table_names_each_source_once_and_maps_one_opencode_provider() {
        assert_eq!(SOURCES.iter().map(|s| s.id).collect::<Vec<_>>(), ["zai"]);
        assert_eq!(source("zai").unwrap().name, "Z.ai GLM Coding Plan");
        assert_eq!(source("zai").unwrap().vendor, "Z.ai");
        let row = source("zai").unwrap();
        assert_eq!(row.host, "https://api.z.ai");
        // The row names the reply reader delivery 1 tests, and the host its request goes to.
        let parsed = (row.parser)(CREDIT_REPLY.as_bytes()).unwrap();
        assert_eq!(Some(parsed), zai_usage::parse(CREDIT_REPLY.as_bytes()));
        assert_eq!((row.refusal)(br#"{"code":500,"msg":"no coding plan","success":false}"#).as_deref(), Some("no coding plan"));
        assert_eq!(zai_usage::url(), format!("{}/api/monitor/usage/quota/limit", row.host));
        assert!(source("other").is_none());
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        assert!(!any_saved(&config));
        assert_eq!(bound_source(&config, "zai-coding-plan"), None, "no key, no binding");
        set(&config, "zai", &saved("")).unwrap();
        assert!(any_saved(&config));
        assert_eq!(bound_source(&config, "zai-coding-plan"), Some("zai"));
        assert_eq!(bound_source(&config, "openai"), None);
    }

    #[test]
    fn set_writes_a_private_file_and_rm_leaves_no_key_in_the_store_or_the_listing() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let without = rows(&config);
        assert_eq!(without.len(), 1);
        assert_eq!(without[0], json!({"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":false,"usage":null}));
        set(&config, "zai", &saved("Work")).unwrap();
        let file = config.dir.join("keys/usage/zai.json");
        assert_eq!(fs::read_to_string(&file).unwrap(), format!(r#"{{"api_key":"{KEY}","label":"Work"}}"#));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(config.dir.join("keys/usage")).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let row = &rows(&config)[0];
        assert_eq!((row["key_saved"].clone(), row["label"].clone()), (json!(true), json!("Work")));
        assert!(row["usage"].is_null(), "no snapshot in the cache, and no request");
        assert!(!row.to_string().contains(KEY));
        assert_eq!(get(&config, "zai").unwrap().label, "Work");
        assert!(remove(&config, "zai").unwrap());
        assert!(!remove(&config, "zai").unwrap(), "already gone");
        assert!(!file.exists());
        let row = &rows(&config)[0];
        assert_eq!(row["key_saved"], false);
        assert!(row.get("label").is_none());
    }

    #[test]
    fn the_listing_shares_the_cached_snapshot_and_prints_no_key() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        set(&config, "zai", &saved("Work")).unwrap();
        zai_usage::get(&config.dir, KEY, &Value::Null, || 100, || {
            zai_usage::Reply::Usage(zai_usage::parse(USAGE_REPLY.as_bytes()).unwrap())
        })
        .unwrap();
        let row = &rows(&config)[0];
        assert_eq!(row["usage"]["status"], "ok");
        assert_eq!(row["usage"]["identity"]["plan"], "GLM Coding Plan Max");
        assert_eq!(row["usage"]["windows"].as_array().unwrap().len(), 1);
        assert_eq!(row["usage"]["checked_at"], 100);
        assert_eq!(row["usage"]["usage_binding"]["credential"], &zai_usage::fingerprint(KEY)[..16]);
        assert!(row["usage"].get("plan").is_none(), "the public shape carries identity, not plan");
        assert!(!row.to_string().contains(KEY));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_a_special_file_a_public_file_or_an_oversized_file_is_no_key() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        set(&config, "zai", &saved("Work")).unwrap();
        let file = config.dir.join("keys/usage/zai.json");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(get(&config, "zai").is_none(), "a public file");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let twin = config.dir.join("keys/usage/zai.copy");
        fs::hard_link(&file, &twin).unwrap();
        assert!(get(&config, "zai").is_none(), "a second link to the same inode");
        fs::remove_file(&twin).unwrap();
        fs::rename(&file, &twin).unwrap();
        std::os::unix::fs::symlink(&twin, &file).unwrap();
        assert!(get(&config, "zai").is_none(), "a symbolic link");
        fs::remove_file(&file).unwrap();
        let name = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr().cast(), 0o600) }, 0);
        assert!(get(&config, "zai").is_none(), "a special file, read without blocking");
        fs::remove_file(&file).unwrap();
        // Valid JSON with a usable key: only the size limit refuses this one.
        fs::write(&file, format!(r#"{{"api_key":"{KEY}","label":""}}{}"#, " ".repeat(8200))).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(get(&config, "zai").is_none(), "over 8 KiB");
        for body in [r#"{"api_key":"k","label":"","other":1}"#, "{not json", r#"{"api_key":"bad key","label":""}"#] {
            fs::write(&file, body).unwrap();
            assert!(get(&config, "zai").is_none(), "{body}");
        }
        assert_eq!(rows(&config)[0]["key_saved"], false);
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- usage_keys cached_reads </dev/null`
Expected: FAIL to compile, `unresolved module usage_keys`, no `cached`.

- [ ] **Step 3: Add the module and the two helpers**

`pub(crate) mod usage_keys;` after `mod zai_usage;`. The module is `pub(crate)` because Task 3's `state::opencode` asks it `any_saved` and `bound_source`; everything else in it stays `pub(super)`.

In `zai_usage.rs`: `cached` is `claude_usage::entries(&config_dir.join("account-status"), "zai-usage").ok()?.remove(&cache_key(key)).filter(Value::is_object)`. `public` builds `{status, windows, identity, checked_at, attempted_at, retry_at, usage_binding: marker(key)}` from the snapshot, copying only fields that exist. One rule of delivery 1 (`get` stores no detail that carries the key) is extended to the plan: a plan that carries the key is stored as null, in one place (`stored_plan`), for a reply and for a seed alike.

In `usage_keys.rs` (`use super::*;`):

- `SOURCES` holds the one row: `id: zai_usage::SOURCE`, `name: "Z.ai GLM Coding Plan"`, `vendor: "Z.ai"`, `host: "https://api.z.ai"`, `parser: zai_usage::parse`, `refusal: zai_usage::refusal`, `providers: &["zai-coding-plan"]`. The request itself stays in `zai_usage::{http, url, get}` for this delivery: the two function columns are what a second row supplies, not a detour for this one.
- `path(config, id)` is `config.dir.join("keys").join("usage").join(format!("{id}.json"))`.
- `get`: `source(id)?`, then `deepseek::read_private(&path, 8192)`, and `None` unless `zai_usage::usable(&saved.api_key)`.
- `set`: `source(id)` or the error "Choose a usage key source: zai."; `private_dir` on `keys` and on `keys/usage`; `deepseek::write_private`.
- `remove`: `source(id)` or the error `set` answers, then `fs::remove_file`, `Ok(false)` for `NotFound`.
- `rows`: one row per source in table order, from `get`; `label` is present whenever a key is saved, `usage` is `zai_usage::cached(&config.dir, &key.api_key).map(|s| zai_usage::public(&s, &key.api_key))` or `null`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- accounts::usage_keys accounts::zai_usage </dev/null>`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/accounts.rs src/accounts/usage_keys.rs src/accounts/zai_usage.rs
git commit -m "feat(accounts): keep usage keys in a private store with a source table"
```

---

### Task 2: The `usage-key` commands and the `subscriptions` listing

**Files:**
- Modify: `src/accounts/usage_keys.rs`
- Modify: `src/accounts.rs:391-393` (`listing`), `:619-662` (`dispatch`), `:802` (usage text)
- Modify: `src/accounts/inspection.rs`, `inspect` (its head, at `:982`)
- Modify: `src/cli.rs:196-213` (the `hgs` help: two lines after `set-key`)
- Modify: `docs/reference.md:7608`

**Interfaces:**
- Consumes: Task 1; delivery 1's `zai_usage::{get, http, url, usable, Reply}`; `locked`, `read`, `check_revision`, `arg`, `list`, `validate_label`.
- Produces, all in `usage_keys.rs`:
  - `pub(super) fn verify(config: &Config, url: &str, key: &str) -> std::result::Result<Value, String>` — `Ok(snapshot)` only when the shared cache holds fresh usage for the key or the one request returns usage; each `Err` is the sentence the command prints.
  - `pub(super) fn dispatch(config: &Config, args: &[String], dry: bool) -> Result<Value>` for `set` and `rm`.
  - `pub(super) fn inspect(config: &Config, id: &str) -> Result<Value>` — the saved key's usage; an id that is not a source answers "Choose a usage key source: zai.". The command accepts `--refresh` and ignores it: there is no per-account entry to skip, and the shared cache keeps its intervals.
  - `accounts::listing` gains `"subscriptions"`; `inspection::inspect` routes `--usage-key`.

- [ ] **Step 1: Write the failing tests** in `src/accounts/usage_keys.rs`'s tests module

```rust
    use std::net::TcpListener;

    /// The loopback stand-in of delivery 1's `http` test: serves `replies` in
    /// order and asserts each request carries `key` without `Bearer`.
    #[cfg(unix)]
    fn stand_in(key: &'static str, replies: &'static [(&'static str, &'static str, &'static str)]) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/monitor/usage/quota/limit", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for (status, headers, body) in replies {
                let (mut stream, _) = server.accept().unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8];
                    if stream.read_exact(&mut byte).is_err() { break; }
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /api/monitor/usage/quota/limit "), "{request}");
                assert!(request.contains(&format!("Authorization: {key}\r\n")), "{request}");
                assert!(!request.contains("Bearer"), "{request}");
                write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        (url, worker)
    }

    fn body(key: &str) -> Vec<u8> {
        format!(r#"{{"api_key":"{key}","label":"Work"}}"#).into_bytes()
    }

    fn set_args() -> Vec<String> {
        ["usage-key", "set", "zai", "--json"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn set_refuses_a_terminal_a_malformed_request_a_bad_key_a_bad_label_and_a_stale_revision() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let dead = "http://127.0.0.1:9";
        assert_eq!(save(&config, &set_args(), dead, true, &body("k")).unwrap_err().message, "Usage key input requires a private JSON pipe.");
        let oversized = vec![b' '; 8193];
        for bytes in [&b""[..], &b"[]"[..], &br#"{"api_key":5,"label":""}"#[..], &br#"{"api_key":"bad key","label":""}"#[..],
            &br#"{"api_key":"k","label":" "}"#[..], &br#"{"api_key":"k","label":"x","other":1}"#[..], oversized.as_slice()] {
            let error = save(&config, &set_args(), dead, false, bytes).unwrap_err();
            assert_eq!(error.code, 1, "{}", String::from_utf8_lossy(bytes));
        }
        assert_eq!(read_request(false, br#"{"api_key":"k","label":" Work "}"#).unwrap(), ("k".into(), "Work".into()));
        assert_eq!(read_request(false, br#"{"api_key":"k"}"#).unwrap(), ("k".into(), String::new()));
        let mut stale = set_args();
        stale.extend(["--revision".to_owned(), "stale".to_owned()]);
        let error = save(&config, &stale, dead, false, &body("k")).unwrap_err();
        assert_eq!(error.message, "Accounts changed on this machine. Refresh before saving.");
        assert!(!config.dir.join("keys").exists(), "a refused request leaves no file");
    }

    #[cfg(unix)]
    #[test]
    fn set_rm_and_inspect_print_no_key() {
        let _lock = crate::accounts::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let (url, worker) = stand_in(KEY, &[("200 OK", "", USAGE_REPLY)]);
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let listed = save(&config, &set_args(), &url, false, &body(KEY)).unwrap();
        worker.join().unwrap();
        assert_eq!(listed["subscriptions"][0]["key_saved"], true);
        assert_eq!(listed["subscriptions"][0]["usage"]["identity"]["plan"], "GLM Coding Plan Max");
        let reply = inspect(&config, "zai").unwrap();
        let mut full = json!({"id":"zai","kind":"subscription","name":"Z.ai GLM Coding Plan","source":"Z.ai"});
        full.as_object_mut().unwrap().extend(
            zai_usage::cached(&config.dir, KEY).map(|s| zai_usage::public(&s, KEY)).unwrap().as_object().unwrap().clone(),
        );
        assert_eq!(reply, full);
        let removed = remove_key(&config, &["usage-key".into(), "rm".into(), "zai".into()], false, source("zai").unwrap()).unwrap();
        assert_eq!(removed["subscriptions"][0]["key_saved"], false);
        for printed in [listed.to_string(), reply.to_string(), removed.to_string()] {
            assert!(!printed.contains(KEY), "{printed}");
        }
        assert_eq!(inspect(&config, "zai").unwrap_err().message, "No Z.ai GLM Coding Plan key is saved on this computer.");
        assert_eq!(rows(&config).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_key_without_a_plan_is_refused_with_zai_s_reason_and_leaves_no_file() {
        let _lock = crate::accounts::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let (url, worker) = stand_in(KEY, &[("200 OK", "", r#"{"code":500,"msg":"The user has no coding plan","success":false}"#)]);
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let error = save(&config, &set_args(), &url, false, &body(KEY)).unwrap_err();
        assert_eq!(error.message, "Z.ai refused the key: The user has no coding plan.");
        worker.join().unwrap();
        assert!(!config.dir.join("keys").exists());
        assert_eq!(rows(&config)[0]["key_saved"], false);
    }

    // Review Focus 1.
    #[cfg(unix)]
    #[test]
    fn a_key_zai_does_not_answer_for_leaves_the_saved_key_untouched() {
        let _lock = crate::accounts::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        set(&config, "zai", &saved("Old")).unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let down = format!("http://{}/api/monitor/usage/quota/limit", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(save(&config, &set_args(), &down, false, &body("another-key")).unwrap_err().message,
            "Z.ai did not answer. Check this computer's connection and try again.");
        // Another key: the first key's reservation would answer from the cache, without a request.
        let (url, worker) = stand_in("third-key", &[("429 Too Many Requests", "Retry-After: 100\r\n", r#"{"code":1302,"success":false}"#)]);
        assert_eq!(save(&config, &set_args(), &url, false, &body("third-key")).unwrap_err().message,
            "Z.ai is rate limiting usage requests. Wait a minute, then try again.");
        worker.join().unwrap();
        assert_eq!(get(&config, "zai").unwrap().label, "Old");
        assert_eq!(rows(&config)[0]["label"], "Old");
    }

    #[cfg(unix)]
    #[test]
    fn a_key_the_cache_already_read_is_saved_without_a_second_request() {
        let _lock = crate::accounts::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!("http://{}/api/monitor/usage/quota/limit", server.local_addr().unwrap());
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        // A Claude account's inspection read this key a minute ago (delivery 1).
        zai_usage::get(&config.dir, KEY, &Value::Null, inspection::now, || {
            zai_usage::Reply::Usage(zai_usage::parse(USAGE_REPLY.as_bytes()).unwrap())
        })
        .unwrap();
        assert_eq!(save(&config, &set_args(), &url, false, &body(KEY)).unwrap()["subscriptions"][0]["key_saved"], true);
        assert_eq!(inspect(&config, "zai").unwrap()["status"], "ok");
        assert!(matches!(server.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock), "the snapshot is shared");
    }
```

In `src/accounts/inspection.rs`'s tests module:

```rust
    #[test]
    fn inspect_usage_key_takes_no_account_or_session() {
        let root = tempfile::tempdir().unwrap();
        let config = inspection_config(root.path());
        let run = |words: &[&str]| inspect(&config, &words.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap_err().message;
        for words in [["inspect", "native-opencode", "--usage-key", "zai"], ["inspect", "--usage-key", "zai", "--session", "claude/p/t"]] {
            assert_eq!(run(words), "account inspect --usage-key takes no account or session.");
        }
        assert_eq!(run(&["inspect", "--usage-key"]), "Choose a usage key source: zai.");
        assert_eq!(run(&["inspect", "--usage-key", "zai"]), "No Z.ai GLM Coding Plan key is saved on this computer.");
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- usage_key set_refuses set_rm_and_inspect a_key_ </dev/null`
Expected: FAIL to compile, no `save`, `inspect` or `remove_key` in `usage_keys`.

- [ ] **Step 3: Implement the commands**

In `usage_keys.rs` (`use std::io::{IsTerminal, Read};`):

- `read_request(terminal: bool, bytes: &[u8]) -> Result<(String, String)>`: a terminal or more than 8192 bytes answers "Usage key input requires a private JSON pipe."; a body that is not a JSON object answers "Invalid usage key request."; the key must satisfy `zai_usage::usable` ("Enter a non-empty API key without spaces or line breaks."); a non-empty label goes through `validate_label` first and is trimmed only after it passed, so a label of spaces is refused; an absent label defaults to empty.
- `verify` calls `zai_usage::get(&config.dir, key, &Value::Null, inspection::now, fetch)` with a fetch that calls `zai_usage::http(url, key)` once, returns the `Reply` it got and records which variant in a `Cell<Seen>`. `Seen` is a private `#[derive(Clone, Copy, PartialEq)] enum Seen { NotAsked, Usage, RateLimited, Refused, Unavailable }`: `Reply` itself is not `Clone`, so only the variant is kept and the detail is read from the returned snapshot. Outcomes: `Seen::Usage` → `Ok(snapshot)`; `Seen::RateLimited` → "Z.ai is rate limiting usage requests. Wait a minute, then try again."; `Seen::Refused` → "Z.ai refused the key: {detail}." (the snapshot's `detail` without its final period; "Z.ai did not report a GLM Coding Plan for this key." when it is empty); `Seen::Unavailable` → "Z.ai did not answer. Check this computer's connection and try again."; `Seen::NotAsked` (the cache answered) → `Ok` for status `ok`, the rate-limit sentence for `rate_limited`, else "Z.ai did not answer the last request for this key. Wait a few minutes, then try again.".
- `save(config, args, url, terminal, bytes)`: `read_request`, then `locked(config)`, `check_revision(&read(config)?, args)?`, `verify`, `set(config, &args[2], …)` (the id `dispatch` already validated, never a literal), `list(config)`. A store failure answers "The usage key could not be saved.".
- `remove_key(config, args, dry, source)`: `locked`, `check_revision`; `dry` or not, the answer is `list(config)` after `remove` when not `dry`. Removing a key that is already gone is not an error: the listing shows what the person wanted.
- `dispatch`: `args` are `[usage-key, set|rm, SOURCE, …]`. An unknown source answers "Choose a usage key source: zai.". `set` requires `--json` and no `--dry-run`, reads at most 8193 bytes of stdin and calls `save` with `std::io::stdin().is_terminal()`. Anything else answers "Use account usage-key set zai --json with a key on stdin, or account usage-key rm zai --revision R.".
- `inspect(config, id)`: the saved key or "No {name} key is saved on this computer."; `zai_usage::get` with `|| zai_usage::http(&zai_usage::url(), &key.api_key)`; the reply is `{id, kind: "subscription", name, source: vendor}` extended with `public(&snapshot, &key.api_key)`.

In `src/accounts.rs`:

- After the `"set-key"` arm: `"usage-key"=>{println!("{}",usage_keys::dispatch(config,args,dry)?);},`.
- In `listing`'s JSON (line 391), add `"subscriptions": if only.is_none() { usage_keys::rows(config) } else { Vec::new() }`. A `--provider` listing, which Teams' model pickers read, carries an empty array.
- In the usage text (line 802), add `usage-key set zai --json | usage-key rm zai --revision R | ` before `models native-opencode`.
- In the `hgs` help of `src/cli.rs` (lines 196-213), two whole lines after `account set-key native-dsh --json` (line 207): `hgs [@host] account usage-key set zai --json   save a usage key from private JSON stdin once Z.ai answers its plan` and `hgs [@host] account usage-key rm zai --revision REV   remove the saved usage key`. They are inserted, not merged: the lines `src/cli.rs:5706-5709` pins stay byte for byte.

In `inspection.rs`, at the head of `inspect`:

```rust
    if let Some(at) = args.iter().position(|s| s == "--usage-key") {
        // A usage key source's usage: no account, no session.
        if arg(args, "--session").is_some() || args.get(1).is_some_and(|s| !s.starts_with('-')) {
            return Err(Error::new(1, "account inspect --usage-key takes no account or session."));
        }
        let id = args.get(at + 1).map(String::as_str).unwrap_or("");
        return usage_keys::inspect(config, id);
    }
```

**Amendments while the task ran (the ledger's rulings D2-P25 and D2-P26):** `zai_usage::http_from(url, key, parser, refusal)` is the request with a source row's two readers, and `http(url, key)` wraps it with `parse` and `refusal`; `verify(config, source, url, key)` and `save(config, source, args, url, terminal, bytes)` take the row `dispatch` validated (the tests' `save(…)` calls pass `source("zai").unwrap()`), so the table's function columns are read and no attribute silences them. When the shared cache answers without a request, a snapshot with a non-empty `detail` answers the refusal sentence, and only one without a detail says the key was not answered. The inspection test's two word lists are slices (`.as_slice()`).

- [ ] **Step 4: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- accounts:: </dev/null`
Expected: PASS.

- [ ] **Step 5: Document** in `docs/reference.md`, as one paragraph before "`accounts.json` stores metadata…" (line 7608)

The key store and where it lives (`keys/usage/zai.json`, private, 8 KiB, never exported or copied); `usage-key set` reading its JSON from a non-terminal stdin, validating the key, asking Z.ai once through the shared cache and writing only for usage, with a key without a plan refused with Z.ai's reason; `usage-key rm`; both printing the listing under the catalog revision; the `subscriptions` rows and that the listing makes no request; `inspect --usage-key`'s reply fields; that `account ls --provider P` carries an empty `subscriptions`.

- [ ] **Step 6: Commit**

```bash
git add src/accounts/usage_keys.rs src/accounts.rs src/accounts/inspection.rs src/cli.rs docs/reference.md
git commit -m "feat(accounts): usage-key commands and the subscriptions listing"
```

---

### Task 3: Binding an OpenCode session to the plan

**Files:**
- Modify: `src/state/opencode.rs:179-184` (`account_context`), `:1456-1470` (`Native`)

**Interfaces:**
- Consumes: Task 1's `usage_keys::{any_saved, bound_source}`; `verify_session`, `successful`, `string`, `service::connect`.
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub(crate) enum UsagePlan { Source(&'static str), None, Unknown }`
  - `fn usage_plan(native: &dyn Native, record: &Value, bound: impl Fn(&str) -> Option<&'static str>) -> UsagePlan` (private: `Native` is a private trait, and a `pub(crate)` function that exposes it in its signature trips the `private_interfaces` lint under Task 12's clippy)
  - `fn session_plan(config: &crate::config::Config, record: &Value) -> UsagePlan` (`Config` is not in scope in `opencode.rs`; the module always writes the full path)
  - `fn context(record: &Value, plan: UsagePlan) -> Value`
  - `account_context` adds `usage_source`: the source id when bound, absent for none, `null` when unknown.

- [ ] **Step 1: Write the failing tests** in `src/state/opencode.rs`'s tests module, beside `Seen`, `seen`, `bound` and `session_with` (`:4891-4918`)

```rust
    #[test]
    fn a_session_binds_to_the_plan_of_its_current_model_provider() {
        let maps = |provider: &str| (provider == "zai-coding-plan").then_some("zai");
        // `&dyn Fn` is itself an `Fn`, so the reader takes the mapping as it is.
        // Neither the closure nor the parameter is called `bound`: that is the
        // record fixture below, which the helper has to keep calling by name.
        let get = |step: (&str, u16, Value), maps: &dyn Fn(&str) -> Option<&'static str>| {
            usage_plan(&seen(vec![step]), &bound(), maps)
        };
        let plan = session_with(json!({"providerID": "zai-coding-plan", "modelID": "glm-4.6"}), "Refactor");
        assert_eq!(get(("GET /api/session/ses_A", 200, plan), &maps), UsagePlan::Source("zai"));
        // Another provider, then the plan provider with no saved key.
        assert_eq!(get(("GET /api/session/ses_A", 200, session_with(json!({"providerID": "openai"}), "Other")), &maps), UsagePlan::None);
        assert_eq!(get(("GET /api/session/ses_A", 200, session_with(json!({"providerID": "zai-coding-plan"}), "Unsaved")), &|_| None), UsagePlan::None);
        // Review Focus 3: a failure, or an answer about another session or directory.
        for step in [
            ("GET /api/session/ses_A", 500, json!({"error": "busy"})),
            ("GET /api/session/ses_A", 200, json!({"data": {"id": "ses_B", "location": {"directory": "/x"}, "model": {"providerID": "zai-coding-plan"}}})),
            ("GET /api/session/ses_A", 200, json!({"data": {"id": "ses_A", "location": {"directory": "/elsewhere"}, "model": {"providerID": "zai-coding-plan"}}})),
        ] {
            assert_eq!(get(step.clone(), &maps), UsagePlan::Unknown, "{step:?}");
        }
    }

    #[test]
    fn the_session_context_names_the_plan_leaves_it_out_or_says_it_is_unknown() {
        let record = json!({"agent_home": "/accounts/opencode", "run_id": "run-1"});
        let context = |plan| context(&record, plan);
        assert_eq!(context(UsagePlan::Source("zai"))["usage_source"], "zai");
        assert!(context(UsagePlan::None).get("usage_source").is_none());
        assert_eq!(context(UsagePlan::Unknown)["usage_source"], Value::Null);
    }

    // Review Focus 3. Neither branch asks the service, so neither needs a stand-in.
    #[test]
    fn a_legacy_binding_or_a_computer_without_a_saved_key_is_no_plan() {
        let root = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            home: root.path().to_string_lossy().into(),
            dir: root.path().join("config"),
            state: root.path().join("state"),
            selves: vec!["fixture".into()],
            peers: vec![],
            base_peers: vec![],
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        };
        let record = |service: &str| json!({"service":service,"agent_home":"/accounts/opencode","run_id":"run-1"});
        assert_eq!(session_plan(&config, &record("opencode")), UsagePlan::None, "an OpenCode 1 binding has no session API to ask");
        assert_eq!(session_plan(&config, &record("opencode2")), UsagePlan::None, "no key saved on this computer: the service is not asked");
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- opencode::tests::a_session_binds opencode::tests::the_session_context opencode::tests::a_legacy_binding </dev/null`
Expected: FAIL to compile, no `UsagePlan`.

- [ ] **Step 3: Implement**

```rust
    fn usage_plan(native: &dyn Native, record: &Value, bound: impl Fn(&str) -> Option<&'static str>) -> UsagePlan {
        // The same read the other session readers use; `connect` never starts the service.
        match verify_session(native, record) {
            Ok(session) => bound(string(&session["model"], "providerID")).map_or(UsagePlan::None, UsagePlan::Source),
            Err(_) => UsagePlan::Unknown,
        }
    }
```

- `session_plan(config, record)`:

```rust
    fn session_plan(config: &crate::config::Config, record: &Value) -> UsagePlan {
        // An OpenCode 1 binding has no session API to ask; with no key saved
        // the reply is today's either way, so the service is not asked.
        if record["service"] != "opencode2" || !crate::accounts::usage_keys::any_saved(config) {
            return UsagePlan::None;
        }
        // The same read the other session readers use; `connect` never starts the service.
        match service::connect() {
            Ok(native) => usage_plan(
                &native,
                record,
                |provider| crate::accounts::usage_keys::bound_source(config, provider),
            ),
            Err(_) => UsagePlan::Unknown,
        }
    }
```

  `service::connect()` (`src/state/opencode/service.rs:542`) answers `Err` for a service that is not running, not reachable or not compatible: each is "the service does not answer".
- `context(record, plan)` builds today's object and sets `usage_source` per the plan.
- `account_context(name)` becomes `binding(name)`, then `context(&record, crate::config::Config::load().map(|c| session_plan(&c, &record)).unwrap_or(UsagePlan::None))`. The config is loaded again on purpose: `account_context(name)` keeps its signature because `state::account_context` (`src/state/mod.rs:426-430`) hands a name to the `opencode` and the `dsh` binding alike and takes no `Config`. `Config::load()` re-reads what `inspect` read moments before and sets `HGS_STATE_DIR` (`src/config.rs:53`) to the same value, so the reload is one more bounded read and changes nothing.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- state::opencode::tests::a_session_binds state::opencode::tests::the_session_context state::opencode::tests::a_legacy_binding </dev/null`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/state/opencode.rs
git commit -m "feat(opencode): bind a session to a saved Coding Plan key"
```

**Amendments while the task ran (the ledger's ruling D2-P34):** the test line above moves `step` and then borrows it, so it reads `get(step.clone(), &maps)`. Three of the assertions above pinned nothing and are strengthened: `context(UsagePlan::Unknown)` is asserted as an explicit null (`get("usage_source") == Some(&Value::Null)`) and `UsagePlan::None` as an absent field; the legacy-binding case runs with a key saved in the temporary config (asserted through `usage_keys::any_saved`) and the no-saved-key case with none, so that each guard alone can answer `None`; both records carry a `conversation_id` and a `cwd`, so that a service asked anyway answers `Unknown`.

---

### Task 4: Bound sessions in account inspection

**Files:**
- Modify: `src/accounts/inspection.rs`: `cache_path` (`:843`), `inspect` (`:982-1089`) and its tests
- Modify: `docs/reference.md` (after Task 2's paragraph)

**Interfaces:**
- Consumes: Task 3's `usage_source`; Task 1's `usage_keys::{get, remove, source, Source, SavedKey}`; delivery 1's `attach_zai`.
- Produces, all private to `inspection`:
  - `struct SessionPlan { source: &'static Source, key: SavedKey }`
  - `fn session_plan(config: &Config, provider: &str, context: Option<&Value>) -> Option<SessionPlan>`
  - `fn binding_unknown(provider: &str, context: Option<&Value>) -> bool`
  - `fn bound_path(config: &Config, id: &str, home: &Path, source: &Source) -> PathBuf` and `fn bound_signature(signature: &str, plan: &SessionPlan) -> String`
  - `fn opencode(config: &Config, plan: Option<&SessionPlan>, unknown: bool, seed: &Value) -> Result<Value>`
  - `fn store_status(config: &Config, path: &Path, signature: &str, data: &Value) -> Result<()>`
  - `fn inspect_with(config: &Config, args: &[String], context: Option<Value>) -> Result<Value>`; `inspect` keeps its signature.

- [ ] **Step 1: Write the failing test** in `inspection.rs`'s tests module (it has `inspection_config`, `read_cache`, `cache_path` and delivery 1's `ZAI_SETTINGS_REPLY`)

```rust
    // `ZAI_SETTINGS_REPLY` exists on Unix only, as the tests around it.
    #[cfg(unix)]
    #[test]
    fn a_bound_opencode_session_shows_the_plan_and_never_writes_the_account_s_entry() {
        let root = tempfile::tempdir().unwrap();
        let config = inspection_config(root.path());
        usage_keys::set(&config, "zai", &usage_keys::SavedKey { api_key: "synthetic-zai-key".into(), label: String::new() }).unwrap();
        // The shared cache's own clock, not a fixed second: `attach_zai` reads
        // the entry with `now`, and only a fresh entry keeps the bound
        // inspections below from making a request.
        zai_usage::get(&config.dir, "synthetic-zai-key", &Value::Null, now, || {
            zai_usage::Reply::Usage(zai_usage::parse(ZAI_SETTINGS_REPLY.as_bytes()).unwrap())
        })
        .unwrap();
        let session = || ["inspect", "native-opencode", "--session", "opencode/p/t"].iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let context = |source: Value| json!({"provider":"opencode","id":"native-opencode","home":"","run_id":"run-1","usage_source":source});
        let entries = || fs::read_dir(config.dir.join("account-status")).unwrap().count();

        let bound = inspect_with(&config, &session(), Some(context(json!("zai")))).unwrap();
        assert_eq!((bound["status"].clone(), bound["source"].clone()), (json!("ok"), json!("OpenCode")));
        assert_eq!(bound["identity"]["plan"], "GLM Coding Plan Max");
        assert_eq!(bound["usage_binding"]["credential"], &zai_usage::fingerprint("synthetic-zai-key")[..16]);
        assert_eq!((bound["session"].clone(), bound["run_id"].clone()), (json!("opencode/p/t"), json!("run-1")));
        let home = PathBuf::from(text(&bound, "home"));
        let zai = usage_keys::source("zai").unwrap();
        assert!(bound_path(&config, "native-opencode", &home, zai).exists(), "cached under a key of its own");
        assert!(!cache_path(&config, "native-opencode", &home).exists(), "never in the account's own entry");
        assert_ne!(bound_signature("s", &SessionPlan { source: zai, key: usage_keys::get(&config, "zai").unwrap() }),
            bound_signature("s", &SessionPlan { source: zai, key: usage_keys::SavedKey { api_key: "another".into(), label: String::new() } }));

        // Another provider: today's reply, which replaces the plan in the footer.
        let other = inspect_with(&config, &session(), Some(json!({"provider":"opencode","id":"native-opencode","home":"","run_id":"run-1"}))).unwrap();
        assert_eq!(other["status"], "configured");
        assert!(other.get("usage_binding").is_none());

        // Review Focus 3: the service did not answer.
        let before = entries();
        let silent = inspect_with(&config, &session(), Some(context(Value::Null))).unwrap();
        assert_eq!((silent["status"].clone(), silent["usage_binding"].clone()), (json!("unavailable"), Value::Null));
        assert!(silent["windows"].as_array().unwrap().is_empty());
        assert_eq!(entries(), before, "an undetermined binding is cached nowhere");

        // The OpenCode account itself keeps saying Configured.
        let account = inspect_with(&config, &["inspect", "native-opencode"].iter().map(|s| s.to_string()).collect::<Vec<_>>(), None).unwrap();
        assert_eq!(account["status"], "configured");
        assert!(account.get("usage_binding").is_none());
        let stored = claude_usage::read_cache(&cache_path(&config, "native-opencode", PathBuf::from(text(&account, "home")).as_path())).unwrap();
        assert_eq!(stored["data"]["status"], "configured");

        // The key was removed since: the bound entry is never served again,
        // the session answers today's reply from the account's own entry.
        assert!(usage_keys::remove(&config, "zai").unwrap());
        let gone = inspect_with(&config, &session(), Some(context(json!("zai")))).unwrap();
        assert_eq!((gone["status"].clone(), gone["source"].clone()), (json!("configured"), json!("OpenCode")));
        assert!(gone.get("usage_binding").is_none());
        assert!(bound_path(&config, "native-opencode", &home, zai).exists(), "the old entry stays on disk; without a saved key no reply is looked up there");
        assert!(cache_path(&config, "native-opencode", &home).exists());
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- a_bound_opencode_session </dev/null`
Expected: FAIL to compile, no `inspect_with`, `bound_path` or `SessionPlan`.

- [ ] **Step 3: Implement**

1. Split `inspect`: the `--usage-key` branch and the session context resolution stay in `inspect`, which then calls `inspect_with(config, args, context)`. Everything else moves into `inspect_with` unchanged, except:
2. After the `kimi` line: `let plan = session_plan(config, &profile.provider, context.as_ref());` and `let unknown = binding_unknown(&profile.provider, context.as_ref());`. `session_plan` is `None` for every provider but `opencode`; otherwise it takes `usage_keys::source` of the context's `usage_source` and its saved key. `binding_unknown` is true for an OpenCode session whose context holds `usage_source: null`.
3. The signature is `signature_for(home, provider, kimi)`, wrapped by `bound_signature` when a plan exists. The path is the local `path`: `bound_path(config, &id, &home, &source)` when a plan exists, else today's `cache_path(config, &id, &home)`. `cached` is `Value::Null` when `unknown`, else `read_cache(&path)`.
   - `bound_path` hashes `usage:{source.id}:{home}:{id}` into the same `account-status` directory, so it differs from `cache_path`'s `{home}:{id}`.
   - `bound_signature` is the hex SHA-256 of `json!(["usage", signature, source.id, fingerprint(key)]).to_string()`.
4. The `"opencode"` arm calls `opencode(config, plan.as_ref(), unknown, if same { &cached["data"] } else { &Value::Null })?`:

```rust
    fn opencode(config: &Config, plan: Option<&SessionPlan>, unknown: bool, seed: &Value) -> Result<Value> {
        let mut result = json!({"status":"configured","source":"OpenCode","identity":{},"windows":[]});
        if let Some(plan) = plan {
            result["status"] = json!("unavailable");
            attach_zai(config, &mut result, seed, &plan.key.api_key)?;
        } else if unknown {
            result["status"] = json!("unavailable");
            result["usage_binding"] = Value::Null;
            result["reason"] = json!("OpenCode did not answer, so the plan this session spends could not be determined");
        } else {
            result["reason"] = json!("OpenCode uses its native inference-provider configuration; quota inspection is not available");
        }
        Ok(result)
    }
```

5. Rename the local that holds the cache file's path to `path`: today it is called `cache_path` and hides the function of that name. Then extract the cache write into `store_status` and call it as `if !unknown { store_status(config, &path, &signature, &data)?; }`, so that the argument cannot be read as the function `cache_path`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked --bin hgs -- accounts:: </dev/null>`
Expected: PASS.

- [ ] **Step 5: Document** in `docs/reference.md`, after Task 2's paragraph

An OpenCode session whose current model provider is `zai-coding-plan` binds to the saved key: `account inspect --session` reads the session through the running service and never starts it, and answers the plan's windows and tier with `source` "OpenCode" and the marker. A session on another provider keeps today's reply. When the service does not answer the reply is `status: "unavailable"` with `usage_binding: null` and is not cached. The bound reply is cached under a key that includes the source, never in the OpenCode account's entry; its signature includes the source and the key's SHA-256, so a replaced or removed key discards the previous windows.

- [ ] **Step 6: Commit**

```bash
git add src/accounts/inspection.rs docs/reference.md
git commit -m "feat(accounts): show the Coding Plan of a bound OpenCode session"
```

**Amendment while the plan ran (the ledger's rulings D2-P31 and D2-P32):** `usage_keys::rows` gives a row with a saved key a top-level `usage_binding`, `zai_usage::marker(&key.api_key)`: the saved key's marker, there whether or not `usage` holds a snapshot, which keeps its own marker or `null`. A row without a key has no such field. Pin it in `src/accounts/usage_keys.rs`'s tests: the row of a saved key with no cached snapshot carries the marker and no key text; a row without a key carries no `usage_binding`. The connector fixture `listing()` in `services/mobile/connector/tests/account_subscriptions.rs` carries the row's top-level marker as well, and its test still passes. The key-store paragraph of `docs/reference.md` already describes the field; this task's own paragraph goes between that paragraph and the Subscriptions paragraph.

**Amendment while the task ran (the ledger's ruling D2-P38):** the test line that reads the account's own entry uses `PathBuf::from(text(&account, "home")).as_path()`, since `Path::from(text(…))` answers no `PathBuf` where the line needs one; the test takes the lock the file's other tests take when they read the environment (`let _lock = curl_lock();` first); and it asserts that the bound reply and the file of its cache entry hold no key text.

---

### Task 5: The connector forwards none of it

**Files:**
- Create: `services/mobile/connector/tests/account_subscriptions.rs`
- Modify: `docs/mobile-architecture.md:840` (after the fixture paragraph that closes "Read-only Accounts", before "### Terminal")

- [ ] **Step 1: Write the test**

```rust
//! `account ls`'s `subscriptions`, the saved key behind them and every usage
//! marker stay on the computer: the phone reads `profiles` only.
use serde_json::{json, Value};
use zerus_mobile_connector::accounts;

const NOW: f64 = 1_792_267_200.0;

fn listing() -> Value {
    json!({"revision": "r1", "profiles": [], "subscriptions": [{
        "id": "zai", "name": "Z.ai GLM Coding Plan", "host": "https://api.z.ai", "key_saved": true, "label": "Work",
        "api_key": "synthetic-zai-key",
        "usage": {"status": "ok", "plan": "GLM Coding Plan Max",
            "windows": [{"id": "five_hour", "label": "", "used_percent": 42, "window_minutes": 300}],
            "identity": {"plan": "GLM Coding Plan Max"}, "checked_at": 1_792_267_200_u64, "attempted_at": 1_792_267_200_u64,
            "retry_at": null, "usage_binding": {"source": "zai", "credential": "7777aaaa3333ffff"}}}]})
}

#[test]
fn subscriptions_keys_and_markers_never_reach_the_phone() {
    let raw = listing();
    let mut cache = accounts::AccountCache::default();
    cache.apply_catalog(accounts::catalog(&raw), NOW);
    let view = cache.view(NOW).to_string();
    for withheld in [
        "synthetic-zai-key",
        "7777aaaa3333ffff",
        "GLM Coding Plan",
        "subscriptions",
        "api.z.ai",
        "usage_binding",
    ] {
        assert!(!view.contains(withheld), "{withheld}: {view}");
    }
    assert_eq!(cache.view(NOW)["available"], true);
    assert!(cache.view(NOW)["accounts"].as_array().unwrap().is_empty());
    let launch = accounts::launch_catalog(&raw).unwrap();
    assert!(
        !launch.to_string().contains("synthetic-zai-key")
            && !launch.to_string().contains("7777aaaa3333ffff"),
        "{launch}"
    );
    assert!(launch["accounts"].as_array().unwrap().is_empty());
    // Handed a usage object that carries both, the usage projection drops the
    // marker and the key.
    let mut handed = raw["subscriptions"][0]["usage"].clone();
    handed["api_key"] = json!("synthetic-zai-key");
    let usage = accounts::usage(&handed);
    assert!(usage.get("usage_binding").is_none());
    assert!(!usage.to_string().contains("synthetic-zai-key"));
}

// Delivery 1: for a Claude account on the plan, `status` is the usage status
// of the plan and `auth_status` the sign-in. The launch catalog takes `status`
// unless `auth_status` is signed in or out, and the marker never crosses, so in
// a Keychain state it reads "unknown". The heartbeat snapshot shows the plan's
// usage and no sign-in state. Both tests pin today's behavior and do not claim
// it is right; whether the connector should read `auth_status` for every known
// state is the owner's decision.
fn plan_bound_listing() -> Value {
    json!({"revision": "r1", "subscriptions": [], "profiles": [{
        "id": "native-claude", "provider": "claude", "label": "Claude", "installed": true,
        "account_status": {"status": "ok", "auth_status": "credentials_locked",
            "api_key": "synthetic-zai-key",
            "windows": [{"id": "five_hour", "used_percent": 42, "window_minutes": 300}],
            "identity": {"plan": "GLM Coding Plan Max"},
            "usage_binding": {"source": "zai", "credential": "7777aaaa3333ffff"}}}]})
}

#[test]
fn a_plan_bound_account_in_a_keychain_state_reads_unknown_in_the_launch_catalog() {
    let launch = accounts::launch_catalog(&plan_bound_listing()).unwrap();
    let account = &launch["accounts"][0];
    assert_eq!(account["auth_status"], "unknown");
    assert_eq!(
        account["usage"]["windows"].as_array().unwrap().len(),
        1,
        "the plan's windows still reach the phone"
    );
    assert!(!launch.to_string().contains("7777aaaa3333ffff"), "{launch}");
    assert!(
        !launch.to_string().contains("synthetic-zai-key"),
        "{launch}"
    );
    assert!(account["usage"].get("usage_binding").is_none());
}

#[test]
fn a_plan_bound_account_s_plan_usage_reaches_the_heartbeat_snapshot_without_a_sign_in_state() {
    let mut cache = accounts::AccountCache::default();
    cache.apply_catalog(accounts::catalog(&plan_bound_listing()), NOW);
    let view = cache.view(NOW);
    let account = &view["accounts"][0];
    assert_eq!(account["usage"]["status"], "ok");
    assert!(account.get("auth_status").is_none());
    assert_eq!(
        account["usage"]["windows"].as_array().unwrap().len(),
        1,
        "the plan's windows still reach the phone"
    );
    assert!(!view.to_string().contains("7777aaaa3333ffff"), "{view}");
    assert!(!view.to_string().contains("synthetic-zai-key"), "{view}");
    assert!(account["usage"].get("usage_binding").is_none());
}
```

- [ ] **Step 2: Run it**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/connector cargo test --locked --manifest-path services/mobile/connector/Cargo.toml --test account_subscriptions </dev/null`
Expected: PASS. This pins today's allowlists; no connector source changes.

- [ ] **Step 3: Document** in `docs/mobile-architecture.md`, after the paragraph on the synthetic integration fixture that closes "Read-only Accounts"

`account ls` may carry a top-level `subscriptions` array: usage-plan keys saved on that computer, with their plan usage. The connector reads only `profiles`; neither that array, nor a saved key, nor the `usage_binding` fingerprint of any usage reaches a phone.

- [ ] **Step 4: Commit**

```bash
git add services/mobile/connector/tests/account_subscriptions.rs docs/mobile-architecture.md
git commit -m "test(connector): subscriptions and usage keys never reach a phone"
```

---

### Task 6: Core reads and usage slots for subscriptions

**Files:**
- Modify: `client/core/src/reads.rs`: `Read` (`:39-104`), `per_computer` (`:119-136`), `invocation` (`:289-298`), `decode` (`:515-585`), tests (`:1609-1632`, `:1697-1702`)
- Modify: `client/core/src/views/accounts.rs`: `UsageRef` (`:31-38`), `refs` (`:330-355`), tests
- Modify: `client/core/src/views/schedule.rs`: `finish_catalog` (`:171-204`), `finish_usage` (`:258-284`), test helper `r` (`:374-382`)
- Modify: `client/src-tauri/src/screens.rs:1327` (one field in a `UsageRef` literal)

**Interfaces:**
- Consumes: the `subscriptions` rows of Task 2 and the `inspect --usage-key` reply; delivery 1's `replaces_plan`.
- Produces:
  - `Read::SubscriptionUsage { id: String }`: per computer, `account inspect --usage-key ID --refresh` after `valid_id`; decode requires an object that carries `status` (present, whatever its type), `kind` "subscription" and the requested `id`.
  - `UsageRef` gains `pub subscription: bool`.
  - `pub fn subscription_ref(host: &ComputerId, raw: &Value) -> Option<UsageRef>`: `home` and `provider` empty; `auth_revision` is the listing's `usage.usage_binding.credential` when it is 16 hex characters, else `"none"`. `"none"` is what a new key and a replaced key whose snapshot is gone both read as: `ensure_usage` drops the slot's data once a later listing carries the credential, so each new key costs one extra inspect and shows a seeded row in between. Accepted. (Superseded while Task 7 was reviewed, by ruling D2-P32: the revision is the saved key's marker from the row's top-level `usage_binding`, with the snapshot's marker only as the fallback of a listing without that field. The accepted delay let the previous key's reply stay in the row until the five-minute read whenever the reply had been filed under `"none"`; see Task 7's amendments.)
  - `refs` appends, after each host's profiles, a ref per subscription row with `key_saved == true`; `None` for a row without an id.
  - `finish_catalog` keeps a host's subscription slots while the catalog lists the row (a listing without `subscriptions` drops them, as it drops the profiles it no longer lists); `finish_usage` replaces a retained reply also when `replaces_plan(old, new)` says so.

- [ ] **Step 1: Write the failing tests**

In `client/core/src/views/accounts.rs` tests:

```rust
    #[test]
    fn subscriptions_become_refs_only_with_a_saved_key_and_carry_their_marker_as_revision() {
        let local = ComputerId::local();
        let mut state = AccountsState::default();
        let catalog = |rows: Value| json!({"revision":"r1","profiles":[],"subscriptions":rows});
        state.finish_catalog(&local, Ok(catalog(json!([
            {"id":"zai","key_saved":true,"label":"Work","usage":{"status":"ok","usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"}}},
            {"id":"other","key_saved":false},
            {"id":"","key_saved":true}]))), 0, std::slice::from_ref(&local));
        let fleet = [entry("", "live", 0)];
        let refs = refs(&fleet, &state);
        assert_eq!(refs.len(), 1);
        assert_eq!((refs[0].0.id.as_str(), refs[0].0.auth_revision.as_str(), refs[0].0.subscription, refs[0].0.home.is_empty()),
            ("zai", "7777aaaa3333ffff", true, true));
        // Review Focus 2: the key was replaced and its snapshot is gone.
        state.finish_catalog(&local, Ok(catalog(json!([{"id":"zai","key_saved":true,"usage":null}]))), 1, std::slice::from_ref(&local));
        assert_eq!(refs(&fleet, &state)[0].0.auth_revision, "none");
        // Review Focus 4: an older hgs lists no subscriptions at all.
        state.finish_catalog(&local, Ok(json!({"revision":"r3","profiles":[]})), 2, std::slice::from_ref(&local));
        assert!(refs(&fleet, &state).is_empty() && state.usage.is_empty());
    }
```

In `client/core/src/views/schedule.rs` tests:

```rust
    fn sub(revision: &str) -> UsageRef {
        UsageRef { host: ComputerId::local(), id: "zai".into(), home: String::new(), provider: String::new(), auth_revision: revision.into(), subscription: true }
    }

    #[test]
    fn a_replaced_subscription_key_drops_the_old_windows_and_reads_at_once() {
        let mut s = AccountsState::default();
        let key = sub("7777aaaa3333ffff").key();
        s.ensure_usage(&sub("7777aaaa3333ffff"), true, 1_000, false);
        s.finish_usage(&sub("7777aaaa3333ffff"), Some(json!({"id":"zai","status":"ok",
            "usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"},"windows":[{"id":"five_hour","used_percent":40}]})));
        assert_eq!(s.usage[&key].data.as_ref().unwrap()["windows"].as_array().unwrap().len(), 1);
        s.ensure_usage(&sub("none"), true, 60_000, false);
        assert!(s.usage[&key].data.is_none() && s.usage[&key].pending, "not five minutes yet, but the key changed");
    }

    #[test]
    fn a_reply_of_another_plan_replaces_the_retained_one_even_when_unavailable() {
        let mut s = AccountsState::default();
        let r = sub("7777aaaa3333ffff");
        s.ensure_usage(&r, true, 1_000, false);
        s.finish_usage(&r, Some(json!({"id":"zai","status":"ok",
            "usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"},"windows":[{"id":"five_hour","used_percent":40}]})));
        // The key was replaced after the listing was read: the listing's revision did not move yet.
        s.ensure_usage(&r, true, 400_000, false);
        // What hgs sends for a key without a snapshot: unavailable, no windows.
        s.finish_usage(&r, Some(json!({"id":"zai","status":"unavailable","windows":[],"usage_binding":{"source":"zai","credential":"ffffffffffffffff"}})));
        let slot = &s.usage[&r.key()];
        assert!(slot.failed && slot.data.as_ref().unwrap()["windows"].as_array().unwrap().is_empty(), "another plan's reply replaces the retained one");
        // Give that plan its own windows, then a failed refresh of the same plan.
        s.finish_usage(&r, Some(json!({"id":"zai","status":"ok","windows":[{"id":"five_hour","used_percent":70}],"usage_binding":{"source":"zai","credential":"ffffffffffffffff"}})));
        s.ensure_usage(&r, true, 800_000, false);
        s.finish_usage(&r, Some(json!({"id":"zai","status":"unavailable","windows":[],"usage_binding":{"source":"zai","credential":"ffffffffffffffff"}})));
        let slot = &s.usage[&r.key()];
        assert!(slot.failed && slot.data.as_ref().unwrap()["windows"].as_array().unwrap().len() == 1, "a failed refresh of the same plan keeps the last windows");
    }
```

In `client/core/src/reads.rs` tests: add to the argv cases array

```rust
            (
                Read::SubscriptionUsage { id: "zai".into() },
                peer(),
                vec!["@studio", "account", "inspect", "--usage-key", "zai", "--refresh"],
                25,
            ),
```

add `Read::SubscriptionUsage { id: "--all".into() }` and `{ id: String::new() }` to the refused ids, and:

```rust
    #[test]
    fn a_subscription_usage_reply_must_be_that_subscription_s() {
        let read = Read::SubscriptionUsage { id: "zai".into() };
        assert!(decode(&read, code(r#"{"id":"zai","kind":"subscription","status":"ok"}"#)).is_ok());
        for reply in [
            r#"{"id":"native-opencode","kind":"account","status":"configured"}"#,
            r#"{"id":"zai","kind":"subscription"}"#,
            r#"{"error":"No Z.ai GLM Coding Plan key is saved on this computer."}"#,
        ] {
            assert!(decode(&read, code(reply)).is_err(), "{reply}");
        }
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `(cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked --lib subscription </dev/null)`
Expected: FAIL to compile, no `SubscriptionUsage`, no `subscription` field.

- [ ] **Step 3: Implement**

- `reads.rs`: the variant, `| Self::SubscriptionUsage { .. }` in `per_computer`, the invocation after the `AccountUsage` arm, and in `decode`, after the `required` loop: for this read, `kind == "subscription"` and `id` equal to the requested one, else `invalid("not a subscription's usage")`. The `{"error": …}` refusal already fails through `required` once `required` lists `("status", false)` for this read.
- `accounts.rs`: the field; `subscription_ref`; in `refs`, after the `profiles` loop, `for raw in items(data, "subscriptions").iter().take(PROFILES_PER_HOST)` pushing `(r, reachable(entry))` when `flag(raw, "key_saved")`.
- `schedule.rs`: `listed` also chains `(text(raw, "id"), String::new())` for `subscriptions`; `changed` gains `|| super::usage::replaces_plan(old, next)`; `r` and the literal at `client/src-tauri/src/screens.rs:1327` get `subscription: false`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `(cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked --lib </dev/null)`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add client/core/src/reads.rs client/core/src/views/accounts.rs client/core/src/views/schedule.rs client/src-tauri/src/screens.rs
git commit -m "feat(core): read a subscription's usage through the account slots"
```

---

### Task 7: Core Subscriptions rows

**Files:**
- Modify: `client/core/src/views/accounts.rs`: `profile_usage` (`:371-432`), `AccountsView` (`:225-250`), `project` (`:1072`), tests
- Modify: `client/src/i18n.next-ru.json`, `client/src/i18n.ru.json` (generated)
- Modify: `client/src/ui/teams/fixtures/member-accounts.json` (generated)

**Interfaces:**
- Consumes: Task 6's refs and slots.
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Serialize)] #[serde(rename_all = "kebab-case")] pub enum SubscriptionState { NoKey, Checking, Offline, Ready, RateLimited, Unavailable }`
  - `pub struct Subscription { key, host: ComputerId, machine, online, id, name, label, key_saved, state, detail: Option<Text>, usage: Usage }`; `AccountsView.subscriptions: Vec<Subscription>`.
  - `pub fn subscriptions(fleet: &[FleetEntry], state: &AccountsState) -> Vec<Subscription>`.
  - `fn inspected_usage(entry, raw, r, state, seed: Option<&Value>) -> Usage`: today's `profile_usage` with the cache seed as a parameter. `profile_usage` passes `raw["account_status"]`; `subscription_usage` passes `raw["usage"]`.
  - `fn subscription_state(online: bool, u: &Usage, machine: &str) -> (SubscriptionState, Option<Text>)`.

- [ ] **Step 1: Write the failing test** in `accounts.rs` tests

```rust
    fn sub_row(saved: bool, usage: Value) -> Value {
        json!({"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":saved,"label":"Work","usage":usage})
    }

    #[test]
    fn subscriptions_project_into_rows_with_their_own_state_and_words() {
        let hosts = [ComputerId::local(), ComputerId::from("studio"), ComputerId::from("old")];
        let fleet = [entry("", "live", 0), entry("studio", "live", 0), entry("old", "live", 0)];
        let mut state = AccountsState::default();
        let marker = json!({"source":"zai","credential":"7777aaaa3333ffff"});
        state.finish_catalog(&hosts[0], Ok(json!({"profiles":[],"subscriptions":[sub_row(true, json!({"status":"ok",
            "identity":{"plan":"GLM Coding Plan Max"},"windows":[{"id":"five_hour","used_percent":42,"window_minutes":300}],"usage_binding":marker}))]})), 0, &hosts);
        state.finish_catalog(&hosts[1], Ok(json!({"profiles":[],"subscriptions":[sub_row(false, Value::Null)]})), 0, &hosts);
        state.finish_catalog(&hosts[2], Ok(json!({"profiles":[]})), 0, &hosts);
        let rows = subscriptions(&fleet, &state);
        assert_eq!(rows.iter().map(|s| s.host.clone()).collect::<Vec<_>>(), hosts[..2].to_vec(), "Review Focus 4: an older hgs adds no row");
        let words = |d: &Option<Text>| d.as_ref().map(|d| d.source.clone());
        assert_eq!((rows[0].state, words(&rows[0].detail)), (SubscriptionState::Checking, Some("Checking plan usage on %1…".into())));
        assert!(rows[0].usage.seeded && rows[0].usage.identity.plan == "GLM Coding Plan Max" && rows[0].usage.windows.len() == 1);
        assert_eq!((rows[1].state, words(&rows[1].detail)), (SubscriptionState::NoKey, Some("No key is saved on %1.".into())));
        let (r, _) = refs(&fleet[..1], &state).remove(0);
        let file = |s: &mut AccountsState, at: u64, reply: Option<Value>| {
            s.ensure_usage(&r, true, at, false);
            s.finish_usage(&r, reply);
        };
        file(&mut state, 0, Some(json!({"id":"zai","status":"ok","identity":{"plan":"GLM Coding Plan Pro"},"windows":[{"id":"five_hour","used_percent":60}],"usage_binding":marker})));
        let rows = subscriptions(&fleet, &state);
        assert_eq!((rows[0].state, rows[0].detail.clone(), rows[0].usage.identity.plan.clone()), (SubscriptionState::Ready, None, "GLM Coding Plan Pro".into()));
        // hgs keeps the last windows on 429 and on a failed refresh (delivery 1), so both replies carry one.
        file(&mut state, 400_000, Some(json!({"id":"zai","status":"rate_limited","windows":[{"id":"five_hour","used_percent":60}],"usage_binding":marker})));
        assert_eq!(words(&subscriptions(&fleet, &state)[0].detail), Some("Usage refresh is rate limited. The last windows remain.".into()));
        file(&mut state, 800_000, Some(json!({"id":"zai","status":"unavailable","windows":[{"id":"five_hour","used_percent":60}],"usage_binding":marker})));
        let rows = subscriptions(&fleet, &state);
        assert_eq!((rows[0].state, rows[0].usage.windows.len()), (SubscriptionState::Unavailable, 1));
        assert_eq!(words(&rows[0].detail), Some("The last update failed. Showing the previous windows.".into()));
        // The key was replaced and its snapshot is gone: the next listing carries no usage, and the old reply is dropped.
        state.finish_catalog(&hosts[0], Ok(json!({"profiles":[],"subscriptions":[sub_row(true, Value::Null)]})), 1, &hosts);
        state.usage.get_mut(&r.key()).unwrap().data = None;
        let rows = subscriptions(&fleet, &state);
        assert_eq!((rows[0].state, rows[0].usage.windows.len()), (SubscriptionState::Unavailable, 0));
        assert_eq!(words(&rows[0].detail), Some("Plan usage could not be read on %1. Refresh to try again.".into()));
        assert!(!serde_json::to_string(&rows).unwrap().contains("7777aaaa3333ffff"), "the marker stays in the core");
    }
```

- [ ] **Step 2: Add the Russian sources** to `client/src/i18n.next-ru.json`, in code-point order, then regenerate

| Source | Russian |
| --- | --- |
| "Checking plan usage on %1…" | "Проверка лимитов плана на %1…" |
| "No key is saved on %1." | "На %1 нет сохранённого ключа." |
| "Plan usage could not be read on %1. Refresh to try again." | "Не удалось прочитать лимиты плана на %1. Нажмите «Обновить», чтобы повторить." |
| "The last update failed. Showing the previous windows." | "Последнее обновление не удалось. Показаны предыдущие окна лимитов." |
| "Usage refresh is rate limited. The last windows remain." | "Обновление лимитов ограничено по частоте запросов. Показаны последние окна лимитов." |
| "Usage refresh is rate limited. Try again in a few minutes." | "Обновление лимитов ограничено по частоте запросов. Повторите через несколько минут." |

"%1 is offline." is already translated.

Run: `python3 client/scripts/generate-i18n-catalog.py`
Expected: `client/src/i18n.ru.json` gains the six entries.

- [ ] **Step 3: Run the test to verify it fails**

Run: `(cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked --lib subscriptions_project </dev/null)`
Expected: FAIL to compile, no `subscriptions` function.

- [ ] **Step 4: Implement**

- `subscriptions` walks `account_fleet`, reads each host's catalog, and takes at most `PROFILES_PER_HOST` rows through `subscription_ref`. `key` is `host + U+001F + id`; `machine` is `entry.name()`.
- A row without a key gets `Usage { label, offline: !online, ..Usage::default() }`, state `NoKey` and "No key is saved on %1.".
- `subscription_state`, in order: `!online` → `Offline`, "%1 is offline."; `refresh_error` → `Unavailable`, "The last update failed. Showing the previous windows." with windows and "Plan usage could not be read on %1. Refresh to try again." without; `status == "rate_limited"` → `RateLimited`, with the "last windows remain" sentence when windows exist and "Try again in a few minutes." otherwise; any other status than `ok` → `Checking`, "Checking plan usage on %1…"; else `Ready`, `None`. The failed refresh comes before the rate limit because the slot keeps the previous reply: a filed rate-limited reply followed by a failed one leaves `status` at `rate_limited` with `refresh_error` set, and the latest outcome is the one the row names.
- `project` sets `subscriptions: subscriptions(fleet, state)` in its `AccountsView` literal.

- [ ] **Step 5: Regenerate the member fixture, then run the core tests**

Run: `(cd client/core && ZERUS_UPDATE_MEMBER_ACCOUNTS_FIXTURE=1 CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked --lib the_member_accounts_fixture </dev/null)`, then `(cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked </dev/null)`
Expected: PASS; `member-accounts.json` gained `"subscriptions": []`.

- [ ] **Step 6: Commit**

```bash
git add client/core/src/views/accounts.rs client/src/i18n.next-ru.json client/src/i18n.ru.json client/src/ui/teams/fixtures/member-accounts.json
git commit -m "feat(core): project subscriptions into their own rows"
```

**Amendments from the task's review (the ledger's rulings D2-P30, D2-P32 and D2-P33):** a row whose `key_saved` is missing or is not a boolean is a malformed row and adds none, like a row that is not an object or has no id. A row with a saved key carries `usage_binding` at its top level, the saved key's marker, whether or not `usage` holds a snapshot: `subscription_ref` takes the ref's revision from that field and falls back to the marker inside `usage`. So the replaced key of the brief's test is a new listing whose row carries another marker and `usage: null`: the previous reply is dropped and a read is queued at once, with no slot cleared by hand, and the row reads `checking` until that read answers. The closing assertion on the marker is made after the first `subscriptions(…)` as well, where the listing's snapshot and the ref carry it.

---

### Task 8: Core usage-key calls

**Files:**
- Modify: `client/core/src/account_actions/setup.rs` (`impl Host`, tests)
- Modify: `client/core/tests/support/fake_hgs_account_edits.py`
- Modify: `client/core/tests/account_actions.rs`

**Interfaces:**
- Consumes: `Host { computer, machine_id, revision }`, `fresh`, `invocation`, `run_catalog`.
- Produces, on `Host`:
  - `pub fn usage_key_call(&self, catalog: &Value, id: &str, label: &str, key: &str, replace: bool) -> Result<Invocation, String>`
  - `pub fn remove_usage_key_call(&self, catalog: &Value, id: &str) -> Result<Invocation, String>`
  - `pub fn set_usage_key(&self, hgs: &Path, id: &str, label: &str, key: &str, replace: bool) -> Result<Value, String>` and `pub fn remove_usage_key(&self, hgs: &Path, id: &str) -> Result<Value, String>`: `fresh`, the row check in the listing `fresh` returned (`key_saved == replace` for `set_usage_key`, `key_saved == true` for `remove_usage_key`, else `CHANGED`), the call, `run_catalog`.

- [ ] **Step 1: Extend the fake and write the failing tests**

In `fake_hgs_account_edits.py`, at column 0, after the `ls` block and before the `if args[3] == "add":` chain (line 25):

```python
if args[3] == "usage-key":
    # As the real CLI: the key arrives on stdin and is never in argv, and it
    # lives outside accounts.json, so the catalog revision does not move. Only
    # the row's `key_saved` tells that a key was saved or removed meanwhile.
    row = next(p for p in catalog["subscriptions"] if p["id"] == args[5])
    assert args[args.index("--revision") + 1] == catalog["revision"]
    if args[4] == "set":
        assert "--json" in args
        body = json.load(sys.stdin)
        assert body["api_key"] == "fixture-secret"
        row.update(key_saved=True, label=body.get("label", ""))
    else:
        assert args[4] == "rm"
        row.update(key_saved=False)
        row.pop("label", None)
    (root / "catalog.json").write_text(json.dumps(catalog))
    print(json.dumps(catalog))
    sys.exit()
```

In `setup.rs` tests:

```rust
    #[test]
    fn usage_key_calls_carry_the_key_on_stdin_under_the_catalog_revision() {
        let host = Host::capture(ComputerId("studio".into()), "11111111-1111-4111-8111-111111111111".into(),
            &json!({"revision":"r1","profiles":[],"subscriptions":[{"id":"zai","key_saved":false}]})).unwrap();
        let call = host.usage_key_call(&json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":false}]}), "zai", "Work", "fixture-secret", false).unwrap();
        assert_eq!(call.args, ["@studio", "--expect-machine", "11111111-1111-4111-8111-111111111111", "account", "usage-key", "set", "zai", "--json", "--revision", "r1"]);
        assert_eq!(call.stdin, Some(br#"{"api_key":"fixture-secret","label":"Work"}"#.to_vec()), "stdin is bytes: the JSON object, `api_key` first");
        assert!(!call.args.concat().contains("fixture-secret"));
        let stale = json!({"revision":"r2","subscriptions":[{"id":"zai","key_saved":true}]});
        assert_eq!(host.usage_key_call(&stale, "zai", "", "fixture-secret", true).unwrap_err(), CHANGED);
        let saved = json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":true}]});
        assert_eq!(host.usage_key_call(&saved, "zai", "", "fixture-secret", false).unwrap_err(), CHANGED, "Add needs a row without a key");
        assert!(host.usage_key_call(&saved, "zai", "", "fixture-secret", true).is_ok(), "Replace needs a row with a key");
        assert_eq!(host.remove_usage_key_call(&json!({"revision":"r1","profiles":[]}), "zai").unwrap_err(), "Update hgs on this machine to manage usage keys.");
        let remove = host.remove_usage_key_call(&saved, "zai").unwrap();
        assert_eq!(&remove.args[remove.args.len() - 5..], ["usage-key", "rm", "zai", "--revision", "r1"]);
        assert_eq!(remove.stdin, None);
    }
```

In `client/core/tests/account_actions.rs`:

```rust
#[test]
fn usage_keys_travel_on_stdin_under_the_catalog_revision() {
    use zerus_client_core::account_actions::{self, setup::Host};
    let (scratch, binding) = setup();
    let mut catalog: Value =
        serde_json::from_slice(&fs::read(scratch.0.join("catalog.json")).unwrap()).unwrap();
    catalog["subscriptions"] = serde_json::json!([{"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":false,"usage":null}]);
    fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
    let hgs = scratch.0.join("hgs");
    let host = Host::capture(binding.computer.clone(), binding.machine_id.clone(), &catalog).unwrap();
    let added = host.set_usage_key(&hgs, "zai", "Work", "fixture-secret", false).unwrap();
    assert_eq!(added["subscriptions"][0], serde_json::json!({"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":true,"label":"Work","usage":null}));
    assert_eq!(added["revision"], "r1", "a key edit does not move the catalog revision");
    // Review Focus 5: the row gained a key since this host was captured. The
    // revision is still r1, so only the row check refuses the second Add.
    assert_eq!(host.set_usage_key(&hgs, "zai", "", "fixture-secret", false).unwrap_err(), account_actions::CHANGED);
    let removed = host.remove_usage_key(&hgs, "zai").unwrap();
    assert_eq!(removed["subscriptions"][0]["key_saved"], serde_json::json!(false));
    assert_eq!(host.remove_usage_key(&hgs, "zai").unwrap_err(), account_actions::CHANGED, "nothing left to remove: the row check again");
    // The fake logs each whole argv as a JSON array, `@studio
    // --expect-machine ID account …`: the verb is the fifth word.
    let calls: Vec<Value> = fs::read_to_string(scratch.0.join("calls.jsonl")).unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let verbs: Vec<&str> = calls.iter().map(|call| call[4].as_str().unwrap()).collect();
    assert_eq!(verbs, ["ls", "usage-key", "ls", "ls", "usage-key", "ls"], "one fresh read before each call, and no call for a refused edit");
    let tail = |at: usize| calls[at].as_array().unwrap()[4..].to_vec();
    assert_eq!(tail(1), ["usage-key", "set", "zai", "--json", "--revision", "r1"]);
    assert_eq!(tail(4), ["usage-key", "rm", "zai", "--revision", "r1"]);
    assert!(!calls.iter().any(|call| call.to_string().contains("fixture-secret")));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `(cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked --test account_actions usage_keys_travel </dev/null)`
Expected: FAIL to compile, no `set_usage_key`.

- [ ] **Step 3: Implement**

- Both `*_call` builders start with `self.verify(catalog)?` and find the row in `catalog["subscriptions"]` with the id and the `key_saved` the action needs (`false` for Add, `true` for Replace and Remove). No `subscriptions` field answers "Update hgs on this machine to manage usage keys."; a missing or wrong row answers `CHANGED`.
- `usage_key_call` is `self.invocation(&["usage-key", "set", id, "--json", "--revision", &self.revision])` with `stdin = Some(json!({"api_key": key, "label": label}).to_string().into_bytes())`. `replace` only selects the row to check; the command is the same. The builder checks nothing else about `key` or `label` (the CLI does): Task 9's guard calls it with empty strings only for its revision and row checks.
- `remove_usage_key_call` is `self.invocation(&["usage-key", "rm", id, "--revision", &self.revision])`.
- `set_usage_key` and `remove_usage_key` read the listing with `fresh` and check the row in what it returned. `fresh` already answers the verified catalog it read (`Result<Value, String>`, `client/core/src/account_actions/setup.rs:71-75`), so it is not changed. Each is three lines: `let current = self.fresh(hgs)?;`, the `*_call` builder on `&current` (it runs the row check above), and `run_catalog(hgs, &call)`. So `set_usage_key` answers `CHANGED` unless the fresh row has `key_saved == replace`, and `remove_usage_key` unless it has `key_saved == true`, before the key is in any `Invocation`; the only child that ran is the `account ls` that reads the listing. Task 9's Tauri guard reuses the same two builders on the catalog the hub holds.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `(cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked usage_key </dev/null)`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add client/core/src/account_actions/setup.rs client/core/tests/support/fake_hgs_account_edits.py client/core/tests/account_actions.rs
git commit -m "feat(core): save and remove a usage key on the catalog writer"
```

**Amendment while the plan ran (the consequence of ruling D2-P32 for the fake):** a row the fake answers after `set` carries `usage_binding`, `{"source": "zai", "credential": <the first 16 hexadecimal characters of the SHA-256 of the key>}`, as the real CLI prints it, and `rm` removes that field with `label`. The integration test's expected row after Add carries the marker for "fixture-secret". The commands below run from the worktree root with `--manifest-path <worktree>/client/core/Cargo.toml`, never through `cd`. The unit test's last assertion on the Remove call reads the last five words (`["usage-key", "rm", "zai", "--revision", "r1"]`), since the builder the brief gives ends with the revision (ruling D2-P39). The tests also pin that a row that is missing, duplicated or carries a `key_saved` that is not the boolean the action needs answers `CHANGED` (ruling D2-P40). The fake's `rm` does not assert that a key is saved, as the real CLI, for which a key that is already gone is no error (ruling D2-P44); the integration test runs a Replace through the call between the Add and the Remove (the logged verbs are `["ls","usage-key","ls","ls","usage-key","ls","usage-key","ls"]`, the Replace's call at index 4 and the Remove's at 6).
**Amendment after the final whole-change review (the ledger's rulings D2-P47 and D2-P52):** the builders and the calls take the pinned marker of the saved key in place of the `replace` flag: `usage_key_call(&self, catalog, id, label, key, binding: Option<&str>)`, `remove_usage_key_call(&self, catalog, id, binding)`, `set_usage_key(&self, hgs, id, label, key, binding)` and `remove_usage_key(&self, hgs, id, binding)`. `usage_key_marker(host, catalog, id)` is the one lookup of the row: `Ok(None)` for a row without a key, the credential of the saved key's marker otherwise (the one `views::accounts::subscription_ref` reads), the update sentence for a listing without `subscriptions`, and `CHANGED` for a missing or duplicated row, a `key_saved` that is not a boolean and a saved key whose row names no valid credential. `verify_usage_key_row` compares it with the pinned marker, so a key replaced from a terminal or by another Zerus since the dialog opened is refused with `CHANGED` on the fresh listing, before the key reaches an `Invocation`; a Remove is always pinned to a saved key (`None` is `CHANGED`). The unit tests `a_key_replaced_since_the_dialog_is_never_overwritten_or_removed` and `usage_key_marker_reads_the_saved_key_s_credential` pin it, and the integration test of the first name runs it through the fake for Replace, Remove and Add: the fake's `catalog.json` is rewritten under the same revision and the log holds only the fresh reads. The fake also refuses when a file named `usage-key-refuses` lies beside it: `usage-key set` then prints Z.ai's sentence on stderr and exits 1, as the real CLI does for a key without a plan.

---

### Task 9: Tauri hub read and usage-key edit plans

**Files:**
- Create: `client/src-tauri/src/screens/account_edits/usage_keys.rs`
- Modify: `client/src-tauri/src/screens/account_edits.rs:10` (`pub mod`), `:14-21` (`EditState`)
- Modify: `client/src-tauri/src/screens/account_edits/setup.rs:77` (`same_machine` becomes `pub(super)`)
- Modify: `client/src-tauri/src/screens.rs:50-52` (the `views::accounts` import gains `SubscriptionState`), `:608-612` (`Run::Usage`), tests
- Modify: `client/src-tauri/src/lib.rs:1938-1940` (command list)
- Modify: `client/src/i18n.next-ru.json`, `client/src/i18n.ru.json`

**Interfaces:**
- Consumes: Task 6's `Read::SubscriptionUsage` and `UsageRef.subscription`; Task 7's `AccountsView.subscriptions` and `SubscriptionState`; Task 8's `Host::{usage_key_call, remove_usage_key_call, set_usage_key, remove_usage_key}`; `catalog_begin`, `edit_finish` and `Busy` (private to `account_edits`, so visible to its children) and `same_machine` (`account_edits::setup`, made `pub(super)` by this task).
- Produces, in `usage_keys.rs`:
  - `#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)] #[serde(rename_all = "snake_case")] pub enum UsageKeyAction { Add, Replace, Remove }` (`Debug` because the tests compare it with `assert_eq!`)
  - `pub(super) struct Plan { action, host: Host, id, machine }`
  - `pub struct UsageKeyView { handle, action, id, name, label, machine }`
  - `#[derive(Deserialize)] pub struct UsageKeyRequest { handle, #[serde(default)] label, #[serde(default)] api_key }`
  - `pub struct UsageKeyResult { notices: Vec<Text> }`
  - `fn Screens::usage_key_open(&self, pump, subscription: &str, action) -> Result<UsageKeyView, String>` and `fn Screens::usage_key_apply(&self, pump, request) -> Result<UsageKeyResult, String>`
  - Commands `account_usage_key_open(state, source, subscription, action)`, `account_usage_key_apply(state, source, request)`, `account_usage_key_close(state, handle)`.
  - `EditState.usage_keys: VecDeque<(String, usage_keys::Plan)>`.

- [ ] **Step 1: Build the webview once** — `tauri::generate_context!()` embeds `client/dist`

Run: `(cd client && npm ci --cache /tmp/zerus-dc0b9fdd-target/npm --no-audit --no-fund && npm run build)`
Expected: `client/dist` exists.

- [ ] **Step 2: Write the failing tests**

In `client/src-tauri/src/screens.rs` tests:

```rust
    // The five-minute refresh of a subscription, through the usage slots.
    #[test]
    fn a_saved_subscription_is_inspected_through_the_usage_slots() {
        let catalog = json!({"host":"workstation","revision":"rev-2","defaults":{},"removed_profiles":[],"profiles":[],
            "subscriptions":[{"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":true,"label":"Work","usage":null}]});
        let usage = r#"{"id":"zai","kind":"subscription","name":"Z.ai GLM Coding Plan","source":"Z.ai","status":"ok","windows":[{"id":"five_hour","label":"","used_percent":42,"window_minutes":300}],"identity":{"plan":"GLM Coding Plan Max"},"checked_at":1793000000,"attempted_at":1793000000,"retry_at":null,"usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"}}"#;
        let h = harness(json!({"account ls": {"stdout": catalog.to_string()}, "account inspect --usage-key zai --refresh": {"stdout": usage}}), true);
        h.screens.set_visible(Screen::Accounts, true);
        h.run(0);
        assert_eq!(h.screens.accounts(false).subscriptions[0].state, SubscriptionState::Checking);
        h.drain();
        let view = h.screens.accounts(false);
        assert_eq!((view.subscriptions[0].state, view.subscriptions[0].usage.identity.plan.clone()), (SubscriptionState::Ready, "GLM Coding Plan Max".into()));
        assert_eq!(h.count("account inspect --usage-key zai --refresh"), 1);
        h.at(299_999);
        h.screens.tick();
        h.drain();
        assert_eq!(h.count("account inspect --usage-key zai --refresh"), 1, "no retry inside five minutes");
        h.at(300_000);
        h.screens.tick();
        h.drain();
        assert_eq!(h.count("account inspect --usage-key zai --refresh"), 2);
    }
```

In `usage_keys.rs` tests (`use super::super::tests::{fixture, fixture_at};`):

```rust
    fn request(handle: String, label: &str, api_key: &str) -> UsageKeyRequest {
        UsageKeyRequest { handle, label: label.into(), api_key: api_key.into() }
    }
    fn with_subscriptions(catalog: &mut Value, saved: bool) {
        catalog["subscriptions"] = serde_json::json!([{"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":saved,"label":if saved {"Work"} else {""},"usage":null}]);
    }
    fn put(screens: &Screens, computer: &ComputerId, catalog: Value) {
        screens.lock().accounts.catalogs.get_mut(computer).unwrap().data = Some(catalog);
    }

    #[test]
    fn usage_key_edits_follow_the_row_and_share_the_admission() {
        let (screens, pump, binding) = fixture();
        let computer = binding.computer.clone();
        let mut catalog = screens.lock().accounts.catalogs[&computer].data.clone().unwrap();
        with_subscriptions(&mut catalog, false);
        put(&screens, &computer, catalog.clone());
        assert_eq!(screens.usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Remove).unwrap_err(), account_actions::CHANGED, "Review Focus 5: nothing to remove");
        let opened = screens.usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add).unwrap();
        assert_eq!((opened.action, opened.label.as_str(), opened.machine.as_str()), (UsageKeyAction::Add, "", "workstation"));
        with_subscriptions(&mut catalog, true);
        put(&screens, &computer, catalog);
        // Meanwhile a key was saved from the terminal: the row has a key and
        // the revision is still r1, so only the closure's row check refuses.
        assert_eq!(screens.usage_key_apply(&pump, request(opened.handle, "", "fixture-secret")).unwrap_err(), account_actions::CHANGED);
        assert!(!screens.0.edits.0.lock().unwrap().busy);
        screens.0.edits.0.lock().unwrap().busy = true;
        assert!(screens.usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add).is_err(), "one admission with every other edit");
    }

    #[test]
    fn add_replace_and_remove_call_hgs_once_with_the_key_on_stdin_only() {
        struct Scratch(PathBuf);
        impl Drop for Scratch { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let scratch = Scratch(std::env::temp_dir().join(format!("zerus-usage-key-{}-{stamp}", std::process::id())));
        std::fs::create_dir(&scratch.0).unwrap();
        let hgs = scratch.0.join("hgs");
        std::fs::copy(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../core/tests/support/fake_hgs_account_edits.py"), &hgs).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hgs, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (screens, pump, binding) = fixture_at(hgs.clone());
        let computer = binding.computer.clone();
        let mut catalog = screens.lock().accounts.catalogs[&computer].data.clone().unwrap();
        with_subscriptions(&mut catalog, false);
        put(&screens, &computer, catalog.clone());
        std::fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
        let open = |action| screens.usage_key_open(&pump, "\u{1f}zai", action).unwrap();
        let add = open(UsageKeyAction::Add);
        let result = screens.usage_key_apply(&pump, request(add.handle.clone(), "Work", "fixture-secret")).unwrap();
        assert_eq!(result.notices[0].source, "Z.ai Coding Plan key saved on %1.");
        assert!(screens.usage_key_apply(&pump, request(add.handle, "", "fixture-secret")).is_err(), "the handle is consumed once");
        let replace = open(UsageKeyAction::Replace);
        screens.usage_key_apply(&pump, request(replace.handle, "", "fixture-secret")).unwrap();
        let remove = open(UsageKeyAction::Remove);
        let result = screens.usage_key_apply(&pump, request(remove.handle, "", "")).unwrap();
        assert_eq!(result.notices[0].source, "Z.ai Coding Plan key removed from %1.");
        // The fake logs each whole argv as a JSON array. This computer's argv
        // carries no `@alias`, so `account` is the third word.
        let calls: Vec<Value> = std::fs::read_to_string(scratch.0.join("calls.jsonl")).unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let tail = |at: usize| calls[at].as_array().unwrap()[2..].to_vec();
        assert_eq!(calls.len(), 6, "one fresh read before each edit, and nothing else");
        assert_eq!(tail(1), ["account", "usage-key", "set", "zai", "--json", "--revision", "r1"]);
        assert_eq!(tail(3), ["account", "usage-key", "set", "zai", "--json", "--revision", "r1"]);
        assert_eq!(tail(5), ["account", "usage-key", "rm", "zai", "--revision", "r1"]);
        assert!(!calls.iter().any(|call| call.to_string().contains("fixture-secret")));
        assert!(!screens.accounts(false).subscriptions[0].key_saved);
    }
```

- [ ] **Step 3: Add the Russian sources** to `client/src/i18n.next-ru.json` and regenerate

"Z.ai Coding Plan key saved on %1." → "Ключ Z.ai Coding Plan сохранён на %1."; "Z.ai Coding Plan key removed from %1." → "Ключ Z.ai Coding Plan удалён с %1."

Run: `python3 client/scripts/generate-i18n-catalog.py`

- [ ] **Step 4: Run the tests to verify they fail**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/tauri cargo test --locked --manifest-path client/src-tauri/Cargo.toml --lib usage_key </dev/null>`
Expected: FAIL to compile, no module `usage_keys`.

- [ ] **Step 5: Implement**

- `screens.rs`, `Run::Usage(r)`: `Read::SubscriptionUsage { id: r.id.clone() }` when `r.subscription`, else `Read::AccountUsage`.
- `usage_key_open` follows `setup_open`'s shape: the `allowed` check, the shared `busy` admission with `Busy`, then `self.accounts(false)` and the row whose `key == subscription` or `CHANGED`. Offline answers "{} is offline.". `key_saved` must equal `action != Add`, else `CHANGED`. The host is `Host::capture(row.host, machine_id, catalog)` from the hub's slot for `row.host`. The plan queue holds at most 8.
- `usage_key_apply` follows `setup_apply`: take the plan by handle and admit, `same_machine`, then `catalog_begin(&host.computer, …)` with a closure that checks two things against the catalog the hub holds now: the pinned revision (`host.verify(catalog)?`), and that the row with `plan.id` still has the `key_saved` this action needs — `false` for Add, `true` for Replace and Remove — through the core's builder, `host.usage_key_call(catalog, &plan.id, "", "", replace)` for Add and Replace and `host.remove_usage_key_call(catalog, &plan.id)` for Remove, each mapped to `()` (empty key and label: nothing of the request is touched before the guard passes). A moved revision or a changed row answers `CHANGED` before any child runs. The row check is not optional: a key lives outside `accounts.json`, so another Zerus saving a key on this computer never moves the revision, and only the row shows it. Inside `catch_unwind`: Add and Replace call `host.set_usage_key(&self.0.hgs, &plan.id, request.label.trim(), request.api_key.trim(), plan.action == UsageKeyAction::Replace)` with the notice "Z.ai Coding Plan key saved on %1."; Remove calls `host.remove_usage_key(&self.0.hgs, &plan.id)` with "Z.ai Coding Plan key removed from %1.". The machine name is a verbatim `Arg`. `edit_finish` files the returned catalog; the notice is the result.
- The three commands mirror `account_setup_open`, `account_setup_apply` and `account_setup_close` (`setup.rs:514-555`), registered in `lib.rs` after `account_setup_close`.
- `account_edits/setup.rs`: `fn same_machine` becomes `pub(super) fn same_machine` (`:77`), so the sibling module `usage_keys` can call it. Nothing else in that file changes; `catalog_begin`, `edit_finish` and `Busy` need no change, being private to `account_edits` and so visible to its children.

- [ ] **Step 6: Run the tests to verify they pass**

Run: `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/tauri cargo test --locked --manifest-path client/src-tauri/Cargo.toml --lib </dev/null`
Expected: PASS, including `every_marked_app_source_is_in_the_generated_catalog`.

- [ ] **Step 7: Commit**

```bash
git add client/src-tauri/src/screens/account_edits/usage_keys.rs client/src-tauri/src/screens/account_edits.rs client/src-tauri/src/screens/account_edits/setup.rs client/src-tauri/src/screens.rs client/src-tauri/src/lib.rs client/src/i18n.next-ru.json client/src/i18n.ru.json
git commit -m "feat(tauri): usage-key edits on the catalog writer"
```

**Amendments while the plan ran (the ledger's rulings D2-P32, D2-P10 and the lanes' landed state):** Step 1 is one `npm --prefix <worktree>/client run build` from the worktree root — no `npm ci`, since `node_modules` is installed and nothing may be installed — because `client/dist` must be the webview as the working tree holds it. Every command below runs from the worktree root with `--manifest-path <worktree>/client/src-tauri/Cargo.toml`, never through `cd`. A saved row of a fixture carries `usage_binding` at its top level as the CLI prints it since D2-P32 (`with_subscriptions` adds it for a saved row). The test `a_saved_subscription_is_inspected_through_the_usage_slots` also pins that the hub's forced refresh, the one the header's **Refresh accounts** starts, reads a saved subscription at once inside the five minutes. The three commands take the handle the store passes: `account_usage_key_close` drops exactly the plan of that handle, and no handle is served twice. `Plan` gains `binding: Option<String>` (ruling D2-P43): the credential of the saved key's marker the row carried when the dialog opened, `None` when the row had no key. `usage_key_open` reads it from the hub's row; `usage_key_apply` answers `CHANGED` when the row's marker is another one now, before any child runs, so that a key replaced from a terminal or by another Zerus in between is neither overwritten nor removed unseen. The test `usage_key_edits_follow_the_row_and_share_the_admission` pins it: a Replace opened on a saved row is refused with `CHANGED` once the row carries another marker, although `key_saved` is still true. An `Invocation` of `usage_key_call` carries the key on its stdin and derives `Debug`: it is never printed with `{:?}` or `%?`.
**Amendment after the final whole-change review (the ledger's rulings D2-P47, D2-P48 and D2-P52):** the hub keeps no copy of the row lookup. `usage_key_open` pins `usage_key_marker(&row.host, catalog, &row.id)` and refuses with `CHANGED` when its presence disagrees with the `key_saved` of the row the view showed (the catalog can refresh between the two reads). The closure of `usage_key_apply` and `execute` pass `plan.binding.as_deref()` to the core's builders and calls, which refuse on the fresh listing, so the closure no longer compares the marker itself. `account_usage_key_close` calls `Screens::usage_key_close(handle)`. The module's tests also pin: the plan queue keeps the last eight plans (`the_plan_queue_keeps_the_last_eight_plans`); an evicted, closed or foreign handle starts no child (`a_closed_or_foreign_handle_never_starts_a_child`); a listing without `subscriptions` at apply answers "Update hgs on this machine to manage usage keys." and releases the admission (`an_older_hgs_is_named_at_apply`); the Remove handle is consumed once; and a refused key leaves the row as it was (`a_refused_key_leaves_the_row_as_it_was`): the fake's `usage-key set` exits 1, the error carries its sentence, the row keeps its state and empty label, the log holds the fresh read and the one `set`, and the next Add succeeds. The fake-backed tests share one helper that links the fake into its directory instead of copying it.

---

### Task 10: Webview bridge and store

**Files:** Modify `client/src/bridge.ts` (after `:795`), `client/src/types.ts`; create `client/src/store/accountUsageKeys.ts`, `client/src/store/accountUsageKeys.test.ts`.

- [ ] **Step 1: Write the failing store test** `client/src/store/accountUsageKeys.test.ts`, in the shape of `store/accountSetup.test.ts` (one line per case, a `vi.fn` port, and an `open` that answers the handle `key-1`):

```ts
import {describe,it,expect,vi} from "vitest";
import {createAccountUsageKeys} from "./accountUsageKeys";
import type {UsageKeyAction,UsageKeyView,UsageKeyResult} from "../bridge";
const origin={} as HTMLElement;
const key="workstation\u001fzai";
function fixture() {
 const open=vi.fn(async(_subscription:string,action:UsageKeyAction):Promise<UsageKeyView>=>({handle:"key-1",action,id:"zai",name:"Z.ai GLM Coding Plan",label:"",machine:"workstation"}));
 const apply=vi.fn(async():Promise<UsageKeyResult>=>({notices:[{source:"Z.ai Coding Plan key saved on %1.",args:[{kind:"verbatim",value:"workstation"}]}]}));
 const close=vi.fn(async()=>{}),error=vi.fn();
 return {open,apply,close,error,state:createAccountUsageKeys({open,apply,close,error})};
}
describe("usage-key dialog ownership",()=>{
 it("opens Remove for its confirmation and applies nothing by itself",async()=>{const t=fixture();await t.state.open(key,"remove",origin);expect(t.open).toHaveBeenCalledExactlyOnceWith(key,"remove");expect(t.state.prompt()?.action).toBe("remove");expect(t.apply).not.toHaveBeenCalled();t.state.close("key-1");expect(t.close).toHaveBeenCalledWith("key-1");expect(t.apply).not.toHaveBeenCalled();});
 it("submits one handle once, even from two concurrent confirms",async()=>{const t=fixture();await t.state.open(key,"add",origin);expect(t.state.prompt()?.handle).toBe("key-1");await Promise.all([t.state.confirm({label:"Work",api_key:"fixture-secret"},"key-1"),t.state.confirm({},"key-1")]);expect(t.apply).toHaveBeenCalledExactlyOnceWith("key-1",{label:"Work",api_key:"fixture-secret"});expect(t.state.notice()?.source).toBe("Z.ai Coding Plan key saved on %1.");expect(t.state.busy()).toBe(false);await t.state.confirm({},"key-1");expect(t.apply).toHaveBeenCalledTimes(1);expect(t.state.prompt()).toBeUndefined();t.state.clearNotice();expect(t.state.notice()).toBeNull();});
 it("a foreign handle neither closes nor submits the open dialog",async()=>{const t=fixture();await t.state.open(key,"replace",origin);t.state.close("other");expect(t.state.prompt()?.handle).toBe("key-1");expect(t.close).not.toHaveBeenCalled();await t.state.confirm({api_key:"fixture-secret"},"other");expect(t.apply).not.toHaveBeenCalled();expect(t.state.prompt()?.handle).toBe("key-1");});
 it("a refused apply is reported and leaves no prompt",async()=>{const t=fixture();t.apply.mockRejectedValueOnce(new Error("Accounts changed on this machine. Refresh before saving."));await t.state.open(key,"add",origin);await t.state.confirm({api_key:"fixture-secret"},"key-1");expect(t.error).toHaveBeenCalledWith("Error: Accounts changed on this machine. Refresh before saving.");expect(t.state.prompt()).toBeUndefined();expect(t.state.notice()).toBeNull();expect(t.state.busy()).toBe(false);});
 it("a late view after navigation is closed, not shown",async()=>{const t=fixture();let resolve!:(v:UsageKeyView)=>void;t.open.mockImplementationOnce(()=>new Promise(r=>resolve=r));const pending=t.state.open(key,"add",origin);t.state.close();resolve({handle:"late",action:"add",id:"zai",name:"Z.ai Coding Plan",label:"",machine:"workstation"});await pending;expect(t.close).toHaveBeenCalledWith("late");expect(t.state.prompt()).toBeUndefined();expect(t.apply).not.toHaveBeenCalled();});
});
```

The refusal text is hgs's or the core's own sentence, as `accountSetup` reports it: `String(error)`, which is "Error: …" when the port rejects with an `Error`.

- [ ] **Step 2:** `(cd client && npm test -- accountUsageKeys)` — FAIL, module missing.
- [ ] **Step 3: Implement.**
  - `bridge.ts`: `export type UsageKeyAction = "add" | "replace" | "remove"`; `UsageKeyView {handle;action;id;name;label;machine}`; `UsageKeyValues {label?;api_key?}`; `UsageKeyResult {notices: Text[]}`; `usageKeyOpen(subscription, action)`, `usageKeyApply(handle, values)` (`invoke("account_usage_key_apply",{request:{handle,...values}})`), `usageKeyClose(handle)`, in the style of `accountSetup*`.
  - `types.ts`: `export type SubscriptionState = "no-key" | "checking" | "offline" | "ready" | "rate-limited" | "unavailable"`; `Subscription { key; host; machine; online; id; name; label; key_saved; state; detail: Text | null; usage }`; `AccountsView.subscriptions?: Subscription[]`.
  - `store/accountUsageKeys.ts`: `export interface UsageKeyPrompt extends UsageKeyView {origin:HTMLElement}` and `interface Port {open(subscription:string,action:UsageKeyAction):Promise<UsageKeyView>;apply(handle:string,values:UsageKeyValues):Promise<UsageKeyResult>;close(handle:string):Promise<unknown>;error(text:string):void}`. `createAccountUsageKeys(port)` keeps `accountSetup`'s generation guard and returns `{prompt,busy,notice,close,confirm,clearNotice,open}`:
    - `open(subscription, action, origin)`: nothing while `busy()`; otherwise `close()`, clear the notice, note the generation and call `port.open(subscription, action)`. A view that arrives from an older generation is closed through `port.close(view.handle)` and not shown; any other becomes the prompt (`{...view,origin}`). No action applies at once: `remove` opens a prompt like the others, and its confirmation is the dialog's to collect.
    - `confirm(values, handle)`: nothing unless the prompt carries exactly this handle and nothing is busy. The prompt is dropped first, so a handle is submitted once; then `port.apply(handle, values)`. The result's first notice becomes `notice` (`null` when there is none); a rejection goes to `port.error(String(error))`.
    - `close(handle?)`: a handle other than the prompt's leaves the prompt as it is; otherwise the generation moves, the prompt is dropped and `port.close` is called for its handle. `clearNotice()` sets `notice` back to `null`.
    - Singleton `accountUsageKeys = createAccountUsageKeys({open:usageKeyOpen,apply:usageKeyApply,close:usageKeyClose,error:text=>notify("error",text,true)})`.
- [ ] **Step 4:** `(cd client && npm run check && npm test)` — PASS.
**Amendment after the screen was first rendered (the ledger's ruling D2-P45):** `confirm` no longer drops the prompt before it applies. The dialog stays while the key is applied, as the account-setup dialog does, so its saving state and disabled fields are seen; busy alone makes a handle submit once. The prompt is dropped after nothing is busy, so that the dialog's cleanup can focus the button it opened from. The rule above ("The prompt is dropped first, so a handle is submitted once") is superseded; the five test cases stand, and two more pin the prompt staying while the key is applied and a removal applying only its confirmation with no key.
**Amendment after the final whole-change review (the ledger's ruling D2-P52):** the store exports `applied`, false from `open` and true once the apply of the dialog that is still open succeeded (a refused apply leaves it false). The dialog's cleanup uses it to place the keyboard focus: after an applied Add or Remove the row changes its actions and removes the button the dialog opened from, in the desktop app usually a moment after the dialog closed, so the focus goes to the subscription's row in the Subscriptions list, which stays; otherwise it returns to that button. `applied is true only after this dialog's own apply succeeded` pins the signal.

- [ ] **Step 5: Commit**

```bash
git add client/src/bridge.ts client/src/types.ts client/src/store/accountUsageKeys.ts client/src/store/accountUsageKeys.test.ts
git commit -m "feat(web): usage-key bridge and store"
```

---

### Task 11: The Subscriptions list, its dialog and its styles

**Files:** Modify `client/src/ui/screens/Accounts.tsx`, create `client/src/ui/screens/AccountUsageKeyDialog.tsx`, `client/src/ui/screens/Accounts.subscriptions.render.test.ts`, `client/src/ui/screens/AccountUsageKeyDialog.render.test.ts`; modify `client/src/ui/styles/machines.css` (beside the `.acct-row` rules, `:74-131`), `client/src/i18n.next-ru.json`, `client/src/i18n.ru.json`, `docs/reference.md`.

**Decisions:** The block is its own list at the end of the left pane's `.acct-scroll`, under a "Subscriptions" caption: one `.acct-row.acct-sub-row` per row, following the machine filter and hidden while the search box has text. Picking one shows `SubscriptionDetail` in the main pane. The dialog is a sibling component rendering the API-key variant's markup (`dialog.dlg`, `key-round` head, password `TextInput`, Cancel and "Save on %1").

**Amendments before the task ran (the ledger's ruling D2-P11 and the landed store of Task 10):** the dialog is a sibling of the existing API-key dialog and repeats only the key form's own rows; that dialog is not refactored. `client/src/store/accountUsageKeys.ts` exports the singleton `accountUsageKeys` with `prompt()`, `busy()`, `notice()`, `close(handle?)`, `confirm(values, handle)`, `clearNotice()` and `open(subscription, action, origin)`; `open` is busy while the admission is in flight, and `notice` is a `Text` or `null` that the detail shows the way the account-setup notice is shown. The two notice sources "Z.ai Coding Plan key saved on %1." and "Z.ai Coding Plan key removed from %1." are the Tauri hub's, and Task 9 adds their Russian sources: this task shows a notice it is given and adds no source for it. Every row has `label` and `usage`, and `detail` is a `Text` or `null`. The commands below run from the repository root as `npm --prefix <worktree>/client …`, never through `cd`.
**Amendment after the final whole-change review (the ledger's rulings D2-P51 and D2-P52):** the dialog takes `applied: () => boolean` beside `busy`, and `Accounts.tsx` passes `accountUsageKeys.applied`; its cleanup focuses the picked subscription's row in the list (`.acct-sub-row[aria-current='true']`) after an applied Add or Remove, or when the button it opened from is already gone, and otherwise that button. In the Remove variant "Remove key" and its Cancel are disabled while busy, as the Add and Replace variant's buttons are. The tooltip of a session of OpenCode whose limits could not be read ends with "The limits of this OpenCode session could not be read." in place of the sentence about a native account page, which this delivery made reachable for OpenCode (`stateText` in `client/src/ui/lib/usage.ts`; Russian "Не удалось прочитать лимиты этой сессии OpenCode."); its summary stays "limits n/a" and the rest of the tooltip is unchanged. Tests: `while busy the remove variant disables both its buttons and removes nothing`, `after an applied add or remove the focus goes to the subscription's row in the list`, `a replace returns the focus to its button`, `an origin that is already gone hands the focus to the list row`, `after add the focus rests on the subscription's row in the list` (on the real Accounts screen), and `an_opencode_session_whose_limits_could_not_be_read_says_so` in `client/src/ui/lib/usage.test.ts`.

- [ ] **Step 1: Add the Russian sources**, then regenerate: "Subscriptions" → "Подписки"; "Add key" → "Добавить ключ"; "Replace…" → "Заменить…"; "No key" → "Без ключа"; "Z.ai Coding Plan key on %1" → "Ключ Z.ai Coding Plan на %1"; "Sessions that use the Z.ai Coding Plan show its limits. The key stays on this computer and is not given to any agent." → "Сессии, использующие Z.ai Coding Plan, показывают его лимиты. Ключ остаётся на этом компьютере и не передаётся агентам."; "Name (optional)" → "Имя (необязательно)"; "Remove the Z.ai Coding Plan key on %1" → "Удалить ключ Z.ai Coding Plan на %1"; "Remove the saved key from %1?" → "Удалить сохранённый ключ на %1?"; "Sessions that use the Z.ai Coding Plan on %1 show no limits until a key is saved again.\n\nOpenCode and other tools keep their own keys. Zerus only forgets the copy it saved." → "Сессии, использующие Z.ai Coding Plan на %1, не показывают лимиты, пока ключ не будет сохранён заново.\n\nOpenCode и другие инструменты сохраняют свои ключи. Zerus забывает только сохранённую им копию."; "Remove key" → "Удалить ключ"; "Plan usage" → "Лимиты плана"; "One quota is shared by every tool and computer that uses this plan." → "Одна квота на все инструменты и компьютеры, которые используют этот план." ("Remove…", "Save on %1", "Saving on %1…", "API key", "Cancel", "Plan: %1" exist.)
- [ ] **Step 2: Write the failing tests.**
  - Screen test (mocks as in `Accounts.balance.render.test.ts`): a view with one `no-key` subscription renders a `.acct-sub-row` with the plan name and "No key"; clicking it sets `aria-current`, shows "No key is saved on arch." and an actions row equal to `["Add key"]`. A saved subscription whose label is "Work" and whose usage is `ready` with `identity.plan` "GLM Coding Plan Max" shows "Work" as its title and the tier "GLM Coding Plan Max" on the row's next line, and not the plan name "Z.ai GLM Coding Plan"; it offers `["Replace…","Remove…"]`, a "Plan usage" panel with the plan, and a `.acct-row-usage` meter. A saved subscription with an empty label shows the plan name in the title's place, with the tier beside it all the same.
  - Dialog test (as `AccountSetupDialog.render.test.ts`): the key variant titles "Z.ai Coding Plan key on arch", carries the body text, `#ak-name` and `#ak-key`, and submits `{label, api_key}` with the handle, then clears the key field. The remove variant shows the confirmation text, focuses Cancel, and only its "Remove key" button calls `confirm`.
- [ ] **Step 3:** `(cd client && npm run check && npm test)` — FAIL.
- [ ] **Step 4: Implement.**
  - `Accounts.tsx`: `managementBusy`, `closeManagement`, `clearManagementNotice`, `openCatalog` include `accountUsageKeys`; `selectedSubscription` signal (account picks and the `requestedProfile` effect clear it); `subscriptions()` memo (machine filter); `current()` returns `undefined` while a subscription is selected; `SubscriptionRow` (key tile; the person's label as the title, or the plan name `s.name` when the label is empty; the plan tier `s.usage.identity.plan` on the next line when it is not empty; the machine chip; "No key" for a row without a key; the compact meters when the row has windows) and `SubscriptionDetail` (title, plan line `tr("Plan: %1", …)`, status line from `detail` through `trText`, the actions, `UsagePanel s={s()}`, the notice); `UsagePanel` takes `{ a: Account } | { s: Subscription }` with the title, caption and a single own status line for a subscription; the dialog mount as for `accountSetup`.
  - `AccountUsageKeyDialog.tsx`: `props { prompt: UsageKeyPrompt; busy: boolean; close(handle: string): void; confirm(values: UsageKeyValues, handle: string): void }`; Remove variant uses `confirm-body`, `btn solid-danger` "Remove key" and `btn primary data-initial autofocus` Cancel, as `AccountCatalogDialog.tsx`.
  - `machines.css`: `.acct-sub-head` (small dim caption), `.acct-sub-row .acct-av` (key tile in the pane's muted colors), `.acct-sub-actions` (button row).
- [ ] **Step 5:** `(cd client && npm run check && npm test)` and `python3 scripts/check-ui-separators.py` — PASS, no separator dots.
- [ ] **Step 6: Document** in `docs/reference.md` after Task 4's paragraph: the Subscriptions list; what a row shows (the person's label, or the plan name without one; the plan tier; the meters; whether a key is saved); Add key / Replace / Remove with confirmation; the five-minute refresh; and that the key is never shown.
- [ ] **Step 7: Commit**

```bash
git add client/src/ui/screens/Accounts.tsx client/src/ui/screens/AccountUsageKeyDialog.tsx client/src/ui/screens/Accounts.subscriptions.render.test.ts client/src/ui/screens/AccountUsageKeyDialog.render.test.ts client/src/ui/styles/machines.css client/src/i18n.next-ru.json client/src/i18n.ru.json docs/reference.md
git commit -m "feat(web): Subscriptions list on Accounts"
```

---

### Task 12: Whole-change checks

- [ ] **Step 1:** Formatter: `cargo fmt --check` for the core (`cd client/core`) and the connector (with `--manifest-path`) — no output. The Tauri crate is not formatter-clean at `main` (331 differences): its `src/lib.rs` keeps its 2, and `src/screens.rs`, `src/screens/account_edits.rs`, `src/screens/account_edits/setup.rs` and the new `src/screens/account_edits/usage_keys.rs` are clean and stay so (`rustfmt --edition 2021 --check --config skip_children=true <file>` prints nothing). The CLI crate is not formatter-clean at `main` either, and CI does not run the formatter on it: `rustfmt --edition 2021 --check src/accounts/zai_usage.rs src/accounts/claude_usage.rs src/accounts/usage_keys.rs` prints nothing, and `rustfmt --edition 2021 --check --config skip_children=true <file> | grep -c '^Diff in'` prints no more than before delivery 2 for `src/accounts.rs` (40), `src/accounts/inspection.rs` (33), `src/state/opencode.rs` (98) and `src/cli.rs` (135). Then clippy with `-D warnings --all-targets --locked` for the CLI, the core, the Tauri crate and the connector, each under its `CARGO_TARGET_DIR` — no warnings.
- [ ] **Step 2:** `python3 scripts/ci/check-source.py && python3 scripts/check-ui-separators.py && python3 client/scripts/generate-i18n-catalog.py --check` — exit 0.
- [ ] **Step 3:** `CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/cli cargo test --locked -- accounts:: state::opencode::tests </dev/null` — PASS.
- [ ] **Step 4:** `(cd client/core && CARGO_TARGET_DIR=/tmp/zerus-dc0b9fdd-target/core cargo test --locked </dev/null)`, the Tauri `--lib` run of Task 9 and the connector test of Task 5 — PASS.
- [ ] **Step 5:** `(cd client && npm run check && npm test)` — PASS.
- [ ] **Step 6:** `rm -rf -- /tmp/zerus-dc0b9fdd-target` — gone. No commit of its own.

**Amendment after the final whole-change review:** the review found one Important gap and several Minor ones; one fix wave closed them in a Zerus sub-session on the decokazan account (the owner's instruction of 2026-12-12: fix work runs in such sub-sessions, not in the controller's own in-process subagents). Its changes are recorded above under Tasks 8 to 11 and in the ledger as rulings D2-P47 to D2-P53. The help of `hgs` lists `account inspect --usage-key zai [--refresh]` next to `account inspect --session SESSION [--refresh]`, with `usage_lists_the_usage_key_inspection`.

---

### Notes for the author

1. **`set` and the shared cache.** The design says `usage-key set` "makes one quota request and stores the file only when that request returns usage" (`docs/superpowers/specs/2026-12-11-zai-coding-plan-usage-design.md:299-301`). Routed through the shared cache, it makes no request when the cache already holds a fresh answer for that key (saved at once) or a reservation another reader left (refused with "did not answer the last request"). The plan follows the anti-goal at `:127-129` ("A quota request more often than the Claude cache allows"). A refusal by Z.ai also leaves the 60 s failure interval delivery 1 sets (`d1.md:526-528`).
2. **`subscriptions` is not on every listing.** The design says `account ls` adds the array (`:305-309`). A `--provider P` listing, which Teams' model pickers read, gets an empty array, and the no-local-sessions branch (`src/accounts.rs:627`) prints none, as it prints neither `setup_revision` nor `marks_supported`.
3. **The marker inside the row.** The row's six fields (`:307-309`) do not mention `usage_binding`; the plan carries it inside `usage`, as delivery 1 carries it inside `account_status`, so the GUI core can drop a replaced key's windows before any inspect runs.
4. **The silent reply is never cached.** The design (`:316-338`) says only that the bound reply is cached; the `usage_binding: null` reply would otherwise land in the OpenCode account's own entry, so Task 4 skips the write for it.
5. **OpenCode 1 bindings.** A binding that is not `opencode2` has no session API to ask (`src/state/opencode.rs:193-213`), so it answers today's reply without a `null` marker. Likewise, with no key saved on the computer `account_context` does not call the service: the reply is today's either way.
6. **The dialog is a sibling component that reuses the existing key form.** "The existing API-key dialog in a new variant" (`:358-361`) is built as `AccountUsageKeyDialog.tsx`: a sibling of `AccountSetupDialog` that carries the markup of its API-key variant (the `dialog.dlg`, the `key-round` head, the password field, Cancel and "Save on %1") and none of its prompt of hosts and providers. The person sees the same dialog; the code now holds two copies of that key form, which a review may ask to merge into one component.
7. **Tauri tests need the webview built.** `client/src-tauri/tauri.conf.json:10` sets `frontendDist: "../dist"`, embedded by `tauri::generate_context!()` (`client/src-tauri/src/lib.rs:337`), so Task 9 runs `npm ci` and `npm run build` first.
8. **The state an implementer meets.** Delivery 1 (`docs/superpowers/plans/2026-12-12-zai-coding-plan-usage-d1.md`) lands on this branch before delivery 2 starts: `src/accounts/zai_usage.rs` holds `parse`, `refusal`, `Reply`, `url`, `get` and `http`, `src/accounts/inspection.rs` holds `quota_http`, `zai_route` and `attach_zai`, and the GUI core holds the footer's retention rule and the sign-in rule. Delivery 2 consumes those interfaces as they were implemented, not as this plan restates them: where a name, a signature or a line number here differs from the landed code, the code is the anchor. A difference that would change a step of this plan is reported before the step is adapted; it is never adapted silently.
