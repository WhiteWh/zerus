//! Project-computer profiles and exact native-run grants. The agent receives
//! only the logical projection of this private local configuration.
use super::*;
use crate::state::project_worktrees::Checkout;
pub(super) mod desktop;
pub(crate) use desktop::enrollment;
use serde_json::json;
use sha2::Digest;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};

const DIRECTORY: &str = "project-capability-profiles";
pub(super) const PRIMARY: &str = "primary";
pub(super) const MAX_TOOLS: usize = 16;
const MAX_GRANTS: usize = 64;

mod diagnostic;
mod storage;
pub(in crate::project_tool) mod workspace;
use diagnostic::Diagnostic;
use storage::{change_checked, load};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    project_id: String,
    checkout: PathBuf,
    primary_root: PathBuf,
    #[serde(default)]
    extra_roots: BTreeMap<String, PathBuf>,
    #[serde(default)]
    file_access: BTreeMap<String, files::Permissions>,
    #[serde(default)]
    mcp: BTreeMap<String, McpServer>,
    #[serde(default)]
    cli: BTreeMap<String, jobs::Recipe>,
    #[serde(default)]
    applications: BTreeMap<String, apps::Profile>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct McpServer {
    pub(super) root: String,
    pub(super) transport: McpTransport,
    #[serde(default)]
    pub(super) disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) overrides: Option<providers::Overrides>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) adapter: Option<providers::Adapter>,
    #[serde(default)]
    fixed_read: Option<FixedRead>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum McpTransport {
    Stdio {
        command: PathBuf,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    #[serde(alias = "streamable_http")]
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FixedRead {
    provider_tool: String,
    tool: registration::Tool,
    allowed_arguments: Value,
    result_fields: Vec<String>,
}

impl McpServer {
    pub(super) fn is_full(&self) -> bool {
        !self.disabled && self.fixed_read.is_none()
    }

    fn registration(&self, project: &Project) -> Option<registration::Registration> {
        if self.disabled {
            return None;
        }
        let McpTransport::Stdio { command, args, env } = &self.transport else {
            return None;
        };
        let read = self.fixed_read.as_ref()?;
        Some(registration::Registration {
            project: project.clone(),
            command: command.clone(),
            args: args.clone(),
            env: env.clone(),
            provider_tool: read.provider_tool.clone(),
            tool: read.tool.clone(),
            allowed_arguments: read.allowed_arguments.clone(),
            result_fields: read.result_fields.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct DirectoryId {
    pub(super) device: u64,
    pub(super) inode: u64,
}

impl DirectoryId {
    pub(super) fn read(path: &Path) -> Decision<Self> {
        let id = platform::file_identity(path).ok_or(Refusal::WrongProject)?;
        Ok(Self {
            device: id.device,
            inode: id.inode,
        })
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Access {
    machine_id: Uuid,
    name: String,
    run_id: String,
}

impl Access {
    fn matches(&self, session: &SessionRef) -> bool {
        self.machine_id == session.machine_id
            && self.name == session.name
            && self.run_id == session.run_id
    }

    fn same_label(&self, other: &Self) -> bool {
        self.machine_id == other.machine_id && self.name == other.name
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ScopedAccess {
    session: Access,
    worktree: Checkout,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stored {
    schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registry_revision: Option<Uuid>,
    machine_id: Uuid,
    profile: Profile,
    checkout_id: DirectoryId,
    root_ids: BTreeMap<String, DirectoryId>,
    grants: Vec<Access>,
    #[serde(skip)]
    scoped_grants: Vec<ScopedAccess>,
    #[serde(skip)]
    workspace_rules: workspace::Rules,
    #[serde(skip)]
    workspace_unavailable: workspace::Unavailable,
}

fn field(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn filename(project: &str, extension: &str) -> String {
    format!(
        "{DIRECTORY}/{:x}.{extension}",
        Sha256::digest(project.as_bytes())
    )
}

fn project_machine(config: &Config, project: &str) -> Decision<Uuid> {
    let (machine, _) =
        swarm::existing_project_identity(config, project).map_err(|_| Refusal::WrongProject)?;
    Uuid::parse_str(&machine)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == machine)
        .ok_or(Refusal::LocalUnavailable)
}

fn change(
    config: &Config,
    project: &str,
    update: impl FnOnce(Option<Stored>) -> Decision<Stored>,
) -> Decision<Stored> {
    change_checked(config, project, |previous| update(previous).map_err(Diagnostic::from))
        .map_err(|error| error.reason)
}

fn directory(path: &Path) -> Decision<PathBuf> {
    if !path.is_absolute() {
        return Err(Refusal::WrongProject);
    }
    platform::canonical(path)
        .ok()
        .filter(|root| root.is_dir() && root.to_str().is_some())
        .ok_or(Refusal::WrongProject)
}

fn valid_args(args: &[String]) -> bool {
    args.len() <= 32
        && args
            .iter()
            .all(|arg| arg.len() <= 4096 && !arg.contains('\0'))
}

fn validate_names<'a>(
    collection: &'static str,
    mut names: impl ExactSizeIterator<Item = &'a String>,
) -> Result<(), Diagnostic> {
    let error = |name: &str, field: &'static str| {
        Diagnostic::from(Refusal::InvalidRequest).member(collection, name).field(field)
    };
    if names.len() > MAX_TOOLS {
        return Err(error("", "registrations"));
    }
    if let Some(name) = names.find(|name| !registration::valid_name(name)
        || collection == "file_access" && *name == PRIMARY)
    {
        return Err(error(name, "name"));
    }
    Ok(())
}

enum LaunchChecks {
    All,
    Changed,
}

impl Profile {
    fn prepare(self, machine_id: Uuid, previous: Option<Stored>) -> Decision<Stored> {
        self.prepare_checked(machine_id, previous).map_err(|error| error.reason)
    }

    fn prepare_checked(self, machine_id: Uuid, previous: Option<Stored>) -> Result<Stored, Diagnostic> {
        self.prepare_with_checks(machine_id, previous, LaunchChecks::All)
    }

    fn prepare_edit(self, machine_id: Uuid, previous: Stored) -> Result<Stored, Diagnostic> {
        self.prepare_with_checks(machine_id, Some(previous), LaunchChecks::Changed)
    }

    fn root_path(&self, name: &str) -> Option<&Path> {
        if name == PRIMARY {
            Some(&self.primary_root)
        } else {
            self.extra_roots.get(name).map(PathBuf::as_path)
        }
    }

    fn prepare_with_checks(
        mut self,
        machine_id: Uuid,
        previous: Option<Stored>,
        checks: LaunchChecks,
    ) -> Result<Stored, Diagnostic> {
        self.checkout = directory(&self.checkout)
            .map_err(|_| Diagnostic::from(Refusal::CheckoutMismatch).field("checkout"))?;
        self.primary_root = directory(&self.primary_root)
            .map_err(|reason| Diagnostic::from(reason).field("primary_root"))?;
        if !self.primary_root.starts_with(&self.checkout) {
            return Err(Diagnostic::from(Refusal::CheckoutMismatch).field("primary_root"));
        }
        validate_names("file_access", self.extra_roots.keys())?;
        validate_names("mcp", self.mcp.keys())?;
        validate_names("cli", self.cli.keys())?;
        validate_names("applications", self.applications.keys())?;
        for (name, path) in &mut self.extra_roots {
            *path = directory(path).map_err(|reason| Diagnostic::from(reason).member("file_access", name).field("path"))?;
        }
        let valid_root = |name: &str| name == PRIMARY || self.extra_roots.contains_key(name);
        if let Some(root) = self.file_access.keys().find(|root| !valid_root(root)) {
            return Err(Diagnostic::from(Refusal::InvalidRequest).member("file_access", root).field("root"));
        }
        for (name, recipe) in &self.cli {
            if let Some(field) = if valid_root(&recipe.root) { recipe.invalid_field() } else { Some("root") } {
                return Err(Diagnostic::from(Refusal::InvalidRequest).member("cli", name).field(field));
            }
        }
        for (name, app) in &self.applications {
            let invalid = |reason, field| Diagnostic::from(reason).member("applications", name).field(field);
            if !valid_root(&app.root) {
                return Err(invalid(Refusal::InvalidRequest, "root"));
            }
            if let Some(field) = app.invalid_field() {
                return Err(invalid(Refusal::InvalidRequest, field));
            }
        }
        let project = Project {
            id: self.project_id.clone(),
            root: self.checkout.to_string_lossy().into_owned(),
        };
        let mut tools = BTreeSet::new();
        for (name, server) in &self.mcp {
            let invalid = |field| Diagnostic::from(Refusal::InvalidRequest).member("mcp", name).field(field);
            if server.adapter == Some(providers::Adapter::Socraticode)
                && (server.root != PRIMARY || self.primary_root != self.checkout)
            {
                return Err(Diagnostic::from(Refusal::SocraticodeRoot).member("mcp", name).field("root"));
            }
            if !valid_root(&server.root) {
                return Err(invalid("root"));
            }
            let field = match &server.transport {
                McpTransport::Stdio { command, args, env } => {
                    if !command.is_absolute() { Some("executable") }
                    else if !valid_args(args) { Some("args") }
                    else if !providers::valid_env(env) { Some("env") } else { None }
                }
                McpTransport::Http { url, headers } => (!providers::valid_http(url, headers)).then_some("transport"),
            };
            if let Some(field) = field {
                return Err(invalid(field));
            }
            if server.fixed_read.is_some() && (server.adapter.is_some() || server.overrides.is_some()) {
                return Err(invalid("fixed_read"));
            }
            if !providers::valid_options(server, &self.primary_root, &self.checkout) {
                return Err(invalid(if server.adapter == Some(providers::Adapter::Socraticode)
                    && !matches!(server.transport, McpTransport::Stdio { .. }) { "transport" } else { "overrides" }));
            }
            if server.fixed_read.is_some() && !server.disabled {
                let read = server
                    .registration(&project)
                    .filter(registration::Registration::valid)
                    .ok_or_else(|| invalid("fixed_read"))?;
                if files::tool(&read.tool.name).is_some()
                    || jobs::is_tool(&read.tool.name)
                    || apps::is_tool(&read.tool.name)
                    || context::is_tool(&read.tool.name)
                    || !tools.insert(read.tool.name)
                {
                    return Err(invalid("fixed_read"));
                }
            }
        }
        let checkout_id = DirectoryId::read(&self.checkout)?;
        let root_ids = std::iter::once((PRIMARY, &self.primary_root))
            .chain(
                self.extra_roots
                    .iter()
                    .map(|(name, path)| (name.as_str(), path)),
            )
            .map(|(name, path)| Ok((name.to_owned(), DirectoryId::read(path)?)))
            .collect::<Decision<BTreeMap<_, _>>>()?;
        for (name, app) in self.applications.iter().filter(|(_, app)| app.enabled()) {
            let root = self.root_path(&app.root).ok_or(Refusal::WrongProject)?;
            let identity = *root_ids.get(&app.root).ok_or(Refusal::WrongProject)?;
            let old_launch = previous.as_ref().and_then(|old| {
                let app = old.profile.applications.get(name)?;
                Some((app, old.profile.root_path(&app.root)?, *old.root_ids.get(&app.root)?))
            });
            // A profile saved by R5 may contain an invalid launch argument.
            // Registry edits recheck an app only when its effective launch changes.
            if matches!(checks, LaunchChecks::Changed)
                && old_launch.is_some_and(|(previous, path, old_id)| {
                    path == root && old_id == identity && app.same_launch_binding(previous)
                })
            {
                continue;
            }
            app.validate_launch_binding(root, identity, old_launch).map_err(|(reason, field)| {
                Diagnostic::from(reason).member("applications", name).field(field)
            })?;
        }
        let unchanged = previous.as_ref().filter(|old| {
            old.checkout_id == checkout_id
                && old.root_ids == root_ids
                && old.machine_id == machine_id
                && serde_json::to_vec(&old.profile).ok() == serde_json::to_vec(&self).ok()
        });
        let registry_revision = unchanged
            .and_then(|old| old.registry_revision)
            .unwrap_or_else(Uuid::new_v4);
        let (grants, scoped_grants, mut workspace_rules) = previous
            .filter(|old| {
                old.machine_id == machine_id
                    && old.profile.checkout == self.checkout
                    && old.checkout_id == checkout_id
            })
            .map(|old| (old.grants, old.scoped_grants, old.workspace_rules))
            .unwrap_or_default();
        workspace_rules.retain_registered(&self);
        Ok(Stored {
            schema: SCHEMA,
            registry_revision: Some(registry_revision),
            machine_id,
            profile: self,
            checkout_id,
            root_ids,
            grants,
            scoped_grants,
            workspace_rules,
            workspace_unavailable: workspace::Unavailable::default(),
        })
    }
}

impl Stored {
    fn set_workspace_rules(&mut self, rules: workspace::Rules) -> Result<(), Diagnostic> {
        let rules = rules.check(&self.profile)?;
        if rules != self.workspace_rules {
            self.registry_revision = Some(Uuid::new_v4());
            self.workspace_rules = rules;
        }
        Ok(())
    }

    pub(super) fn checkout(&self) -> &Path {
        &self.profile.checkout
    }

    pub(super) fn workspace_http(&self, name: &str) -> Option<&workspace::Http> {
        self.workspace_rules.http.get(name)
    }

    pub(super) fn unavailable(&self) -> &workspace::Unavailable {
        &self.workspace_unavailable
    }

    fn accesses(&self) -> impl Iterator<Item = (&Access, Option<&Checkout>)> {
        self.grants.iter().map(|session| (session, None)).chain(
            self.scoped_grants.iter().map(|scope| (&scope.session, Some(&scope.worktree))),
        )
    }

    pub(super) fn registry_revision(&self) -> Option<Uuid> {
        self.registry_revision
    }

    fn roots(&self) -> impl Iterator<Item = &str> {
        std::iter::once(PRIMARY).chain(self.profile.extra_roots.keys().map(String::as_str))
    }

    pub(super) fn checkout_instructions(&self) -> Option<&str> {
        self.roots().find(|name| {
            self.file_root(name)
                .ok()
                .is_some_and(|(path, _, access)| access.read && path == self.profile.checkout)
        })
    }

    pub(super) fn known_roots(&self) -> Vec<(&str, PathBuf)> {
        self.roots()
            .filter_map(|root| self.root(root).ok().map(|path| (root, path)))
            .collect()
    }

    pub(super) fn context_catalog(&self, project: &Project) -> Decision<Value> {
        let builtin = inventory(self, project);
        let names = builtin["tools"]
            .as_array()
            .ok_or(Refusal::LocalUnavailable)?;
        let names: Vec<_> = names
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        let servers: Vec<_> = self
            .profile
            .mcp
            .iter()
            .filter(|(_, server)| {
                (server.is_full() || server.registration(project).is_some())
                    && self.root(&server.root).is_ok()
            })
            .map(|(name, _)| name)
            .collect();
        let semantic: Vec<_> = self
            .profile
            .mcp
            .iter()
            .filter(|(_, server)| {
                server.adapter == Some(providers::Adapter::Socraticode)
                    && self.root(&server.root).is_ok()
            })
            .filter_map(|(name, server)| {
                let search = providers::registered_alias(name, server, "codebase_search")?;
                let status = providers::registered_alias(name, server, "codebase_status");
                Some(json!({"search":search,"status":status}))
            })
            .collect();
        let jobs: Vec<_> = self
            .profile
            .cli
            .iter()
            .filter(|(_, recipe)| self.root(&recipe.root).is_ok())
            .map(|(name, recipe)| json!({"name":name,"root":recipe.root}))
            .collect();
        let file_roots: Vec<_> = self
            .roots()
            .filter_map(|root| {
                let (_, _, access) = self.file_root(root).ok()?;
                Some(json!({"root":root,"permissions":access}))
            })
            .collect();
        let mut context = json!({"id":project.id,"roots":builtin["project"]["roots"],
            "tools":names,"file_roots":file_roots,"mcp_servers":servers,
            "semantic_search":semantic,"jobs":jobs});
        if !self.workspace_unavailable.is_empty() {
            context["unavailable"] = json!(self.workspace_unavailable);
        }
        Ok(context)
    }

    pub(super) fn root(&self, name: &str) -> Decision<PathBuf> {
        let wanted = self.profile.root_path(name).ok_or(Refusal::WrongProject)?;
        let root = directory(wanted)?;
        if root != *wanted || self.root_ids.get(name) != Some(&DirectoryId::read(&root)?) {
            return Err(Refusal::WrongProject);
        }
        Ok(root)
    }

    pub(super) fn job_root(&self, name: &str) -> Decision<(PathBuf, DirectoryId)> {
        Ok((
            self.root(name)?,
            *self.root_ids.get(name).ok_or(Refusal::WrongProject)?,
        ))
    }

    pub(super) fn describe_jobs(&self, after: Option<&str>, budget: usize) -> Decision<Value> {
        let mut jobs = Vec::new();
        let mut used = 256;
        let mut last = None;
        let mut next = None;
        for (name, recipe) in self.profile.cli.iter().filter(|(name, recipe)| {
            after.is_none_or(|after| name.as_str() > after) && self.root(&recipe.root).is_ok()
        }) {
            let entry = recipe.describe(name);
            used += serde_json::to_vec(&entry)
                .map_err(|_| Refusal::ToolUnavailable)?
                .len()
                + 1;
            if used > budget {
                if jobs.is_empty() {
                    return Err(Refusal::ResultTooLarge);
                }
                next = last;
                break;
            }
            last = Some(name);
            jobs.push(entry);
        }
        let mut result = json!({"jobs":jobs,"next_after":next});
        if !self.workspace_unavailable.jobs.is_empty() {
            result["unavailable"] = json!(self.workspace_unavailable.jobs);
        }
        Ok(result)
    }

    pub(super) fn application(&self, name: &str) -> Option<&apps::Profile> {
        self.profile
            .applications
            .get(name)
            .filter(|app| app.enabled() && !self.workspace_unavailable.applications.contains(name))
    }

    pub(super) fn action_application(&self, server: &str, tool: &str) -> Decision<Option<&str>> {
        let mut matches = self.profile.applications.iter().filter(|(_, app)| {
            app.actions.values().any(|action| action.server == server && action.tool == tool)
        });
        let selected = matches.next().map(|(name, _)| name.as_str());
        if matches.next().is_some() {
            return Err(Refusal::ToolUnavailable);
        }
        Ok(selected)
    }

    pub(super) fn application_actions(&self, app: &apps::Profile) -> Value {
        let actions: serde_json::Map<String, Value> = app
            .actions
            .iter()
            .filter_map(|(action, target)| {
                let server = self.profile.mcp.get(&target.server)?;
                providers::registered_alias(&target.server, server, &target.tool)
                    .map(|name| (action.clone(), json!(name)))
            })
            .collect();
        Value::Object(actions)
    }

    pub(super) fn describe_applications(&self) -> Vec<Value> {
        self.profile
            .applications
            .iter()
            .filter(|(name, app)| app.enabled() && !self.workspace_unavailable.applications.contains(*name)
                && self.root(&app.root).is_ok())
            .map(|(name, app)| {
                let python_tools: Vec<_> = self
                    .profile
                    .mcp
                    .iter()
                    .filter(|(_, server)| self.root(&server.root).is_ok())
                    .flat_map(|(server_name, server)| {
                        providers::application_python_tools(server_name, server, name)
                    })
                    .collect();
                json!({"application":name,"root":app.root,"mode":app.mode,
                    "startup_seconds":app.startup_seconds,"actions":self.application_actions(app),
                    "python_tools":python_tools})
            })
            .collect()
    }

    pub(super) fn job_recipe(&self, name: &str) -> Option<&jobs::Recipe> {
        self.profile.cli.get(name)
    }

    pub(super) fn file_root(
        &self,
        name: &str,
    ) -> Decision<(PathBuf, DirectoryId, files::Permissions)> {
        let access = self
            .profile
            .file_access
            .get(name)
            .copied()
            .ok_or(Refusal::ToolNotGranted)?;
        let root = self.root(name)?;
        let identity = *self.root_ids.get(name).ok_or(Refusal::WrongProject)?;
        Ok((root, identity, access))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LogicalContext {
    id: String,
    roots: Vec<String>,
}

pub(super) fn logical_context(value: &Value) -> Decision<Value> {
    let scope: LogicalContext =
        serde_json::from_value(value.clone()).map_err(|_| Refusal::ToolUnavailable)?;
    if !field(&scope.id, 128)
        || scope.roots.len() > MAX_TOOLS + 1
        || scope
            .roots
            .iter()
            .any(|name| !registration::valid_name(name))
    {
        return Err(Refusal::ToolUnavailable);
    }
    serde_json::to_value(scope).map_err(|_| Refusal::ToolUnavailable)
}

pub(super) fn execute(config: &Config, call: ApprovedCall<'_>) -> Decision<Value> {
    let stored = load(config, &call.project.id)?;
    let Some(mut stored) = stored else {
        return if call.managed {
            Err(Refusal::ToolNotGranted)
        } else {
            registration::execute(config, call)
        };
    };
    if !call.managed {
        return Err(Refusal::ToolNotGranted);
    }
    if call.operation != Operation::Team && !stored.accesses().any(|(session, _)| session.matches(call.session)) {
        if let Some(granted) = rule_grant(config, &call)? {
            stored = granted;
        }
    }
    let mut exact = stored.accesses().filter(|(session, _)| session.matches(call.session));
    let (_, worktree) = exact.next().ok_or(Refusal::ToolNotGranted)?;
    if exact.next().is_some() {
        return Err(Refusal::ToolNotGranted);
    }
    drop(exact);
    if stored.machine_id != project_machine(config, &call.project.id)?
        || stored.profile.checkout.as_path() != call.root
        || stored.checkout_id != DirectoryId::read(call.root)?
    {
        return Err(Refusal::WrongProject);
    }
    if let Some(worktree) = worktree {
        let deadline = call.deadline.min(Instant::now() + Duration::from_secs(3));
        if !worktree.verify(&config.state, call.root, deadline) {
            return Err(Refusal::WorktreeUnverified);
        }
        let root = worktree.path().to_owned();
        let (device, inode) = worktree.directory_id();
        let workspace = worktree.review_id().ok_or(Refusal::WorktreeUnverified)?;
        let scope = ApprovedCall { root: &root, workspace: Some(&workspace), ..call };
        let _admission = if workspace_mutation(&scope) {
            let lock = activity::workspace_lock(&config.state, &workspace, activity::WorkspaceLock::Operation)?;
            // A replacement may have transferred the grant after our first read.
            let current = load(config, &scope.project.id)?.ok_or(Refusal::ToolNotGranted)?;
            if current.registry_revision != stored.registry_revision || !current.accesses().any(|(session, checkout)| {
                session.matches(scope.session) && checkout == Some(worktree)
            }) {
                return Err(Refusal::ToolNotGranted);
            }
            if !(scope.operation == Operation::Team && scope.tool == "report" && scope.arguments["interim"] == true) {
                activity::guard_mutation(config, &scope)?;
            }
            Some(lock)
        } else {
            None
        };
        if scope.operation == Operation::Team {
            return Ok(crate::state::teams::project_execution::receive(
                config, &scope.project.id, scope.session.machine_id, &scope.session.name,
                &scope.session.run_id, &scope.session.conversation_id, worktree,
                scope.tool, scope.arguments,
            ));
        }
        workspace::apply(&mut stored, &root, DirectoryId { device, inode }, deadline)?;
        return execute_registered(config, &stored, scope);
    }
    if call.operation == Operation::Team {
        return Err(Refusal::ToolNotGranted);
    }
    execute_registered(config, &stored, call)
}

/// WhiteWh fork (docs/fork-project-panel.md): a session of a pool computer in
/// Project tools mode, with the project's automatic access on, is granted at
/// its first call, as a reviewed grant of that exact run would be. The call is
/// already authenticated by the pairing key and its live native run.
fn rule_grant(config: &Config, call: &ApprovedCall<'_>) -> Decision<Option<Stored>> {
    let project = &call.project.id;
    let alias = Grants::load(config)?.inbound.into_iter()
        .find(|row| row.managed && row.project.id == *project && row.peer_machine_id == call.session.machine_id)
        .map(|row| row.peer_alias);
    if !alias.is_some_and(|alias| setup::rule_grants(config, project, &alias)) {
        return Ok(None);
    }
    let session = Access {
        machine_id: call.session.machine_id,
        name: call.session.name.clone(),
        run_id: call.session.run_id.clone(),
    };
    change(config, project, |current| {
        let mut stored = current.ok_or(Refusal::ToolNotGranted)?;
        apply_access(config, project, &mut stored, session, None)?;
        Ok(stored)
    })
    .map(Some)
}

fn workspace_mutation(call: &ApprovedCall<'_>) -> bool {
    if call.operation == Operation::Team {
        return !matches!(call.tool, "recover" | "result" | "current");
    }
    let name = match call.operation {
        Operation::Call => call.tool,
        Operation::Mcp if call.tool == "tools/call" =>
            call.arguments["name"].as_str().unwrap_or_default(),
        _ => return false,
    };
    if let Some(tool) = files::tool(name) {
        return tool.mutates();
    }
    if jobs::is_tool(name) || apps::is_tool(name) || context::is_tool(name) {
        return name == jobs::START || name == apps::START;
    }
    call.operation == Operation::Mcp
}

fn execute_registered(config: &Config, stored: &Stored, call: ApprovedCall<'_>) -> Decision<Value> {
    if call.operation == Operation::Mcp {
        let builtins = || inventory(stored, call.project);
        return providers::execute(config, stored, &stored.profile.mcp, &call, builtins);
    }
    if call.operation == Operation::Discover {
        return Ok(inventory(stored, call.project));
    }
    execute_builtin(config, stored, &call)
}

fn inventory(stored: &Stored, project: &Project) -> Value {
    let mut tools: Vec<_> = stored
        .profile
        .mcp
        .values()
        .filter(|server| stored.root(&server.root).is_ok())
        .filter_map(|server| server.registration(project))
        .filter(registration::Registration::valid)
        .map(|read| read.tool)
        .collect();
    tools.extend(files::descriptors(
        stored
            .profile
            .file_access
            .iter()
            .filter_map(|(root, access)| stored.root(root).is_ok().then_some(*access)),
    ));
    if !stored.profile.cli.is_empty() {
        tools.extend(jobs::descriptors(
            stored
                .profile
                .cli
                .iter()
                .filter(|(_, recipe)| stored.root(&recipe.root).is_ok()),
        ));
    }
    let applications = stored.describe_applications();
    if !applications.is_empty() {
        tools.extend(apps::descriptors(&applications));
    }
    tools.extend(context::descriptors(
        stored.checkout_instructions().is_some(),
    ));
    let roots = stored
        .roots()
        .filter(|root| stored.root(root).is_ok())
        .collect::<Vec<_>>();
    let mut result = json!({"tools":tools,"project":{"id":project.id,"roots":roots},
        "registry_revision":stored.registry_revision()});
    if !stored.workspace_unavailable.is_empty() {
        result["unavailable"] = json!(stored.workspace_unavailable);
    }
    result
}

pub(super) fn local_tool(
    config: &Config,
    stored: &Stored,
    call: &ApprovedCall<'_>,
    name: &str,
    args: &Value,
) -> Decision<Value> {
    let local = ApprovedCall {
        operation: Operation::Call,
        tool: name,
        arguments: args,
        max_bytes: MAX_RESULT,
        ..*call
    };
    execute_builtin(config, stored, &local)
}

fn execute_builtin(config: &Config, stored: &Stored, call: &ApprovedCall<'_>) -> Decision<Value> {
    activity::operation(config, call, || {
        if let Some(tool) = files::tool(call.tool) {
            return files::execute(config, stored, *call, tool);
        }
        if jobs::is_tool(call.tool) {
            return jobs::execute(config, stored, *call);
        }
        if apps::is_tool(call.tool) {
            return apps::execute(config, stored, *call);
        }
        if context::is_tool(call.tool) {
            return context::execute(stored, call);
        }
        fixed_read(stored, call)
    })
}

fn fixed_read(stored: &Stored, call: &ApprovedCall<'_>) -> Decision<Value> {
    let mut found = stored.profile.mcp.values().filter_map(|server| {
        let read = server.registration(call.project)?;
        (read.tool.name == call.tool).then_some((&server.root, read))
    });
    let (name, read) = found.next().ok_or(Refusal::ToolNotGranted)?;
    if found.next().is_some() || !read.valid() {
        return Err(Refusal::LocalUnavailable);
    }
    if read.allowed_arguments != *call.arguments {
        return Err(Refusal::ArgumentsNotGranted);
    }
    read.invoke(&stored.root(name)?, call.operation, call.deadline)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Select {
    project_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantRun {
    project_id: String,
    session: Access,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    project_id: String,
    kind: Capability,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Capability {
    Root,
    File,
    Mcp,
    Cli,
    Application,
}

fn put(config: &Config, profile: Profile) -> Decision<Stored> {
    let project = profile.project_id.clone();
    if !field(&project, 128) {
        return Err(Refusal::InvalidRequest);
    }
    let machine = project_machine(config, &project)?;
    change(config, &project, |previous| {
        profile.prepare(machine, previous)
    })
}

fn grant(config: &Config, grant: GrantRun) -> Decision<Stored> {
    change(config, &grant.project_id, |current| {
        let mut stored = current.ok_or(Refusal::WrongProject)?;
        apply_access(config, &grant.project_id, &mut stored, grant.session, None)?;
        Ok(stored)
    })
}

fn apply_access(
    config: &Config,
    project: &str,
    stored: &mut Stored,
    session: Access,
    worktree: Option<Checkout>,
) -> Decision<()> {
    if session.machine_id.is_nil() || !field(&session.name, 512) || !field(&session.run_id, 128) {
        return Err(Refusal::InvalidRequest);
    }
    let paired = Grants::load(config)?.inbound.into_iter().any(|entry| {
        entry.managed
            && entry.peer_machine_id == session.machine_id
            && entry.project.id == project
            && Path::new(&entry.project.root) == stored.profile.checkout.as_path()
            && config.peers.contains(&entry.peer_alias)
            && !config.is_self(&entry.peer_alias)
            && entry.keyed_mac().is_ok()
    });
    if !paired
        || stored.machine_id != project_machine(config, project)?
        || stored.checkout_id != DirectoryId::read(&directory(&stored.profile.checkout)?)?
    {
        return Err(Refusal::WrongProject);
    }
    stored.grants.retain(|old| !old.same_label(&session));
    stored.scoped_grants.retain(|old| !old.session.same_label(&session));
    if stored.grants.len() + stored.scoped_grants.len() >= MAX_GRANTS {
        return Err(Refusal::LocalUnavailable);
    }
    match worktree {
        Some(worktree) => stored.scoped_grants.push(ScopedAccess { session, worktree }),
        None => stored.grants.push(session),
    }
    Ok(())
}

fn revoke(config: &Config, revoke: Revoke) -> Decision<Stored> {
    change(config, &revoke.project_id, |current| {
        let mut stored = current.ok_or(Refusal::WrongProject)?;
        let name = &revoke.name;
        let removed = match revoke.kind {
            Capability::Root => {
                if name == PRIMARY {
                    return Err(Refusal::InvalidRequest);
                }
                stored.root_ids.remove(name);
                let permission = stored.profile.file_access.remove(name).is_some();
                stored.profile.extra_roots.remove(name).is_some() || permission
            }
            Capability::File => stored.profile.file_access.remove(name).is_some(),
            Capability::Mcp => stored.profile.mcp.remove(name).is_some(),
            Capability::Cli => stored.profile.cli.remove(name).is_some(),
            Capability::Application => stored.profile.applications.remove(name).is_some(),
        };
        if removed {
            stored.registry_revision = Some(Uuid::new_v4());
        }
        Ok(stored)
    })
}

fn request<T: serde::de::DeserializeOwned>(input: &[u8]) -> Decision<T> {
    serde_json::from_slice(state::without_bom(input)).map_err(|_| Refusal::InvalidRequest)
}

pub(super) fn command(config: &Config, args: &[String]) -> cli::Result<i32> {
    let [verb, format] = args else {
        return Err(usage());
    };
    if format != "--json" || !matches!(verb.as_str(), "put" | "show" | "grant" | "revoke") {
        return Err(usage());
    }
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_CONFIGURATION + 1)
        .read_to_end(&mut input)?;
    // WhiteWh fork (docs/fork-project-panel.md): an agent may read and change
    // the profile of a project whose setup allows AI access (the default).
    if setup::agent_caller() {
        let project = serde_json::from_slice::<Value>(state::without_bom(&input)).ok()
            .and_then(|value| value["project_id"].as_str().map(str::to_owned))
            .unwrap_or_default();
        if project.is_empty() || !setup::ai_allowed(config, &project) {
            return Err(cli::Error::new(
                2,
                "Project profiles require an owner terminal outside the agent, or AI access in the project's setup",
            ));
        }
        #[cfg(windows)]
        if verb != "show" {
            crate::host::token::private_creation::prepare()?;
        }
    } else {
        owner_terminal(verb != "show")?;
    }
    let result = (|| {
        if input.len() as u64 > MAX_CONFIGURATION {
            return Err(Refusal::RequestTooLarge);
        }
        match verb.as_str() {
            "put" => put(config, request(&input)?),
            "grant" => grant(config, request(&input)?),
            "revoke" => revoke(config, request(&input)?),
            "show" => {
                let select: Select = request(&input)?;
                if !field(&select.project_id, 128) {
                    return Err(Refusal::InvalidRequest);
                }
                load(config, &select.project_id)?.ok_or(Refusal::WrongProject)
            }
            _ => unreachable!("checked verb"),
        }
    })()
    .map_err(|reason| cli::Error::new(2, reason.message()))?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(io::Error::other)?
    );
    Ok(0)
}

fn owner_terminal(write: bool) -> cli::Result<()> {
    #[cfg(windows)]
    let in_session = crate::state::backend::host::HOST.caller_session().is_some();
    #[cfg(not(windows))]
    let in_session = false;
    if in_session || cli::agent_caller() {
        return Err(cli::Error::new(
            2,
            "Project profiles require an owner terminal outside the agent",
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    crate::tasks::person::check()?;
    #[cfg(windows)]
    if write {
        crate::host::token::private_creation::prepare()?;
    }
    #[cfg(not(windows))]
    let _ = write;
    Ok(())
}

fn usage() -> cli::Error {
    cli::Error::new(
        2,
        "usage: hgs project-tool profile put|show|grant|revoke --json",
    )
}

#[cfg(test)]
pub(super) fn fixture_file_profile(config: &Config, input: Value, session: &SessionRef) {
    let profile = serde_json::from_value::<Profile>(input).unwrap();
    let id = profile.project_id.clone();
    put(config, profile).unwrap();
    grant(
        config,
        GrantRun {
            project_id: id,
            session: Access {
                machine_id: session.machine_id,
                name: session.name.clone(),
                run_id: session.run_id.clone(),
            },
        },
    )
    .unwrap();
}

#[cfg(test)]
pub(super) fn fixture_revoke_mcp(config: &Config, project: &str, name: &str) {
    revoke(
        config,
        Revoke {
            project_id: project.into(),
            kind: Capability::Mcp,
            name: name.into(),
        },
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_tool_profile_distinguishes_copies_and_revokes_on_the_next_call() {
        let fixture = tempfile::tempdir().unwrap();
        let config = Config {
            home: String::new(),
            dir: fixture.path().join("config"),
            state: fixture.path().join("state"),
            selves: vec!["executor".into()],
            peers: vec!["agent".into()],
            base_peers: vec![],
            peers_from_environment: false,
            machines: BTreeMap::new(),
            tab: false,
            tab_colors: String::new(),
        };
        platform::owner_only_dir(&config.dir).unwrap();
        let machine = Uuid::new_v4();
        let peer = Uuid::new_v4();
        for id in ["copy-one", "copy-two"] {
            swarm::fixture_project(&config, &machine.to_string(), id);
            assert_eq!(
                swarm::existing_project_name(&config, id).unwrap(),
                "example"
            );
        }
        let script = fixture.path().join("provider.py");
        fs::write(&script, r#"
import json
import sys

for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    if request["method"] == "initialize":
        answer = {"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}
    else:
        assert request["method"] == "tools/call"
        assert request["params"] == {"name":"read_fixture","arguments":{"path":"primary:sample.txt"}}
        answer = {"structuredContent":{"value":"read","private":"discard"}}
    print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":answer}), flush=True)
"#).unwrap();
        let python = platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap();
        let shape = |id: &str, folder: &str| {
            let root = fixture.path().join(folder);
            fs::create_dir_all(root.join("scratch")).unwrap();
            serde_json::from_value::<Profile>(json!({
                "project_id":id,"checkout":root,"primary_root":root,
                "extra_roots":{"scratch":root.join("scratch")},
                "mcp":{"registry":{"root":"primary",
                    "transport":{"kind":"stdio","command":python,"args":["-B","-u",script]},
                    "fixed_read":{"provider_tool":"read_fixture",
                        "tool":{"name":"read_sample","description":"Read the approved sample.",
                            "inputSchema":{"type":"object","properties":{"path":{"const":"primary:sample.txt"}}}},
                        "allowed_arguments":{"path":"primary:sample.txt"},"result_fields":["value"]}}},
                "cli":{"probe":{"root":"scratch","executable":python}},
                "applications":{"editor":{"root":"primary","executable":python}}
            })).unwrap()
        };
        let a = put(&config, shape("copy-one", "checkout-a")).unwrap();
        let b = put(&config, shape("copy-two", "checkout-b")).unwrap();
        assert_ne!(a.profile.checkout, b.profile.checkout);
        assert_eq!(a.machine_id, machine);
        let project = Project {
            id: "copy-one".into(),
            root: a.profile.checkout.to_str().unwrap().into(),
        };
        let mut file = platform::private_open(fs::OpenOptions::new().create_new(true).write(true))
            .open(config.dir.join(CONFIG_FILE))
            .unwrap();
        serde_json::to_writer(
            &mut file,
            &json!({"schema":1,"inbound":[{
                "peer_alias":"agent","peer_machine_id":peer,"project":project,"managed":true,
                "key":STANDARD.encode([17;32])
            }]}),
        )
        .unwrap();
        drop(file);
        let mut session = SessionRef {
            machine_id: peer,
            name: "qwen/example/one".into(),
            run_id: "run-one".into(),
            conversation_id: "conversation".into(),
        };
        let origin = Grant {
            peer_alias: "executor".into(),
            peer_machine_id: machine,
            project: Project {
                id: project.id.clone(),
                root: String::new(),
            },
            managed: true,
            tools: vec![],
            key: STANDARD.encode([17; 32]),
        };
        let challenge = Challenge {
            schema: SCHEMA,
            machine_id: machine,
            nonce: Uuid::new_v4(),
        };
        let invoke = |session: &SessionRef, operation: Operation| {
            let mut session = session.clone();
            if operation == Operation::Discover {
                session.conversation_id.clear();
            }
            let call = Call {
                schema: SCHEMA,
                request_id: Uuid::new_v4(),
                project: origin.wire_project(),
                session,
                operation,
                tool: if operation.is_call() {
                    "read_sample".into()
                } else {
                    String::new()
                },
                arguments: if operation.is_call() {
                    json!({"path":"primary:sample.txt"})
                } else {
                    json!({})
                },
                limits: Limits {
                    timeout_ms: 5_000,
                    max_bytes: 4096,
                },
            };
            assert!(serde_json::to_value(&call).unwrap()["project"]
                .get("root")
                .is_none());
            let proof = STANDARD.encode(
                origin
                    .mac(&challenge, &call)
                    .unwrap()
                    .finalize()
                    .into_bytes(),
            );
            authorize_and_dispatch(
                &config,
                "agent",
                &challenge,
                &SignedCall { call, proof },
                |approved| execute(&config, approved),
            )
        };
        assert_eq!(
            invoke(&session, Operation::Discover),
            Err(Refusal::ToolNotGranted)
        );
        grant(
            &config,
            GrantRun {
                project_id: project.id.clone(),
                session: Access {
                    machine_id: peer,
                    name: session.name.clone(),
                    run_id: session.run_id.clone(),
                },
            },
        )
        .unwrap();
        let shown = load(&config, &project.id).unwrap().unwrap();
        assert_eq!(shown.profile.checkout, a.profile.checkout);
        assert_eq!(
            shown.root("scratch").unwrap(),
            a.profile.checkout.join("scratch")
        );
        assert!(
            shown.profile.cli.contains_key("probe")
                && shown.profile.applications.contains_key("editor")
        );
        let discovered = invoke(&session, Operation::Discover).unwrap();
        assert_eq!(
            discovered["project"],
            json!({"id":"copy-one","roots":["primary","scratch"]})
        );
        assert_eq!(discovered["tools"][0]["name"], "read_sample");
        let visible = mcp::visible_tools(&discovered, &[], true).unwrap();
        assert_eq!(visible["_meta"]["zerus/project"], discovered["project"]);
        assert_eq!(visible["tools"][0]["annotations"]["readOnlyHint"], true);
        assert_eq!(
            invoke(&session, Operation::Call).unwrap(),
            json!({"value":"read"})
        );
        session.run_id = "replacement-run".into();
        assert_eq!(
            invoke(&session, Operation::Call),
            Err(Refusal::ToolNotGranted)
        );
        session.run_id = "run-one".into();

        revoke(
            &config,
            Revoke {
                project_id: project.id.clone(),
                kind: Capability::Mcp,
                name: "registry".into(),
            },
        )
        .unwrap();
        assert_eq!(
            invoke(&session, Operation::Call),
            Err(Refusal::ToolNotGranted)
        );
        let after_revoke = invoke(&session, Operation::Discover).unwrap();
        let tools = after_revoke["tools"].as_array().unwrap();
        assert_eq!(tools.len(), jobs::TOOL_COUNT + 1);
        assert!(tools.iter().any(|tool| tool["name"] == jobs::START));
        assert!(!tools.iter().any(|tool| tool["name"] == "read_sample"));
        assert!(load(&config, "copy-two")
            .unwrap()
            .unwrap()
            .profile
            .mcp
            .contains_key("registry"));
    }
}
