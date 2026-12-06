//! A machine-local opt-in for a Claude Code launch through an external OmniRoute.
//! Discovery is unauthenticated and makes no inference request.
use crate::{
    cli::{Error, Result},
    config::Config,
    platform,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use uuid::Uuid;

mod installation;

pub const RECIPE: &str = "claude-omniroute-v1";
const TOKEN_FILE: &str = "credential";
const DEFAULT_PORT: u16 = 20128;
const MAX_TOKEN: u64 = 1024;
const MAX_DOCUMENT: u64 = 4096;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    enabled: bool,
    port: u16,
    model: String,
}

impl Selection {
    fn validate(&self) -> Result<()> {
        let model = self.model.strip_prefix("codex/").unwrap_or("");
        if self.port == 0
            || model.is_empty()
            || model.len() > 96
            || !model.as_bytes()[0].is_ascii_alphanumeric()
            || !model
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(Error::new(
                1,
                "Choose a loopback port and an exact codex/<model> ID",
            ));
        }
        Ok(())
    }

    fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn confirmation(&self, credential_reference: &str) -> String {
        let binding = format!(
            "zerus-claude-omniroute-v1\n{}\n{}\n{}\n{credential_reference}",
            self.enabled,
            self.endpoint(),
            self.model,
        );
        format!("{:x}", Sha256::digest(binding))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    revision: Uuid,
    selection: Selection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_confirmation: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    expected_revision: Option<Uuid>,
    selection: Selection,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    expected_revision: Uuid,
    decision: ConfirmationDecision,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum ConfirmationDecision {
    Confirm { credential_reference: String },
    Revoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    NotDetected,
    Unconfigured,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    NoListener,
    MissingProfile,
    Disabled,
    MessagesUnavailable,
    RouteUnverified,
    CredentialUnavailable,
    ClaudeUnavailable,
    Verified,
    OwnerConfirmed,
}

#[derive(Serialize)]
struct View {
    status: Status,
    reason: Reason,
    profile: Option<Profile>,
    default_port: u16,
    confirmation_reference: Option<String>,
    #[serde(skip)]
    authorization: Option<CredentialAuthorization>,
}

impl View {
    fn require_approved_claude(mut self, available: impl FnOnce() -> bool) -> Self {
        if (self.authorization.is_some() || self.confirmation_reference.is_some()) && !available() {
            self.status = Status::Unconfigured;
            self.reason = Reason::ClaudeUnavailable;
            self.authorization = None;
            self.confirmation_reference = None;
        }
        self
    }
}

enum CredentialAuthorization {
    Verified([u8; 32]),
    OwnerConfirmed(String),
}

/// A gateway adapter must establish this from effective policy for this exact
/// credential reference and endpoint. A model catalog, a health probe and the
/// model name sent in the request do not establish it.
struct RoutePolicy {
    model: String,
    responses: bool,
    no_fallback: bool,
    credential_digest: [u8; 32],
}

fn effective_policy(_endpoint: &str, _credential: &Path) -> Option<RoutePolicy> {
    // OmniRoute's public API does not attest to the effective model,
    // translator and no-fallback rule for this exact inference credential.
    // Its model listing can also refresh providers. Do not query it or turn
    // a socket response/dashboard configuration into launch permission.
    None
}

fn error(message: &'static str) -> Error {
    Error::new(1, message)
}

fn bounded(mut input: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "input exceeded its limit",
        ));
    }
    Ok(bytes)
}

fn private_file(path: &Path) -> io::Result<File> {
    // Check the type before opening so a named pipe cannot block this reader.
    if !platform::verify_private(path, platform::Private::File)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    platform::no_follow(&mut options);
    let file = options.open(path)?;
    if !platform::verify_private_file(&file)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn credential_reference(file: &File) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata().ok()?;
    if !(1..=MAX_TOKEN).contains(&metadata.len()) {
        return None;
    }
    // Fingerprint only the local file object and its version. Its contents
    // are first read in the verified native spawn path.
    let reference = format!(
        "{}:{}:{}:{}:{}",
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        metadata.len(),
    );
    Some(format!("{:x}", Sha256::digest(reference)))
}

#[cfg(not(target_os = "linux"))]
fn credential_reference(_: &File) -> Option<String> {
    // These platforms do not have the verified launch path yet.
    None
}

