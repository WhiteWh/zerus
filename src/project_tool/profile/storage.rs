//! R6 profiles retain their flat default grants. Worktree authority is
//! stored separately and moves between the two files in withdrawal order.
use super::*;

const FLAT: &str = "json";
const SCOPED: &str = "worktree-grants";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ScopeFile {
    schema: u32,
    anchor: String,
    grants: Vec<ScopedAccess>,
    #[serde(default, skip_serializing_if = "workspace::Rules::is_empty")]
    rules: workspace::Rules,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules_revision: Option<Uuid>,
}

fn anchor(stored: &Stored) -> Decision<String> {
    let identity = (
        &stored.profile.project_id,
        stored.machine_id,
        &stored.profile.checkout,
        stored.checkout_id,
    );
    let bytes = serde_json::to_vec(&identity).map_err(|_| Refusal::LocalUnavailable)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn read_profile(config: &Config, project: &str) -> Decision<Option<Stored>> {
    match read_private_config::<Stored>(config, &filename(project, FLAT)) {
        Ok(stored) if stored.schema == SCHEMA && stored.profile.project_id == project => {
            Ok(Some(stored))
        }
        Ok(_) => Err(Refusal::LocalUnavailable),
        Err(Refusal::ToolNotGranted) => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_scopes(config: &Config, project: &str) -> Decision<Option<ScopeFile>> {
    match read_private_config::<ScopeFile>(config, &filename(project, SCOPED)) {
        Ok(file) if file.schema == SCHEMA && file.grants.len() <= MAX_GRANTS => Ok(Some(file)),
        Ok(_) => Err(Refusal::LocalUnavailable),
        Err(Refusal::ToolNotGranted) => Ok(None),
        Err(error) => Err(error),
    }
}

fn attach_scopes(stored: &mut Stored, scopes: &ScopeFile) -> Decision<()> {
    if anchor(stored)? == scopes.anchor {
        stored.scoped_grants = scopes.grants.clone();
        if scopes.rules_revision == stored.registry_revision {
            stored.workspace_rules = scopes.rules.clone();
        }
    }
    Ok(())
}

pub(super) fn load(config: &Config, project: &str) -> Decision<Option<Stored>> {
    let lock = platform::no_follow(fs::OpenOptions::new().read(true))
        .open(config.dir.join(filename(project, "lock")));
    let _guard = match lock {
        Ok(lock) => {
            fs2::FileExt::try_lock_shared(&lock).map_err(|_| Refusal::LocalUnavailable)?;
            Some(lock)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(Refusal::LocalUnavailable),
    };
    let Some(mut stored) = read_profile(config, project)? else {
        return Ok(None);
    };
    if let Some(scopes) = read_scopes(config, project)? {
        attach_scopes(&mut stored, &scopes)?;
    }
    Ok(Some(stored))
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, Diagnostic> {
    serde_json::to_vec(value).map_err(|_| Refusal::InvalidRequest.into())
}

fn payload(value: &impl Serialize) -> Result<Vec<u8>, Diagnostic> {
    let bytes = encode(value)?;
    if bytes.len() as u64 > MAX_CONFIGURATION {
        return Err(Diagnostic::limit("saved_profile"));
    }
    Ok(bytes)
}

fn persist(
    config: &Config,
    project: &str,
    directory: &Path,
    extension: &str,
    bytes: &[u8],
) -> Result<(), Diagnostic> {
    let unavailable = |_| Refusal::LocalUnavailable;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(unavailable)?;
    platform::owner_only_file(file.path()).map_err(unavailable)?;
    if !platform::verify_private_file(file.as_file()).map_err(unavailable)? {
        return Err(Refusal::LocalUnavailable.into());
    }
    file.write_all(bytes).map_err(unavailable)?;
    file.as_file().sync_all().map_err(unavailable)?;
    platform::persist(file, config.dir.join(filename(project, extension)))
        .map_err(|_| Refusal::LocalUnavailable)?;
    platform::sync_dir(directory).map_err(unavailable)?;
    Ok(())
}

fn publish(
    old_profile: Option<Vec<u8>>,
    mut old_scopes: Option<ScopeFile>,
    stored: &Stored,
    mut write: impl FnMut(&str, &[u8]) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    let flat = payload(stored)?;
    let next_anchor = anchor(stored)?;
    let mut prior = old_scopes.as_ref().map(encode).transpose()?;
    let final_scopes = if prior.is_some() || !stored.scoped_grants.is_empty() || !stored.workspace_rules.is_empty() {
        Some(payload(&ScopeFile {
            schema: SCHEMA,
            anchor: next_anchor.clone(),
            grants: stored.scoped_grants.clone(),
            rules: stored.workspace_rules.clone(),
            rules_revision: (!stored.workspace_rules.is_empty()).then_some(stored.registry_revision).flatten(),
        })?)
    } else {
        None
    };
    let mut withdrawals = None;
    if let Some(old) = &mut old_scopes {
        let before = old.grants.len();
        // Retire the old scope before publishing a default, or changing the
        // anchor so an earlier checkout cannot resurrect stale permissions.
        let same_anchor = old.anchor == next_anchor;
        old.grants.retain(|scope| {
            same_anchor
                && !stored
                    .grants
                    .iter()
                    .any(|session| session.same_label(&scope.session))
        });
        if old.grants.len() != before {
            withdrawals = Some(payload(old)?);
        }
    }
    // Both final payloads have passed the size checks before any withdrawal.
    // The flat profile loses any previous default before a worktree is visible.
    if let Some(bytes) = withdrawals {
        write(SCOPED, &bytes)?;
        prior = Some(bytes);
    }
    if old_profile.as_deref() != Some(flat.as_slice()) {
        write(FLAT, &flat)?;
    }
    if final_scopes != prior {
        if let Some(bytes) = final_scopes {
            write(SCOPED, &bytes)?;
        }
    }
    Ok(())
}

pub(super) fn change_checked(
    config: &Config,
    project: &str,
    update: impl FnOnce(Option<Stored>) -> Result<Stored, Diagnostic>,
) -> Result<Stored, Diagnostic> {
    change_with(config, project, update, |directory, extension, bytes| {
        persist(config, project, directory, extension, bytes)
    })
}

fn change_with(
    config: &Config,
    project: &str,
    update: impl FnOnce(Option<Stored>) -> Result<Stored, Diagnostic>,
    mut write: impl FnMut(&Path, &str, &[u8]) -> Result<(), Diagnostic>,
) -> Result<Stored, Diagnostic> {
    if !field(project, 128) {
        return Err(Diagnostic::from(Refusal::InvalidRequest).field("project_id"));
    }
    let unavailable = |_| Refusal::LocalUnavailable;
    let directory = config.dir.join(DIRECTORY);
    platform::owner_only_dir(&directory).map_err(unavailable)?;
    if !platform::verify_private(&directory, platform::Private::Directory).map_err(unavailable)? {
        return Err(Refusal::LocalUnavailable.into());
    }
    let lock = platform::no_follow(platform::private_open(
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
    ))
    .open(config.dir.join(filename(project, "lock")))
    .map_err(unavailable)?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(unavailable)?;
    let mut previous = read_profile(config, project)?;
    let old_profile = previous.as_ref().map(encode).transpose()?;
    let scopes = read_scopes(config, project)?;
    if let (Some(stored), Some(scopes)) = (&mut previous, &scopes) {
        attach_scopes(stored, scopes)?;
    }
    let stored = update(previous)?;
    publish(old_profile, scopes, &stored, |extension, bytes| {
        write(&directory, extension, bytes)
    })?;
    Ok(stored)
}

#[cfg(all(test, windows))]
pub(super) fn fixture_interrupt_after_one_write(
    config: &Config,
    project: &str,
    update: impl FnOnce(Option<Stored>) -> Result<Stored, Diagnostic>,
) -> Result<Stored, Diagnostic> {
    let mut writes = 0;
    let result = change_with(config, project, update, |directory, extension, bytes| {
        if writes == 1 {
            return Err(Refusal::LocalUnavailable.into());
        }
        persist(config, project, directory, extension, bytes)?;
        writes += 1;
        Ok(())
    });
    if result.is_ok() && writes == 1 {
        return Err(Refusal::OutcomeUnknown.into());
    }
    result
}
