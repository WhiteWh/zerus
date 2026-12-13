//! Usage-plan key edits on the existing catalog writer: one `subscriptions` row
//! of `account ls`, guarded as every account edit is.
use super::*;
use zerus_client_core::account_actions::setup::{Host, KeyEdit, UsageAccount, UsageKeyTarget};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UsageKeyAction {
    Add,
    Replace,
    Remove,
    Use,
}
pub(super) struct Plan {
    action: UsageKeyAction,
    host: Host,
    machine: String,
    name: String,
    target: UsageKeyTarget,
    accounts: std::collections::BTreeMap<String, String>,
}
#[derive(Debug, Serialize)]
pub struct UsageKeyView {
    handle: String,
    action: UsageKeyAction,
    id: String,
    name: String,
    label: String,
    machine: String,
    accounts: Vec<UsageAccount>,
    key_count: Option<usize>,
    opencode: bool,
}
#[derive(Deserialize)]
pub struct UsageKeyRequest {
    handle: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    account: String,
}
#[derive(Debug, Serialize)]
pub struct UsageKeyResult {
    notices: Vec<Text>,
    subscription: Option<String>,
}

impl Screens {
    fn usage_key_open(
        &self,
        pump: &crate::pump::Pump,
        subscription: &str,
        action: UsageKeyAction,
    ) -> Result<UsageKeyView, String> {
        if !self.0.allowed {
            return Err(REPLAY_NEEDS_HGS.into());
        }
        let _busy = {
            let mut state = self
                .0
                .edits
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.busy {
                return Err(account_actions::UPDATING.into());
            }
            state.busy = true;
            Busy(&self.0.edits)
        };
        // The text shown to the person and the per-key pin must come from
        // the same catalog. Release the hub before any local or remote I/O.
        let mut hub = self.current();
        let view = self.accounts_of(&mut hub);
        let add_target = if action == UsageKeyAction::Add {
            subscription.strip_suffix("\u{1f}new")
        } else {
            None
        };
        let row = view
            .subscriptions
            .iter()
            .find(|s| match add_target {
                Some(target) => {
                    s.key_count.is_some() && format!("{}\u{1f}{}", s.host.0, s.id) == target
                }
                None => s.key == subscription,
            })
            .ok_or(account_actions::CHANGED)?;
        if !row.online {
            return Err(format!("{} is offline.", row.machine));
        }
        let add = action == UsageKeyAction::Add;
        if (add && row.key_saved && add_target.is_none())
            || (!add && !row.key_saved)
            || (action == UsageKeyAction::Use && (row.opencode || row.key_count.unwrap_or(0) < 2))
        {
            return Err(account_actions::CHANGED.into());
        }
        let key_id = row
            .key_count
            .map(|_| if add { "new" } else { row.key_id.as_str() });
        let catalog = hub
            .accounts
            .catalogs
            .get(&row.host)
            .and_then(|s| s.data.clone())
            .ok_or(account_actions::CHANGED)?;
        drop(hub);
        let machine_id = pump
            .machine(&row.host)
            .and_then(|m| m.machine_id)
            .ok_or(account_actions::CHANGED)?;
        let host = Host::capture(row.host.clone(), machine_id, &catalog)?;
        let target = UsageKeyTarget::capture(&host, &catalog, &row.id, key_id)?;
        if key_id.is_none() && row.key_saved != target.has_binding() {
            return Err(account_actions::CHANGED.into());
        }
        let accounts = target.accounts(&host, &self.0.hgs)?;
        let offered = accounts
            .iter()
            .filter(|a| !a.saved)
            .map(|a| (a.id.clone(), a.credential.clone()))
            .collect();
        let name = if !row.label.is_empty() {
            row.label.clone()
        } else if !row.key_hint.is_empty() {
            format!("{} ({})", row.name, row.key_hint)
        } else {
            row.name.clone()
        };
        let handle = uuid::Uuid::new_v4().to_string();
        let shown = UsageKeyView {
            handle: handle.clone(),
            action,
            id: row.id.clone(),
            // Keep the plan visible even for a named key. Include the
            // distinguishing hint only when editing an unnamed saved key.
            name: if !add && row.label.is_empty() {
                name.clone()
            } else {
                row.name.clone()
            },
            label: if add {
                String::new()
            } else {
                row.label.clone()
            },
            accounts,
            key_count: row.key_count,
            opencode: row.opencode,
            machine: row.machine.clone(),
        };
        let mut state = self
            .0
            .edits
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while state.usage_keys.len() >= 8 {
            state.usage_keys.pop_front();
        }
        state.usage_keys.push_back((
            handle,
            Plan {
                action,
                host,
                machine: row.machine.clone(),
                target,
                name,
                accounts: offered,
            },
        ));
        Ok(shown)
    }
    fn usage_key_apply(
        &self,
        pump: &crate::pump::Pump,
        request: UsageKeyRequest,
    ) -> Result<UsageKeyResult, String> {
        let plan = {
            let mut state = self
                .0
                .edits
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.busy {
                return Err(account_actions::UPDATING.into());
            }
            let i = state
                .usage_keys
                .iter()
                .position(|(h, _)| h == &request.handle)
                .ok_or(account_actions::CHANGED)?;
            let (_, plan) = state.usage_keys.remove(i).ok_or(account_actions::CHANGED)?;
            state.busy = true;
            plan
        };
        // The handle is consumed before any effect: no exit, retry or
        // reopened webview can dispatch this plan a second time.
        let _busy = Busy(&self.0.edits);
        if !setup::same_machine(pump, &plan.host) {
            return Err(account_actions::CHANGED.into());
        }
        let key = request.api_key.trim();
        let label = request.label.trim();
        let edit = match plan.action {
            UsageKeyAction::Remove
                if request.api_key.is_empty()
                    && request.account.is_empty()
                    && request.label.is_empty() =>
            {
                KeyEdit::Remove
            }
            UsageKeyAction::Use
                if request.api_key.is_empty()
                    && request.account.is_empty()
                    && request.label.is_empty() =>
            {
                KeyEdit::Use
            }
            UsageKeyAction::Add if request.api_key.is_empty() => KeyEdit::Import {
                account: &request.account,
                credential: plan
                    .accounts
                    .get(&request.account)
                    .ok_or(account_actions::CHANGED)?,
                label,
            },
            UsageKeyAction::Add | UsageKeyAction::Replace
                if request.account.is_empty() && !key.is_empty() =>
            {
                KeyEdit::Paste { key, label }
            }
            _ => return Err(account_actions::CHANGED.into()),
        };
        self.catalog_begin(&plan.host.computer, |catalog| {
            plan.target.verify(&plan.host, catalog)
        })?;
        let execute = || {
            let catalog = plan.target.execute(&plan.host, &self.0.hgs, edit)?;
            let machine = Arg::Verbatim(plan.machine.clone());
            let notice = match plan.action {
                UsageKeyAction::Remove => {
                    zerus_client_core::text!("Subscription key removed from %1.", machine)
                }
                UsageKeyAction::Use => zerus_client_core::text!(
                    "OpenCode sessions on %1 now show limits for %2 by default.",
                    machine,
                    Arg::Verbatim(plan.name)
                ),
                UsageKeyAction::Add | UsageKeyAction::Replace => {
                    zerus_client_core::text!("Subscription key saved on %1.", machine)
                }
            };
            let subscription = if plan.target.key_id.as_deref() == Some("new") {
                let key = catalog["saved_key_id"]
                    .as_str()
                    .ok_or(account_actions::CHANGED)?;
                UsageKeyTarget::capture(&plan.host, &catalog, &plan.target.source, Some(key))?;
                Some(format!(
                    "{}\u{1f}{}\u{1f}{}",
                    plan.host.computer.0, plan.target.source, key
                ))
            } else {
                None
            };
            Ok((
                catalog,
                UsageKeyResult {
                    notices: vec![notice],
                    subscription,
                },
            ))
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(execute))
            .unwrap_or_else(|_| Err(READ_FAILED.into()));
        if result.is_ok() {
            self.lock()
                .session_usage
                .plan_keys_changed(&plan.host.computer);
        }
        self.edit_finish(
            &plan.host.computer,
            result
                .as_ref()
                .map(|(v, _)| v.clone())
                .map_err(Clone::clone),
        );
        result.map(|(_, view)| view)
    }
    fn usage_key_close(&self, handle: String) {
        self.0
            .edits
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .usage_keys
            .retain(|(key, _)| key != &handle);
    }
}
#[cfg(feature = "live")]
#[tauri::command(async)]
pub fn account_usage_key_open(
    state: State<'_, Screens>,
    source: State<'_, crate::commands::AppState>,
    subscription: String,
    action: UsageKeyAction,
) -> Result<UsageKeyView, String> {
    state.usage_key_open(&source.pump(), &subscription, action)
}
#[cfg(feature = "live")]
#[tauri::command(async)]
pub fn account_usage_key_apply(
    state: State<'_, Screens>,
    source: State<'_, crate::commands::AppState>,
    request: UsageKeyRequest,
) -> Result<UsageKeyResult, String> {
    state.usage_key_apply(&source.pump(), request)
}
#[tauri::command]
pub fn account_usage_key_close(state: State<'_, Screens>, handle: String) {
    state.usage_key_close(handle);
}
#[cfg(not(feature = "live"))]
#[tauri::command]
pub fn account_usage_key_open() -> Result<UsageKeyView, String> {
    Err(REPLAY_NEEDS_HGS.into())
}
#[cfg(not(feature = "live"))]
#[tauri::command]
pub fn account_usage_key_apply() -> Result<UsageKeyResult, String> {
    Err(REPLAY_NEEDS_HGS.into())
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    #[cfg(unix)]
    struct Scratch(PathBuf);
    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn fake_hgs() -> (Scratch, PathBuf) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let scratch = Scratch(
            std::env::temp_dir().join(format!("zerus-usage-key-{}-{stamp}", std::process::id())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let hgs = scratch.0.join("hgs");
        // The fake reads beside the link. A symlink avoids writing an
        // executable while another test can fork.
        std::os::unix::fs::symlink(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../core/tests/support/fake_hgs_account_edits.py"),
            &hgs,
        )
        .unwrap();
        (scratch, hgs)
    }

    fn request(handle: String, label: &str, api_key: &str) -> UsageKeyRequest {
        UsageKeyRequest {
            handle,
            label: label.into(),
            api_key: api_key.into(),
            account: String::new(),
        }
    }
    /// The listing's `zai` row, without a key or with one. A saved row carries
    /// its marker at the top level, as the CLI prints it (D2-P32).
    fn with_subscriptions(catalog: &mut Value, saved: bool) {
        catalog["subscriptions"] = serde_json::json!([{"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":saved,"label":if saved {"Work"} else {""},"usage":null}]);
        if saved {
            catalog["subscriptions"][0]["usage_binding"] =
                serde_json::json!({"source":"zai","credential":"7777aaaa3333ffff"});
        }
    }
    fn put(screens: &Screens, computer: &ComputerId, catalog: Value) {
        screens
            .lock()
            .accounts
            .catalogs
            .get_mut(computer)
            .unwrap()
            .data = Some(catalog);
    }

    #[test]
    fn usage_key_edits_follow_the_row_and_share_the_admission() {
        let (screens, pump, binding) = fixture();
        let computer = binding.computer.clone();
        let mut catalog = screens.lock().accounts.catalogs[&computer]
            .data
            .clone()
            .unwrap();
        with_subscriptions(&mut catalog, false);
        put(&screens, &computer, catalog.clone());
        assert_eq!(
            screens
                .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Remove)
                .unwrap_err(),
            account_actions::CHANGED,
            "Review Focus 5: nothing to remove"
        );
        let opened = screens
            .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add)
            .unwrap();
        assert_eq!(
            (
                opened.action,
                opened.label.as_str(),
                opened.machine.as_str()
            ),
            (UsageKeyAction::Add, "", "workstation")
        );
        with_subscriptions(&mut catalog, true);
        put(&screens, &computer, catalog.clone());
        // Meanwhile a key was saved from the terminal: the row has a key and
        // the revision is still r1, so only the closure's row check refuses.
        assert_eq!(
            screens
                .usage_key_apply(&pump, request(opened.handle, "", "fixture-secret"))
                .unwrap_err(),
            account_actions::CHANGED
        );
        let opened = screens
            .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Replace)
            .unwrap();
        // The key was replaced from a terminal in between: the row still has
        // one and the revision did not move, so only its marker tells (D2-P43).
        catalog["subscriptions"][0]["usage_binding"]["credential"] =
            serde_json::json!("ffff2222bbbb1111");
        put(&screens, &computer, catalog);
        assert_eq!(
            screens
                .usage_key_apply(&pump, request(opened.handle, "Work", "fixture-secret"))
                .unwrap_err(),
            account_actions::CHANGED
        );
        assert!(!screens.0.edits.0.lock().unwrap().busy);
        screens.0.edits.0.lock().unwrap().busy = true;
        assert!(
            screens
                .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add)
                .is_err(),
            "one admission with every other edit"
        );
    }

    #[test]
    fn key_dialog_preserves_the_admitted_plan_and_key_name() {
        let (screens, pump, binding) = fixture();
        let mut catalog = screens.lock().accounts.catalogs[&binding.computer]
            .data
            .clone()
            .unwrap();
        with_subscriptions(&mut catalog, true);
        let row = &mut catalog["subscriptions"][0];
        row["id"] = serde_json::json!("example");
        row["name"] = serde_json::json!("Example Pro");
        row["usage_binding"]["source"] = serde_json::json!("example");
        put(&screens, &binding.computer, catalog);
        for action in [UsageKeyAction::Replace, UsageKeyAction::Remove] {
            let view = screens
                .usage_key_open(&pump, "\u{1f}example", action)
                .unwrap();
            assert_eq!(view.id, "example");
            assert_eq!(view.name, "Example Pro");
            assert_eq!(view.label, "Work");
        }
    }

    #[test]
    fn the_plan_queue_keeps_the_last_eight_plans() {
        let (screens, pump, binding) = fixture();
        let mut catalog = screens.lock().accounts.catalogs[&binding.computer]
            .data
            .clone()
            .unwrap();
        with_subscriptions(&mut catalog, false);
        put(&screens, &binding.computer, catalog);

        let handles: Vec<_> = (0..9)
            .map(|_| {
                screens
                    .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add)
                    .unwrap()
                    .handle
            })
            .collect();
        {
            let state = screens.0.edits.0.lock().unwrap();
            let queued: Vec<_> = state.usage_keys.iter().map(|(handle, _)| handle).collect();
            assert_eq!(queued, handles[1..].iter().collect::<Vec<_>>());
        }
        assert_eq!(
            screens
                .usage_key_apply(&pump, request(handles[0].clone(), "", "fixture-secret"))
                .unwrap_err(),
            account_actions::CHANGED,
            "an evicted handle cannot be applied"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_or_foreign_handle_never_starts_a_child() {
        let (scratch, hgs) = fake_hgs();
        let (screens, pump, binding) = super::super::tests::fixture_at(hgs);
        let mut catalog = screens.lock().accounts.catalogs[&binding.computer]
            .data
            .clone()
            .unwrap();
        with_subscriptions(&mut catalog, false);
        put(&screens, &binding.computer, catalog.clone());
        std::fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();

        let opened = screens
            .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add)
            .unwrap();
        screens.usage_key_close(opened.handle.clone());
        assert_eq!(
            screens
                .usage_key_apply(&pump, request(opened.handle, "", "fixture-secret"))
                .unwrap_err(),
            account_actions::CHANGED,
            "a closed handle is refused"
        );
        screens
            .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add)
            .unwrap();
        assert_eq!(
            screens
                .usage_key_apply(&pump, request("other".into(), "", "fixture-secret"))
                .unwrap_err(),
            account_actions::CHANGED,
            "a foreign handle cannot apply the queued plan"
        );
        assert!(
            !scratch.0.join("calls.jsonl").exists(),
            "no child runs for a closed or foreign handle"
        );
    }

    #[cfg(unix)]
    #[test]
    fn usage_key_add_import_use_and_remove_are_pinned_to_the_row() {
        let (scratch, hgs) = fake_hgs();
        let (screens, pump, binding) = super::super::tests::fixture_at(hgs);
        let mut catalog = screens.lock().accounts.catalogs[&binding.computer]
            .data
            .clone()
            .unwrap();
        with_subscriptions(&mut catalog, false);
        catalog["subscriptions"][0]["key_count"] = serde_json::json!(0);
        put(&screens, &binding.computer, catalog.clone());
        let file = scratch.0.join("catalog.json");
        std::fs::write(&file, catalog.to_string()).unwrap();
        let open = |key: &str, action| screens.usage_key_open(&pump, key, action).unwrap();
        let add = || open("\u{1f}zai\u{1f}new", UsageKeyAction::Add);
        for (profile, token) in [
            ("duplicate", ""),
            ("unknown", ""),
            ("managed", "fixture-secret"),
        ] {
            let shown = add();
            assert_eq!(shown.accounts.len(), 2);
            assert!(!serde_json::to_string(&shown)
                .unwrap()
                .contains("credential"));
            let mut input = request(shown.handle, "Managed", token);
            input.account = profile.into();
            assert!(screens.usage_key_apply(&pump, input).is_err());
        }
        let mut input = request(add().handle, "Work", "");
        input.account = "managed".into();
        let first = screens
            .usage_key_apply(&pump, input)
            .unwrap()
            .subscription
            .unwrap();
        let second = screens
            .usage_key_apply(&pump, request(add().handle, "Next", "fixture-secret"))
            .unwrap()
            .subscription
            .unwrap();
        assert_ne!(first, second);
        let apply = |id: &str, action, token| {
            let shown = open(id, action);
            assert!(shown.accounts.is_empty());
            screens
                .usage_key_apply(&pump, request(shown.handle, "", token))
                .unwrap()
        };
        apply(&second, UsageKeyAction::Use, "");
        let read = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(read()["subscriptions"][1]["opencode"], true);
        apply(&second, UsageKeyAction::Replace, "updated-fixture-secret");
        apply(&second, UsageKeyAction::Remove, "");
        assert_eq!(read()["subscriptions"][0]["opencode"], true);
        assert_eq!(read()["subscriptions"][0]["label"], "Work");
        let calls = std::fs::read_to_string(scratch.0.join("calls.jsonl")).unwrap();
        assert!(!calls.contains("fixture-secret") && !calls.contains("synthetic-profile"));
        assert_eq!(calls.matches("--expect\"").count(), 3);
    }

    #[test]
    fn an_older_hgs_is_named_at_apply() {
        let (screens, pump, binding) = fixture();
        let older = screens.lock().accounts.catalogs[&binding.computer]
            .data
            .clone()
            .unwrap();
        let mut catalog = older.clone();
        with_subscriptions(&mut catalog, false);
        put(&screens, &binding.computer, catalog);
        let opened = screens
            .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add)
            .unwrap();
        put(&screens, &binding.computer, older);
        assert_eq!(
            screens
                .usage_key_apply(&pump, request(opened.handle, "", "fixture-secret"))
                .unwrap_err(),
            "Update hgs on this machine to manage usage keys."
        );
        assert!(!screens.0.edits.0.lock().unwrap().busy);
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_key_leaves_the_row_as_it_was() {
        let (scratch, hgs) = fake_hgs();
        let (screens, pump, binding) = super::super::tests::fixture_at(hgs);
        let mut catalog = screens.lock().accounts.catalogs[&binding.computer]
            .data
            .clone()
            .unwrap();
        with_subscriptions(&mut catalog, false);
        put(&screens, &binding.computer, catalog.clone());
        std::fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
        let refuses = scratch.0.join("usage-key-refuses");
        std::fs::write(&refuses, b"").unwrap();

        let add = || {
            let opened = screens
                .usage_key_open(&pump, "\u{1f}zai", UsageKeyAction::Add)
                .unwrap();
            screens.usage_key_apply(&pump, request(opened.handle, "Work", "fixture-secret"))
        };
        let err = add().unwrap_err();
        assert!(err.contains("GLM Coding Plan"), "{err}");
        assert!(!screens.0.edits.0.lock().unwrap().busy);
        let view = screens.accounts(false);
        assert!(!view.subscriptions[0].key_saved);
        assert!(view.subscriptions[0].label.is_empty());
        let log = std::fs::read_to_string(scratch.0.join("calls.jsonl")).unwrap();
        let calls: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(&calls[0].as_array().unwrap()[2..], ["account", "ls"]);
        assert_eq!(
            &calls[1].as_array().unwrap()[2..],
            [
                "account",
                "usage-key",
                "set",
                "zai",
                "--json",
                "--revision",
                "r1"
            ]
        );
        assert!(!log.contains("fixture-secret"));

        std::fs::remove_file(refuses).unwrap();
        add().unwrap();
        let view = screens.accounts(false);
        assert!(view.subscriptions[0].key_saved);
        assert_eq!(view.subscriptions[0].label, "Work");
    }

    #[cfg(unix)]
    #[test]
    fn add_replace_and_remove_call_hgs_once_with_the_key_on_stdin_only() {
        let (scratch, hgs) = fake_hgs();
        let (screens, pump, binding) = super::super::tests::fixture_at(hgs);
        let computer = binding.computer.clone();
        let mut catalog = screens.lock().accounts.catalogs[&computer]
            .data
            .clone()
            .unwrap();
        with_subscriptions(&mut catalog, false);
        put(&screens, &computer, catalog.clone());
        std::fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
        let open = |action| screens.usage_key_open(&pump, "\u{1f}zai", action).unwrap();
        let add = open(UsageKeyAction::Add);
        let result = screens
            .usage_key_apply(&pump, request(add.handle.clone(), "Work", "fixture-secret"))
            .unwrap();
        assert_eq!(result.notices[0].source, "Subscription key saved on %1.");
        assert!(
            screens
                .usage_key_apply(&pump, request(add.handle, "", "fixture-secret"))
                .is_err(),
            "the handle is consumed once"
        );
        let replace = open(UsageKeyAction::Replace);
        screens
            .usage_key_apply(&pump, request(replace.handle.clone(), "", "fixture-secret"))
            .unwrap();
        // The row still has its key, so the row check would pass: only the
        // consumed handle can refuse.
        assert!(
            screens
                .usage_key_apply(&pump, request(replace.handle, "", "fixture-secret"))
                .is_err(),
            "the Replace handle is consumed once"
        );
        let remove = open(UsageKeyAction::Remove);
        assert_eq!(remove.name, "Z.ai GLM Coding Plan");
        let result = screens
            .usage_key_apply(&pump, request(remove.handle.clone(), "", ""))
            .unwrap();
        assert_eq!(
            result.notices[0].source,
            "Subscription key removed from %1."
        );
        assert!(
            !screens
                .0
                .edits
                .0
                .lock()
                .unwrap()
                .usage_keys
                .iter()
                .any(|(handle, _)| handle == &remove.handle),
            "the successful Remove leaves no plan queued under its handle"
        );
        assert!(
            screens
                .usage_key_apply(&pump, request(remove.handle, "", ""))
                .is_err(),
            "the Remove handle is consumed once"
        );
        // The fake logs each whole argv as a JSON array. This computer's argv
        // carries no `@alias`, so `account` is the third word.
        let calls: Vec<Value> = std::fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let tail = |at: usize| calls[at].as_array().unwrap()[2..].to_vec();
        assert_eq!(
            calls.len(),
            6,
            "one fresh read before each edit, and nothing else"
        );
        assert_eq!(
            tail(1),
            [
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
            tail(3),
            [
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
            tail(5),
            ["account", "usage-key", "rm", "zai", "--revision", "r1"]
        );
        assert!(!calls
            .iter()
            .any(|call| call.to_string().contains("fixture-secret")));
        assert!(!screens.accounts(false).subscriptions[0].key_saved);
    }
}