struct Store(PathBuf);

impl Store {
    fn configured(config: &Config) -> Result<Self> {
        let directory = std::path::absolute(&config.dir)?.join("claude-omniroute");
        Ok(Self(directory))
    }

    fn verify(&self) -> io::Result<()> {
        if !platform::verify_private(&self.0, platform::Private::Directory)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn load(&self) -> Result<Option<Profile>> {
        let result = self
            .verify()
            .and_then(|()| private_file(&self.0.join("profile.json")));
        let file = match result {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => {
                return Err(error(
                    "The local OmniRoute profile could not be read privately",
                ))
            }
        };
        let bytes = bounded(file, MAX_DOCUMENT)
            .map_err(|_| error("The local OmniRoute profile could not be read"))?;
        let profile: Profile = serde_json::from_slice(&bytes)
            .map_err(|_| error("The local OmniRoute profile is invalid"))?;
        if profile.revision.is_nil() {
            return Err(error("The local OmniRoute profile is invalid"));
        }
        profile.selection.validate()?;
        Ok(Some(profile))
    }

    fn lock(&self) -> Result<zerus_file_lock::OwnedLock> {
        self.verify()?;
        let lock = self.0.join("profile.lock");
        let file = match platform::private_open(OpenOptions::new().write(true).create_new(true))
            .open(&lock)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => private_file(&lock)?,
            Err(e) => return Err(e.into()),
        };
        fs2::FileExt::try_lock_exclusive(&file)
            .map_err(|_| error("OmniRoute settings are busy. Refresh and try again."))?;
        Ok(zerus_file_lock::OwnedLock::acquired(file))
    }

    fn save(&self, change: Change) -> Result<Profile> {
        change.selection.validate()?;
        platform::private_dir(&self.0)?;
        let _guard = self.lock()?;
        let previous = self.load()?;
        if previous.as_ref().map(|profile| profile.revision) != change.expected_revision {
            return Err(error("OmniRoute settings changed. Refresh before saving."));
        }
        let confirmation = previous
            .filter(|profile| profile.selection == change.selection)
            .and_then(|profile| profile.owner_confirmation);
        self.persist(change.selection, confirmation)
    }

    fn confirm(&self, change: Confirmation) -> Result<Profile> {
        self.confirm_with(change, approved_claude_available)
    }

    fn confirm_with(
        &self,
        change: Confirmation,
        available: impl FnOnce() -> bool,
    ) -> Result<Profile> {
        let _guard = self.lock()?;
        let Some(profile) = self
            .load()?
            .filter(|p| p.revision == change.expected_revision)
        else {
            return Err(error(
                "OmniRoute settings changed. Refresh before confirming.",
            ));
        };
        let confirmation = match change.decision {
            ConfirmationDecision::Revoke => None,
            ConfirmationDecision::Confirm {
                credential_reference,
            } => {
                let (_, _, current) =
                    self.probe(profile.selection.port, Some(&profile), effective_policy);
                if current.as_ref() != Some(&credential_reference) {
                    return Err(error(
                        "The OmniRoute route or credential reference changed. Refresh before confirming.",
                    ));
                }
                if !available() {
                    return Err(error(
                        "The approved Claude Code installation for OmniRoute is unavailable",
                    ));
                }
                Some(profile.selection.confirmation(&credential_reference))
            }
        };
        self.persist(profile.selection, confirmation)
    }

    fn persist(&self, selection: Selection, owner_confirmation: Option<String>) -> Result<Profile> {
        let profile = Profile {
            revision: Uuid::new_v4(),
            selection,
            owner_confirmation,
        };
        let mut output = tempfile::NamedTempFile::new_in(&self.0)?;
        platform::make_private(output.as_file())?;
        serde_json::to_writer(&mut output, &profile)
            .map_err(|_| error("Could not encode OmniRoute settings"))?;
        output.flush()?;
        output.as_file().sync_all()?;
        output
            .persist(self.0.join("profile.json"))
            .map_err(|e| e.error)?;
        Ok(profile)
    }

    fn view(&self) -> Result<View> {
        Ok(self
            .view_with(effective_policy)?
            .require_approved_claude(approved_claude_available))
    }

