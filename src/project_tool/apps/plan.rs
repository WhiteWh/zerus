use super::*;
use std::{
    collections::BTreeMap,
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(in super::super) enum Mode {
    #[default]
    Headless,
    Interactive,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Profile {
    pub(in super::super) root: String,
    #[serde(skip)]
    pub(super) workspace_bound: bool,
    #[serde(default)]
    executable: Option<PathBuf>,
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    pub(in super::super) binding: Option<String>,
    pub(in super::super) process_name: Option<String>,
    probe: Option<Probe>,
    #[serde(default)]
    pub(in super::super) mode: Mode,
    desktop_sid: Option<String>,
    #[serde(default = "startup")]
    pub(in super::super) startup_seconds: u64,
    #[serde(default)]
    pub(in super::super) actions: BTreeMap<String, Action>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Action {
    pub(in super::super) server: String,
    pub(in super::super) tool: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    executable: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default = "probe_timeout")]
    timeout_ms: u64,
}

fn startup() -> u64 {
    120
}
fn probe_timeout() -> u64 {
    2500
}

fn fixed_args(args: &[String]) -> bool {
    args.len() <= 24
        && args
            .iter()
            .all(|arg| arg.len() <= 4096 && !arg.contains('\0'))
}

impl Profile {
    pub(in crate::project_tool) fn resolve_workspace(&mut self, paths: &profile::workspace::Paths<'_>) -> Decision<()> {
        if let Some(program) = &mut self.executable {
            *program = paths.program(program)?;
        }
        if let Some(probe) = &mut self.probe {
            probe.executable = paths.program(&probe.executable)?;
            paths.arguments(&mut probe.args)?;
        }
        paths.arguments(&mut self.args)?;
        paths.environment(&mut self.env)?;
        self.workspace_bound = true;
        Ok(())
    }

    pub(in super::super) fn launcher_arguments(&self) -> &[String] {
        &self.args
    }

    pub(in super::super) fn enabled(&self) -> bool {
        self.binding.is_some() && self.process_name.is_some() && self.probe.is_some()
    }

    pub(in super::super) fn valid(&self) -> bool {
        self.invalid_field().is_none()
    }

    pub(in super::super) fn invalid_field(&self) -> Option<&'static str> {
        let launch = match (&self.executable, &self.script) {
            (Some(path), None) => path.is_absolute(),
            (None, Some(path)) => {
                self.args.is_empty()
                    && jobs::batch_path(Path::new(path))
                    && files::components(path, false).is_ok()
            }
            _ => false,
        };
        let legacy = self.binding.is_none()
            && self.process_name.is_none()
            && self.probe.is_none()
            && self.mode == Mode::Headless
            && self.desktop_sid.is_none()
            && self.actions.is_empty();
        if !launch {
            return Some(if self.script.is_some() { "script" } else { "executable" });
        }
        if !fixed_args(&self.args) {
            return Some("args");
        }
        if !providers::valid_env(&self.env) {
            return Some("env");
        }
        if legacy {
            // Before application tools, only the fixed program was stored.
            // It remains readable until the owner supplies a readiness policy.
            return self.script.is_some().then_some("binding");
        }
        let bound = self
            .binding
            .as_deref()
            .is_some_and(|path| path == "." || files::components(path, false).is_ok());
        let name = self
            .process_name
            .as_deref()
            .is_some_and(|name| files::valid_component(name) && name.len() <= 128);
        let probe = self.probe.as_ref().is_some_and(|probe| {
            probe.executable.is_absolute()
                && fixed_args(&probe.args)
                && (100..=5000).contains(&probe.timeout_ms)
        });
        let desktop = match (&self.mode, &self.desktop_sid) {
            (Mode::Headless, None) => true,
            (Mode::Interactive, Some(sid)) => {
                cfg!(windows)
                    && sid.len() <= 192
                    && sid.strip_prefix("S-").is_some_and(|tail| {
                        tail.split('-').all(|part| {
                            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
                        })
                    })
            }
            _ => false,
        };
        [
            (bound, "binding"),
            (name, "process_name"),
            (probe, "probe"),
            (desktop, "mode"),
            ((1..=1800).contains(&self.startup_seconds), "startup_seconds"),
            (self.actions.iter().all(|(action, target)| {
                matches!(action.as_str(), "close" | "restart")
                    && registration::valid_name(&target.server)
                    && providers::upstream_name(&target.tool)
            }), "actions"),
        ].into_iter().find_map(|(valid, field)| (!valid).then_some(field))
    }

    fn resolve_binding(&self, root: &Path, identity: profile::DirectoryId) -> Decision<PathBuf> {
        let name = self.binding.as_deref().ok_or(Refusal::InvalidRequest)?;
        if name == "." { Ok(root.to_owned()) } else { Ok(files::declared_file(root, identity, name)?.1) }
    }

    pub(in super::super) fn same_launch_binding(&self, previous: &Self) -> bool {
        previous.enabled()
            && self.executable == previous.executable
            && self.script == previous.script
            && self.args == previous.args
            && self.binding == previous.binding
    }

    pub(in super::super) fn validate_launch_binding(
        &self,
        root: &Path,
        identity: profile::DirectoryId,
        previous: Option<(&Self, &Path, profile::DirectoryId)>,
    ) -> Result<(), (Refusal, &'static str)> {
        if self.executable.is_none() {
            return Ok(());
        }
        let binding = self.resolve_binding(root, identity).map_err(|reason| (reason, "binding"))?;
        if observe::has_binding(&self.args, &binding) {
            return Ok(());
        }
        let retains_previous_binding = previous.is_some_and(|(app, root, identity)| {
            app.executable.is_some() && app.resolve_binding(root, identity).is_ok_and(|old| {
                old != binding
                    && observe::has_binding(&app.args, &old)
                    && observe::has_binding(&self.args, &old)
            })
        });
        let reason = if retains_previous_binding {
            Refusal::BindingArgumentMismatch
        } else {
            Refusal::BindingArgumentMissing
        };
        Err((reason, "args"))
    }

    pub(super) fn desktop(&self) -> Result<Option<u32>, &'static str> {
        if self.mode == Mode::Headless {
            return Ok(None);
        }
        #[cfg(windows)]
        {
            let user = crate::host::token::user_sid()
                .map_err(|_| "The local desktop account is unavailable")?;
            if self.desktop_sid.as_deref() != Some(user.as_str()) {
                return Err("The broker is not running as the configured desktop account");
            }
            crate::host::token::active_desktop_session()
                .map(Some)
                .ok_or("The configured account has no active interactive desktop for this broker")
        }
        #[cfg(not(windows))]
        Err("Interactive desktop launch is unavailable on this host")
    }

    pub(super) fn plan(&self, stored: &profile::Stored) -> Decision<Plan<'_>> {
        if !self.valid() || !self.enabled() {
            return Err(Refusal::ToolNotGranted);
        }
        let (root, identity) = stored.job_root(&self.root)?;
        let binding = self.resolve_binding(&root, identity)?;
        let probe = self.probe.as_ref().ok_or(Refusal::InvalidRequest)?;
        let probe_program = registration::executable(&probe.executable)?;
        Ok(Plan {
            profile: self,
            root,
            identity,
            binding,
            probe,
            probe_program,
            process_name: self
                .process_name
                .as_deref()
                .ok_or(Refusal::InvalidRequest)?,
        })
    }
}

