//! Bounded, exact-run lookup of a durable mutation intent and its established
//! outcome. A pending intent is an unknown outcome and never permits replay.
use super::*;

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_COMPLETION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn directory(config: &Config) -> Decision<PathBuf> {
    let path = config.state.join("project-tools");
    platform::owner_only_dir(&path).map_err(|_| Refusal::LocalUnavailable)?;
    if !platform::verify_private(&path, platform::Private::Directory).unwrap_or(false) {
        return Err(Refusal::LocalUnavailable);
    }
    Ok(path)
}

pub(super) fn writer_locks(
    config: &Config,
    parent: &Directory,
    destination: Option<&Directory>,
) -> Decision<Vec<fs::File>> {
    // Lock actual publication parents, including across overlapping logical
    // roots. Deduplicate and order the two parents of a rename.
    let mut identities = std::iter::once(parent)
        .chain(destination)
        .map(|dir| dir.object().map_err(|_| Refusal::FileUnavailable))
        .collect::<Decision<Vec<_>>>()?;
    identities.sort_unstable();
    identities.dedup();
    let directory = directory(config)?;
    identities
        .into_iter()
        .map(|(device, inode)| {
            let path = directory.join(format!("file-writer-{device:x}-{inode:x}.lock"));
            let file = platform::no_follow(platform::private_open(
                fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false),
            ))
            .open(path)
            .map_err(|_| Refusal::LocalUnavailable)?;
            fs2::FileExt::try_lock_exclusive(&file).map_err(|_| Refusal::FileConflict)?;
            Ok(file)
        })
        .collect()
}

fn database(config: &Config) -> Decision<rusqlite::Connection> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
        | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
        | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = rusqlite::Connection::open_with_flags(
        directory(config)?.join("file-receipts.sqlite3"),
        flags,
    )
    .map_err(|_| Refusal::LocalUnavailable)?;
    db.busy_timeout(Duration::from_millis(500))
        .map_err(|_| Refusal::LocalUnavailable)?;
    db.execute_batch(
        "PRAGMA synchronous = FULL;
         CREATE TABLE IF NOT EXISTS receipts (
             machine TEXT NOT NULL, request TEXT NOT NULL, session TEXT NOT NULL,
             run TEXT NOT NULL, project TEXT NOT NULL, root TEXT NOT NULL,
             operation TEXT NOT NULL, path TEXT NOT NULL, outcome TEXT,
             PRIMARY KEY (machine, request)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS edit_recovery (
             machine TEXT NOT NULL, request TEXT NOT NULL,
             previous_path TEXT NOT NULL, proposed_path TEXT NOT NULL, previous_revision TEXT NOT NULL,
             PRIMARY KEY (machine, request)
         ) WITHOUT ROWID;",
    )
    .map_err(|_| Refusal::LocalUnavailable)?;
    Ok(db)
}

pub(super) struct Tracker(rusqlite::Connection);

pub(super) fn begin(
    config: &Config,
    call: &ApprovedCall<'_>,
    root: &str,
    path: &str,
) -> Decision<Tracker> {
    let db = database(config)?;
    let inserted = db
        .execute(
            "INSERT INTO receipts(machine,request,session,run,project,root,operation,path)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT DO NOTHING",
            rusqlite::params![
                call.session.machine_id.to_string(),
                call.request_id.to_string(),
                call.session.name,
                call.session.run_id,
                call.journal_project().as_ref(),
                root,
                call.tool,
                path
            ],
        )
        .map_err(|_| Refusal::LocalUnavailable)?;
    if inserted != 1 {
        return Err(Refusal::DuplicateRequest);
    }
    Ok(Tracker(db))
}