    fn view_with(&self, policy: impl Fn(&str, &Path) -> Option<RoutePolicy>) -> Result<View> {
        let profile = self.load()?;
        let port = profile.as_ref().map_or(DEFAULT_PORT, |p| p.selection.port);
        let (reason, authorization, confirmation_reference) =
            self.probe(port, profile.as_ref(), policy);
        let status = match reason {
            Reason::NoListener => Status::NotDetected,
            Reason::Verified | Reason::OwnerConfirmed => Status::Ready,
            _ => Status::Unconfigured,
        };
        Ok(View {
            status,
            reason,
            profile,
            default_port: DEFAULT_PORT,
            authorization,
            confirmation_reference,
        })
    }

    fn probe(
        &self,
        port: u16,
        profile: Option<&Profile>,
        policy: impl Fn(&str, &Path) -> Option<RoutePolicy>,
    ) -> (Reason, Option<CredentialAuthorization>, Option<String>) {
        let endpoint = format!("http://127.0.0.1:{port}");
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_millis(700)))
            .build()
            .new_agent();
        let health = agent.get(format!("{endpoint}/api/health/ping")).call();
        let ok = health
            .ok()
            .filter(|response| response.status() == 200)
            .and_then(|response| bounded(response.into_body().into_reader(), MAX_DOCUMENT).ok())
            .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok())
            .is_some_and(|body| body["status"] == "ok" && body["latencyMs"].is_number());
        if !ok {
            return (Reason::NoListener, None, None);
        }
        let Some(profile) = profile else {
            return (Reason::MissingProfile, None, None);
        };
        if !profile.selection.enabled {
            return (Reason::Disabled, None, None);
        }
        let messages = agent
            .options(format!("{endpoint}/v1/messages"))
            .call()
            .ok()
            .filter(|response| response.status() == 204)
            .and_then(|response| {
                response
                    .headers()
                    .get("Access-Control-Allow-Methods")?
                    .to_str()
                    .ok()
                    .map(|value| value.split(',').any(|method| method.trim() == "POST"))
            })
            .unwrap_or(false);
        if !messages {
            return (Reason::MessagesUnavailable, None, None);
        }
        let credential = self.0.join(TOKEN_FILE);
        let Ok(file) = private_file(&credential) else {
            return (Reason::CredentialUnavailable, None, None);
        };
        let reference = credential_reference(&file);
        if let Some(policy) = policy(&endpoint, &credential).filter(|policy| {
            policy.model == profile.selection.model && policy.responses && policy.no_fallback
        }) {
            return (
                Reason::Verified,
                Some(CredentialAuthorization::Verified(policy.credential_digest)),
                None,
            );
        }
        if let Some(reference) = reference.as_ref().filter(|reference| {
            profile.owner_confirmation.as_ref() == Some(&profile.selection.confirmation(reference))
        }) {
            return (
                Reason::OwnerConfirmed,
                Some(CredentialAuthorization::OwnerConfirmed(reference.clone())),
                None,
            );
        }
        (Reason::RouteUnverified, None, reference)
    }
}

fn verified_profile(view: View, expected: Uuid) -> Result<(Profile, CredentialAuthorization)> {
    let Some(profile) = view.profile.filter(|profile| profile.revision == expected) else {
        return Err(error(
            "OmniRoute settings changed. Refresh before starting a test session.",
        ));
    };
    let Some(authorization) = view.authorization else {
        return Err(error(
            "OmniRoute is not ready for this test session. Check its status in Settings.",
        ));
    };
    Ok((profile, authorization))
}

pub fn status_or_save(config: &Config, args: &[String]) -> Result<i32> {
    let store = Store::configured(config)?;
    match args {
        [op, format] if op == "status" && format == "--json" => {}
        [op, format] if op == "set" && format == "--json" => {
            let input = bounded(io::stdin().lock(), MAX_DOCUMENT)
                .map_err(|_| error("Could not read the OmniRoute profile change"))?;
            let change = serde_json::from_slice(crate::state::without_bom(&input))
                .map_err(|_| error("Invalid OmniRoute profile change"))?;
            store.save(change)?;
        }
        [op, format] if op == "confirm-route" && format == "--json" => {
            let input = bounded(io::stdin().lock(), MAX_DOCUMENT)
                .map_err(|_| error("Could not read the OmniRoute confirmation"))?;
            let change = serde_json::from_slice(crate::state::without_bom(&input))
                .map_err(|_| error("Invalid OmniRoute confirmation"))?;
            store.confirm(change)?;
        }
        _ => {
            return Err(error(
                "Use account claude-gateway status, set or confirm-route with --json",
            ))
        }
    }
    let output = serde_json::to_string(&store.view()?)
        .map_err(|_| error("Could not encode OmniRoute status"))?;
    println!("{output}");
    Ok(0)
}

