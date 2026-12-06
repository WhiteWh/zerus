//! One original Archive Switch allocation and its recovery evidence.
use super::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};

const LIMIT: usize = 32 * 1024;
const LEGACY_RECORDS: usize = 256;
const LEGACY_WINDOW: Duration = Duration::from_secs(1);

pub(in crate::state) struct Handoff {
    path: PathBuf,
    _guard: storage::Guard,
    legacy: Legacy,
    _legacy_guards: Vec<storage::Guard>,
    attempt: Option<Attempt>,
}

struct Legacy {
    path: PathBuf,
    redirect: PathBuf,
    _guard: storage::Guard,
}

pub(in crate::state) struct RenameGuard {
    scope: session_action::Scope,
    path: PathBuf,
    old_path: PathBuf,
    _guard: Option<storage::Guard>,
    fence: Option<RenameFence>,
}

struct RenameFence {
    attempt: Attempt,
    adopted: bool,
    old: Legacy,
    new: Legacy,
    _legacy_guards: Vec<storage::Guard>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Attempt {
    version: u8,
    pub source: Value,
    intent: Value,
    pub target: startup::Target,
    pub final_name: String,
    pub archive: String,
    pub frontier: Option<transfer::Frontier>,
    pub proof: Option<Proof>,
    pub pausing: bool,
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Proof {
    pub ready: startup::Ready,
    pub terminal: String,
}

impl Handoff {
    pub(super) fn open(name: &str, run: &str, conversation: &str) -> Result<Self> {
        let (directory, redirect) = journal_route(run, conversation);
        let path = directory.join(&redirect);
        let guard = lock(Some(&path.with_extension("lock")))?;
        let mut attempt = attempt_bytes(&path)?
            .map(|bytes| decode_attempt(&bytes))
            .transpose()?;
        if let Some(attempt) = &attempt {
            attempt.check_scope(name, run, conversation)?;
        }
        let pending = |reason| format!("Switch pending: {reason}. Nothing will be repeated automatically.");
        let until = Instant::now() + LEGACY_WINDOW;
        let legacy = Legacy::lock(&directory, name, run, conversation, redirect, until)
            .map_err(pending)?;
        let mut legacy_guards = Vec::new();
        if attempt.is_none() {
            // The parents of the new journal must also survive an admitted launch.
            crate::platform::sync_dir(&root()).map_err(|error| error.to_string())?;
            crate::platform::sync_dir(&directory).map_err(|error| error.to_string())?;
            let (old, exclusions) = lookup_legacy(&legacy.path, &legacy.redirect, run, conversation, until)
                .map_err(pending)?;
            legacy_guards = exclusions;
            if let Some(old) = old {
                old.save(&path).map_err(|error| old.pending(&error))?;
                old.check_scope(name, run, conversation)?;
                attempt = Some(old);
            }
        }
        if let Some(attempt) = &attempt {
            legacy.publish(attempt).map_err(|error| attempt.pending(&error))?;
        }
        Ok(Self { path, _guard: guard, legacy, _legacy_guards: legacy_guards, attempt })
    }

    pub(super) fn existing(&mut self, intent: &Value, scoped: bool) -> Result<bool> {
        let Some(attempt) = &mut self.attempt else { return Ok(false); };
        // Admission is durable before the only call that can spawn a terminal.
        if attempt.frontier.is_none() && attempt.proof.is_none() && !attempt.pausing && !attempt.complete {
            return Ok(false);
        }
        if attempt.retire_exit(&self.path).map_err(|error| attempt.pending(&error))? {
            return Ok(false);
        }
        if !scoped || &attempt.intent != intent {
            return Err(attempt.pending("Use the original Switch request with its run and conversation IDs"));
        }
        Ok(true)
    }

    pub(super) fn retired_run(&self) -> Option<&str> {
        self.attempt.as_ref().filter(|attempt| attempt.exit.is_some()).map(|attempt| attempt.target.run.as_str())
    }

    pub(in crate::state) fn reserve(&mut self, source: &Value, intent: &Value, final_name: &str,
        target: &startup::Target) -> Result<()> {
        if let Some(previous) = &self.attempt {
            session_action::Scope::for_record(&previous.source).check_base(source)?;
            if previous.exit.is_some() {
                previous.check_retry_source()?;
            }
        }
        let attempt = self.attempt.insert(Attempt {
            version: 1,
            source: json!({"name":source["name"], "session_id":source["session_id"],
                "run_id":source["run_id"], "conversation_id":source["conversation_id"],
                "layout":source["layout"], "renamed_at":source["renamed_at"]}),
            intent: intent.clone(), target: target.clone(), final_name: final_name.into(),
            archive: uuid::Uuid::new_v4().to_string(), frontier: None, proof: None,
            pausing: false, complete: false, exit: None,
        });
        attempt.save(&self.path)?;
        self.legacy.publish(attempt)
    }

    pub(in crate::state) fn admit(&mut self, copy: &transfer::Copy) -> Result<()> {
        let attempt = self.attempt.as_mut().ok_or("Switch has no reserved attempt")?;
        attempt.frontier = Some(copy.source.clone());
        attempt.save(&self.path)
    }

    pub(super) fn run(&mut self) -> Result<i32> {
        let attempt = self.attempt.as_mut().ok_or("Switch has no recorded attempt")?;
        if !attempt.complete {
            if attempt.proof.is_none() {
                match attempt.target.observe() {
                    startup::Outcome::Ready(ready) => {
                        let terminal = attempt.target.recheck(&ready).and_then(|record| terminal_id(&record))
                            .map_err(|error| attempt.pending(&error))?;
                        attempt.proof = Some(Proof { ready: *ready, terminal });
                        attempt.save(&self.path)?;
                    }
                    startup::Outcome::Exited(exit) => {
                        let detail = format!("{} exited before Codex was ready ({exit})", attempt.target.name);
                        return Err(match attempt.retire_exit(&self.path) {
                            Ok(true) => format!("{detail}; original {} was kept. Run Switch again to retry.",
                                string(&attempt.source, "name")),
                            Ok(false) => attempt.pending(&detail),
                            Err(error) => attempt.pending(&format!("{detail}; {error}")),
                        });
                    }
                    startup::Outcome::Unknown => {
                        eprintln!("{}", attempt.pending(&format!("{} startup unconfirmed for run {}; check Terminal before trying again. Original {} was kept.",
                            attempt.target.name, attempt.target.run, string(&attempt.source, "name"))));
                        return Ok(zerus_client_core::actions::SWITCH_STARTUP_UNKNOWN);
                    }
                }
            }
            super::finish_archive(attempt, &self.path).map_err(|error| attempt.pending(&error))?;
        }
        println!("hgs: archived {} ({})", string(&attempt.source, "name"), attempt.archive);
        println!("hgs: switched {} to {} with its conversation", string(&attempt.source, "name"), attempt.final_name);
        Ok(0)
    }
}

impl RenameGuard {
    pub(in crate::state) fn eligible(source: &Value) -> bool {
        source["agent"] == "codex" && !string(source, "run_id").is_empty()
            && !string(source, "conversation_id").is_empty()
    }

    pub(in crate::state) fn prepare(source: &Value, new: &str) -> Result<Self> {
        let name = string(source, "name");
        let run = string(source, "run_id");
        let conversation = string(source, "conversation_id");
        let (directory, redirect) = journal_route(run, conversation);
        let path = directory.join(&redirect);
        let old_path = directory.join(format!("{}.json", legacy_key(name, run, conversation)));
        let scope = session_action::Scope::for_record(source);
        if !Self::has_attempt(&path, &old_path)? {
            return Ok(Self { scope, path, old_path, _guard: None, fence: None });
        }
        let lock_path = path.with_extension("lock");
        let until = Instant::now() + LEGACY_WINDOW;
        // Switch takes these locks before the state writer. Rename uses the
        // same order so a pending Switch can never deadlock its own handoff.
        storage::private_dir(lock_path.parent().ok_or("Invalid Switch journal path")?)?;
        let guard = private_journal_lock(&lock_path, until)?
            .ok_or("Archive-original Switch is active; retry rename after it settles")?;
        let canonical = attempt_bytes(&path)?.map(|bytes| decode_attempt(&bytes)).transpose()?;
        let fence = if canonical.is_some() || entry_present(&old_path)? {
            let old = Legacy::lock(&directory, name, run, conversation, redirect.clone(), until)?;
            let adopted = canonical.is_none();
            let (attempt, guards) = if let Some(attempt) = canonical {
                (attempt, Vec::new())
            } else {
                let (attempt, guards) = lookup_legacy(&old.path, &redirect, run, conversation, until)?;
                (attempt.ok_or("The legacy Archive-original Switch could not be verified")?, guards)
            };
            if attempt.source["session_id"] != source["session_id"] || attempt.source["run_id"] != run
                || attempt.source["conversation_id"] != conversation
            {
                return Err("Switch attempt has a different source identity".into());
            }
            let new = Legacy::lock(&directory, new, run, conversation, redirect, until)?;
            Some(RenameFence { attempt, adopted, old, new, _legacy_guards: guards })
        } else {
            None
        };
        Ok(Self { scope, path, old_path, _guard: Some(guard), fence })
    }

    /// Called under the state writer before admitting a Rename or moving its
    /// terminal. Recovery therefore finds the alias ready even after a crash.
    pub(in crate::state) fn publish(&self, source: &Value) -> Result<()> {
        self.scope.check_base(source)?;
        if let Some(fence) = &self.fence {
            if fence.adopted {
                crate::platform::sync_dir(&root()).map_err(|error| error.to_string())?;
                fence.attempt.save(&self.path)?;
            }
            fence.old.publish(&fence.attempt)?;
            fence.new.publish(&fence.attempt)?;
        } else if Self::has_attempt(&self.path, &self.old_path)? {
            // Either Switch writer may have admitted after the initial
            // inspection. Both publish under this same state writer.
            return Err("An Archive-original Switch appeared; retry rename".into());
        }
        Ok(())
    }

    fn has_attempt(path: &Path, old_path: &Path) -> Result<bool> {
        for path in [path, old_path] {
            match fs::symlink_metadata(path) {
                Ok(_) => return Ok(true),
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {}
                Err(error) => return Err(format!("Cannot verify the Archive-original Switch journal before rename: {error}")),
            }
        }
        Ok(false)
    }
}

impl Attempt {
    fn check_scope(&self, name: &str, run: &str, conversation: &str) -> Result<()> {
        if self.source["run_id"] != run || self.source["conversation_id"] != conversation {
            return Err("Switch attempt has a different source identity".into());
        }
        if self.source["name"] != name {
            return Err(self.pending(&format!("Original Switch scope is {}", string(&self.source, "name"))));
        }
        Ok(())
    }

    fn check_retry_source(&self) -> Result<()> {
        let source = storage::current_of(&self.source)?.ok_or("The original Switch source is unavailable")?;
        session_action::Scope::for_record(&self.source).check(&source)?;
        if source["renamed_at"] != self.source["renamed_at"] || self.archived_body()?.is_some()
            || archive::contains_selected(&source)?
        {
            return Err("The original was archived or renamed; a fresh Switch was refused".into());
        }
        Ok(())
    }

    fn retire_exit(&mut self, path: &Path) -> Result<bool> {
        if self.pausing || self.complete || (self.exit.is_none() && self.target.exit_record().is_none()) {
            return Ok(false);
        }
        let _guard = lock(None)?;
        self.check_retry_source()?;
        let Some((record, exit)) = self.target.exit_record() else {
            if self.exit.is_some() && self.target.identity_present()? {
                return Err("The retired target's identity changed; review its saved binding".into());
            }
            return Ok(self.exit.is_some());
        };
        if terminal_live(&live()?, &record)? || supervisor::owned_pending(&record)
            || !attempts::identities_gone(&record) || processes::any_live(&record, None)
            || terminating::pending(&record)
        {
            return Ok(false);
        }
        if self.exit.is_none() {
            self.exit = Some(exit);
            self.save(path)?;
        }
        attempts::retire_switch_target(&record)?;
        Ok(true)
    }

    pub(super) fn save(&self, path: &Path) -> Result<()> {
        let value = serde_json::to_string(self).map_err(|e| e.to_string())?;
        if value.len() > LIMIT { return Err("Switch attempt exceeds its size limit".into()); }
        atomic(path, &value)
    }

    pub(super) fn archived_body(&self) -> Result<Option<Value>> {
        match std::fs::symlink_metadata(archive::path(&self.archive)?) {
            Ok(_) => archive::read_archive(string(&self.source, "name"), &self.archive).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn pending(&self, reason: &str) -> String {
        let terminal = self.proof.as_ref().map(|p| format!(" terminal {}", p.terminal)).unwrap_or_default();
        let archive = self.archived_body().ok().flatten().filter(|body| {
            session_action::Scope::for_record(&self.source).check_base(body).is_ok()
        }).map(|_| format!(", original archive {}", self.archive)).unwrap_or_default();
        format!("{reason}; Switch pending for staged target {}{terminal}{archive}. Nothing will be repeated automatically.", self.target.name)
    }
}

fn attempt_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    match storage::bounded_bytes(
        path, LIMIT as u64, "Switch attempt is not a regular file", "Switch attempt exceeds its size limit",
    ) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn decode_attempt(bytes: &[u8]) -> Result<Attempt> {
    let attempt: Attempt = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if attempt.version != 1 || !session_id::canonical(string(&attempt.source, "session_id"))
        || ["name", "run_id", "conversation_id"].iter().any(|key| string(&attempt.source, key).is_empty())
    {
        return Err("Invalid Switch attempt source identity".into());
    }
    Ok(attempt)
}

fn legacy_key(name: &str, run: &str, conversation: &str) -> String {
    storage::label_key(&json!([name, run, conversation]).to_string())
}

fn journal_route(run: &str, conversation: &str) -> (PathBuf, PathBuf) {
    let key = storage::label_key(&json!([run, conversation]).to_string());
    (root().join("switch-handoffs"), Path::new("by-run").join(format!("{key}.json")))
}

fn private_journal_lock(path: &Path, until: Instant) -> Result<Option<storage::Guard>> {
    let parent = crate::platform::canonical(path.parent().ok_or("Invalid Switch lock path")?)
        .map_err(|error| error.to_string())?;
    let name = path.file_name().and_then(|leaf| leaf.to_str()).ok_or("Invalid Switch lock name")?;
    let directory = repositories::directory::Directory::open(&parent)?;
    storage::lock_open_until(directory.open_private_lock(name)?, until)
}

impl Legacy {
    fn lock(
        directory: &Path, name: &str, run: &str, conversation: &str, redirect: PathBuf, until: Instant,
    ) -> Result<Self> {
        let directory = crate::platform::canonical(directory).map_err(|error| error.to_string())?;
        let key = legacy_key(name, run, conversation);
        let guard = private_journal_lock(&directory.join(format!("{key}.lock")), until)?
            .ok_or("legacy Switch attempt lookup timed out")?;
        Ok(Self { path: directory.join(format!("{key}.json")), redirect, _guard: guard })
    }

    fn publish(&self, attempt: &Attempt) -> Result<()> {
        let directory = self.path.parent().unwrap();
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.is_symlink() => {
                if legacy_redirect(&self.path)? != self.redirect {
                    return Err("Legacy Switch redirect has a different source identity".into());
                }
            }
            Ok(_) => {
                let old = attempt_bytes(&self.path)?.ok_or("Legacy Switch attempt disappeared")?;
                if serde_json::to_value(decode_attempt(&old)?).map_err(|error| error.to_string())?
                    != serde_json::to_value(attempt).map_err(|error| error.to_string())?
                {
                    return Err("Legacy Switch journal differs from the recorded attempt".into());
                }
                let staged = tempfile::tempdir_in(directory).map_err(|error| error.to_string())?;
                let link = staged.path().join("redirect");
                symlink(&self.redirect, &link).map_err(|error| error.to_string())?;
                fs::rename(link, &self.path).map_err(|error| error.to_string())?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                symlink(&self.redirect, &self.path).map_err(|error| error.to_string())?;
            }
            Err(error) => return Err(error.to_string()),
        }
        // The old CLI refuses final symlinks. Publish the exclusion before
        // releasing the old lock or admitting any launch from the new record.
        crate::platform::sync_dir(directory).map_err(|error| error.to_string())
    }

}

fn lookup_legacy(
    own: &Path, redirect: &Path, run: &str, conversation: &str, until: Instant,
) -> Result<(Option<Attempt>, Vec<storage::Guard>)> {
    let directory = own.parent().unwrap();
    let check_time = || if Instant::now() >= until {
        Err("legacy Switch attempt lookup timed out".to_owned())
    } else { Ok(()) };
    let modified = || fs::metadata(directory)
        .and_then(|meta| meta.modified())
        .map_err(|error| error.to_string());
    let exclude = |path: &Path| storage::existing_lock_until(path, until)?
        .ok_or_else(|| "legacy Switch attempt lookup timed out".to_owned());
    let before = modified()?;
    let mut found = None;
    let mut guards = Vec::new();
    let mut remaining = LEGACY_RECORDS;
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        check_time()?;
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "lock") {
            // Until the writer publishes, the lock's key cannot tell us which
            // source it protects. Hold unpublished exclusions through launch.
            let journal = path.with_extension("json");
            if journal != own && !entry_present(&journal)? {
                remaining = remaining.checked_sub(1).ok_or("legacy Switch attempt lookup exceeded its record limit")?;
                guards.push(exclude(&path)?);
                if entry_present(&journal)? {
                    return Err("legacy Switch attempt changed during lookup".into());
                }
            }
            continue;
        }
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        if entry.file_type().map_err(|error| error.to_string())?.is_symlink() {
            if legacy_redirect(&path)? == redirect {
                return Err("legacy Switch redirect has no canonical attempt".into());
            }
            continue;
        }
        remaining = remaining.checked_sub(1).ok_or("legacy Switch attempt lookup exceeded its record limit")?;
        let bytes = attempt_bytes(&path)?.ok_or("legacy Switch attempt disappeared during lookup")?;
        check_time()?;
        let attempt = decode_attempt(&bytes)?;
        let old_run = string(&attempt.source, "run_id");
        let old_conversation = string(&attempt.source, "conversation_id");
        if old_run != run && old_conversation != conversation {
            continue;
        }
        let key = legacy_key(string(&attempt.source, "name"), old_run, old_conversation);
        if old_run != run || old_conversation != conversation || found.is_some()
            || path.file_stem().is_none_or(|stem| stem != key.as_str())
        {
            return Err("legacy Switch attempt identity is ambiguous".into());
        }
        found = Some((path, bytes, attempt));
    }
    // Older writers publish under their own lock. Verify the selected file
    // under that lock and refuse a directory that changed during the scan.
    let selected = if let Some((path, bytes, attempt)) = found {
        if path != own {
            guards.push(exclude(&path.with_extension("lock"))?);
        }
        if attempt_bytes(&path)?.as_ref() != Some(&bytes) {
            return Err("legacy Switch attempt changed during lookup".into());
        }
        Some(attempt)
    } else { None };
    if modified()? != before {
        return Err("legacy Switch attempts changed during lookup".into());
    }
    check_time()?;
    Ok((selected, guards))
}

fn legacy_redirect(path: &Path) -> Result<PathBuf> {
    let target = fs::read_link(path).map_err(|error| error.to_string())?;
    if target.parent() != Some(Path::new("by-run")) || target.extension().is_none_or(|ext| ext != "json")
        || target.file_stem().and_then(|stem| stem.to_str())
            .is_none_or(|stem| stem.len() != 64 || !stem.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err("Invalid legacy Switch redirect".into());
    }
    Ok(target)
}

fn entry_present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

impl Proof {
    pub(super) fn recheck(&self, target: &startup::Target) -> Result<Value> {
        let record = target.recheck(&self.ready)?;
        if terminal_id(&record)? != self.terminal {
            return Err("The staged Codex terminal identity changed".into());
        }
        Ok(record)
    }
}

fn terminal_id(record: &Value) -> Result<String> {
    backend::current().pane_info(
        backend::Target::Pane(string(record, "pane")), &[backend::PaneField::SessionId],
    ).map(|info| info.value().to_owned())
}
