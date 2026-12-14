//! A malformed, completely read file is display evidence only, never a binding.
use super::*;
use serde::{Deserialize, Serialize};

pub(crate) const LIMIT: usize = 16;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    kind: String,
    damaged: Issue,
    digest: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Issue {
    file: String,
    code: String,
}

pub(super) fn invalid_json(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<serde_json::Error>()
        .is_some_and(malformed)
}

pub(super) fn malformed(error: &serde_json::Error) -> bool {
    matches!(
        error.classify(),
        serde_json::error::Category::Syntax | serde_json::error::Category::Eof
    )
}

/// A malformed legacy alias cannot prove its name or resolve a rename. Its
/// filename still pins the corresponding route key: only absence is safe.
pub(super) fn legacy_route_absent(root: &Directory, key: &Key) -> anyhow::Result<()> {
    key.validate()?;
    if key.0.contains('/') && !key.0.starts_with("bindings/") {
        return Ok(());
    }
    match std::fs::symlink_metadata(root.path.join("name_routes")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return checked(root.verify()),
        Err(error) => return Err(error.into()),
        Ok(_) => (),
    }
    let routes = checked(root.child("name_routes"))?;
    let name = Path::new(&key.0).file_name().unwrap();
    match std::fs::symlink_metadata(routes.path.join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
        Ok(_) => anyhow::bail!(
            "Damaged legacy binding needs proven route absence: {}",
            key.0
        ),
    }
    checked(routes.verify())?;
    checked(root.verify())
}

pub(super) fn encode(key: &Key) -> anyhow::Result<String> {
    key.validate()?;
    let damaged = Issue {
        file: key.0.clone(),
        code: "invalid_json".into(),
    };
    let digest = storage::label_key(&serde_json::to_string(&damaged)?);
    Ok(serde_json::to_string(&Envelope {
        kind: "damaged-binding-v1".into(),
        damaged,
        digest,
    })?)
}

pub(super) fn decode(key: &Key, value: Value) -> anyhow::Result<Value> {
    key.validate()?;
    let envelope: Envelope = serde_json::from_value(value)?;
    anyhow::ensure!(
        envelope.kind == "damaged-binding-v1"
            && envelope.damaged.file == key.0
            && envelope.damaged.code == "invalid_json"
            && envelope.digest == storage::label_key(&serde_json::to_string(&envelope.damaged)?),
        "Invalid damaged display evidence"
    );
    Ok(serde_json::to_value(envelope)?)
}