pub fn recipe(config: &Config, revision: &str) -> Result<Vec<String>> {
    let requested = Uuid::parse_str(revision)
        .map_err(|_| error("Choose the current OmniRoute profile revision"))?;
    let (profile, _) = verified_profile(Store::configured(config)?.view()?, requested)?;
    // This is a private supervisor recipe, never a native command. On an
    // older supervisor or an untracked launch, "/" cannot execute a program.
    Ok(vec![
        "/".into(),
        RECIPE.into(),
        profile.revision.to_string(),
    ])
}

pub fn is_recipe(argv: &[String]) -> bool {
    argv.first().is_some_and(|word| word == "/") && argv.get(1).is_some_and(|word| word == RECIPE)
}

fn approved_claude(
    installed: impl FnOnce() -> Result<installation::Claude>,
) -> Result<installation::Claude> {
    // The current adapter has no verified Windows/macOS managed-policy
    // reader. A future effective-policy adapter must also clear this gate.
    if !cfg!(target_os = "linux") {
        return Err(error(
            "OmniRoute launch policy could not be verified on this computer",
        ));
    }
    managed_settings_are_absent(Path::new("/etc/claude-code"))?;
    installed()
}

fn approved_claude_available() -> bool {
    approved_claude(installation::Claude::discover).is_ok()
}

pub struct Launch {
    store: Store,
    profile: Profile,
    authorization: CredentialAuthorization,
    pub home: PathBuf,
    installed: installation::Claude,
}

impl Launch {
    pub fn prepare(config: &Config, argv: &[String], session: &str) -> Result<Self> {
        let [_, _, revision] = argv else {
            return Err(error("Invalid OmniRoute launch recipe"));
        };
        let revision =
            Uuid::parse_str(revision).map_err(|_| error("Invalid OmniRoute launch revision"))?;
        let store = Store::configured(config)?;
        Self::prepare_with(
            store,
            revision,
            session,
            effective_policy,
            installation::Claude::discover,
        )
    }

    fn prepare_with(
        store: Store,
        revision: Uuid,
        session: &str,
        policy: impl Fn(&str, &Path) -> Option<RoutePolicy>,
        installed: impl FnOnce() -> Result<installation::Claude>,
    ) -> Result<Self> {
        let (profile, authorization) = verified_profile(store.view_with(policy)?, revision)?;
        let installed = approved_claude(installed)?;
        let id = Uuid::parse_str(session)
            .map_err(|_| error("Missing new OmniRoute session identity"))?;
        let homes = store.0.join("sessions");
        platform::private_dir(&homes)?;
        if !platform::verify_private(&homes, platform::Private::Directory)? {
            return Err(error(
                "The private Claude settings directory is unavailable",
            ));
        }
        let mut settings = tempfile::Builder::new();
        let prefix = format!("{id}-");
        let home = settings.prefix(&prefix).tempdir_in(&homes)?.keep();
        platform::restrict_dir(&home)?;
        Ok(Self {
            store,
            profile,
            authorization,
            home,
            installed,
        })
    }

    pub fn spawn(&self) -> Result<std::process::Child> {
        // Settings writes take the same bounded lock. A disable/replacement
        // that won before spawn invalidates this original profile.
        let _guard = self.store.lock()?;
        if self.store.load()?.as_ref() != Some(&self.profile) {
            return Err(error(
                "OmniRoute settings changed before Claude Code could start",
            ));
        }
        managed_settings_are_absent(Path::new("/etc/claude-code"))?;
        self.check_settings()?;
        zerus_client_core::child_environment::spawn(&mut self.command()?)
            .map_err(|_| error("Could not start the verified Claude Code process"))
    }

