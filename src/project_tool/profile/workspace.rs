//! Materialize a private execution view from the registered profile and the
//! verified checkout. The saved profile remains the default registration.
use super::*;
use serde_json::json;
use std::path::Component;

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Rules {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) shared_roots: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) http: BTreeMap<String, Http>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::project_tool) enum Http {
    Shared,
    Checkout {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        routes: BTreeMap<PathBuf, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        application: Option<String>,
    },
}

impl Rules {
    pub(super) fn is_empty(&self) -> bool {
        self.shared_roots.is_empty() && self.http.is_empty()
    }

    pub(super) fn retain_registered(&mut self, profile: &Profile) {
        self.shared_roots.retain(|name| {
            profile
                .extra_roots
                .get(name)
                .is_some_and(|path| relative(path, &profile.checkout).is_none())
        });
        self.http.retain(|name, rule| {
            http_registered(profile, name)
                && rule.application().is_none_or(|app| {
                    profile
                        .applications
                        .get(app)
                        .is_some_and(apps::Profile::enabled)
                })
        });
    }

    pub(super) fn check(mut self, profile: &Profile) -> Result<Self, Diagnostic> {
        for name in &self.shared_roots {
            if !profile
                .extra_roots
                .get(name)
                .is_some_and(|path| relative(path, &profile.checkout).is_none())
            {
                return Err(Diagnostic::from(Refusal::InvalidRequest)
                    .member("file_access", name)
                    .field("shared_with_worktrees"));
            }
        }
        for (name, rule) in &mut self.http {
            let invalid = || {
                Diagnostic::from(Refusal::InvalidRequest)
                    .member("mcp", name)
                    .field("worktree_http")
            };
            if !http_registered(profile, name) {
                return Err(invalid());
            }
            if let Http::Checkout {
                routes,
                application,
            } = rule
            {
                if routes.len() > MAX_TOOLS
                    || routes.is_empty() && application.is_none()
                    || application.as_deref().is_some_and(|app| {
                        !profile
                            .applications
                            .get(app)
                            .is_some_and(apps::Profile::enabled)
                    })
                {
                    return Err(invalid());
                }
                let mut canonical = BTreeMap::new();
                for (path, endpoint) in std::mem::take(routes) {
                    let path = directory(&path).map_err(|_| invalid())?;
                    if path == profile.checkout
                        || !providers::valid_http(&endpoint, &BTreeMap::new())
                        || canonical.insert(path, endpoint).is_some()
                    {
                        return Err(invalid());
                    }
                }
                *routes = canonical;
            }
        }
        Ok(self)
    }
}

fn http_registered(profile: &Profile, name: &str) -> bool {
    profile
        .mcp
        .get(name)
        .is_some_and(|server| matches!(server.transport, McpTransport::Http { .. }))
}

impl Http {
    pub(in crate::project_tool) fn application(&self) -> Option<&str> {
        match self {
            Self::Shared => None,
            Self::Checkout { application, .. } => application.as_deref(),
        }
    }

    pub(super) fn has_route(&self, checkout: &Path) -> bool {
        match self {
            Self::Shared => true,
            Self::Checkout {
                routes,
                application,
            } => routes.contains_key(checkout) || application.is_some(),
        }
    }
}

#[derive(Default, Serialize)]
pub(in crate::project_tool) struct Unavailable {
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(in crate::project_tool) roots: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(in crate::project_tool) mcp: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(in crate::project_tool) jobs: BTreeSet<String>,
    #[serde(skip)]
    pub(in crate::project_tool) inline_python: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(in crate::project_tool) applications: BTreeSet<String>,
}

impl Unavailable {
    pub(super) fn is_empty(&self) -> bool {
        self.roots.is_empty()
            && self.mcp.is_empty()
            && self.jobs.is_empty()
            && self.applications.is_empty()
    }
}

fn relative(path: &Path, root: &Path) -> Option<PathBuf> {
    let mut components = path.components();
    for expected in root.components() {
        let actual = components.next()?;
        #[cfg(windows)]
        let equal = actual
            .as_os_str()
            .to_str()?
            .eq_ignore_ascii_case(expected.as_os_str().to_str()?);
        #[cfg(not(windows))]
        let equal = actual == expected;
        if !equal {
            return None;
        }
    }
    Some(components.as_path().to_owned())
}