pub(super) struct Plan<'a> {
    pub(super) profile: &'a Profile,
    pub(super) root: PathBuf,
    identity: profile::DirectoryId,
    pub(super) binding: PathBuf,
    probe: &'a Probe,
    probe_program: PathBuf,
    pub(super) process_name: &'a str,
}

impl Plan<'_> {
    pub(super) fn probe(&self, deadline: Instant) -> Option<Value> {
        let until = deadline.min(Instant::now() + Duration::from_millis(self.probe.timeout_ms));
        let mut command = Command::new(&self.probe_program);
        command
            .current_dir(&self.root)
            .envs(&self.profile.env)
            .args(&self.probe.args);
        #[cfg(windows)]
        let result = platform::run_bounded_git(&mut command, [8192, 4096], until, &|| false);
        #[cfg(unix)]
        let result = platform::run_bounded(&mut command, [8192, 4096], until, &|| false);
        let (status, bytes, _) = result.ok()?;
        if !status.success() || bytes.len() >= 8192 {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }

    pub(super) fn launch(&self) -> Result<std::process::Child, &'static str> {
        use crate::state::repositories::directory::Directory;
        #[cfg(windows)]
        let guard = Directory::open_for_project_rename(&self.root);
        #[cfg(unix)]
        let guard = Directory::open(&self.root);
        let guard = guard.map_err(|_| "The registered working root is unavailable")?;
        if guard.object().ok() != Some((self.identity.device, self.identity.inode))
            || guard.verify().is_err()
        {
            return Err("The registered working root changed");
        }
        if !self.binding.starts_with(&self.root)
            || platform::canonical(&self.binding).ok().as_ref() != Some(&self.binding)
        {
            return Err("The registered project binding changed");
        }
        let mut script_guard = None;
        let mut command = if let Some(path) = &self.profile.script {
            #[cfg(windows)]
            let selected = files::declared_script(&self.root, self.identity, path);
            #[cfg(unix)]
            let selected = files::declared_file(&self.root, self.identity, path);
            let (file, script) =
                selected.map_err(|_| "The registered launch script is unavailable")?;
            script_guard = Some(file);
            crate::state::builds::fixed_batch(&script)
                .map_err(|_| "The registered launch script cannot be started")?
        } else {
            let path = self
                .profile
                .executable
                .as_ref()
                .ok_or("No registered executable")?;
            if !observe::has_binding(&self.profile.args, &self.binding) {
                return Err(
                    "The registered executable must receive the exact project binding argument",
                );
            }
            let program = registration::executable(path)
                .map_err(|_| "The registered launch executable is unavailable")?;
            let mut command = Command::new(program);
            command.args(&self.profile.args);
            command
        };
        command
            .current_dir(&self.root)
            .envs(&self.profile.env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let cwd = guard.descriptor();
            // SAFETY: fchdir is async-signal-safe. The registered directory
            // descriptor is open until spawn has returned.
            unsafe {
                command.pre_exec(move || {
                    if libc::fchdir(cwd) == 0 {
                        Ok(())
                    } else {
                        Err(io::Error::last_os_error())
                    }
                });
            }
        }
        self.profile.desktop()?;
        #[cfg(not(test))]
        let child = platform::spawn_detached(&mut command);
        #[cfg(test)]
        let child = {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
            }
            // Tests inherit the HGS test job and cannot break away from it.
            command.spawn()
        };
        drop(script_guard);
        drop(guard);
        child.map_err(|_| "The operating system refused the registered launch")
    }
}