/// Optional observation around the existing canonical watch builder. It never
/// supplies records to an effect and never changes ordinary canonical readers.
pub(in crate::state) struct Capture {
    root: PathBuf,
    object: (u64, u64),
    dirs: String,
    until: Instant,
    bytes: usize,
    files: usize,
    witnesses: Vec<(Key, String, Value)>,
    census_verified: bool,
}
impl Capture {
    pub(in crate::state) fn new(root: &Path, until: Instant) -> anyhow::Result<Self> {
        let root = checked(Directory::open(&crate::platform::canonical(root)?))?;
        let dirs = repair::directories_at(&root)?;
        Ok(Self {
            object: checked(root.object())?,
            root: root.path.clone(),
            dirs,
            until,
            bytes: 0,
            files: 0,
            witnesses: Vec::new(),
            census_verified: false,
        })
    }
    fn directory(&self) -> anyhow::Result<Directory> {
        let root = checked(Directory::open(&self.root))?;
        anyhow::ensure!(
            checked(root.object())? == self.object,
            "Session display root changed"
        );
        Ok(root)
    }
    pub(in crate::state) fn begin_records(&mut self) -> anyhow::Result<()> {
        self.dirs = repair::directories_at(&self.directory()?)?;
        self.witnesses.clear();
        self.census_verified = false;
        Ok(())
    }
    // Discard the entire first cut on concurrent namespace changes. The
    // second pass shares the root pin, deadline and diagnostic budgets.
    pub(in crate::state) fn census<T>(
        &mut self,
        mut scan: impl FnMut(&mut Self) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        self.begin_records()?;
        let first = scan(self)?;
        match self.end_records() {
            Ok(()) => return Ok(first),
            Err(error) if canonical_publication_pending(&error) && Instant::now() < self.until => {}
            Err(error) => return Err(error),
        }
        drop(first);
        self.begin_records()?;
        let second = scan(self)?;
        self.end_records()?;
        Ok(second)
    }
    pub(in crate::state) fn end_records(&mut self) -> anyhow::Result<()> {
        #[cfg(test)]
        super::watch::pause("legacy-census", None)?;
        if repair::directories_at(&self.directory()?)? != self.dirs {
            return Err(PublicationPending::Canonical(
                "Session binding namespace changed during canonical display census",
            ).into());
        }
        self.census_verified = true;
        Ok(())
    }
    pub(in crate::state) fn observe(&mut self, relative: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.witnesses.len() < LIMIT,
            "Damaged session diagnostics exceed their bound"
        );
        let key = Key(relative
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Invalid damaged source"))?
            .replace('\\', "/"));
        key.validate()?;
        let root = self.directory()?;
        let (directory, file) = Self::open(&root, &key)?;
        let stamp = store::version(&file)?;
        checked(directory.verify())?;
        let observed = listing::selected_record(
            &root.path,
            &key.0,
            &json!({"native_stamp":stamp}),
            &mut self.bytes,
            &mut self.files,
            LIMIT,
            self.until,
        );
        match observed {
            Err(error) if invalid_json(&error) => {
                legacy_route_absent(&root, &key)?;
                let issue = serde_json::from_str::<Value>(&encode(&key)?)?["damaged"].clone();
                self.witnesses.push((key, stamp, issue));
                Ok(())
            }
            Err(error) => Err(error),
            Ok(_) => anyhow::bail!("Session binding changed during damaged-source observation"),
        }
    }
    fn open(root: &Directory, key: &Key) -> anyhow::Result<(Directory, File)> {
        let mut directory = checked(Directory::open(&root.path))?;
        let path = Path::new(&key.0);
        for part in path.parent().unwrap().components() {
            directory = checked(directory.child(part.as_os_str().to_str().unwrap()))?;
        }
        let file = crate::platform::no_follow(std::fs::OpenOptions::new().read(true))
            .open(directory.path.join(path.file_name().unwrap()))?;
        anyhow::ensure!(
            file.metadata()?.is_file(),
            "Damaged source is not a regular file"
        );
        checked(directory.verify())?;
        Ok((directory, file))
    }
    pub(in crate::state) fn attach(&self, value: &mut Value) -> anyhow::Result<()> {
        self.attach_after(value, |_| {})
    }
    // The release caller has no callback effects; tests can place one exact
    // namespace change between two original source validations.
    fn attach_after(&self, value: &mut Value, mut after: impl FnMut(&Key)) -> anyhow::Result<()> {
        if self.witnesses.is_empty() {
            return Ok(());
        }
        // Check the census under the original writer, before existing lifecycle
        // work may retire known bindings. Recheck issue objects at publication.
        anyhow::ensure!(
            self.census_verified,
            "Session display census was not verified"
        );
        // Retain native no-follow pins only while observing. Windows pins deny
        // canonical replacement; no display handle may span lifecycle writes.
        let root = self.directory()?;
        let namespace = listing::observe_until(self.until, || repair::directories_at(&root))?;
        for (key, stamp, _) in &self.witnesses {
            anyhow::ensure!(
                Instant::now() < self.until,
                "Damaged-source verification timed out"
            );
            let (directory, file) = Self::open(&root, key)?;
            legacy_route_absent(&root, key)?;
            anyhow::ensure!(
                store::version(&file)? == *stamp,
                "Damaged session binding changed before publication"
            );
            checked(directory.verify())?;
            after(key);
        }
        anyhow::ensure!(
            listing::observe_until(self.until, || repair::directories_at(&root))? == namespace,
            "Session binding namespace changed during final diagnostic verification"
        );
        listing::observe_until(self.until, || checked(root.verify()))?;
        value["session_issues"] = json!(self
            .witnesses
            .iter()
            .map(|(_, _, issue)| issue)
            .collect::<Vec<_>>());
        for (_, _, issue) in &self.witnesses {
            eprintln!(
                "hgs: cannot read session binding {}: invalid JSON",
                string(issue, "file")
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_display_census_retries_one_change_and_discards_the_first_cut() {
        let root = crate::host::staging::private_tempdir();
        let mut capture = Capture::new(root.path(), Instant::now() + Duration::from_secs(3)).unwrap();
        let mut calls = 0;
        let result = capture.census(|cut| {
            calls += 1;
            if calls == 1 {
                cut.witnesses.push((Key("old".into()), String::new(), Value::Null));
                crate::platform::owner_only_dir(&root.path().join("bindings")).unwrap();
            }
            Ok(calls)
        }).unwrap();
        assert_eq!(result, 2);
        assert!(capture.census_verified && capture.witnesses.is_empty());
        let mut changes = 0;
        let result = capture.census(|_| {
            let folder = ["renames", "labels"][changes];
            changes += 1;
            crate::platform::owner_only_dir(&root.path().join(folder)).unwrap();
            Ok(())
        });
        assert!(canonical_publication_pending(&result.unwrap_err()));
        assert_eq!(changes, 2);
        assert!(!capture.census_verified);
    }

    #[cfg(unix)]
    #[test]
    fn a_route_arriving_after_the_first_of_two_final_checks_refuses_the_whole_cut() {
        let root = tempfile::tempdir().unwrap();
        let keys = ["claude/example/a", "claude/example/b"]
            .map(|name| Key(format!("{}.json", storage::label_key(name))));
        for key in &keys {
            storage::atomic(&root.path().join(&key.0), "{\"damaged\":").unwrap();
        }
        let routes = root.path().join("name_routes");
        std::fs::create_dir(&routes).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&routes, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Distinct fixture mtime makes the namespace witness independent of
        // clock granularity. The production deadline remains unchanged.
        File::open(&routes)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1)),
            )
            .unwrap();
        let mut capture =
            Capture::new(root.path(), Instant::now() + Duration::from_secs(2)).unwrap();
        capture.begin_records().unwrap();
        for key in &keys {
            capture.observe(Path::new(&key.0)).unwrap();
        }
        capture.end_records().unwrap();
        let original = json!({"sessions":[{"name":"codex/example/healthy"}]});
        let mut body = original.clone();
        let mut checked = 0;
        let result = capture.attach_after(&mut body, |key| {
            checked += 1;
            if checked == 1 {
                assert_eq!(key, &keys[0]);
                storage::atomic(&routes.join(&key.0), "{\"unresolved\":").unwrap();
            }
        });
        assert_eq!(
            checked, 2,
            "the route must arrive between both successful file checks"
        );
        assert!(
            result.is_err(),
            "a late route for the first file escaped final validation"
        );
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("namespace changed"),
            "wrong refusal: {error}"
        );
        assert_eq!(
            body, original,
            "no partial diagnostic body may be published"
        );
    }
}
