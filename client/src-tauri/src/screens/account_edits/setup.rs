//! Explicit account setup on the existing catalog writer and terminal backend.
use super::*;
use zerus_client_core::account_actions::setup::{self as policy, Host as HostBinding};
use zerus_client_core::terminal_launch::Launcher;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SetupKind {
    Add,
    Login,
    Install,
    Start,
    Key,
}
pub(super) struct Plan {
    kind: SetupKind,
    hosts: Vec<HostPlan>,
    selected: Option<Binding>,
    label: String,
}
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
struct AgentSetup {
    installed: bool,
    enabled: bool,
    installable: bool,
}

#[derive(Default, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SetupAction {
    #[default]
    Account,
    Install,
    EnablePreview,
}

fn capabilities(catalog: &Value, provider: &str) -> Option<AgentSetup> {
    serde_json::from_value(catalog["agent_setup"][provider].clone()).ok()
}

fn native_only(provider: &str) -> bool {
    matches!(provider, "agy" | "hermes" | "opencode" | "cursor")
}

/// WhiteWh fork (owner, 2026-12-19): an installed DeepSeek Harness whose
/// computer reports a newer reviewed release it can run updates through the
/// same installer.
fn harness_update(m: &zerus_client_core::views::accounts::Profile) -> bool {
    m.provider == "dsh"
        && m.installed
        && m.harness.as_ref().is_some_and(|harness| harness["update"].as_str().is_some_and(|update| !update.is_empty()))
}

fn installable(provider: &str, setup: Option<AgentSetup>) -> bool {
    setup.map_or_else(
        || matches!(provider, "codex" | "claude" | "kimi" | "dsh"),
        |s| s.installable && !s.installed,
    )
}

struct HostPlan {
    binding: HostBinding,
    saved: Vec<Value>,
    providers: Vec<String>,
    agent_setup: BTreeMap<String, AgentSetup>,
    machine: String,
}
#[derive(Clone, Serialize)]
pub struct Saved {
    id: String,
    provider: String,
    label: String,
    installed: bool,
}
#[derive(Clone, Serialize)]
pub struct SetupHost {
    key: String,
    machine: String,
    label: String,
    online: bool,
    providers: Vec<String>,
    agent_setup: BTreeMap<String, AgentSetup>,
    saved: Vec<Saved>,
    listed: Vec<String>,
    deepseek_installed: bool,
}
#[derive(Serialize)]
pub struct SetupView {
    handle: String,
    kind: SetupKind,
    hosts: Vec<SetupHost>,
    host: String,
    provider: String,
    label: String,
}
#[derive(Deserialize)]
pub struct SetupRequest {
    handle: String,
    #[serde(default)]
    action: SetupAction,
    #[serde(default)]
    host: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    saved: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    ollama_model: String,
    #[serde(default)]
    ollama_endpoint: String,
    #[serde(default)]
    ollama_context: u64,
    #[serde(default)]
    ollama_prepare: String,
}

