//! Account setup uses the same catalog revision and physical-computer guard.
use super::{run_catalog, Binding, CHANGED, MAX_MEMBERS};
use crate::{actions::Invocation, ComputerId};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Host {
    pub computer: ComputerId,
    pub machine_id: String,
    pub revision: String,
    pub setup_revision: bool,
}
impl Host {
    pub fn capture(
        computer: ComputerId,
        machine_id: String,
        catalog: &Value,
    ) -> Result<Self, String> {
        if (!computer.is_local() && !crate::fleet::valid_alias(&computer.0))
            || !crate::creation::canonical_uuid(&machine_id)
            || catalog["revision"]
                .as_str()
                .is_none_or(|r| r.is_empty() || r.len() > 256)
            || catalog["profiles"]
                .as_array()
                .is_none_or(|a| a.len() > MAX_MEMBERS)
            || catalog["removed_profiles"]
                .as_array()
                .is_some_and(|a| a.len() > MAX_MEMBERS)
        {
            return Err(CHANGED.into());
        }
        Ok(Self {
            computer,
            machine_id,
            revision: catalog["revision"].as_str().unwrap().into(),
            setup_revision: catalog["setup_revision"] == true,
        })
    }
    pub fn verify(&self, catalog: &Value) -> Result<(), String> {
        if catalog["revision"] != self.revision
            || (catalog["setup_revision"] == true) != self.setup_revision
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
    fn invocation(&self, args: &[&str]) -> Invocation {
        // Reuse the existing argument quoting/physical identity boundary.
        Binding {
            computer: self.computer.clone(),
            machine_id: self.machine_id.clone(),
            revision: self.revision.clone(),
            id: String::new(),
            provider: String::new(),
            home: String::new(),
            auth_revision: String::new(),
        }
        .invocation(args)
    }
    fn call(&self, op: &str, id: &str) -> Invocation {
        self.invocation(&[op, id, "--revision", &self.revision])
    }
    pub fn terminal_call(&self, op: &str, id: &str) -> Result<Invocation, String> {
        if !self.setup_revision {
            return Err("Update hgs on this machine to continue verified account setup.".into());
        }
        Ok(self.call(op, id))
    }
    pub fn fresh(&self, hgs: &Path) -> Result<Value, String> {
        let catalog = self.read(hgs)?;
        self.verify(&catalog)?;
        Ok(catalog)
    }
    pub fn read(&self, hgs: &Path) -> Result<Value, String> {
        let call = self.invocation(&["ls"]);
        run_catalog(hgs, &call)
    }
    pub fn create(
        &self,
        hgs: &Path,
        id: &str,
        provider: &str,
        label: &str,
    ) -> Result<Value, String> {
        if !["codex", "claude", "kimi", "qwen"].contains(&provider)
            || !valid_id(id)
            || !valid_label(label)
        {
            return Err("Enter a valid account name and agent.".into());
        }
        let catalog = self.fresh(hgs)?;
        if ["profiles", "removed_profiles"].iter().any(|f| {
            catalog[*f]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["id"] == id))
        }) {
            return Err(CHANGED.into());
        }
        let mut call = self.call("add", id);
        call.args.extend([
            "--provider".into(),
            provider.into(),
            "--label".into(),
            label.trim().into(),
        ]);
        run_catalog(hgs, &call)
    }

    /// Bind one OpenCode native conversation from an exact selection. The
    /// request keeps Qt's wire shape; the reply is hgs's exact preview/bind
    /// result, which the dialog verifies before showing it.
    pub fn bind_existing(&self, hgs: &Path, request: &Value) -> Result<Value, String> {
        run_catalog(hgs, &self.bind_call(request))
    }

    fn bind_call(&self, request: &Value) -> Invocation {
        let mut call = self.invocation(&["bind-existing", "native-opencode", "--json"]);
        call.stdin = Some(request.to_string().into_bytes());
        call.timeout = std::time::Duration::from_secs(60);
        call
    }

    /// The models Ollama lists at `endpoint` on this machine.
    pub fn ollama_models(&self, hgs: &Path, endpoint: &str) -> Result<Value, String> {
        if !endpoint.starts_with("http://") {
            return Err("The Ollama address must be http://HOST:PORT.".into());
        }
        let call = self.invocation(&["ollama-models", "--endpoint", endpoint]);
        run_catalog(hgs, &call)
    }

    /// A Claude Code account whose every model slot names one Ollama model.
    #[allow(clippy::too_many_arguments)] // each slot of the account form, as the UI sends it
    pub fn create_ollama(
        &self,
        hgs: &Path,
        id: &str,
        label: &str,
        model: &str,
        endpoint: &str,
        context: u64,
        prepare: &str,
    ) -> Result<Value, String> {
        if !valid_id(id) || !valid_label(label) || model.trim().is_empty() || model.len() > 256 {
            return Err("Enter a valid account name and model.".into());
        }
        if !endpoint.starts_with("http://") || context > 4_194_304 {
            return Err("The Ollama address or context is invalid.".into());
        }
        run_catalog(hgs, &self.create_ollama_call(id, label, model, endpoint, context, prepare))
    }

    fn create_ollama_call(
        &self,
        id: &str,
        label: &str,
        model: &str,
        endpoint: &str,
        context: u64,
        prepare: &str,
    ) -> Invocation {
        let mut call = self.call("add", id);
        call.args.extend([
            "--provider".into(), "claude".into(),
            "--label".into(), label.trim().into(),
            "--ollama".into(), model.trim().into(),
            "--endpoint".into(), endpoint.trim().into(),
        ]);
        if context > 0 {
            call.args.extend(["--context".into(), context.to_string()]);
        }
        if !prepare.trim().is_empty() {
            call.args.extend(["--prepare".into(), prepare.trim().into()]);
        }
        call
    }

    pub fn restore(&self, hgs: &Path, saved: &Value) -> Result<Value, String> {
        let current = self.fresh(hgs)?;
        let id = saved["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(CHANGED)?;
        let mut matches = current["removed_profiles"]
            .as_array()
            .ok_or(CHANGED)?
            .iter()
            .filter(|r| r["id"] == id);
        let row = matches.next().ok_or(CHANGED)?;
        if matches.next().is_some()
            || ["provider", "home", "auth_revision"]
                .iter()
                .any(|f| row[*f] != saved[*f])
        {
            return Err(CHANGED.into());
        }
        run_catalog(hgs, &self.call("restore", id))
    }
    pub fn start(&self, hgs: &Path, id: &str) -> Result<Value, String> {
        if id != "native-opencode" {
            return Err(CHANGED.into());
        }
        self.fresh(hgs)?;
        let exit =
            crate::run::run_limited(hgs, &self.terminal_call("start", id)?, &[], 4 * 1024 * 1024)
                .map_err(|_| CHANGED)?;
        match exit {
            crate::Exit::Code { code: 0, .. } => self.fresh(hgs),
            other => Err(crate::actions::failure_detail(other)),
        }
    }
    pub fn set_key(&self, hgs: &Path, label: Option<&str>, key: &str) -> Result<Value, String> {
        if key.is_empty()
            || key.len() > 4096
            || key.chars().any(|c| c.is_control() || c.is_whitespace())
            || label.is_some_and(|s| !valid_label(s))
        {
            return Err("Enter a non-empty API key without spaces or line breaks.".into());
        }
        let current = self.fresh(hgs)?;
        if !["profiles", "removed_profiles"].iter().any(|f| {
            current[*f].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|r| r["id"] == "native-dsh" && r["installed"] == true)
            })
        }) {
            return Err("Install DeepSeek on this machine before saving its API key.".into());
        }
        let mut call = self.call("set-key", "native-dsh");
        call.args.push("--json".into());
        let mut value = json!({"api_key":key});
        if let Some(label) = label {
            value["label"] = json!(label);
        }
        call.stdin = Some(serde_json::to_vec(&value).map_err(|_| CHANGED)?);
        run_catalog(hgs, &call)
    }
    fn verify_usage_key_row(
        &self,
        catalog: &Value,
        id: &str,
        expected: Option<&str>,
    ) -> Result<(), String> {
        self.verify(catalog)?;
        if usage_key_marker(&self.computer, catalog, id)? != expected.map(str::to_owned) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
    /// `account usage-key set ID --json --revision R`: the key and its label
    /// are one JSON object on the child's stdin, in no argument. `binding`
    /// pins the saved key to replace, or is None for an Add. The CLI
    /// validates `key` and `label` in its own words.
    pub fn usage_key_call(
        &self,
        catalog: &Value,
        id: &str,
        label: &str,
        key: &str,
        binding: Option<&str>,
    ) -> Result<Invocation, String> {
        self.verify_usage_key_row(catalog, id, binding)?;
        let mut call = self.invocation(&[
            "usage-key",
            "set",
            id,
            "--json",
            "--revision",
            &self.revision,
        ]);
        call.stdin = Some(
            json!({"api_key": key, "label": label})
                .to_string()
                .into_bytes(),
        );
        Ok(call)
    }
    /// `account usage-key rm ID --revision R`: the row must have the pinned key.
    pub fn remove_usage_key_call(
        &self,
        catalog: &Value,
        id: &str,
        binding: Option<&str>,
    ) -> Result<Invocation, String> {
        if binding.is_none() {
            return Err(CHANGED.into());
        }
        self.verify_usage_key_row(catalog, id, binding)?;
        Ok(self.invocation(&["usage-key", "rm", id, "--revision", &self.revision]))
    }
    /// Saves a usage key through the catalog writer. The listing read first
    /// must show the row with no saved key or with the pinned key to replace.
    /// The key is in no `Invocation` until then.
    pub fn set_usage_key(
        &self,
        hgs: &Path,
        id: &str,
        label: &str,
        key: &str,
        binding: Option<&str>,
    ) -> Result<Value, String> {
        let current = self.fresh(hgs)?;
        let call = self.usage_key_call(&current, id, label, key, binding)?;
        run_catalog(hgs, &call)
    }
    /// Removes the saved usage key through the catalog writer. The listing
    /// read first must show the row with the pinned key.
    pub fn remove_usage_key(
        &self,
        hgs: &Path,
        id: &str,
        binding: Option<&str>,
    ) -> Result<Value, String> {
        let current = self.fresh(hgs)?;
        let call = self.remove_usage_key_call(&current, id, binding)?;
        run_catalog(hgs, &call)
    }
}
/// The saved key's marker of the listing's row `id`: the credential the
/// row's ref reads (`views::accounts::subscription_ref`), None while the
/// row has no saved key. A listing without `subscriptions` asks for an
/// hgs update; a missing or ambiguous row, a `key_saved` that is not a
/// boolean, and a saved key whose row names no credential are CHANGED.
pub fn usage_key_marker(
    host: &ComputerId,
    catalog: &Value,
    id: &str,
) -> Result<Option<String>, String> {
    let rows = catalog["subscriptions"]
        .as_array()
        .ok_or("Update hgs on this machine to manage usage keys.")?;
    let mut found = rows.iter().filter(|row| row["id"] == id);
    let row = found.next().ok_or(CHANGED)?;
    if found.next().is_some() {
        return Err(CHANGED.into());
    }
    match row["key_saved"].as_bool() {
        Some(false) => Ok(None),
        Some(true) => crate::views::accounts::subscription_ref(host, row)
            .map(|reference| reference.auth_revision)
            .filter(|marker| {
                marker.len() == 16 && marker.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .map(Some)
            .ok_or_else(|| CHANGED.into()),
        None => Err(CHANGED.into()),
    }
}

/// A captured subscription edit. A missing key ID is a legacy peer. "new"
/// creates a row, and a stored key ID always pins the observed credential.
pub struct UsageKeyTarget {
    pub source: String,
    pub key_id: Option<String>,
    binding: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct UsageAccount {
    pub id: String,
    pub label: String,
    pub saved: bool,
    #[serde(skip_serializing)]
    pub credential: String,
}
pub enum KeyEdit<'a> {
    Paste {
        key: &'a str,
        label: &'a str,
    },
    Import {
        account: &'a str,
        credential: &'a str,
        label: &'a str,
    },
    Remove,
    Use,
}

impl UsageKeyTarget {
    pub fn has_binding(&self) -> bool {
        self.binding.is_some()
    }
    pub fn capture(
        host: &Host,
        catalog: &Value,
        source: &str,
        key_id: Option<&str>,
    ) -> Result<Self, String> {
        let binding = match key_id {
            None => {
                let marker = usage_key_marker(&host.computer, catalog, source)?;
                if catalog["subscriptions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|r| r["id"] == source && r.get("key_count").is_some())
                {
                    return Err(CHANGED.into());
                }
                marker
            }
            Some(target) => {
                let rows = catalog["subscriptions"].as_array().ok_or(CHANGED)?;
                if rows.len() > MAX_MEMBERS {
                    return Err(CHANGED.into());
                }
                let rows = rows
                    .iter()
                    .filter(|r| r["id"] == source)
                    .collect::<Vec<_>>();
                let count = rows
                    .first()
                    .and_then(|r| r["key_count"].as_u64())
                    .ok_or(CHANGED)?;
                if count > 16 || count.max(1) as usize != rows.len() {
                    return Err(CHANGED.into());
                }
                let mut ids = std::collections::BTreeSet::new();
                let mut found = None;
                for row in rows {
                    let r = crate::views::accounts::subscription_ref(&host.computer, row)
                        .ok_or(CHANGED)?;
                    if row["key_count"] != count
                        || !ids.insert(r.home.clone())
                        || (count != 0 && r.auth_revision == "none")
                    {
                        return Err(CHANGED.into());
                    }
                    if r.home == target {
                        found = Some(r.auth_revision);
                    }
                }
                if target == "new" && count < 16 {
                    None
                } else {
                    Some(found.ok_or(CHANGED)?)
                }
            }
        };
        Ok(Self {
            source: source.into(),
            key_id: key_id.map(str::to_owned),
            binding,
        })
    }
    pub fn verify(&self, host: &Host, catalog: &Value) -> Result<(), String> {
        host.verify(catalog)?;
        let current = Self::capture(host, catalog, &self.source, self.key_id.as_deref())?;
        if current.binding != self.binding {
            return Err(CHANGED.into());
        }
        Ok(())
    }
    pub fn accounts(&self, host: &Host, hgs: &Path) -> Result<Vec<UsageAccount>, String> {
        if self.key_id.as_deref() != Some("new") {
            return Ok(Vec::new());
        }
        let call = host.invocation(&[
            "usage-key",
            "accounts",
            &self.source,
            "--json",
            "--with-bindings",
            "--revision",
            &host.revision,
        ]);
        let exit = crate::run::run_limited(hgs, &call, &[], 256 * 1024).map_err(|_| CHANGED)?;
        let crate::actions::Exit::Code {
            code: 0, stdout, ..
        } = exit
        else {
            return Err(CHANGED.into());
        };
        let accounts: Vec<UsageAccount> = serde_json::from_slice(&stdout).map_err(|_| CHANGED)?;
        let mut ids = std::collections::BTreeSet::new();
        if accounts.len() > MAX_MEMBERS
            || accounts.iter().any(|a| {
                a.id.is_empty()
                    || a.id.len() > 80
                    || a.id.starts_with('-')
                    || !a
                        .id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    || !valid_label(&a.label)
                    || a.credential.len() != 16
                    || !a.credential.bytes().all(|c| c.is_ascii_hexdigit())
                    || !ids.insert(&a.id)
            })
        {
            return Err(CHANGED.into());
        }
        Ok(accounts)
    }
    fn call(&self, host: &Host, catalog: &Value, edit: KeyEdit<'_>) -> Result<Invocation, String> {
        self.verify(host, catalog)?;
        let Some(key_id) = self.key_id.as_deref() else {
            return match edit {
                KeyEdit::Paste { key, label } => {
                    host.usage_key_call(catalog, &self.source, label, key, self.binding.as_deref())
                }
                KeyEdit::Remove => {
                    host.remove_usage_key_call(catalog, &self.source, self.binding.as_deref())
                }
                _ => Err(CHANGED.into()),
            };
        };
        let verb = match edit {
            KeyEdit::Use if self.binding.is_some() => "use",
            KeyEdit::Remove if self.binding.is_some() => "rm",
            KeyEdit::Paste { .. } => "set",
            KeyEdit::Import { .. } if key_id == "new" => "set",
            _ => return Err(CHANGED.into()),
        };
        let mut call = host.invocation(&[
            "usage-key",
            "--multi",
            verb,
            &self.source,
            "--key",
            key_id,
            "--revision",
            &host.revision,
        ]);
        if let Some(marker) = &self.binding {
            call.args.extend(["--expect".into(), marker.clone()]);
        }
        match edit {
            KeyEdit::Paste { key, label } => {
                call.args.push("--json".into());
                call.stdin = Some(
                    json!({"api_key":key,"label":label})
                        .to_string()
                        .into_bytes(),
                );
            }
            KeyEdit::Import {
                account,
                credential,
                label,
            } => {
                call.args.extend([
                    "--from-account".into(),
                    account.into(),
                    "--expect-account".into(),
                    credential.into(),
                    "--label".into(),
                    label.into(),
                ]);
            }
            _ => {}
        }
        Ok(call)
    }
    pub fn execute(&self, host: &Host, hgs: &Path, edit: KeyEdit<'_>) -> Result<Value, String> {
        let catalog = host.fresh(hgs)?;
        let call = self.call(host, &catalog, edit)?;
        run_catalog(hgs, &call)
    }
}

pub fn valid_label(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && s.chars().count() <= 160 && !s.chars().any(char::is_control)
}
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && s.as_bytes()[0].is_ascii_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_keeps_physical_identity_and_revision_and_validates_inputs() {
        let h = Host::capture(
            ComputerId("studio".into()),
            "11111111-1111-4111-8111-111111111111".into(),
            &json!({"revision":"r1","profiles":[]}),
        )
        .unwrap();
        assert_eq!(
            h.call("login", "example").args,
            [
                "@studio",
                "--expect-machine",
                "11111111-1111-4111-8111-111111111111",
                "account",
                "login",
                "example",
                "--revision",
                "r1"
            ]
        );
        assert!(h.verify(&json!({"revision":"r2"})).is_err());
        assert!(h.terminal_call("login", "example").is_err());
        let mut supported = h.clone();
        supported.setup_revision = true;
        assert!(supported.terminal_call("login", "example").is_ok());
        assert!(valid_label(" Work "));
        assert!(!valid_label("bad\nname"));
        assert!(valid_id("codex-example"));
        assert!(!valid_id("--other"));
    }

    #[test]
    fn bind_and_ollama_calls_keep_the_exact_hgs_shape() {
        let h = Host::capture(
            ComputerId("studio".into()),
            "11111111-1111-4111-8111-111111111111".into(),
            &json!({"revision":"r1","profiles":[]}),
        )
        .unwrap();
        let request = json!({"schema_version":1,"request_id":"r","name":"opencode/p/s",
            "conversation_id":"ses_1","directory":"/work/p","agent_home":"/home/user","preview":true});
        let bind = h.bind_call(&request);
        assert_eq!(bind.args[3..], ["account", "bind-existing", "native-opencode", "--json"]);
        assert_eq!(bind.stdin.as_deref(), Some(request.to_string().as_bytes()));
        assert_eq!(bind.timeout.as_secs(), 60);
        let ollama = h.create_ollama_call("claude-ollama-x", "Local", "qwen3:30b", "http://127.0.0.1:11434", 32768, "ollama serve");
        assert_eq!(ollama.args[3..], ["account", "add", "claude-ollama-x", "--revision", "r1",
            "--provider", "claude", "--label", "Local", "--ollama", "qwen3:30b",
            "--endpoint", "http://127.0.0.1:11434", "--context", "32768", "--prepare", "ollama serve"]);
    }
    #[test]
    fn keyed_calls_pin_the_key_and_cannot_fall_back_to_an_old_writer() {
        let row = |id: &str, cred: &str| json!({"id":"zai","key_saved":true,"key_id":id,"opencode":id=="legacy","key_count":2,"usage_binding":{"source":"zai","credential":cred}});
        let mut catalog = json!({"profiles":[],"revision":"r1","subscriptions":[row("legacy","7777aaaa3333ffff"),row("aaaabbbbcccc","aaaa1111bbbb2222")]});
        let host = Host::capture(
            ComputerId("studio".into()),
            "11111111-1111-4111-8111-111111111111".into(),
            &catalog,
        )
        .unwrap();
        let target = UsageKeyTarget::capture(&host, &catalog, "zai", Some("aaaabbbbcccc")).unwrap();
        for edit in [
            KeyEdit::Use,
            KeyEdit::Remove,
            KeyEdit::Paste {
                key: "fixture-secret",
                label: "Second",
            },
        ] {
            let call = target.call(&host, &catalog, edit).unwrap();
            assert!(call.args.iter().any(|a| a == "--multi"));
            assert!(call.args.windows(2).any(|a| a == ["--key", "aaaabbbbcccc"]));
            assert!(call
                .args
                .windows(2)
                .any(|a| a == ["--expect", "aaaa1111bbbb2222"]));
            assert!(!call.args.join(" ").contains("fixture-secret"));
        }
        let add = UsageKeyTarget::capture(&host, &catalog, "zai", Some("new")).unwrap();
        let import = add
            .call(
                &host,
                &catalog,
                KeyEdit::Import {
                    account: "profile",
                    credential: "8888bbbb7777cccc",
                    label: "Second",
                },
            )
            .unwrap();
        assert!(import.stdin.is_none());
        assert!(import
            .args
            .windows(2)
            .any(|a| a == ["--from-account", "profile"]));
        catalog["subscriptions"][0]["usage_binding"]["credential"] = json!("bbbb0000aaaa1111");
        assert!(target.verify(&host, &catalog).is_ok());
        catalog["subscriptions"][1]["usage_binding"]["credential"] = json!("bbbb0000aaaa1111");
        assert!(target.verify(&host, &catalog).is_err());
        catalog["subscriptions"] = json!([{"id":"zai","key_saved":false}]);
        assert!(add.verify(&host, &catalog).is_err());
    }

    #[test]
    fn usage_key_calls_carry_the_key_on_stdin_under_the_catalog_revision() {
        let host = Host::capture(ComputerId("studio".into()), "11111111-1111-4111-8111-111111111111".into(),
            &json!({"revision":"r1","profiles":[],"subscriptions":[{"id":"zai","key_saved":false}]})).unwrap();
        let call = host
            .usage_key_call(
                &json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":false}]}),
                "zai",
                "Work",
                "fixture-secret",
                None,
            )
            .unwrap();
        assert_eq!(
            call.args,
            [
                "@studio",
                "--expect-machine",
                "11111111-1111-4111-8111-111111111111",
                "account",
                "usage-key",
                "set",
                "zai",
                "--json",
                "--revision",
                "r1"
            ]
        );
        assert_eq!(
            call.stdin,
            Some(br#"{"api_key":"fixture-secret","label":"Work"}"#.to_vec()),
            "stdin is bytes: the JSON object, `api_key` first"
        );
        assert!(!call.args.concat().contains("fixture-secret"));
        let binding = Some("7777aaaa3333ffff");
        let stale = json!({"revision":"r2","subscriptions":[{"id":"zai","key_saved":true,"usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"}}]});
        assert_eq!(
            host.usage_key_call(&stale, "zai", "", "fixture-secret", binding)
                .unwrap_err(),
            CHANGED
        );
        let saved = json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":true,"usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"}}]});
        assert_eq!(
            host.usage_key_call(&saved, "zai", "", "fixture-secret", None)
                .unwrap_err(),
            CHANGED,
            "Add needs a row without a key"
        );
        assert!(
            host.usage_key_call(&saved, "zai", "", "fixture-secret", binding)
                .is_ok(),
            "Replace needs a row with the key the dialog saw"
        );
        assert_eq!(
            host.remove_usage_key_call(&json!({"revision":"r1","profiles":[]}), "zai", binding)
                .unwrap_err(),
            "Update hgs on this machine to manage usage keys."
        );
        // Ruling D2-P40: a missing row, a duplicated row and a row whose
        // `key_saved` is not a boolean all changed meanwhile. Both builders
        // refuse each with the row check, before any key is in an `Invocation`.
        let refused = |catalog: &Value| {
            for binding in [None, binding] {
                assert_eq!(
                    host.usage_key_call(catalog, "zai", "", "fixture-secret", binding)
                        .map(|_| ()),
                    Err(CHANGED.to_owned()),
                    "{catalog}, binding {binding:?}"
                );
                assert_eq!(
                    host.remove_usage_key_call(catalog, "zai", binding)
                        .map(|_| ()),
                    Err(CHANGED.to_owned()),
                    "{catalog}, binding {binding:?}"
                );
            }
        };
        refused(&json!({"revision":"r1","subscriptions":[{"id":"other","key_saved":false}]}));
        refused(
            &json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":false},{"id":"zai","key_saved":true}]}),
        );
        refused(&json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":"true"}]}));
        let remove = host.remove_usage_key_call(&saved, "zai", binding).unwrap();
        assert_eq!(
            &remove.args[remove.args.len() - 5..],
            ["usage-key", "rm", "zai", "--revision", "r1"]
        );
        assert_eq!(remove.stdin, None);
    }
    #[test]
    fn a_key_replaced_since_the_dialog_is_never_overwritten_or_removed() {
        let host = Host::capture(
            ComputerId("studio".into()),
            "11111111-1111-4111-8111-111111111111".into(),
            &json!({"revision":"r1","profiles":[],"subscriptions":[{"id":"zai","key_saved":false}]}),
        )
        .unwrap();
        // Ruling D2-P47: the dialog pinned the key whose marker is
        // 7777aaaa3333ffff; a terminal replaced it before the save, and a key
        // edit never moves the catalog revision. Only the row tells.
        let replaced = json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":true,"label":"Terminal",
            "usage_binding":{"source":"zai","credential":"ffff2222bbbb1111"}}]});
        let pinned = Some("7777aaaa3333ffff");
        assert_eq!(
            host.usage_key_call(&replaced, "zai", "Work", "fixture-secret", pinned)
                .map(|_| ()),
            Err(CHANGED.to_owned()),
            "a replaced key is never overwritten"
        );
        assert_eq!(
            host.remove_usage_key_call(&replaced, "zai", pinned)
                .map(|_| ()),
            Err(CHANGED.to_owned()),
            "a replaced key is never removed"
        );
        // An Add is pinned to no key at all, a Remove to one.
        assert_eq!(
            host.usage_key_call(&replaced, "zai", "Work", "fixture-secret", None)
                .map(|_| ()),
            Err(CHANGED.to_owned()),
            "an Add never overwrites a key saved since the dialog"
        );
        let keyless = json!({"revision":"r1","subscriptions":[{"id":"zai","key_saved":false}]});
        assert_eq!(
            host.remove_usage_key_call(&keyless, "zai", None)
                .map(|_| ()),
            Err(CHANGED.to_owned()),
            "a Remove is always pinned to a saved key"
        );
    }
    #[test]
    fn usage_key_marker_reads_the_saved_key_s_credential() {
        let host = ComputerId("studio".into());
        let marker = |rows: Value| {
            usage_key_marker(&host, &json!({"revision":"r1","subscriptions":rows}), "zai")
        };
        assert_eq!(
            marker(json!([{"id":"zai","key_saved":false}])),
            Ok(None),
            "a row without a key pins no marker"
        );
        assert_eq!(
            marker(json!([{"id":"zai","key_saved":true,
                "usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"}}])),
            Ok(Some("7777aaaa3333ffff".to_owned())),
            "the top-level marker names the saved key"
        );
        // A listing of an older hgs names the key in its cached snapshot only.
        assert_eq!(
            marker(
                json!([{"id":"zai","key_saved":true,"usage":{"usage_binding":{"source":"zai","credential":"7777aaaa3333ffff"}}}])
            ),
            Ok(Some("7777aaaa3333ffff".to_owned())),
            "the snapshot's marker is the fallback"
        );
        for changed in [
            // Ruling D2-P35: a present-but-invalid marker reads "none", and
            // the snapshot's marker is no fallback to it.
            json!([{"id":"zai","key_saved":true,"usage_binding":{"credential":"none"},
                "usage":{"usage_binding":{"credential":"7777aaaa3333ffff"}}}]),
            json!([{"id":"zai","key_saved":true,"usage_binding":{"credential":"fedcba98"}}]),
            json!([{"id":"zai","key_saved":true}]),
            json!([{"id":"zai","key_saved":"true"}]),
            json!([{"id":"other","key_saved":true,"usage_binding":{"credential":"7777aaaa3333ffff"}}]),
            json!([{"id":"zai","key_saved":false},{"id":"zai","key_saved":true,"usage_binding":{"credential":"7777aaaa3333ffff"}}]),
        ] {
            assert_eq!(
                marker(changed.clone()),
                Err(CHANGED.to_owned()),
                "a saved row that names no valid credential, or no unique row: {changed}"
            );
        }
        assert_eq!(
            usage_key_marker(&host, &json!({"revision":"r1","profiles":[]}), "zai").map(|_| ()),
            Err("Update hgs on this machine to manage usage keys.".to_owned()),
            "a listing without `subscriptions` needs an hgs update"
        );
    }
}

