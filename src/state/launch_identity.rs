//! Preallocated identity of one new terminal launch. This is data, never
//! native admission, consent or permission to adopt an existing session.
use super::*;

pub(crate) mod helper;

/// Distinct from the creation request's HGS_LAUNCH_ID. An old caller may
/// inherit HGS_SESSION_ID, so that variable alone cannot allocate a new row.
pub(crate) const DECLARATION: &str = "HGS_LAUNCH_SESSION_ID";
const CREATION: &str = "sid-create1:";
pub(crate) const WRITER_CLOSED: &str =
    "The session-labels writer is unavailable; nothing was started";

pub(crate) fn writer_enabled(config: &crate::config::Config) -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
        && crate::swarm::session_labels::cached_for_writes(config)
}

pub(super) fn writer_enabled_here() -> bool {
    crate::swarm::session_labels::NATIVE_CONTINUITY
        && crate::config::Config::load().is_ok_and(|config| writer_enabled(&config))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    First,
    Id,
}

impl Layout {
    pub(crate) fn for_creation(label: &str, live: bool) -> Result<Self> {
        Ok(Self::for_terminal_label(
            label,
            live || labels::terminal_taken(label)?,
        ))
    }

    pub(crate) fn for_terminal_label(label: &str, occupied: bool) -> Self {
        #[cfg(unix)]
        if occupied || !storage::native_domain::legacy_key_available(label) {
            return Self::Id;
        }
        #[cfg(not(unix))]
        let _ = (label, occupied);
        Self::First
    }

    /// The chosen layout is a required argument, never an inherited flag.
    /// Helpers that only know `sid1` reject this form before bootstrap.
    pub(crate) fn count(self, allocation: &Allocation) -> String {
        let layout = match self {
            Self::First => "first",
            Self::Id => "id",
        };
        format!(
            "{CREATION}{}:{}:{layout}",
            allocation.session(),
            allocation.run()
        )
    }

    pub(crate) fn terminal(self, label: &str, allocation: &Allocation) -> Result<String> {
        if self == Self::First {
            return Ok(label.to_owned());
        }
        terminal_for_id(label, allocation, &live()?)
    }

    pub(super) fn check_terminal(self, label: &str, id: &Allocation, terminal: &str) -> Result<()> {
        let valid = terminal == label
            || (self == Self::Id
                && (terminal == format!("{label}~{}", &id.session()[..8])
                    || terminal == format!("{label}~{}", id.session())));
        if valid {
            Ok(())
        } else {
            Err("The new launch's terminal identity changed".into())
        }
    }

    pub(super) fn publish(
        self,
        writer: &storage::Guard,
        allocation: &Allocation,
        record: &mut Value,
    ) -> Result<()> {
        if allocation.session() != string(record, "session_id")
            || allocation.run() != string(record, "run_id")
        {
            return Err("The new launch no longer matches its original identity".into());
        }
        if record.get("layout_transition").is_some() {
            return Err("A new launch cannot inherit an original layout transition".into());
        }
        if self == Self::Id {
            record["layout"] = json!("id");
            storage::publish_new_id(writer, record)
        } else {
            #[cfg(unix)]
            storage::native_domain::check_legacy_creation(string(record, "name"))?;
            storage::write(record)
        }
    }
}

pub(super) fn terminal_for_id(label: &str, id: &Allocation, snapshot: &Snapshot) -> Result<String> {
    lifecycle::pick_terminal(
        &json!({"name": label, "session_id": id.session()}),
        snapshot,
    )
}

#[derive(Debug, PartialEq)]
pub(crate) struct Allocation {
    session: String,
    run: String,
}

impl Allocation {
    pub(crate) fn fresh() -> Self {
        Self {
            session: uuid::Uuid::new_v4().to_string(),
            run: uuid::Uuid::new_v4().to_string(),
        }
    }

    pub(crate) fn session(&self) -> &str {
        &self.session
    }
    pub(crate) fn run(&self) -> &str {
        &self.run
    }