#[derive(Deserialize)]
pub struct BindRequest {
    host: String,
    request_id: String,
    name: String,
    conversation_id: String,
    directory: String,
    #[serde(default)]
    agent_home: String,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    expected_identity: String,
}
#[derive(Serialize)]
pub struct SetupResult {
    notices: Vec<String>,
    errors: Vec<String>,
    profile: Option<String>,
}
pub(super) fn row_evidence(row: &Value) -> Value {
    serde_json::json!({"id":row["id"],"provider":row["provider"],"home":row["home"],"auth_revision":row["auth_revision"]})
}
pub(super) fn same_machine(pump: &crate::pump::Pump, host: &HostBinding) -> bool {
    pump.online(&host.computer.0)
        && pump
            .machine(&host.computer)
            .and_then(|m| m.machine_id)
            .as_deref()
            == Some(&host.machine_id)
}
pub(super) fn setup_terminal(
    dir: &std::path::Path,
    hgs: &std::path::Path,
    args: &[String],
) -> Result<Option<String>, String> {
    let mut terminal = Launcher::new(crate::desk::terminal_settings(dir));
    terminal.open_program(&hgs.to_string_lossy(), args)
}
impl Screens {
    fn setup_open(
        &self,
        pump: &crate::pump::Pump,
        kind: SetupKind,
        account: &str,
        profile: &str,
    ) -> Result<SetupView, String> {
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
        let view = self.accounts(false);
        let selected = if kind == SetupKind::Add {
            None
        } else {
            Some(
                view.accounts
                    .iter()
                    .find(|a| a.key == account)
                    .and_then(|a| a.members.iter().find(|m| m.key == profile))
                    .ok_or(account_actions::CHANGED)?,
            )
        };
        let machines: BTreeMap<_, _> = view
            .hosts
            .iter()
            .map(|h| {
                (
                    h.computer.clone(),
                    pump.machine(&h.computer).and_then(|m| m.machine_id),
                )
            })
            .collect();
        let hub = self.current();
        let mut hosts = Vec::new();
        let mut shown = Vec::new();
        for host in view
            .hosts
            .iter()
            .filter(|h| selected.is_none_or(|s| s.host == h.computer))
            .take(64)
        {
            let Some(catalog) = hub
                .accounts
                .catalogs
                .get(&host.computer)
                .and_then(|s| s.data.as_ref())
            else {
                continue;
            };
            let Some(machine) = machines.get(&host.computer).cloned().flatten() else {
                continue;
            };
            let binding = HostBinding::capture(host.computer.clone(), machine, catalog)?;
            let entry = hub
                .fleet
                .iter()
                .find(|e| e.computer == host.computer)
                .ok_or(account_actions::CHANGED)?;
            let mut agent_setup = BTreeMap::new();
            let mut providers = Vec::new();
            for p in [
                "codex", "claude", "kimi", "dsh", "opencode", "qwen", "agy", "hermes", "cursor",
            ] {
                if !accounts::launchable(entry, p) {
                    continue;
                }
                if let Some(info) = capabilities(catalog, p) {
                    agent_setup.insert(p.to_owned(), info);
                } else if !catalog["agent_setup"].is_null()
                    || (matches!(p, "qwen" | "agy" | "hermes" | "cursor")
                        && !["profiles", "removed_profiles"].iter().any(|field| {
                            catalog[*field].as_array().is_some_and(|rows| {
                                rows.iter().any(|r| {
                                    r["provider"] == p && (p != "agy" || r["agy_terminal"] == true)
                                })
                            })
                        }))
                {
                    // Older hosts offer only actions their catalog already proves.
                    continue;
                }
                providers.push(p.to_owned());
            }
            let saved: Vec<_> = catalog["removed_profiles"]
                .as_array()
                .into_iter()
                .flatten()
                .take(256)
                .collect();
            shown.push(SetupHost {
                key: host.computer.0.clone(),
                machine: host.name.clone(),
                label: host.label.clone(),
                online: host.online,
                providers: providers.clone(),
                agent_setup: agent_setup.clone(),
                saved: saved
                    .iter()
                    .map(|row| {
                        let label = row["label"].as_str().unwrap_or("");
                        let email = row["account_status"]["identity"]["email"]
                            .as_str()
                            .unwrap_or("");
                        Saved {
                            id: row["id"].as_str().unwrap_or("").into(),
                            provider: row["provider"].as_str().unwrap_or("").into(),
                            label: if email.is_empty() || email == label {
                                label.into()
                            } else {
                                format!("{label} ({email})")
                            },
                            installed: row["installed"] == true,
                        }
                    })
                    .collect(),
                listed: catalog["profiles"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r["id"].as_str().map(str::to_owned))
                    .take(256)
                    .collect(),
                deepseek_installed: ["profiles", "removed_profiles"].iter().any(|f| {
                    catalog[*f].as_array().is_some_and(|rows| {
                        rows.iter()
                            .any(|r| r["id"] == "native-dsh" && r["installed"] == true)
                    })
                }),
            });
            hosts.push(HostPlan {
                binding,
                saved: saved.iter().map(|r| row_evidence(r)).collect(),
                providers,
                agent_setup,
                machine: host.name.clone(),
            });
        }
        let captured = if let Some(m) = selected {
            if !m.online {
                return Err(format!("{} is offline.", m.machine));
            }
            let host = hosts.first().ok_or(account_actions::CHANGED)?;
            let catalog = hub
                .accounts
                .catalogs
                .get(&m.host)
                .and_then(|s| s.data.as_ref())
                .ok_or(account_actions::CHANGED)?;
            let b = Binding::capture(
                m.host.clone(),
                host.binding.machine_id.clone(),
                catalog,
                &m.id,
            )?;
            if b.provider != m.provider || b.home != m.home || b.auth_revision != m.auth_revision {
                return Err(account_actions::CHANGED.into());
            }
            match kind {
                SetupKind::Login
                    if !m.installed
                        || !["codex", "claude", "kimi", "qwen", "agy", "hermes", "cursor"]
                            .contains(&m.provider.as_str()) =>
                {
                    return Err("Sign-in is unavailable for this account.".into())
                }
                SetupKind::Install if harness_update(m) => {}
                SetupKind::Install
                    if m.installed
                        || !installable(
                            &m.provider,
                            host.agent_setup.get(&m.provider).copied(),
                        ) =>
                {
                    return Err("An installer is unavailable for this account.".into())
                }
                SetupKind::Start
                    if m.provider != "opencode"
                        || !m.opencode.as_ref().is_some_and(|o| o.stopped) =>
                {
                    return Err(account_actions::CHANGED.into())
                }
                SetupKind::Key if m.provider != "dsh" || !m.installed => {
                    return Err(
                        "Install DeepSeek on this machine before saving its API key.".into(),
                    )
                }
                _ => {}
            }
            Some(b)
        } else {
            None
        };
        drop(hub);
        let handle = uuid::Uuid::new_v4().to_string();
        let label = view
            .accounts
            .iter()
            .find(|a| a.key == account)
            .map(|a| a.label.clone())
            .unwrap_or_default();
        let result = SetupView {
            handle: handle.clone(),
            kind,
            host: selected.map(|m| m.host.0.clone()).unwrap_or_default(),
            provider: selected
                .map(|m| m.provider.clone())
                .unwrap_or_else(|| "codex".into()),
            label: label.clone(),
            hosts: shown,
        };
        let mut state = self
            .0
            .edits
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while state.setups.len() >= 8 {
            state.setups.pop_front();
        }
        state.setups.push_back((
            handle,
            Plan {
                kind,
                hosts,
                selected: captured,
                label,
            },
        ));
        Ok(result)
    }
    fn setup_apply(
        &self,
        pump: &crate::pump::Pump,
        dir: &std::path::Path,
        request: SetupRequest,
    ) -> Result<SetupResult, String> {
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
                .setups
                .iter()
                .position(|(h, _)| h == &request.handle)
                .ok_or(account_actions::CHANGED)?;
            let (_, plan) = state.setups.remove(i).ok_or(account_actions::CHANGED)?;
            state.busy = true;
            plan
        };
        let _busy = Busy(&self.0.edits);
        let host = plan
            .hosts
            .iter()
            .find(|h| {
                h.binding.computer.0
                    == plan
                        .selected
                        .as_ref()
                        .map(|b| b.computer.0.as_str())
                        .unwrap_or(&request.host)
            })
            .ok_or(account_actions::CHANGED)?;
        if !same_machine(pump, &host.binding) {
            return Err(account_actions::CHANGED.into());
        }
        let provider = plan
            .selected
            .as_ref()
            .map(|b| b.provider.as_str())
            .unwrap_or(&request.provider);
        if !host.providers.iter().any(|p| p == provider) {
            return Err(account_actions::CHANGED.into());
        }
        let info = host.agent_setup.get(provider).copied();
        let install = plan.kind == SetupKind::Install || request.action == SetupAction::Install;
        let enable = request.action == SetupAction::EnablePreview;
        if request.action != SetupAction::Account
            && (plan.kind != SetupKind::Add
                || !request.saved.is_empty()
                || !request.api_key.is_empty()
                || !request.label.is_empty())
        {
            return Err(account_actions::CHANGED.into());
        }
        // An update was admitted from the selected member's reviewed release.
        let update = plan.kind == SetupKind::Install && provider == "dsh" && plan.selected.is_some();
        if install
            && !update
            && (!installable(provider, info) || (plan.kind == SetupKind::Add && info.is_none()))
        {
            return Err(account_actions::CHANGED.into());
        }
        if enable
            && (!host.binding.computer.is_local()
                || !matches!(provider, "agy" | "qwen" | "hermes")
                || !info.is_some_and(|s| !s.enabled && s.installed))
        {
            return Err(account_actions::CHANGED.into());
        }
        if !install && !enable && info.is_some_and(|s| !s.enabled || !s.installed) {
            return Err(account_actions::CHANGED.into());
        }
        if install
            || matches!(plan.kind, SetupKind::Login | SetupKind::Start)
            || (plan.kind == SetupKind::Add
                && !enable
                && request.saved.is_empty()
                && provider != "dsh"
                && !native_only(provider))
        {
            host.binding.terminal_call("login", "")?;
        }
        self.catalog_begin(&host.binding.computer, |v| {
            host.binding.verify(v)?;
            if capabilities(v, provider) != info {
                return Err(account_actions::CHANGED.into());
            }
            if let Some(b) = &plan.selected {
                b.verify(v)?;
            }
            Ok(())
        })?;
        let execute = || {
            let mut profile = None;
            let mut notices = Vec::new();
            let mut errors = Vec::new();
            let mut catalog = host.binding.fresh(&self.0.hgs)?;
            if let Some(b) = &plan.selected {
                b.verify(&catalog)?;
            }
            // Install and preview state can change without an accounts revision.
            if capabilities(&catalog, provider) != info {
                return Err(account_actions::CHANGED.into());
            }
            match plan.kind {
                SetupKind::Add if enable => {
                    crate::agy_preview::set_preview(&self.0.hgs, provider, true)?;
                    catalog = host.binding.read(&self.0.hgs)?;
                    if !capabilities(&catalog, provider).is_some_and(|s| s.enabled) {
                        return Err("Refresh Accounts to check the preview state.".into());
                    }
                }
                SetupKind::Add if install => {
                    notices.extend(setup_terminal(
                        dir,
                        &self.0.hgs,
                        &host.binding.terminal_call("install", provider)?.args,
                    )?);
                    notices.push(format!(
                        "Finish installing {} on {}, then refresh Accounts.",
                        accounts::provider_name(provider),
                        host.machine
                    ));
                }
                SetupKind::Add if !request.saved.is_empty() => {
                    let saved = host
                        .saved
                        .iter()
                        .find(|r| r["id"] == request.saved && r["provider"] == provider)
                        .ok_or(account_actions::CHANGED)?;
                    catalog = host.binding.restore(&self.0.hgs, saved)?;
                    profile = Some(format!(
                        "{}\u{1f}{}",
                        host.binding.computer.0, request.saved
                    ));
                    notices.push(format!(
                        "Account added on {} using its saved sign-in.",
                        host.machine
                    ));
                }
                SetupKind::Key => {
                    catalog = host.binding.set_key(
                        &self.0.hgs,
                        Some(&plan.label),
                        request.api_key.trim(),
                    )?;
                    notices.push(format!("DeepSeek API key saved on {}.", host.machine));
                }
                SetupKind::Add if native_only(provider) => {
                    let id = if provider == "cursor" && catalog["defaults"]["cursor"] == "native-grok" {
                        "native-grok".to_owned()
                    } else {
                        format!("native-{provider}")
                    };
                    if !catalog["profiles"].as_array().is_some_and(|rows| {
                        rows.iter().any(|r| {
                            r["id"] == id
                                && r["provider"] == provider
                                && (provider != "agy" || r["agy_terminal"] == true)
                        })
                    }) {
                        return Err(account_actions::CHANGED.into());
                    }
                    profile = Some(format!("{}\u{1f}{id}", host.binding.computer.0));
                }
                SetupKind::Add if provider == "dsh" => {
                    if !policy::valid_label(&request.label) {
                        return Err("Enter an account name.".into());
                    }
                    let installed = ["profiles", "removed_profiles"].iter().any(|f| {
                        catalog[*f].as_array().is_some_and(|rows| {
                            rows.iter()
                                .any(|r| r["id"] == "native-dsh" && r["installed"] == true)
                        })
                    });
                    if installed {
                        catalog = host.binding.set_key(
                            &self.0.hgs,
                            Some(request.label.trim()),
                            request.api_key.trim(),
                        )?;
                        profile = Some(format!("{}\u{1f}native-dsh", host.binding.computer.0));
                        notices.push(format!("DeepSeek API key saved on {}.", host.machine));
                    } else if info.is_some() {
                        return Err(account_actions::CHANGED.into());
                    } else {
                        if let Some(note) = setup_terminal(
                            dir,
                            &self.0.hgs,
                            &host.binding.terminal_call("install", "dsh")?.args,
                        )? {
                            notices.push(note);
                        }
                        notices.push(format!("Finish installing DeepSeek on {}, then refresh Accounts and set its API key.",host.machine));
                    }
                }
                SetupKind::Add if provider == "ollama" => {
                    let id = format!("claude-ollama-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
                    catalog = host.binding.create_ollama(
                        &self.0.hgs,
                        &id,
                        &request.label,
                        &request.ollama_model,
                        &request.ollama_endpoint,
                        request.ollama_context,
                        &request.ollama_prepare,
                    )?;
                    profile = Some(format!("{}\u{1f}{id}", host.binding.computer.0));
                }
                SetupKind::Add => {
                    let id = format!(
                        "{}-{}",
                        provider,
                        &uuid::Uuid::new_v4().simple().to_string()[..10]
                    );
                    catalog = host
                        .binding
                        .create(&self.0.hgs, &id, provider, &request.label)?;
                    profile = Some(format!("{}\u{1f}{id}", host.binding.computer.0));
                    if catalog["profiles"].as_array().is_some_and(|rows| {
                        rows.iter().any(|r| r["id"] == id && r["installed"] == true)
                    }) {
                        let next = HostBinding::capture(
                            host.binding.computer.clone(),
                            host.binding.machine_id.clone(),
                            &catalog,
                        )?;
                        // Creation is confirmed. A terminal failure keeps that catalog;
                        // it never authorizes another add.
                        match setup_terminal(
                            dir,
                            &self.0.hgs,
                            &next.terminal_call("login", &id)?.args,
                        ) {
                            Ok(note) => {
                                notices.extend(note);
                                notices.push(format!("Complete {} sign-in in the terminal on {}, this page updates automatically.",accounts::provider_name(provider),host.machine));
                            }
                            Err(error) => {
                                errors.push(format!("Could not open agent sign-in: {error}"))
                            }
                        }
                    } else {
                        notices.push("Account profile added. Install the agent on that machine, then sign in.".into());
                    }
                }
                SetupKind::Login | SetupKind::Install => {
                    let b = plan.selected.as_ref().ok_or(account_actions::CHANGED)?;
                    let (op, id) = if plan.kind == SetupKind::Login {
                        ("login", b.id.as_str())
                    } else {
                        ("install", provider)
                    };
                    if let Some(note) =
                        setup_terminal(dir, &self.0.hgs, &host.binding.terminal_call(op, id)?.args)?
                    {
                        notices.push(note);
                    }
                    if plan.kind == SetupKind::Login {
                        notices.push(format!("Complete {} sign-in in the terminal on {}, this page updates automatically.",accounts::provider_name(provider),host.machine));
                    }
                }
                SetupKind::Start => {
                    let b = plan.selected.as_ref().ok_or(account_actions::CHANGED)?;
                    catalog = host.binding.start(&self.0.hgs, &b.id)?;
                    notices.push(format!("OpenCode started on {}.", host.machine));
                }
            }
            Ok((
                catalog,
                SetupResult {
                    notices,
                    errors,
                    profile,
                },
            ))
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(execute))
            .unwrap_or_else(|_| Err(READ_FAILED.into()));
        self.edit_finish(
            &host.binding.computer,
            result
                .as_ref()
                .map(|(v, _)| v.clone())
                .map_err(Clone::clone),
        );
        result.map(|(_, view)| view)
    }
}
impl Screens {
    fn bind_existing(
        &self,
        pump: &crate::pump::Pump,
        request: BindRequest,
    ) -> Result<Value, String> {
        let view = self.accounts(false);
        let host = view
            .hosts
            .iter()
            .find(|h| h.computer.0 == request.host)
            .ok_or(account_actions::CHANGED)?;
        if !pump.online(&host.computer.0) {
            return Err(format!("{} is offline.", host.name));
        }
        let hub = self.current();
        let catalog = hub
            .accounts
            .catalogs
            .get(&host.computer)
            .and_then(|s| s.data.as_ref())
            .ok_or(account_actions::CHANGED)?;
        let machine = pump
            .machine(&host.computer)
            .and_then(|m| m.machine_id)
            .ok_or(account_actions::CHANGED)?;
        let binding = HostBinding::capture(host.computer.clone(), machine, catalog)?;
        let mut sent = serde_json::json!({
            "schema_version": 1,
            "request_id": request.request_id,
            "name": request.name,
            "conversation_id": request.conversation_id,
            "directory": request.directory,
            "agent_home": request.agent_home,
            "preview": request.preview,
        });
        if !request.preview {
            sent["expected_identity"] = serde_json::json!(request.expected_identity);
        }
        binding.bind_existing(&self.0.hgs, &sent)
    }

