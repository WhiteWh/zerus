//! The owner-local job index shares the signed request replay ledger.
use super::*;
use rusqlite::{params, Connection, OptionalExtension};

const UNSETTLED: &str =
    "(CASE WHEN json_valid(outcome) THEN COALESCE(json_extract(outcome,'$.status'),'') ELSE '' END)
        NOT IN ('completed','failed','cancelled','timed_out')";

pub(in crate::project_tool) fn open(state: &Path) -> Decision<Connection> {
    let db = request_database(state).map_err(|_| Refusal::LocalUnavailable)?;
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS project_jobs (
        machine TEXT NOT NULL, request TEXT NOT NULL, id TEXT NOT NULL UNIQUE,
        project TEXT NOT NULL, session TEXT NOT NULL, run TEXT NOT NULL, conversation TEXT NOT NULL,
        name TEXT NOT NULL, digest TEXT NOT NULL, accepted REAL NOT NULL,
        timeout INTEGER NOT NULL, cancelled INTEGER NOT NULL DEFAULT 0,
        pid INTEGER, birth TEXT, tail TEXT NOT NULL DEFAULT '', outcome TEXT,
        PRIMARY KEY(machine,request)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS project_jobs_unsettled_by_checkout
            ON project_jobs(project) WHERE {UNSETTLED};"
    ))
    .map_err(|_| Refusal::LocalUnavailable)?;
    activity::schema(&db).map_err(|_| Refusal::LocalUnavailable)?;
    Ok(db)
}

pub(in crate::project_tool) fn unfinished_in_worktree(
    db: &Connection,
    journal_project: &str,
    caller: Option<&SessionRef>,
) -> Decision<bool> {
    // A cancellation flag or a missing process can precede the worker's
    // terminal receipt. Neither settles the original operation.
    db.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM project_jobs WHERE project=?1 AND {UNSETTLED}
            AND (?2 IS NULL OR machine!=?2 OR session!=?3 OR run!=?4 OR conversation!=?5))"),
        params![
            journal_project,
            caller.map(|session| session.machine_id.to_string()),
            caller.map(|session| session.name.as_str()),
            caller.map(|session| session.run_id.as_str()),
            caller.map(|session| session.conversation_id.as_str()),
        ],
        |row| row.get(0),
    ).map_err(|_| Refusal::LocalUnavailable)
}

pub(super) struct Job {
    pub(super) id: Uuid,
    request: String,
    name: String,
    pub(super) digest: String,
    accepted: f64,
    timeout: u64,
    cancelled: bool,
    owner: Option<(u32, String)>,
    tail: String,
    outcome: Option<Value>,
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn owned_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let id: String = row.get(0)?;
    let id = Uuid::parse_str(&id).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let owner: Option<u32> = row.get(7)?;
    let outcome = row
        .get::<_, Option<String>>(10)?
        .map(|value| serde_json::from_str::<Value>(&value))
        .transpose()
        .map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(
                10,
                rusqlite::types::Type::Text,
                Box::new(err),
            )
        })?;
    Ok(Job {
        id,
        request: row.get(1)?,
        name: row.get(2)?,
        digest: row.get(3)?,
        accepted: row.get(4)?,
        timeout: row.get(5)?,
        cancelled: row.get(6)?,
        owner: match owner {
            Some(pid) => Some((pid, row.get(8)?)),
            None => None,
        },
        tail: row.get(9)?,
        outcome,
    })
}

pub(super) fn owned(
    db: &Connection,
    call: &ApprovedCall<'_>,
    id: Uuid,
    by_request: bool,
) -> Decision<Option<Job>> {
    // Separate indexed keys avoid scanning the journal.
    let key = if by_request { "request" } else { "id" };
    let select = format!(
        "SELECT id,request,name,digest,accepted,timeout,cancelled,pid,birth,tail,outcome
        FROM project_jobs WHERE {key}=?1 AND machine=?2 AND project=?3
            AND session=?4 AND run=?5 AND conversation=?6"
    );
    db.query_row(
        &select,
        params![
            id.to_string(),
            call.session.machine_id.to_string(),
            call.journal_project().as_ref(),
            call.session.name,
            call.session.run_id,
            call.session.conversation_id
        ],
        owned_row,
    )
    .optional()
    .map_err(|_| Refusal::LocalUnavailable)
}

