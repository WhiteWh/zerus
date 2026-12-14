use super::*;
use serde_json::{json, Map};
use std::collections::{BTreeMap, BTreeSet};

const MAX_PARAMETERS: usize = 8;
const MAX_ARTIFACTS: usize = 16;
const MAX_STRING: usize = 1024;
const MAX_JOB_SECONDS: u64 = 4 * 60 * 60;
const MAX_PYTHON_SOURCE_BYTES: usize = 64 * 1024;
const PYTHON_SOURCE: &str = "source";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Recipe {
    pub(in super::super) root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    executable: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    python: Option<Python>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    parameters: Vec<Parameter>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default = "default_timeout")]
    timeout_seconds: u64,
    #[serde(default)]
    artifacts: Vec<String>,
    #[serde(skip)]
    workspace: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum Python {
    Script {
        interpreter: PathBuf,
        script: String,
    },
    Inline {
        interpreter: PathBuf,
        #[serde(default = "default_python_source")]
        max_source_bytes: usize,
    },
}

fn default_python_source() -> usize {
    16 * 1024
}

impl Python {
    fn interpreter(&self) -> &Path {
        match self {
            Self::Script { interpreter, .. } | Self::Inline { interpreter, .. } => interpreter,
        }
    }

    fn valid(&self) -> bool {
        executable_path(self.interpreter())
            && match self {
                Self::Script { script, .. } => files::components(script, false).is_ok(),
                Self::Inline {
                    max_source_bytes, ..
                } => (1..=MAX_PYTHON_SOURCE_BYTES).contains(max_source_bytes),
            }
    }

    fn description(&self) -> Value {
        match self {
            Self::Script { script, .. } => json!({"mode":"script","script":script}),
            Self::Inline {
                max_source_bytes, ..
            } => json!({"mode":"inline","max_source_bytes":max_source_bytes}),
        }
    }
}