    fn ollama_models(&self, pump: &crate::pump::Pump, host: &str, endpoint: &str) -> Result<Value, String> {
        let view = self.accounts(false);
        let host = view.hosts.iter().find(|h| h.computer.0 == host).ok_or(account_actions::CHANGED)?;
        if !pump.online(&host.computer.0) {
            return Err(format!("{} is offline.", host.name));
        }
        let hub = self.current();
        let catalog = hub
            .accounts
            .catalogs
            .get(&host.computer)
            .and_then(|s| s.data.as_ref())
            .ok_or(account_actions::CHANGED)?;
        let machine = pump.machine(&host.computer).and_then(|m| m.machine_id).ok_or(account_actions::CHANGED)?;
        let binding = HostBinding::capture(host.computer.clone(), machine, catalog)?;
        binding.ollama_models(&self.0.hgs, endpoint)
    }
}

#[cfg(feature = "live")]
#[tauri::command(async)]
pub fn account_setup_open(
    state: State<'_, Screens>,
    source: State<'_, crate::commands::AppState>,
    kind: SetupKind,
    account: String,
    profile: String,
) -> Result<SetupView, String> {
    state.setup_open(&source.pump(), kind, &account, &profile)
}
#[cfg(feature = "live")]
#[tauri::command]
pub async fn account_setup_apply(
    app: tauri::AppHandle,
    state: State<'_, Screens>,
    source: State<'_, crate::commands::AppState>,
    request: SetupRequest,
) -> Result<SetupResult, String> {
    let screens = state.inner().clone();
    let pump = source.pump();
    let dir = crate::data_dir(&app);
    tauri::async_runtime::spawn_blocking(move || screens.setup_apply(&pump, &dir, request))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
pub fn account_setup_close(state: State<'_, Screens>, handle: String) {
    state
        .0
        .edits
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .setups
        .retain(|(h, _)| h != &handle);
}
#[cfg(feature = "live")]
#[tauri::command(async)]
pub fn account_bind_existing(
    state: State<'_, Screens>,
    source: State<'_, crate::commands::AppState>,
    request: BindRequest,
) -> Result<Value, String> {
    state.bind_existing(&source.pump(), request)
}

#[cfg(feature = "live")]
#[tauri::command(async)]
pub fn account_ollama_models(
    state: State<'_, Screens>,
    source: State<'_, crate::commands::AppState>,
    host: String,
    endpoint: String,
) -> Result<Value, String> {
    state.ollama_models(&source.pump(), &host, &endpoint)
}

#[cfg(not(feature = "live"))]
#[tauri::command]
pub fn account_bind_existing() -> Result<Value, String> {
    Err(REPLAY_NEEDS_HGS.into())
}

#[cfg(not(feature = "live"))]
#[tauri::command]
pub fn account_ollama_models() -> Result<Value, String> {
    Err(REPLAY_NEEDS_HGS.into())
}

#[cfg(not(feature = "live"))]
#[tauri::command]
pub fn account_setup_open() -> Result<SetupView, String> {
    Err(REPLAY_NEEDS_HGS.into())
}
#[cfg(not(feature = "live"))]
#[tauri::command]
pub fn account_setup_apply() -> Result<SetupResult, String> {
    Err(REPLAY_NEEDS_HGS.into())
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    fn request(handle: String) -> SetupRequest {
        SetupRequest {
            handle,
            action: SetupAction::Account,
            host: String::new(),
            provider: "codex".into(),
            saved: String::new(),
            label: "Work".into(),
            api_key: String::new(),
            ollama_model: String::new(),
            ollama_endpoint: String::new(),
            ollama_context: 0,
            ollama_prepare: String::new(),
        }
    }
    #[test]
    fn setup_discovery_is_independent_of_profiles_and_rechecks_install_and_preview_state() {
        let (screens, pump, binding) = fixture();
        let change = |provider: &str, installed: bool, enabled: bool| {
            screens
                .lock()
                .accounts
                .catalogs
                .get_mut(&binding.computer)
                .unwrap()
                .data
                .as_mut()
                .unwrap()["agent_setup"][provider] =
                serde_json::json!({"installed":installed,"enabled":enabled,"installable":true});
        };
        for p in [
            "codex", "claude", "kimi", "dsh", "opencode", "qwen", "agy", "hermes", "cursor", "other",
        ] {
            change(p, p != "hermes", !matches!(p, "agy" | "hermes" | "qwen"));
        }
        let opened = screens.setup_open(&pump, SetupKind::Add, "", "").unwrap();
        assert_eq!(
            opened.hosts[0].providers,
            ["codex", "claude", "kimi", "dsh", "opencode", "qwen", "agy", "hermes", "cursor"]
        );
        assert!(!opened.hosts[0].agent_setup["agy"].enabled);
        let mut req = request(opened.handle);
        req.provider = "hermes".into();
        req.label.clear();
        req.action = SetupAction::Install;
        change("hermes", true, false);
        assert!(
            matches!(screens.setup_apply(&pump, std::path::Path::new("unused"), req), Err(msg) if msg == account_actions::CHANGED)
        );
        let opened = screens.setup_open(&pump, SetupKind::Add, "", "").unwrap();
        let mut req = request(opened.handle);
        req.provider = "qwen".into();
        req.label.clear();
        req.action = SetupAction::EnablePreview;
        change("qwen", true, true);
        assert!(
            matches!(screens.setup_apply(&pump, std::path::Path::new("unused"), req), Err(msg) if msg == account_actions::CHANGED)
        );
        assert!(!screens.0.edits.0.lock().unwrap().busy);
    }

    #[cfg(unix)]
    #[test]
    fn enable_refresh_then_view_existing_native_profile_never_creates_or_logs_in() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let hgs = dir.path().join("hgs");
        let before = serde_json::json!({"revision":"r1","setup_revision":true,"profiles":[],
            "agent_setup":{"hermes":{"enabled":false,"installed":true,"installable":true}}});
        let mut after = before.clone();
        after["agent_setup"]["hermes"]["enabled"] = Value::Bool(true);
        after["profiles"] = serde_json::json!([{"id":"native-hermes","provider":"hermes",
            "label":"Hermes Agent","native":true,"installed":true,"home":"/example/home"}]);
        std::fs::write(dir.path().join("catalog"), before.to_string()).unwrap();
        std::fs::write(dir.path().join("enabled"), after.to_string()).unwrap();
        std::fs::write(
            &hgs,
            r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$*" in
  "--expect-machine 11111111-1111-4111-8111-111111111111 account ls") cat catalog ;;
  "preview hermes on --json")
    mv enabled catalog || exit 1
    echo '{"ok":true,"preview":"on"}' ;;
  *) exit 2 ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&hgs, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (screens, pump, binding) = super::super::tests::fixture_at(hgs);
        screens
            .lock()
            .accounts
            .catalogs
            .get_mut(&binding.computer)
            .unwrap()
            .data = Some(before);
        let opened = screens.setup_open(&pump, SetupKind::Add, "", "").unwrap();
        let mut req = request(opened.handle);
        req.provider = "hermes".into();
        req.label.clear();
        req.action = SetupAction::EnablePreview;
        let result = screens.setup_apply(&pump, dir.path(), req).unwrap();
        assert!(result.profile.is_none());
        let next = screens.setup_open(&pump, SetupKind::Add, "", "").unwrap();
        assert!(next.hosts[0].agent_setup["hermes"].enabled);
        assert_eq!(next.hosts[0].listed, ["native-hermes"]);
        let mut req = request(next.handle);
        req.provider = "hermes".into();
        req.label.clear();
        let opened = screens.setup_apply(&pump, dir.path(), req).unwrap();
        assert_eq!(opened.profile.as_deref(), Some("\u{1f}native-hermes"));
    }

    #[test]
    fn add_snapshots_are_bounded_and_an_unoffered_host_consumes_without_io() {
        let (screens, pump, _) = fixture();
        for _ in 0..12 {
            screens.setup_open(&pump, SetupKind::Add, "", "").unwrap();
        }
        assert_eq!(screens.0.edits.0.lock().unwrap().setups.len(), 8);
        let opened = screens.setup_open(&pump, SetupKind::Add, "", "").unwrap();
        assert_eq!(opened.hosts.len(), 1);
        let mut forged = request(opened.handle.clone());
        forged.host = "other".into();
        assert!(screens
            .setup_apply(&pump, std::path::Path::new("unused"), forged)
            .is_err());
        assert!(screens
            .setup_apply(
                &pump,
                std::path::Path::new("unused"),
                request(opened.handle)
            )
            .is_err());
        assert!(!screens.0.edits.0.lock().unwrap().busy);
    }
    #[test]
    fn a_stale_catalog_refuses_before_dispatch_and_releases_admission() {
        let (screens, pump, binding) = fixture();
        let opened = screens.setup_open(&pump, SetupKind::Add, "", "").unwrap();
        screens
            .lock()
            .accounts
            .catalogs
            .get_mut(&binding.computer)
            .unwrap()
            .data
            .as_mut()
            .unwrap()["revision"] = serde_json::json!("r2");
        assert!(screens
            .setup_apply(
                &pump,
                std::path::Path::new("unused"),
                request(opened.handle)
            )
            .is_err());
        assert!(!screens.0.edits.0.lock().unwrap().busy);
    }
    #[test]
    fn setup_and_catalog_edits_share_one_admission_and_validate_action_availability() {
        let (screens, pump, _) = fixture();
        let view = screens.accounts(false);
        let account = &view.accounts[0];
        assert!(
            screens
                .setup_open(
                    &pump,
                    SetupKind::Login,
                    &account.key,
                    &account.members[0].key
                )
                .is_err(),
            "uninstalled agents cannot log in"
        );
        assert!(screens
            .setup_open(
                &pump,
                SetupKind::Install,
                &account.key,
                &account.members[0].key
            )
            .is_ok());
        screens.0.edits.0.lock().unwrap().busy = true;
        assert!(screens.setup_open(&pump, SetupKind::Add, "", "").is_err());
        assert!(screens.0.edits.0.lock().unwrap().busy);
    }
}