fn checked_path(root: &Path, suffix: &Path) -> Decision<PathBuf> {
    let mut result = root.to_owned();
    for part in suffix.components() {
        let Component::Normal(part) = part else {
            return Err(Refusal::ToolUnavailable);
        };
        if !part.to_str().is_some_and(files::valid_component) {
            return Err(Refusal::ToolUnavailable);
        }
        result.push(part);
        match result.symlink_metadata() {
            Ok(_)
                if platform::canonical(&result)
                    .is_ok_and(|path| relative(&path, root).is_some()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Refusal::ToolUnavailable),
        }
    }
    Ok(result)
}

pub(in crate::project_tool) struct Paths<'a> {
    base: &'a Path,
    checkout: &'a Path,
    shared: Vec<PathBuf>,
}

impl Paths<'_> {
    pub(in crate::project_tool) fn program(&self, path: &Path) -> Decision<PathBuf> {
        let (suffix, authorized) = match relative(path, self.base) {
            Some(suffix) => (Some(suffix), None),
            None => {
                let authorized = registration::executable(path)?;
                (relative(&authorized, self.base), Some(authorized))
            }
        };
        match suffix {
            Some(suffix) => {
                let program = registration::executable(&checked_path(self.checkout, &suffix)?)?;
                relative(&program, self.checkout)
                    .map(|_| program)
                    .ok_or(Refusal::ToolUnavailable)
            }
            None => authorized.ok_or(Refusal::ToolUnavailable),
        }
    }

    fn data(&self, path: &Path) -> Decision<PathBuf> {
        if let Some(suffix) = relative(path, self.base) {
            return checked_path(self.checkout, &suffix);
        }
        for root in &self.shared {
            if let Some(suffix) = relative(path, root) {
                return checked_path(root, &suffix);
            }
        }
        Err(Refusal::ToolUnavailable)
    }

    fn argument(&self, value: &str) -> Decision<String> {
        let (prefix, path) = value
            .split_once('=')
            .filter(|(key, _)| !key.contains(['/', '\\', ':']))
            .map_or((None, value), |(key, path)| (Some(key), path));
        let path = Path::new(path);
        if path.is_absolute() {
            let path = self.data(path)?;
            let value = path.to_str().ok_or(Refusal::ToolUnavailable)?;
            return Ok(prefix.map_or_else(|| value.to_owned(), |key| format!("{key}={value}")));
        }
        if !relative_argument(path.to_str().ok_or(Refusal::ToolUnavailable)?)
            || self.references_base(value)
        {
            return Err(Refusal::ToolUnavailable);
        }
        Ok(value.into())
    }

    fn references_base(&self, value: &str) -> bool {
        let normalize = |text: &str| {
            let text = text.replace('\\', "/");
            if cfg!(windows) {
                text.to_ascii_lowercase()
            } else {
                text
            }
        };
        self.base
            .to_str()
            .is_none_or(|base| normalize(value).contains(&normalize(base)))
    }

    fn has_base_argument(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => self.references_base(text),
            Value::Array(items) => items.iter().any(|item| self.has_base_argument(item)),
            Value::Object(fields) => fields.values().any(|item| self.has_base_argument(item)),
            _ => false,
        }
    }

    pub(in crate::project_tool) fn arguments(&self, args: &mut [String]) -> Decision<()> {
        for arg in args {
            *arg = self.argument(arg)?;
        }
        Ok(())
    }

    pub(in crate::project_tool) fn environment(
        &self,
        env: &mut BTreeMap<String, String>,
    ) -> Decision<()> {
        for value in env.values_mut() {
            *value = self.argument(value)?;
        }
        Ok(())
    }
}

pub(in crate::project_tool) fn relative_argument(value: &str) -> bool {
    !Path::new(value).components().any(|part| {
        matches!(
            part,
            Component::ParentDir | Component::Prefix(_) | Component::RootDir
        )
    }) && !value.split(['/', '\\']).any(|part| part == "..")
        && !value.starts_with('\\')
        && value.as_bytes().get(1) != Some(&b':')
}