pub(super) fn admit(
    db: &mut Connection,
    call: &ApprovedCall<'_>,
    name: &str,
    digest: &str,
    timeout: u64,
    binding: Option<activity::Binding>,
) -> Decision<(Job, bool)> {
    let transaction = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| Refusal::LocalUnavailable)?;
    if let Some(job) = owned(&transaction, call, call.request_id, true)? {
        if job.digest != digest {
            return Err(Refusal::DuplicateRequest);
        }
        return Ok((job, false));
    }
    let machine = call.session.machine_id.to_string();
    let request = call.request_id.to_string();
    let inserted = transaction
        .execute(
            "INSERT INTO calls(machine_id, request_id) VALUES (?1,?2) ON CONFLICT DO NOTHING",
            params![machine, request],
        )
        .map_err(|_| Refusal::LocalUnavailable)?;
    if inserted != 1 {
        return Err(Refusal::DuplicateRequest);
    }
    transaction
        .execute(
            "INSERT INTO project_jobs
        (machine,request,id,project,session,run,conversation,name,digest,accepted,timeout)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                machine,
                request,
                Uuid::new_v4().to_string(),
                call.journal_project().as_ref(),
                call.session.name,
                call.session.run_id,
                call.session.conversation_id,
                name,
                digest,
                now(),
                timeout
            ],
        )
        .map_err(|_| Refusal::LocalUnavailable)?;
    let job = owned(&transaction, call, call.request_id, true)?.ok_or(Refusal::LocalUnavailable)?;
    if let Some(binding) = binding {
        activity::admit(&transaction, &binding, activity::Kind::Registered, job.id, name, job.accepted)
            .map_err(|_| Refusal::LocalUnavailable)?;
    }
    transaction.commit().map_err(|_| Refusal::OutcomeUnknown)?;
    Ok((job, true))
}

pub(in crate::project_tool) fn team_job(
    db: &Connection, scope: &activity::Binding, id: &str, cancel: bool,
) -> Decision<Option<Value>> {
    let query = || db.query_row(
        "SELECT id,request,name,digest,accepted,timeout,cancelled,pid,birth,tail,outcome
           FROM project_jobs WHERE id=?1 AND machine=?2 AND project=?3 AND session=?4 AND run=?5 AND conversation=?6",
        params![id, scope.machine.to_string(), format!("{}\n{}", scope.project, scope.workspace),
            scope.session, scope.run, scope.conversation],
        owned_row,
    ).optional().map_err(|_| Refusal::LocalUnavailable);
    let Some(job) = query()? else { return Ok(None) };
    if cancel {
        job.cancel(db)?;
        return query()?.map(|job| job.status(db)).transpose();
    }
    job.status(db).map(Some)
}

pub(in crate::project_tool) fn recover(db: &Connection, call: &ApprovedCall<'_>) -> Decision<Option<Value>> {
    owned(db, call, call.request_id, true)?.map(|job| job.status(db)).transpose()
}

fn process_birth(pid: u32) -> Option<String> {
    #[cfg(windows)]
    return platform::process_birth(pid);
    #[cfg(unix)]
    return platform::process_identity(pid).map(|info| info.birth);
}

impl Job {
    fn alive(&self) -> bool {
        let age = now() - self.accepted;
        if age < 0.0 || age > self.timeout as f64 + 120.0 {
            return false;
        }
        match &self.owner {
            Some((pid, birth)) => process_birth(*pid).as_deref() == Some(birth.as_str()),
            None => age < 30.0,
        }
    }

