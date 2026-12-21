use super::*;
use serde_json::{json, Map};

mod pairing;
pub(crate) mod team;
pub(crate) mod enrollment;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    project_id: String,
    folder_id: String,
    machine_id: Uuid,
}

struct DirectoryBinding {
    label: String,
    catalog_path: PathBuf,
    path: PathBuf,
    identity: DirectoryId,
}

impl Binding {
    fn verify(&self, config: &Config) -> Decision<DirectoryBinding> {
        if !field(&self.project_id, 128) || !field(&self.folder_id, 256) || self.machine_id.is_nil()
        {
            return Err(Refusal::InvalidRequest);
        }
        let (label, path) = swarm::project_tool_desktop_folder(
            config,
            &self.project_id,
            &self.folder_id,
            &self.machine_id.to_string(),
        )
        .map_err(|error| {
            if swarm::catalog_busy(&error) {
                Refusal::CatalogBusy
            } else {
                Refusal::WrongProject
            }
        })?;
        let catalog_path = path;
        let path = directory(&catalog_path)?;
        let identity = DirectoryId::read(&path)?;
        Ok(DirectoryBinding {
            label,
            catalog_path,
            path,
            identity,
        })
    }

    fn existing(&self, config: &Config, checkout: &DirectoryBinding) -> Decision<Option<Stored>> {
        let stored = load(config, &self.project_id)?;
        self.check_stored(checkout, stored.as_ref())?;
        Ok(stored)
    }

    fn check_stored(&self, checkout: &DirectoryBinding, stored: Option<&Stored>) -> Decision<()> {
        if stored.is_some_and(|row| {
            row.machine_id != self.machine_id
                || row.checkout_id != checkout.identity
                || row.profile.checkout != checkout.path
        }) {
            return Err(Refusal::WrongProject);
        }
        Ok(())
    }