fn executable_path(path: &Path) -> bool {
    path.is_absolute()
        && (!cfg!(windows)
            || path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
}

fn default_timeout() -> u64 {
    1800
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Parameter {
    name: String,
    kind: Kind,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Kind {
    String,
    Integer { min: i64, max: i64 },
    Boolean,
    Choice { values: Vec<String> },
}

impl Kind {
    fn schema(&self) -> Value {
        match self {
            Self::String => json!({"type":"string","maxLength":MAX_STRING}),
            Self::Integer { min, max } => json!({"type":"integer","minimum":min,"maximum":max}),
            Self::Boolean => json!({"type":"boolean"}),
            Self::Choice { values } => json!({"type":"string","enum":values}),
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Integer { min, max } => min <= max,
            Self::Choice { values } => {
                !values.is_empty()
                    && values.len() <= 16
                    && values.iter().all(|value| text(value, 128))
            }
            _ => true,
        }
    }

    fn argument(&self, value: &Value) -> Decision<String> {
        match self {
            Self::String => value
                .as_str()
                .filter(|value| text(value, MAX_STRING) && !value.starts_with(['-', '/', '@']))
                .map(str::to_owned),
            Self::Integer { min, max } => value
                .as_i64()
                .filter(|number| (min..=max).contains(&number))
                .map(|number| number.to_string()),
            Self::Boolean => value.as_bool().map(|flag| flag.to_string()),
            Self::Choice { values } => value
                .as_str()
                .filter(|value| values.iter().any(|allowed| allowed == value))
                .map(str::to_owned),
        }
        .ok_or(Refusal::InvalidRequest)
    }
}

fn text(value: &str, max: usize) -> bool {
    value.len() <= max && !value.chars().any(char::is_control)
}

// Batch scripts use a fixed quoted literal. Dynamic arguments use the native
// argv path, including when the registered executable is a script interpreter.
pub(crate) fn batch_path(path: &Path) -> bool {
    cfg!(windows)
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
        && path.to_str().is_some_and(|value| {
            !value.is_empty()
                && !value.starts_with(r"\\")
                && !value.contains(['%', '!', '^', '&', '|', '(', ')', '<', '>', '"'])
                && !value.chars().any(char::is_control)
        })
}

impl Recipe {
    pub(in crate::project_tool) fn inline_python(&self) -> bool {
        matches!(self.python, Some(Python::Inline { .. }))
    }

    pub(in crate::project_tool) fn resolve_workspace(&mut self, paths: &profile::workspace::Paths<'_>) -> Decision<()> {
        if let Some(program) = &mut self.executable {
            *program = paths.program(program)?;
        }
        if let Some(python) = &mut self.python {
            match python {
                Python::Script { interpreter, .. } => *interpreter = paths.program(interpreter)?,
                Python::Inline { .. } => return Err(Refusal::ToolNotGranted),
            }
        }
        for parameter in &self.parameters {
            if let Kind::Choice { values } = &parameter.kind {
                if values.iter().any(|value| !profile::workspace::relative_argument(value)) {
                    return Err(Refusal::ArgumentsNotGranted);
                }
            }
        }
        paths.arguments(&mut self.args)?;
        paths.environment(&mut self.env)?;
        self.workspace = true;
        Ok(())
    }

    pub(in super::super) fn valid(&self) -> bool {
        self.invalid_field().is_none()
    }

    pub(in super::super) fn invalid_field(&self) -> Option<&'static str> {
        let mut parameters = BTreeSet::new();
        let executable = match (&self.executable, &self.script, &self.python) {
            (Some(path), None, None) => executable_path(path),
            (None, Some(path), None) => {
                self.parameters.is_empty()
                    && self.args.is_empty()
                    && files::components(path, false).is_ok()
                    && batch_path(Path::new(path))
            }
            (None, None, Some(python)) => python.valid(),
            _ => false,
        };
        let launcher = if self.python.is_some() { "python" } else if self.script.is_some() { "script" } else { "executable" };
        [
            (executable, launcher),
            (self.args.len() <= 32 && self.args.iter().all(|arg| text(arg, 4096)), "args"),
            (providers::valid_env(&self.env), "env"),
            ((1..=MAX_JOB_SECONDS).contains(&self.timeout_seconds), "timeout_seconds"),
            (self.artifacts.len() <= MAX_ARTIFACTS && self
                .artifacts
                .iter()
                .all(|path| files::components(path, false).is_ok()), "artifacts"),
            (self.parameters.len() <= MAX_PARAMETERS && self.parameters.iter().all(|param| {
                registration::valid_name(&param.name)
                    && parameters.insert(&param.name)
                    && !(param.name == PYTHON_SOURCE
                        && matches!(self.python, Some(Python::Inline { .. })))
                    && param.kind.valid()
            }), "parameters"),
        ].into_iter().find_map(|(valid, field)| (!valid).then_some(field))
    }

    pub(in crate::project_tool) fn describe(&self, name: &str) -> Value {
        let mut properties: Map<String, Value> = self
            .parameters
            .iter()
            .map(|param| (param.name.clone(), param.kind.schema()))
            .collect();
        let mut required: Vec<&str> = self
            .parameters
            .iter()
            .map(|param| param.name.as_str())
            .collect();
        if let Some(Python::Inline {
            max_source_bytes, ..
        }) = self.python
        {
            properties.insert(PYTHON_SOURCE.into(), json!({"type":"string","minLength":1,
                "maxLength":max_source_bytes,"description":"Python source for this owner-enabled job."}));
            required.push(PYTHON_SOURCE);
        }
        let mut description = json!({"job":name,"root":self.root,"timeout_seconds":self.timeout_seconds,
            "args_schema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "artifacts":self.artifacts});
        if let Some(python) = &self.python {
            description["python"] = python.description();
        }
        description
    }

    pub(super) fn plan(
        &self,
        root: PathBuf,
        identity: profile::DirectoryId,
        args: &Value,
    ) -> Decision<Plan> {
        let inline = matches!(self.python, Some(Python::Inline { .. }));
        if !self.valid()
            || args.as_object().map_or(true, |args| {
                args.len() != self.parameters.len() + usize::from(inline)
            })
        {
            return Err(Refusal::InvalidRequest);
        }
        let mut argv = self.args.clone();
        for param in &self.parameters {
            let argument = param.kind.argument(args.get(&param.name).ok_or(Refusal::InvalidRequest)?)?;
            if self.workspace && !profile::workspace::relative_argument(&argument) {
                return Err(Refusal::ArgumentsNotGranted);
            }
            argv.push(argument);
        }
        let mut script = self.script.clone();
        let mut script_id = None;
        let mut source = None;
        let (program, kind) = if let Some(python) = &self.python {
            let interpreter = registration::executable(python.interpreter())?;
            let input = match python {
                Python::Script { script: name, .. } => {
                    let (file, path) = files::declared_file(&root, identity, name)?;
                    let id =
                        platform::FileIdentity::of(&file).map_err(|_| Refusal::FileUnavailable)?;
                    script = Some(name.clone());
                    script_id = Some(profile::DirectoryId {
                        device: id.device,
                        inode: id.inode,
                    });
                    path.into_os_string()
                        .into_string()
                        .map_err(|_| Refusal::InvalidRequest)?
                }
                Python::Inline {
                    max_source_bytes, ..
                } => {
                    let code = args[PYTHON_SOURCE]
                        .as_str()
                        .filter(|code| {
                            !code.trim().is_empty()
                                && code.len() <= *max_source_bytes
                                && !code.contains('\0')
                        })
                        .ok_or(Refusal::InvalidRequest)?;
                    source = Some(code.to_owned());
                    "-".into()
                }
            };
            argv.splice(0..0, ["-u".into(), input]);
            (interpreter, LaunchKind::Argv)
        } else if let Some(script) = &self.script {
            let (_, path) = files::declared_file(&root, identity, script)?;
            if !batch_path(&path) {
                return Err(Refusal::InvalidRequest);
            }
            (path, LaunchKind::Batch)
        } else {
            let path =
                registration::executable(self.executable.as_ref().ok_or(Refusal::InvalidRequest)?)?;
            (path, LaunchKind::Argv)
        };
        let program_id = profile::DirectoryId::read(&program)?;
        Ok(Plan {
            root,
            identity,
            logical_root: self.root.clone(),
            program,
            program_id,
            kind,
            argv,
            source,
            script_id,
            env: self.env.clone(),
            timeout_seconds: self.timeout_seconds,
            artifacts: self.artifacts.clone(),
            script,
        })
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LaunchKind {
    Argv,
    Batch,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub(crate) root: PathBuf,
    identity: profile::DirectoryId,
    logical_root: String,
    pub(crate) program: PathBuf,
    program_id: profile::DirectoryId,
    pub(crate) kind: LaunchKind,
    pub(crate) argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    script_id: Option<profile::DirectoryId>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) timeout_seconds: u64,
    artifacts: Vec<String>,
    script: Option<String>,
}

impl Plan {
    pub(crate) fn begin_review(&self, checkout: PathBuf) -> Option<super::review::Start> {
        self.root.strip_prefix(&checkout).ok()?;
        super::review::Start::new(checkout)
    }

    pub(crate) fn finish_review(&self, start: super::review::Start, artifacts: &[Value]) -> Option<super::review::JobResult> {
        super::review::JobResult::finish(start, &self.root, self.identity, &self.logical_root, artifacts)
    }

    pub(crate) fn pin(
        &self,
    ) -> Decision<(
        crate::state::repositories::directory::Directory,
        Option<fs::File>,
    )> {
        use crate::state::repositories::directory::Directory;
        #[cfg(windows)]
        let root = Directory::open_for_project_rename(&self.root);
        #[cfg(unix)]
        let root = Directory::open(&self.root);
        let root = root.map_err(|_| Refusal::FileUnavailable)?;
        if root.object().ok() != Some((self.identity.device, self.identity.inode)) {
            return Err(Refusal::WrongProject);
        }
        root.verify().map_err(|_| Refusal::FileUnavailable)?;
        if self.kind == LaunchKind::Argv
            && (platform::canonical(&self.program).ok().as_ref() != Some(&self.program)
                || profile::DirectoryId::read(&self.program)? != self.program_id
                || !platform::executable(&self.program))
        {
            return Err(Refusal::ToolUnavailable);
        }
        let script = if let Some(name) = &self.script {
            #[cfg(windows)]
            let (file, path) = files::declared_script(&self.root, self.identity, name)?;
            #[cfg(unix)]
            let (file, path) = files::declared_file(&self.root, self.identity, name)?;
            let identity =
                platform::FileIdentity::of(&file).map_err(|_| Refusal::FileUnavailable)?;
            let expected = self.script_id.unwrap_or(self.program_id);
            let path_matches = match self.kind {
                LaunchKind::Batch => path == self.program && batch_path(&path),
                LaunchKind::Argv => {
                    self.script_id.is_some()
                        && self
                            .argv
                            .get(1)
                            .is_some_and(|argument| Path::new(argument) == path)
                }
            };
            if !path_matches
                || (identity.device, identity.inode) != (expected.device, expected.inode)
            {
                return Err(Refusal::WrongProject);
            }
            Some(file)
        } else {
            None
        };
        Ok((root, script))
    }

    pub(crate) fn inspect_artifacts(&self) -> Vec<Option<(platform::FileIdentity, u64)>> {
        self.artifacts
            .iter()
            .map(|path| {
                files::declared_file(&self.root, self.identity, path)
                    .ok()
                    .and_then(|(file, _)| {
                        Some((
                            platform::FileIdentity::of(&file).ok()?,
                            file.metadata().ok()?.len(),
                        ))
                    })
            })
            .collect()
    }

    pub(crate) fn results(
        &self,
        before: &[Option<(platform::FileIdentity, u64)>],
    ) -> (Vec<Value>, bool) {
        let after = self.inspect_artifacts();
        let ready = after.iter().all(Option::is_some);
        let files = self
            .artifacts
            .iter()
            .zip(before)
            .zip(after)
            .map(|((path, before), after)| match after {
                Some((identity, size)) => {
                    json!({"root":self.logical_root,"path":path,"status":"present",
                    "size_bytes":size,"fresh":Some((identity,size)) != *before})
                }
                None => json!({"root":self.logical_root,"path":path,"status":"unavailable"}),
            })
            .collect();
        (files, ready)
    }
}