    pub(super) fn status(&self, db: &Connection) -> Decision<Value> {
        let mut cancelled = self.cancelled;
        let mut outcome = self.outcome.clone();
        let alive = outcome.is_none() && self.alive();
        if outcome.is_none() && !alive {
            // The runner can commit its outcome and exit after the scope
            // lookup above. Read again before calling the result unknown.
            let (latest, cancel_requested): (Option<String>, bool) = db
                .query_row(
                    "SELECT outcome,cancelled FROM project_jobs WHERE id=?1",
                    [self.id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(|_| Refusal::LocalUnavailable)?;
            outcome = latest
                .map(|value| serde_json::from_str(&value))
                .transpose()
                .map_err(|_| Refusal::LocalUnavailable)?;
            cancelled = cancel_requested;
        }
        let mut value = outcome.unwrap_or_else(|| {
            let status = if !alive { "unknown" }
                else if self.owner.is_some() { "running" } else { "accepted" };
            json!({"status":status,"tail":self.tail,"elapsed_ms":((now() - self.accepted).max(0.0) * 1000.0) as u64})
        });
        if let Some(fields) = value.as_object_mut() {
            fields.remove("team_review");
        }
        value["job_id"] = json!(self.id);
        value["request_id"] = json!(self.request);
        value["job"] = json!(self.name);
        value["cancel_requested"] = json!(cancelled);
        Ok(value)
    }

    pub(super) fn cancel(&self, db: &Connection) -> Decision<()> {
        if self.outcome.is_none() && self.alive() {
            db.execute(
                "UPDATE project_jobs SET cancelled=1 WHERE id=?1 AND outcome IS NULL",
                [self.id.to_string()],
            )
            .map_err(|_| Refusal::LocalUnavailable)?;
        }
        Ok(())
    }
}

pub(crate) struct Worker {
    db: Connection,
    id: String,
}

impl Worker {
    pub(crate) fn claim(state: &Path, id: &str) -> Option<Self> {
        let db = open(state).ok()?;
        let pid = std::process::id();
        let birth = process_birth(pid)?;
        let claimed = db.execute("UPDATE project_jobs SET pid=?1,birth=?2 WHERE id=?3 AND pid IS NULL AND outcome IS NULL",
            params![pid,birth,id]).ok()?;
        (claimed == 1).then(|| Self {
            db,
            id: id.to_owned(),
        })
    }

    pub(crate) fn poll(&self, tail: &str) -> bool {
        let _ = self.db.execute(
            "UPDATE project_jobs SET tail=?1 WHERE id=?2 AND tail!=?1",
            params![tail, self.id],
        );
        self.db
            .query_row(
                "SELECT cancelled FROM project_jobs WHERE id=?1",
                [&self.id],
                |row| row.get(0),
            )
            .unwrap_or(false)
    }

    pub(crate) fn finish(&self, result: &Value) -> bool {
        finish(&self.db, &self.id, result)
    }

    pub(crate) fn review_checkout(&self) -> Option<PathBuf> {
        activity::registered_binding(&self.db, &self.id).ok().flatten()
            .map(|binding| PathBuf::from(binding.checkout))
    }
}

pub(super) fn review_receipt(
    state: &Path, id: Uuid, team: &str, task: u32, member: &str, attempt: &str,
    project: &str, workspace: &str, checkout: &Path,
) -> anyhow::Result<Value> {
    let db = open(state).map_err(|why| anyhow::anyhow!(why.message()))?;
    let id = id.to_string();
    let scope = activity::registered_binding(&db, &id)?
        .filter(|scope| scope.team == team && scope.task == task && scope.member == member
            && scope.attempt == attempt && scope.project == project && scope.workspace == workspace
            && Path::new(&scope.checkout) == checkout)
        .ok_or_else(|| anyhow::anyhow!("The registered job does not belong to this producer attempt and worktree"))?;
    let receipt: Option<String> = db.query_row(
        "SELECT outcome FROM project_jobs WHERE id=?1 AND machine=?2 AND project=?3
         AND session=?4 AND run=?5 AND conversation=?6",
        params![id, scope.machine.to_string(), format!("{project}\n{workspace}"),
            scope.session, scope.run, scope.conversation],
        |row| row.get(0),
    )?;
    let receipt = receipt.ok_or_else(|| anyhow::anyhow!("The registered job has no terminal receipt"))?;
    Ok(serde_json::from_str(&receipt)?)
}

pub(super) fn finish(db: &Connection, id: &str, result: &Value) -> bool {
    let finished = matches!(
        db.execute(
            "UPDATE project_jobs SET outcome=?1,tail='' WHERE id=?2 AND outcome IS NULL",
            params![result.to_string(), id]
        ),
        Ok(1)
    );
    if finished {
        let _ = activity::settle_registered(db, id);
    }
    finished
}