    fn check_review(
        &self,
        config: &Config,
        reviewed: &DirectoryBinding,
        current: Option<&Stored>,
        revision: Option<Uuid>,
    ) -> Decision<()> {
        let latest = self.verify(config)?;
        if latest.path != reviewed.path || latest.identity != reviewed.identity
            || latest.catalog_path != reviewed.catalog_path {
            return Err(Refusal::WrongProject);
        }
        self.check_stored(&latest, current)?;
        if current.and_then(|row| row.registry_revision) != revision {
            return Err(Refusal::FileConflict);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    binding: Binding,
    action: Action,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Collection {
    Folder,
    Mcp,
    Job,
    Application,
}

impl Collection {
    fn field(self) -> &'static str {
        match self {
            Self::Folder => "extra_roots",
            Self::Mcp => "mcp",
            Self::Job => "cli",
            Self::Application => "applications",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Show,
    Create,
    EditApplication {
        revision: Uuid,
        name: String,
    },
    Set {
        revision: Uuid,
        collection: Collection,
        name: String,
        definition: Value,
    },
    Remove {
        revision: Uuid,
        collection: Collection,
        name: String,
    },
    ReviewImport {
        profile: Value,
    },
    Import {
        revision: Option<Uuid>,
        profile: Value,
    },
    Pair {
        revision: Uuid,
        peer: pairing::Peer,
    },
    CancelPair {
        revision: Uuid,
        peer: pairing::Peer,
        attempt: Option<Uuid>,
    },
    Worktrees {
        revision: Uuid,
    },
    ReviewGrant {
        revision: Uuid,
        session: pairing::Run,
        worktree: Option<String>,
    },
    Grant {
        revision: Uuid,
        session: pairing::Run,
        worktree: Option<String>,
        worktree_review: Option<String>,
    },
    Revoke {
        revision: Uuid,
        session: Access,
    },
}

fn safe_profile(stored: &Stored) -> Value {
    let profile = &stored.profile;
    let folders = std::iter::once((PRIMARY, &profile.primary_root))
        .chain(
            profile
                .extra_roots
                .iter()
                .map(|(name, path)| (name.as_str(), path)),
        )
        .filter(|(name, _)| stored.root_ids.contains_key(*name))
        .map(|(name, path)| {
            json!({
                "name": name, "path": path,
                "permissions": profile.file_access.get(name),
                "shared_with_worktrees": stored.workspace_rules.shared_roots.contains(name),
            })
        })
        .collect::<Vec<_>>();
    let mcp = profile.mcp.iter().map(|(name, server)| {
        let (transport, command, endpoint, private) = match &server.transport {
            McpTransport::Stdio { command, args, env } =>
                ("stdio", command.file_name().and_then(|name| name.to_str()), None, !args.is_empty() || !env.is_empty()),
            McpTransport::Http { url, headers } =>
                ("http", None, endpoint_label(url), !headers.is_empty() || url.contains(['?', '#', '@'])),
        };
        let worktree_http = stored.workspace_rules.http.get(name).map(|rule| match rule {
            workspace::Http::Shared => json!({"mode":"shared"}),
            workspace::Http::Checkout { routes, application } => json!({
                "mode":"checkout","application":application,"configured_routes":routes.len(),
            }),
        });
        json!({"name":name,"root":server.root,"transport":transport,"command":command,"endpoint":endpoint,
               "disabled":server.disabled,"private_options":private,
               "worktree_http":worktree_http,
              "fixed_tool":server.fixed_read.as_ref().map(|read| &read.tool.name)})
    }).collect::<Vec<_>>();
    let jobs = profile
        .cli
        .iter()
        .map(|(name, recipe)| {
            let row = serde_json::to_value(recipe).unwrap_or_default();
            json!({"name":name,"root":recipe.root,"kind":job_kind(&row),
              "script": row["script"].as_str().or_else(|| row["python"]["script"].as_str()),
              "timeout_seconds":row["timeout_seconds"],"artifacts":row["artifacts"],
               "parameters":row["parameters"].as_array().into_iter().flatten()
                  .map(|parameter| json!({"name":parameter["name"],"type":parameter["kind"]["type"]})).collect::<Vec<_>>(),
              "private_options":has_fields(&row, &["args","env","parameters"])})
        })
        .collect::<Vec<_>>();
    let applications = profile.applications.iter().filter(|(name, _)| {
        !stored.unavailable().applications.contains(*name)
    }).map(|(name, app)| {
        let row = serde_json::to_value(app).unwrap_or_default();
        json!({"name":name,"root":app.root,"binding":app.binding,"process_name":app.process_name,
              "mode":row["mode"],"startup_seconds":app.startup_seconds,"script":row["script"],
              "actions":row["actions"],"private_options":has_fields(&row,&["args","env"]) || row["probe"].is_object()})
    }).collect::<Vec<_>>();
    json!({"folders":folders,"mcp":mcp,"jobs":jobs,"applications":applications})
}

fn endpoint_label(url: &str) -> Option<String> {
    let (scheme, body) = url.split_once("://")?;
    let authority = body.split(['/', '?', '#']).next()?;
    (!authority.is_empty() && !authority.contains('@') && matches!(scheme, "https" | "http"))
        .then(|| format!("{scheme}://{authority}"))
}

fn has_fields(row: &Value, fields: &[&str]) -> bool {
    fields.iter().any(|name| {
        row[name].as_array().is_some_and(|items| !items.is_empty())
            || row[name].as_object().is_some_and(|items| !items.is_empty())
    })
}

fn job_kind(row: &Value) -> &str {
    if let Some(mode) = row["python"]["mode"].as_str() {
        mode
    } else if row["script"].is_string() {
        "batch"
    } else {
        "program"
    }
}

fn view(
    config: &Config,
    binding: &Binding,
    checkout: &DirectoryBinding,
    stored: Option<&Stored>,
) -> Decision<Value> {
    let peers = pairing::peers(config, binding, checkout)?;
    let grants: Vec<_> = stored.into_iter().flat_map(Stored::accesses).map(|(session, worktree)| {
        let mut view = json!(session);
        if let Some(worktree) = worktree {
            view["worktree"] = worktree_view(worktree);
        }
        view
    }).collect();
    Ok(
        json!({"binding":binding,"checkout":checkout.path,"project_name":checkout.label,
        "computer":config.host(),"revision":stored.and_then(|row| row.registry_revision),
        "profile":stored.map(safe_profile),"grants":grants,
        "peers":peers,"unavailable":stored.map(Stored::unavailable).filter(|value| !value.is_empty())}),
    )
}

fn worktree_view(worktree: &Checkout) -> Value {
    json!({"checkout":worktree.path(),"owned":worktree.owned()})
}

fn choose_worktree(config: &Config, checkout: &DirectoryBinding, selector: Option<&str>) -> Result<Option<Checkout>, Diagnostic> {
    selector.map(|id| {
        if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()) {
            return Err(Diagnostic::from(Refusal::WorktreeUnverified).field("checkout"));
        }
        state::project_worktrees::select(
            &config.state, &checkout.path, id, Instant::now() + Duration::from_secs(3),
        ).ok_or_else(|| Diagnostic::from(Refusal::WorktreeUnverified).field("checkout"))
    }).transpose()
}

fn permitted(input: &Value, fields: &[&str]) -> Decision<Map<String, Value>> {
    let options = input
        .as_object()
        .filter(|obj| obj.keys().all(|key| fields.contains(&key.as_str())))
        .ok_or(Refusal::InvalidRequest)?;
    Ok(options.clone())
}

fn replace_member(
    config: &Config,
    stored: Stored,
    collection: Collection,
    name: &str,
    mut definition: Option<Value>,
) -> Result<Stored, Diagnostic> {
    if !registration::valid_name(name) && name != PRIMARY {
        return Err(Diagnostic::from(Refusal::InvalidRequest).field("name"));
    }
    let scope_field = match collection {
        Collection::Folder => Some("shared_with_worktrees"),
        Collection::Mcp => Some("worktree_http"),
        _ => None,
    };
    let scope = scope_field.and_then(|field| {
        definition.as_mut()?.as_object_mut()?.remove(field)
    });
    let mut profile =
        serde_json::to_value(&stored.profile).map_err(|_| Refusal::LocalUnavailable)?;
    if matches!(collection, Collection::Folder) {
        if let Some(definition) = definition {
            let mut row = permitted(&definition, &["path", "read", "write", "delete"])?;
            if let Some(path) = row.remove("path") {
                if name == PRIMARY {
                    return Err(Diagnostic::from(Refusal::InvalidRequest).field("path"));
                }
                profile["extra_roots"][name] = path;
            } else if name != PRIMARY && profile["extra_roots"][name].is_null() {
                return Err(Diagnostic::from(Refusal::InvalidRequest).field("path"));
            }
            profile["file_access"][name] = Value::Object(row);
        } else {
            profile["file_access"].as_object_mut().unwrap().remove(name);
            if name != PRIMARY {
                profile["extra_roots"].as_object_mut().unwrap().remove(name);
            }
        }
    } else {
        let members = profile[collection.field()]
            .as_object_mut()
            .ok_or(Refusal::LocalUnavailable)?;
        if let Some(definition) = definition {
            let original = members.get(name).cloned().unwrap_or_else(|| json!({}));
            let row = public_definition(config, collection, original, &definition)?;
            members.insert(name.to_owned(), row);
        } else {
            members.remove(name);
        }
    }
    let profile: Profile = diagnostic::parse(profile)?;
    let mut prepared = profile.prepare_edit(stored.machine_id, stored)?;
    if let Some(setting) = scope {
        let mut rules = prepared.workspace_rules.clone();
        match collection {
            Collection::Folder => match setting.as_bool() {
                Some(true) => { rules.shared_roots.insert(name.into()); }
                Some(false) => { rules.shared_roots.remove(name); }
                None => return Err(Diagnostic::from(Refusal::InvalidRequest).field("shared_with_worktrees")),
            },
            Collection::Mcp => {
                let retain_routes = setting.get("routes").is_none();
                let rule: Option<workspace::Http> = serde_json::from_value(setting)
                    .map_err(|_| Diagnostic::from(Refusal::InvalidRequest).field("worktree_http"))?;
                if let Some(mut rule) = rule {
                    if let (true, workspace::Http::Checkout { routes, .. }, Some(workspace::Http::Checkout { routes: old, .. })) =
                        (retain_routes, &mut rule, rules.http.get(name))
                    {
                        routes.clone_from(old);
                    }
                    rules.http.insert(name.into(), rule);
                } else {
                    rules.http.remove(name);
                }
            }
            _ => unreachable!("only roots and MCP have workspace settings"),
        }
        prepared.set_workspace_rules(rules)?;
    }
    Ok(prepared)
}

fn public_definition(
    config: &Config,
    collection: Collection,
    mut original: Value,
    definition: &Value,
) -> Result<Value, Diagnostic> {
    let invalid = |field| Diagnostic::from(Refusal::InvalidRequest).field(field);
    let mut row = match collection {
        Collection::Folder => unreachable!(),
        Collection::Mcp => permitted(definition, &["root", "disabled", "transport"])?,
        Collection::Job => permitted(
            definition,
            &[
                "root",
                "executable",
                "script",
                "python",
                "timeout_seconds",
                "artifacts",
                "args",
                "parameters",
            ],
        )?,
        Collection::Application => permitted(
            definition,
            &[
                "root",
                "executable",
                "script",
                "binding",
                "process_name",
                "probe",
                "mode",
                "startup_seconds",
                "actions",
                "args",
            ],
        )?,
    };
    if let Some(python) = row.get("python").filter(|value| !value.is_null()) {
        permitted(
            python,
            &["mode", "interpreter", "script", "max_source_bytes"],
        ).map_err(|_| invalid("python"))?;
    }
    if let Some(probe) = row.get("probe").filter(|value| !value.is_null()) {
        permitted(probe, &["executable", "timeout_ms", "args"]).map_err(|_| invalid("probe"))?;
        if probe.get("args").is_none()
            && original["probe"]["executable"] == probe["executable"]
            && original["probe"]["args"].is_array()
        {
            row.get_mut("probe").unwrap()["args"] = original["probe"]["args"].clone();
        }
    }
    if let Some(transport) = row.get("transport") {
        let mut next = permitted(transport, &["kind", "command", "url", "args"])
            .map_err(|_| invalid("transport"))?;
        let kind = transport["kind"].as_str().ok_or_else(|| invalid("transport"))?;
        let field = match kind {
            "stdio" => "command",
            "http" => {
                if transport.get("args").is_some() {
                    return Err(invalid("args"));
                }
                let url = transport["url"].as_str().ok_or_else(|| invalid("transport"))?;
                if endpoint_label(url).is_none() || url.contains(['?', '#', '@']) {
                    return Err(invalid("transport"));
                }
                "url"
            }
            _ => return Err(invalid("transport")),
        };
        if original["transport"]["kind"] == kind && original["transport"][field] == transport[field]
        {
            for private in ["env", "args", "headers"] {
                if let Some(value) = original["transport"].get(private) {
                    next.entry(private).or_insert_with(|| value.clone());
                }
            }
        } else if !original["transport"].is_null() {
            if !original["fixed_read"].is_null() || !original["adapter"].is_null() {
                return Err(invalid("transport"));
            }
            original.as_object_mut().unwrap().remove("overrides");
        }
        row.insert("transport".into(), Value::Object(next));
    }
    if ["executable", "script", "python"]
        .iter()
        .any(|key| row.get(*key).is_some_and(|value| &original[key] != value))
    {
        let stored = original.as_object_mut().ok_or(Refusal::LocalUnavailable)?;
        stored.remove("args");
        stored.remove("env");
    }
    let object = original.as_object_mut().ok_or(Refusal::LocalUnavailable)?;
    for (key, value) in row {
        if value.is_null() {
            object.remove(&key);
        } else {
            object.insert(key, value);
        }
    }
    if matches!(collection, Collection::Application) {
        #[cfg(windows)]
        if object.get("mode").is_some_and(|mode| mode == "interactive") {
            object.insert(
                "desktop_sid".into(),
                json!(crate::host::token::user_sid().map_err(|_| Refusal::LocalUnavailable)?),
            );
        } else {
            object.remove("desktop_sid");
        }
    }
    let _ = config;
    Ok(original)
}

fn owner(config: &Config, request: Operation) -> Result<Value, Diagnostic> {
    let binding = request.binding;
    let checkout_error = |reason| match reason {
        Refusal::WrongProject => Diagnostic::from(Refusal::CheckoutMismatch).field("checkout"),
        Refusal::FileConflict => Diagnostic::from(reason).field("revision"),
        Refusal::InvalidRequest => Diagnostic::from(reason).field("binding"),
        _ => Diagnostic::from(reason),
    };
    let checkout = binding.verify(config).map_err(checkout_error)?;
    let selected = binding.existing(config, &checkout).map_err(checkout_error)?;
    let revision = selected.as_ref().and_then(|row| row.registry_revision);
    let save = |reviewed, update: &dyn Fn(Option<Stored>) -> Result<Stored, Diagnostic>| {
        change_checked(config, &binding.project_id, |current| {
            binding.check_review(config, &checkout, current.as_ref(), reviewed).map_err(checkout_error)?;
            update(current)
        })
    };
    let validate_import = |mut value: Value| -> Result<(Profile, workspace::Rules), Diagnostic> {
        let project = value["project_id"].as_str()
            .ok_or_else(|| Diagnostic::from(Refusal::InvalidRequest).field("project_id"))?;
        if project != binding.project_id {
            return Err(Diagnostic::from(Refusal::CheckoutMismatch).field("project_id"));
        }
        let path = value["checkout"].as_str()
            .ok_or_else(|| Diagnostic::from(Refusal::InvalidRequest).field("checkout"))?;
        if directory(Path::new(path)).map_err(checkout_error)? != checkout.path {
            return Err(Diagnostic::from(Refusal::CheckoutMismatch).field("checkout"));
        }
        let rules = workspace::take_import(&mut value)?;
        Ok((diagnostic::parse(value)?, rules))
    };
    let updated = match request.action {
        Action::Show => return Ok(view(config, &binding, &checkout, selected.as_ref())?),
        Action::EditApplication { revision, name } => {
            binding.check_review(config, &checkout, selected.as_ref(), Some(revision))
                .map_err(checkout_error)?;
            let app = selected.as_ref()
                .filter(|_| registration::valid_name(&name))
                .and_then(|stored| stored.profile.applications.get(&name))
                .ok_or_else(|| Diagnostic::from(Refusal::InvalidRequest)
                    .member("applications", &name).field("name"))?;
            return Ok(json!({"args":app.launcher_arguments()}));
        }
        Action::Create => change_checked(config, &binding.project_id, |current| {
            binding.check_review(config, &checkout, current.as_ref(), None).map_err(checkout_error)?;
            if current.is_some() {
                return Err(Refusal::FileConflict.into());
            }
            let profile: Profile = diagnostic::parse(
                json!({"project_id":binding.project_id,"checkout":checkout.path,"primary_root":checkout.path}),
            )?;
            profile.prepare_checked(binding.machine_id, None)
        })?,
        Action::Set {
            revision,
            collection,
            name,
            definition,
        } => save(Some(revision), &|current| {
            let stored = current.ok_or(Refusal::WrongProject)?;
            replace_member(config, stored, collection, &name, Some(definition.clone()))
                .map_err(|error| error.member(collection.field(), &name).field("definition"))
        })?,
        Action::Remove {
            revision,
            collection,
            name,
        } => save(Some(revision), &|current| {
            let stored = current.ok_or(Refusal::WrongProject)?;
            replace_member(config, stored, collection, &name, None)
        })?,
        Action::ReviewImport { profile } => {
            let (profile, rules) = validate_import(profile)?;
            let mut prepared = profile.prepare_checked(binding.machine_id, None)?;
            prepared.set_workspace_rules(rules)?;
            return Ok(
                json!({"expected_revision":revision,"preview":view(config,&binding,&checkout,Some(&prepared))?}),
            );
        }
        Action::Import { revision, profile } => {
            let (profile, rules) = validate_import(profile)?;
            change_checked(config, &binding.project_id, |current| {
                binding.check_review(config, &checkout, current.as_ref(), revision).map_err(checkout_error)?;
                let mut prepared = profile.prepare_checked(binding.machine_id, current)?;
                prepared.set_workspace_rules(rules)?;
                Ok(prepared)
            })?
        }
        Action::Pair { revision, peer } => {
            let stored = selected.ok_or(Refusal::WrongProject)?;
            binding.check_review(config, &checkout, Some(&stored), Some(revision)).map_err(checkout_error)?;
            let ssh = crate::project_tool::setup::ssh_pairing(config, &binding.project_id);
            let pending = pair(config, &binding, &checkout, &peer, ssh).map_err(|reason| {
                Diagnostic::from(reason).field(if reason == Refusal::LegacyPairRootConflict { "checkout" } else { "peer" })
            })?;
            let mut result = view(config, &binding, &checkout, Some(&stored))?;
            if let Some(pending) = pending {
                result["pending_pairing"] = json!(pending);
            }
            return Ok(result);
        }
        Action::CancelPair { revision, peer, attempt } => {
            binding.check_review(config, &checkout, selected.as_ref(), Some(revision)).map_err(checkout_error)?;
            enrollment::cancel(config, &binding, &peer, attempt)?;
            return Ok(view(config, &binding, &checkout, selected.as_ref())?);
        }
        Action::Worktrees { revision } => {
            let stored = selected.ok_or(Refusal::WrongProject)?;
            binding.check_review(config, &checkout, Some(&stored), Some(revision)).map_err(checkout_error)?;
            let choices = state::project_worktrees::choices(&checkout.path, Instant::now() + Duration::from_secs(3));
            return Ok(json!({"worktrees":choices}));
        }
        Action::ReviewGrant { revision, session, worktree } => {
            let mut stored = selected.ok_or(Refusal::WrongProject)?;
            binding.check_review(config, &checkout, Some(&stored), Some(revision)).map_err(checkout_error)?;
            let exact = pairing::verify_run(config, &binding, &checkout, &session)
                .map_err(|reason| Diagnostic::from(reason).field("session"))?;
            let mut review = json!({"session":exact});
            if let Some(worktree) = choose_worktree(config, &checkout, worktree.as_deref())? {
                review["worktree"] = worktree_view(&worktree);
                review["worktree_review"] = json!(worktree.review_id().ok_or(Refusal::WorktreeUnverified)?);
                let (device, inode) = worktree.directory_id();
                workspace::apply(&mut stored, worktree.path(), DirectoryId { device, inode },
                    Instant::now() + Duration::from_secs(3))?;
            }
            review["view"] = view(config,&binding,&checkout,Some(&stored))?;
            return Ok(review);
        }
        Action::Grant { revision, session, worktree, worktree_review } => {
            if selected.as_ref().and_then(|row| row.registry_revision) != Some(revision) {
                return Err(Refusal::FileConflict.into());
            }
            let exact = pairing::verify_run(config, &binding, &checkout, &session)
                .map_err(|reason| Diagnostic::from(reason).field("session"))?;
            change_checked(config, &binding.project_id, |current| {
                binding.check_review(config, &checkout, current.as_ref(), Some(revision)).map_err(checkout_error)?;
                let mut stored = current.ok_or(Refusal::WrongProject)?;
                let chosen = choose_worktree(config, &checkout, worktree.as_deref())?;
                let verified = chosen.as_ref().and_then(Checkout::review_id);
                if verified != worktree_review || chosen.is_some() != verified.is_some() {
                    return Err(Diagnostic::from(Refusal::WorktreeUnverified).field("checkout"));
                }
                apply_access(config, &binding.project_id, &mut stored, exact, chosen)
                    .map_err(|reason| Diagnostic::from(reason).field("session"))?;
                Ok(stored)
            })?
        }
        Action::Revoke { revision, session } => change_checked(config, &binding.project_id, |current| {
            binding.check_review(config, &checkout, current.as_ref(), Some(revision)).map_err(checkout_error)?;
            let mut stored = current.ok_or(Refusal::WrongProject)?;
            stored.grants.retain(|old| old != &session);
            stored.scoped_grants.retain(|old| old.session != session);
            Ok(stored)
        })?,
    };
    Ok(view(config, &binding, &checkout, Some(&updated))?)
}

/// WhiteWh fork (docs/fork-project-panel.md): pairs with `peer`; over the
/// verified SSH connection when the project allows it (no code to type).
fn pair(config: &Config, binding: &Binding, checkout: &DirectoryBinding, peer: &pairing::Peer, ssh: bool)
    -> Decision<Option<enrollment::Prompt>> {
    let pending = pairing::bind(config, binding, checkout, peer)?;
    let prompt = match pending {
        Some(prompt) if ssh => prompt,
        other => return Ok(other),
    };
    pairing::approve_remote(config, peer, binding, &prompt)?;
    pairing::bind(config, binding, checkout, peer)
}

/// WhiteWh fork: `hgs project setup connect`: the project's profile for its
/// folder here (the whole folder, created when missing) and the pairing with
/// `alias`. The reply says whether the computers are paired, or carries the
/// code the person enters on the other desktop.
pub(in crate::project_tool) fn connect(
    config: &Config, project: &str, folder_id: &str, machine_id: Uuid, alias: &str, ssh: bool,
) -> Decision<Value> {
    let binding = Binding { project_id: project.to_owned(), folder_id: folder_id.to_owned(), machine_id };
    let checkout = binding.verify(config)?;
    let mut created = false;
    if binding.existing(config, &checkout)?.is_none() {
        change_checked(config, &binding.project_id, |current| {
            binding.check_review(config, &checkout, current.as_ref(), None).map_err(Diagnostic::from)?;
            if current.is_some() {
                return Err(Refusal::FileConflict.into());
            }
            let profile: Profile = diagnostic::parse(
                json!({"project_id":binding.project_id,"checkout":checkout.path,"primary_root":checkout.path}),
            )?;
            profile.prepare_checked(binding.machine_id, None)
        }).map_err(|error| error.reason)?;
        created = true;
    }
    let peer = pairing::configured(config)?.into_iter().find(|peer| peer.alias == alias).ok_or(Refusal::PeerMismatch)?;
    let paired = pairing::peers(config, &binding, &checkout)?.iter()
        .any(|row| row["alias"] == alias && row["paired"] == true);
    let mut result = json!({"profile": if created { "created" } else { "exists" }, "checkout": checkout.path, "paired": paired});
    if paired {
        return Ok(result);
    }
    match pair(config, &binding, &checkout, &peer, ssh)? {
        None => result["paired"] = json!(true),
        Some(prompt) => {
            result["verification_code"] = json!(prompt.verification_code);
            result["attempt"] = json!(prompt.attempt);
            result["expires_at"] = json!(prompt.expires_at);
        }
    }
    Ok(result)
}

fn owner_reply(
    config: &Config,
    input: &[u8],
    active_desktop: impl FnOnce() -> bool,
) -> Result<Value, (Value, Refusal)> {
    let (operation, result) = if input.len() as u64 > MAX_CONFIGURATION {
        ("request", Err(Diagnostic::limit("request")))
    } else if let Ok(value) = serde_json::from_slice::<Value>(state::without_bom(input)) {
        let operation = ["show", "create", "edit_application", "set", "remove", "pair", "cancel_pair",
            "review_import", "import",
            "worktrees", "review_grant", "grant", "revoke"].into_iter()
            .find(|op| value["action"]["operation"] == *op).unwrap_or("request");
        let result = if matches!(operation, "pair" | "cancel_pair") && !active_desktop() {
            Err(Diagnostic::from(Refusal::PairingDesktopRequired))
        } else {
            diagnostic::parse(value).and_then(|request| owner(config, request))
        };
        (operation, result)
    } else {
        ("request", Err(Diagnostic::from(Refusal::InvalidRequest).field("request")))
    };
    result.map_err(|error| (json!({"project_tools_error": {"operation":operation,"detail":error}}), error.reason))
}

pub(crate) fn command(config: &Config, args: &[String]) -> cli::Result<i32> {
    let [verb, flag] = args else {
        return Err(cli::Error::new(2, "Invalid project tools desktop command"));
    };
    if flag != "--json" || !matches!(verb.as_str(), "owner" | "peer" | "enrollment") {
        return Err(cli::Error::new(2, "Invalid project tools desktop command"));
    }
    owner_terminal(true)?;
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_CONFIGURATION + 1)
        .read_to_end(&mut input)?;
    if verb == "owner" {
        return match owner_reply(config, &input, enrollment::active_desktop) {
            Ok(reply) => { println!("{reply}"); Ok(0) }
            Err((reply, reason)) => { println!("{reply}"); Err(cli::Error::new(2, reason.message())) }
        };
    }
    if verb == "enrollment" {
        let answer = if !enrollment::active_desktop() {
            Err(Refusal::PairingDesktopRequired)
        } else if input.len() as u64 > MAX_CONFIGURATION {
            Err(Refusal::RequestTooLarge)
        } else {
            request(&input).and_then(|request| enrollment::inbox(config, request))
        };
        return match answer {
            Ok(value) => { println!("{value}"); Ok(0) }
            Err(reason) => {
                println!("{}", json!({"project_tools_error":{"operation":"enrollment","detail":{"reason":reason}}}));
                Err(cli::Error::new(2, reason.message()))
            }
        };
    }
    let reply = if input.len() as u64 > MAX_CONFIGURATION {
        Err(Refusal::RequestTooLarge)
    } else {
        request(&input).and_then(|action| match pairing::answer(config, action) {
            Ok(answer) => Ok(answer),
            Err(refusal) => {
                local_machine(config).map(|machine| json!({"machine_id":machine,"refusal":refusal}))
            }
        })
    }
    .map_err(|reason| cli::Error::new(2, reason.message()))?;
    println!("{reply}");
    Ok(0)
}

#[cfg(all(test, windows))]
mod tests;
#[cfg(all(test, windows))]
mod worktree_tests;
#[cfg(all(test, windows))]
mod refresh_tests;