    pub(crate) fn environment(&self) -> [(&'static str, String); 3] {
        [
            (DECLARATION, self.session.clone()),
            ("HGS_SESSION_ID", self.session.clone()),
            ("HGS_RUN_ID", self.run.clone()),
        ]
    }

    /// Only the explicit new-launch declaration opts into this handoff.
    /// Legacy callers keep their existing bootstrap; a parent's public SID
    /// never becomes the child's new identity by inheritance.
    fn decode(
        declared: Option<String>,
        session: Option<String>,
        run: Option<String>,
    ) -> Result<Option<Self>> {
        let Some(declared) = declared.filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let valid = |id: &str| {
            session_id::canonical(id) && uuid::Uuid::parse_str(id).is_ok_and(|id| !id.is_nil())
        };
        let run = run
            .filter(|id| valid(id))
            .ok_or("The new launch's run identity is unavailable")?;
        if !valid(&declared) || session.as_deref() != Some(declared.as_str()) {
            return Err("The new launch's session identity changed".into());
        }
        Ok(Some(Self {
            session: declared,
            run,
        }))
    }

    /// Consume the internal declaration before any native help/agent child.
    /// The public identity remains for the supervisor and is checked again
    /// against the final record before it can be saved.
    pub(super) fn take() -> Result<Option<Self>> {
        let declared = nonempty_env(DECLARATION);
        std::env::remove_var(DECLARATION);
        Self::decode(
            declared,
            nonempty_env("HGS_SESSION_ID"),
            nonempty_env("HGS_RUN_ID"),
        )
    }
}

/// A required private argv form, carried in the existing `--run` count
/// slot. Older helpers parse only an integer and refuse BEFORE bootstrap.
/// Unix new/fork constructors emit it only for a positively capable helper.
/// ID-layout publication and duplicate-label writers remain separately gated.
pub(crate) fn required_count(session: &str, run: &str, count: usize) -> Result<String> {
    if !valid_id(session) || !valid_id(run) {
        return Err("The required launch identity is unavailable".into());
    }
    Ok(format!("sid1:{session}:{run}:{count}"))
}

fn valid_id(id: &str) -> bool {
    session_id::canonical(id) && uuid::Uuid::parse_str(id).is_ok_and(|id| !id.is_nil())
}

pub(crate) struct Count {
    pub(crate) value: usize,
    pub(crate) required: bool,
    pub(crate) creation: Option<Layout>,
}

/// The legacy integer grammar is unchanged. A versioned form never falls
/// back to it, or to an untracked launch, when any identity is unavailable.
pub(crate) fn resume_count(raw: &str) -> Result<Count> {
    if let Some(raw) = raw.strip_prefix(CREATION) {
        let (session, run, layout) = creation_count(raw)?;
        if nonempty_env(DECLARATION).as_deref() != Some(session)
            || nonempty_env("HGS_SESSION_ID").as_deref() != Some(session)
            || nonempty_env("HGS_RUN_ID").as_deref() != Some(run)
            || nonempty_env("HGS_SESSION").is_none()
            || nonempty_env("HGS_RESUME_SESSION_ID").is_some()
            || std::env::var("HGS_TRACKING").as_deref() == Ok("0")
        {
            return Err("The required launch identity changed; nothing was started".into());
        }
        return Ok(Count {
            value: 0,
            required: true,
            creation: Some(layout),
        });
    }
    let count = parse_count(raw)?;
    if let Some((session, run)) = count.1 {
        let new = nonempty_env(DECLARATION);
        let saved = nonempty_env("HGS_RESUME_SESSION_ID");
        if nonempty_env("HGS_SESSION_ID").as_deref() != Some(session)
            || nonempty_env("HGS_RUN_ID").as_deref() != Some(run)
            || nonempty_env("HGS_SESSION").is_none()
            || std::env::var("HGS_TRACKING").as_deref() == Ok("0")
            || !matches!((new.as_deref(),saved.as_deref()),
                (Some(id),None) | (None,Some(id)) if id == session)
        {
            return Err("The required launch identity changed; nothing was started".into());
        }
    }
    Ok(Count {
        value: count.0,
        required: count.1.is_some(),
        creation: None,
    })
}

fn creation_count(raw: &str) -> Result<(&str, &str, Layout)> {
    let malformed = "The required creation identity is malformed";
    if raw.len() > 84 {
        return Err(malformed.into());
    }
    let (session, rest) = raw.split_once(':').ok_or(malformed)?;
    let (run, layout) = rest.split_once(':').ok_or(malformed)?;
    if !valid_id(session) || !valid_id(run) {
        return Err(malformed.into());
    }
    let layout = match layout {
        "first" => Layout::First,
        "id" => Layout::Id,
        _ => return Err(malformed.into()),
    };
    Ok((session, run, layout))
}

fn parse_count(raw: &str) -> Result<(usize, Option<(&str, &str)>)> {
    let number = |value: &str| {
        value
            .parse::<usize>()
            .map_err(|_| "invalid --run resume-argument count".to_owned())
    };
    let Some(bound) = raw.strip_prefix("sid1:") else {
        return Ok((number(raw)?, None));
    };
    if raw.len() > 128 {
        return Err("The required launch count exceeds its bound".into());
    }
    let parts = bound.split(':').collect::<Vec<_>>();
    let [session, run, count] = parts.as_slice() else {
        return Err("The required launch count is malformed".into());
    };
    if !valid_id(session) || !valid_id(run) {
        return Err("The required launch identity is invalid".into());
    }
    Ok((number(count)?, Some((session, run))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_recipes_keep_their_layout_and_refuse_the_old_grammar() {
        let id = Allocation::fresh();
        for layout in [Layout::First, Layout::Id] {
            let recipe = layout.count(&id);
            assert!(parse_count(&recipe).is_err());
            let raw = recipe.strip_prefix(CREATION).unwrap();
            assert_eq!(
                creation_count(raw).unwrap(),
                (id.session(), id.run(), layout)
            );
            assert!(creation_count(&format!("{raw}:extra")).is_err());
        }
    }

    #[test]
    fn an_id_layout_terminal_never_uses_another_allocations_suffix() {
        let one = Allocation::fresh();
        let another = Allocation::fresh();
        let label = "codex/example/twin";
        assert!(Layout::First.check_terminal(label, &one, label).is_ok());
        assert!(Layout::Id
            .check_terminal(label, &one, &format!("{label}~{}", one.session()))
            .is_ok());
        assert!(Layout::Id
            .check_terminal(label, &one, &format!("{label}~{}", another.session()))
            .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn new_and_fork_recipes_publish_distinct_ids_without_touching_the_first_holder() {
        let state = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .args([
                "--exact",
                "state::launch_identity::tests::creation_publication_fixture",
                "--ignored",
            ])
            .env("HOME", state.path())
            .env("HGS_STATE_DIR", state.path().join("state"))
            .env("HGS_CONFIG_DIR", state.path().join("config"))
            .env("ZERUS_CREATION_FIXTURE", "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "isolated creation fixture child"]
    fn creation_publication_fixture() {
        if std::env::var("ZERUS_CREATION_FIXTURE").as_deref() != Ok("1") {
            return;
        }
        let writer = lock(None).unwrap();
        let name = "codex/example/twin";
        let row = |id: &Allocation| {
            json!({
                "version": 1, "name": name, "agent": "codex", "session_id": id.session(),
                "run_id": id.run(), "conversation_id": uuid::Uuid::new_v4().to_string(),
                "launch_dir": "/srv/example", "terminal_name": name,
            })
        };
        let first = Allocation::fresh();
        let mut first_record = row(&first);
        storage::write(&mut first_record).unwrap();
        let path = storage::label_record_path(name);
        let before = std::fs::read(path.clone()).unwrap();
        let mut snapshot = Snapshot::new();
        snapshot.insert(name.to_owned(), Vec::new());
        for is_fork in [false, true] {
            let id = Allocation::fresh();
            let requested = if is_fork {
                fork::choose_name(name, Some("twin"), &Default::default()).unwrap()
            } else {
                name.to_owned()
            };
            assert_eq!(requested, name);
            let layout =
                Layout::for_creation(&requested, snapshot.contains_key(&requested)).unwrap();
            assert_eq!(layout, Layout::Id);
            let terminal = terminal_for_id(name, &id, &snapshot).unwrap();
            snapshot.insert(terminal.clone(), Vec::new());
            let mut record = row(&id);
            record["terminal_name"] = json!(terminal);
            if is_fork {
                record["fork_parent_id"] = first_record["conversation_id"].clone();
            }
            let mut wrong = record.clone();
            wrong["run_id"] = json!(first.run());
            assert!(layout.publish(&writer, &id, &mut wrong).is_err());
            assert!(!storage::id_record_path(id.session()).unwrap().exists());
            layout.publish(&writer, &id, &mut record).unwrap();
            assert_eq!(storage::read_id(id.session()).unwrap()["run_id"], id.run());
            assert!(layout.publish(&writer, &id, &mut record).is_err());
        }
        let candidates = labels::candidates(name).unwrap();
        assert!(candidates.first);
        assert_eq!(candidates.by_id.len(), 2);
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn required_counts_bind_both_ids_and_never_become_legacy_counts() {
        let allocation = Allocation::fresh();
        let raw = required_count(allocation.session(), allocation.run(), 3).unwrap();
        assert_eq!(
            parse_count(&raw).unwrap(),
            (3, Some((allocation.session(), allocation.run())))
        );
        for bad in [
            format!("{raw}:extra"),
            raw.replace("sid1:", "sid2:"),
            format!("sid1:{}:{}:NaN", allocation.session(), allocation.run()),
            format!("sid1:{}:{}:0", uuid::Uuid::nil(), allocation.run()),
            format!(
                "sid1:{}:{}:0",
                allocation.session(),
                "ABCDEF01-2345-4678-9abc-def012345678"
            ),
            "sid1:".to_owned(),
            format!("sid1:{}", "x".repeat(129)),
        ] {
            assert!(parse_count(&bad).is_err(), "{bad}");
        }
        assert_eq!(parse_count("0").unwrap(), (0, None));
        assert_eq!(parse_count("03").unwrap(), (3, None));
        assert!(required_count("", allocation.run(), 0).is_err());
    }

    #[test]
    fn a_new_launch_holds_one_distinct_session_and_run_before_spawn() {
        let one = Allocation::fresh();
        let two = Allocation::fresh();
        assert_ne!(one, two);
        assert_ne!(one.session(), one.run());
        assert_eq!(one.environment(), one.environment());
        assert_eq!(
            Allocation::decode(
                Some(one.session.clone()),
                Some(one.session.clone()),
                Some(one.run.clone())
            ),
            Ok(Some(one))
        );
    }

    #[test]
    fn inherited_legacy_context_never_allocates_and_a_declared_mismatch_refuses() {
        let one = Allocation::fresh();
        let two = Allocation::fresh();
        for marker in [None, Some(String::new())] {
            assert_eq!(
                Allocation::decode(marker, Some(one.session.clone()), Some(one.run.clone())),
                Ok(None)
            );
        }
        for sid in [None, Some(two.session.clone()), Some("invalid".into())] {
            assert!(
                Allocation::decode(Some(one.session.clone()), sid, Some(one.run.clone())).is_err()
            );
        }
        for run in [
            None,
            Some("invalid".into()),
            Some(uuid::Uuid::nil().to_string()),
        ] {
            assert!(
                Allocation::decode(Some(one.session.clone()), Some(one.session.clone()), run)
                    .is_err()
            );
        }
    }
}