pub(super) fn apply(
    stored: &mut Stored,
    checkout: &Path,
    identity: DirectoryId,
    deadline: Instant,
) -> Decision<()> {
    let base = stored.profile.checkout.clone();
    let shared = if stored.workspace_rules.shared_roots.is_empty() {
        Vec::new()
    } else {
        state::project_worktrees::verified_catalog(&base, deadline)
            .map(|copies| {
                let overlaps = |left: &Path, right: &Path| {
                    relative(left, right).is_some() || relative(right, left).is_some()
                };
                stored
                    .workspace_rules
                    .shared_roots
                    .iter()
                    .filter_map(|name| stored.root(name).ok())
                    .filter(|path| {
                        !overlaps(path, &base)
                            && !copies.iter().any(|copy| overlaps(path, &copy.checkout))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let paths = Paths {
        base: &base,
        checkout,
        shared,
    };
    let mut unavailable = Unavailable::default();
    let mut roots = BTreeMap::new();
    let mut ids = BTreeMap::new();
    for name in stored.roots() {
        let projected = stored
            .profile
            .root_path(name)
            .ok_or(Refusal::WrongProject)
            .and_then(|path| {
                if relative(path, &base).is_some() {
                    paths.data(path)
                } else {
                    stored.root(name).and_then(|verified| paths.data(&verified))
                }
            })
            .and_then(|path| {
                let canonical = directory(&path)?;
                if relative(&canonical, checkout).is_none()
                    && !paths
                        .shared
                        .iter()
                        .any(|shared| relative(&canonical, shared).is_some())
                {
                    return Err(Refusal::WorktreeUnverified);
                }
                Ok((DirectoryId::read(&canonical)?, canonical))
            });
        match projected {
            Ok((id, path)) => {
                roots.insert(name.to_owned(), path);
                ids.insert(name.to_owned(), id);
            }
            Err(_) => {
                unavailable.roots.insert(name.to_owned());
            }
        }
    }
    if DirectoryId::read(checkout)? != identity {
        return Err(Refusal::WorktreeUnverified);
    }
    stored.profile.checkout = checkout.to_owned();
    stored.profile.primary_root = roots.remove(PRIMARY).unwrap_or_else(|| checkout.to_owned());
    stored.profile.extra_roots = roots;
    stored.root_ids = ids;
    stored.checkout_id = identity;
    let roots = &stored.root_ids;
    stored.profile.mcp.retain(|name, server| {
        if server.disabled {
            return false;
        }
        let scope = server.fixed_read.as_ref().is_none_or(|read| {
            !paths.has_base_argument(&read.allowed_arguments)
                && serde_json::to_value(&read.tool)
                    .is_ok_and(|tool| !paths.has_base_argument(&tool))
        });
        let ready = scope
            && roots.contains_key(&server.root)
            && match &mut server.transport {
                McpTransport::Stdio { command, args, env } => paths
                    .program(command)
                    .and_then(|path| {
                        *command = path;
                        paths.arguments(args)?;
                        paths.environment(env)
                    })
                    .is_ok(),
                McpTransport::Http { .. } => stored
                    .workspace_rules
                    .http
                    .get(name)
                    .is_some_and(|rule| rule.has_route(checkout)),
            };
        if !ready {
            unavailable.mcp.insert(name.clone());
        }
        ready
    });
    stored.profile.cli.retain(|name, recipe| {
        if recipe.inline_python() {
            unavailable.inline_python.insert(name.clone());
        }
        let ready = roots.contains_key(&recipe.root) && recipe.resolve_workspace(&paths).is_ok();
        if !ready {
            unavailable.jobs.insert(name.clone());
        }
        ready
    });
    for (name, app) in &mut stored.profile.applications {
        if !app.enabled() {
            continue;
        }
        let ready = roots.contains_key(&app.root) && app.resolve_workspace(&paths).is_ok();
        if !ready {
            unavailable.applications.insert(name.clone());
        }
    }
    stored.workspace_unavailable = unavailable;
    registration::remaining(deadline).map(drop)
}

pub(super) fn take_import(value: &mut Value) -> Result<Rules, Diagnostic> {
    value
        .as_object_mut()
        .and_then(|fields| fields.remove("workspace"))
        .map(serde_json::from_value)
        .transpose()
        .map(|value| value.unwrap_or_default())
        .map_err(|_| Diagnostic::from(Refusal::InvalidRequest).field("workspace"))
}