impl Tracker {
    #[cfg(windows)]
    pub(super) fn remember_recovery(
        &self,
        call: &ApprovedCall<'_>,
        path: &str,
        recovery: &windows_edit::Recovery,
        revision: &str,
    ) -> Decision<()> {
        let logical = |name: &str| {
            path.rsplit_once('/')
                .map_or_else(|| name.to_owned(), |(parent, _)| format!("{parent}/{name}"))
        };
        self.0.execute(
            "INSERT INTO edit_recovery(machine,request,previous_path,proposed_path,previous_revision)
             VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![
                call.session.machine_id.to_string(),
                call.request_id.to_string(),
                logical(&recovery.previous),
                logical(&recovery.proposed),
                revision,
            ],
        ).map_err(|_| Refusal::LocalUnavailable)?;
        Ok(())
    }

    pub(super) fn finish(
        self,
        call: &ApprovedCall<'_>,
        root: &str,
        path: &str,
        result: Decision<Value>,
    ) -> Decision<Value> {
        #[cfg(test)]
        if FAIL_COMPLETION.replace(false) && result.is_ok() {
            return Err(Refusal::OutcomeUnknown);
        }
        let mut outcome = match &result {
            Ok(value) => {
                let mut value = value.clone();
                value["status"] = json!("completed");
                value
            }
            Err(Refusal::OutcomeUnknown) => return result,
            Err(error) => json!({"status":"refused","code":error,"path":path}),
        };
        outcome["request_id"] = json!(call.request_id);
        outcome["root"] = json!(root);
        outcome["operation"] = json!(call.tool);
        let updated = self.0.execute(
            "UPDATE receipts SET outcome=?1 WHERE machine=?2 AND request=?3 AND outcome IS NULL",
            (
                outcome.to_string(),
                call.session.machine_id.to_string(),
                call.request_id.to_string(),
            ),
        );
        if !matches!(updated, Ok(1)) {
            return Err(Refusal::OutcomeUnknown);
        }
        result.map(|_| outcome)
    }
}

pub(super) fn query(
    config: &Config,
    call: &ApprovedCall<'_>,
    root: &str,
    request: Uuid,
) -> Decision<Value> {
    let db = database(config)?;
    let (operation, path, outcome, recovery) = db
        .query_row(
            "SELECT r.operation,r.path,r.outcome,e.previous_path,e.proposed_path,e.previous_revision
             FROM receipts r LEFT JOIN edit_recovery e USING(machine,request)
             WHERE r.machine=?1 AND r.request=?2 AND r.session=?3 AND r.run=?4 AND r.project=?5 AND r.root=?6",
            rusqlite::params![
                call.session.machine_id.to_string(),
                request.to_string(),
                call.session.name,
                call.session.run_id,
                call.journal_project().as_ref(),
                root
            ],
            |row| {
                let previous: Option<String> = row.get(3)?;
                let recovery = if let Some(previous) = previous {
                    let proposed: String = row.get(4)?;
                    let revision: String = row.get(5)?;
                    Some(json!({"previous_path":previous,"proposed_path":proposed,"previous_revision":revision}))
                } else {
                    None
                };
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?, recovery))
            },
        )
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Refusal::ToolNotGranted,
            _ => Refusal::LocalUnavailable,
        })?;
    let mut outcome: Value = match outcome {
        Some(value) => serde_json::from_str(&value).map_err(|_| Refusal::LocalUnavailable)?,
        None => {
            json!({"status":"unknown","root":root,"path":path,"operation":operation,"request_id":request})
        }
    };
    if let Some(recovery) = recovery.filter(|_| outcome["status"] != "completed") {
        outcome["recovery"] = recovery;
    }
    Ok(outcome)
}

pub(super) fn recover(config: &Config, call: &ApprovedCall<'_>) -> Decision<Option<Value>> {
    use rusqlite::OptionalExtension;
    let db = database(config)?;
    let root: Option<String> = db.query_row(
        "SELECT root FROM receipts WHERE machine=?1 AND request=?2 AND session=?3 AND run=?4 AND project=?5",
        rusqlite::params![call.session.machine_id.to_string(), call.request_id.to_string(),
            call.session.name, call.session.run_id, call.journal_project().as_ref()],
        |row| row.get(0),
    ).optional().map_err(|_| Refusal::LocalUnavailable)?;
    root.map(|root| query(config, call, &root, call.request_id)).transpose()
}