    fn check_settings(&self) -> Result<()> {
        let settings = match private_file(&self.home.join("settings.json")) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(error("The private Claude settings could not be verified")),
        };
        let bytes = bounded(settings, 128 * 1024)?;
        let parsed: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| error("The private Claude settings could not be verified"))?;
        // This is a fresh directory. The supervisor has only installed hooks.
        if parsed
            .as_object()
            .is_none_or(|object| object.keys().any(|key| key != "hooks"))
        {
            return Err(error(
                "The private Claude settings contain unexpected overrides",
            ));
        }
        Ok(())
    }

    pub fn version_command(&self) -> Result<Command> {
        let mut command = self.installed.command()?;
        command.env_clear().current_dir("/").arg("--version");
        Ok(command)
    }

    fn command(&self) -> Result<Command> {
        let mut command = self.installed.command()?;
        let path = self.store.0.join(TOKEN_FILE);
        let file = private_file(&path)
            .map_err(|_| error("The local OmniRoute credential could not be read privately"))?;
        if let CredentialAuthorization::OwnerConfirmed(expected) = &self.authorization {
            if credential_reference(&file).as_ref() != Some(expected) {
                return Err(error(
                    "The local OmniRoute credential reference changed before launch",
                ));
            }
        }
        let credential = bounded(&file, MAX_TOKEN)
            .map_err(|_| error("The local OmniRoute credential could not be read privately"))?;
        let token = std::str::from_utf8(&credential)
            .map_err(|_| error("The local OmniRoute credential is invalid"))?;
        let token = token.trim_end_matches(['\n', '\r']);
        if token.is_empty()
            || !token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte))
        {
            return Err(error("The local OmniRoute credential is invalid"));
        }
        let verified = match &self.authorization {
            CredentialAuthorization::Verified(digest) => {
                Sha256::digest(token.as_bytes())[..] == *digest
            }
            CredentialAuthorization::OwnerConfirmed(expected) => {
                credential_reference(&file).as_ref() == Some(expected)
                    && private_file(&path)
                        .ok()
                        .as_ref()
                        .and_then(credential_reference)
                        .as_ref()
                        == Some(expected)
            }
        };
        if !verified {
            return Err(error(
                "The local OmniRoute credential changed before launch",
            ));
        }
        let model = &self.profile.selection.model;
        command.env_clear();
        // Keep the tracked hook's exact hgs context, plus ordinary locale and
        // terminal properties. Login-shell credentials, proxy and loader
        // substitutions must never inherit into this alternate route.
        for key in [
            "USER",
            "LOGNAME",
            "SHELL",
            "TERM",
            "COLORTERM",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TMPDIR",
            "TMUX",
            "TMUX_PANE",
            "HGS_SESSION",
            "HGS_SESSION_ID",
            "HGS_AGENT",
            "HGS_RUN_ID",
            "HGS_STATE_DIR",
            "HGS_CONFIG_DIR",
            "HGS_EXECUTABLE",
            "HGS_ACCOUNT_ID",
            "HGS_CLIENT",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("CLAUDE_CONFIG_DIR", &self.home)
            .env("DISABLE_AUTOUPDATER", "1")
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("CLAUDE_CODE_SUBPROCESS_ENV_SCRUB", "1")
            .env("ANTHROPIC_BASE_URL", self.profile.selection.endpoint())
            .env("ANTHROPIC_AUTH_TOKEN", token)
            .env("ANTHROPIC_MODEL", model)
            .env("ANTHROPIC_DEFAULT_OPUS_MODEL", model)
            .env("ANTHROPIC_DEFAULT_SONNET_MODEL", model)
            .env("ANTHROPIC_DEFAULT_HAIKU_MODEL", model)
            .env("ANTHROPIC_SMALL_FAST_MODEL", model)
            .args([
                "--setting-sources",
                "user",
                "--strict-mcp-config",
                "--no-chrome",
                "--permission-mode",
                "default",
                "--model",
                model,
            ]);
        Ok(command)
    }
}

fn managed_settings_are_absent(directory: &Path) -> Result<()> {
    for name in ["managed-settings.json", "managed-settings.d"] {
        match fs::symlink_metadata(directory.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => {
                return Err(error(
                    "Managed Claude settings cannot be verified for this OmniRoute launch",
                ))
            }
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
