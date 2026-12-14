//! Private launch identity and replay receipts. A reserved launch with no
//! confirmed process stays uncertain and cannot be submitted again.
use super::*;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::Digest;

pub(super) fn open(state: &Path) -> Decision<Connection> {
    let db = request_database(state).map_err(|_| Refusal::LocalUnavailable)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_launches (
        project TEXT NOT NULL, app TEXT NOT NULL, id TEXT NOT NULL,
        started REAL NOT NULL, pid INTEGER, birth TEXT, status TEXT NOT NULL, exit INTEGER,
        seen_ready INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY(project,app)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS app_starts (
        machine TEXT NOT NULL, request TEXT NOT NULL, project TEXT NOT NULL,
        session TEXT NOT NULL, run TEXT NOT NULL, conversation TEXT NOT NULL,
        app TEXT NOT NULL, response TEXT NOT NULL,
        PRIMARY KEY(machine,request)
    ) WITHOUT ROWID;",
    )
    .map_err(|_| Refusal::LocalUnavailable)?;
    Ok(db)
}

pub(super) fn clock() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub(super) fn lock(
    state: &Path,
    project: &str,
    app: &str,
    deadline: Instant,
) -> Decision<fs::File> {
    let directory = state.join("project-tools");
    platform::owner_only_dir(&directory).map_err(|_| Refusal::LocalUnavailable)?;
    if !platform::verify_private(&directory, platform::Private::Directory).unwrap_or(false) {
        return Err(Refusal::LocalUnavailable);
    }
    let key = format!(
        "{:x}",
        Sha256::digest(json!([project, app]).to_string().as_bytes())
    );
    let file = platform::no_follow(platform::private_open(
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
    ))
    .open(directory.join(format!("app-{key}.lock")))
    .map_err(|_| Refusal::LocalUnavailable)?;
    loop {
        registration::remaining(deadline)?;
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(file),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(33) =>
            {
                std::thread::sleep(Duration::from_millis(25))
            }
            _ => return Err(Refusal::LocalUnavailable),
        }
    }
}

pub(super) struct Launch {
    pub(super) id: String,
    pub(super) started: f64,
    pub(super) pid: Option<u32>,
    pub(super) birth: Option<String>,
    pub(super) phase: String,
    pub(super) exit: Option<i32>,
    pub(super) seen_ready: bool,
}

pub(super) fn latest(db: &Connection, project: &str, app: &str) -> Decision<Option<Launch>> {
    db.query_row("SELECT id,started,pid,birth,status,exit,seen_ready FROM app_launches WHERE project=?1 AND app=?2",
        params![project,app], |row| Ok(Launch {
            id:row.get(0)?,started:row.get(1)?,pid:row.get(2)?,birth:row.get(3)?,
            phase:row.get(4)?,exit:row.get(5)?,seen_ready:row.get(6)?,
        })).optional().map_err(|_| Refusal::LocalUnavailable)
}

pub(super) fn replay(
    db: &Connection,
    call: &ApprovedCall<'_>,
    app: &str,
) -> Decision<Option<Value>> {
    match start_receipt(db, call)? {
        Some((name, _)) if name != app => Err(Refusal::DuplicateRequest),
        Some((_, json)) => serde_json::from_str(&json)
            .map(Some)
            .map_err(|_| Refusal::LocalUnavailable),
        None => Ok(None),
    }
}

pub(super) fn start_receipt(
    db: &Connection,
    call: &ApprovedCall<'_>,
) -> Decision<Option<(String, String)>> {
    db.query_row(
        "SELECT app,response FROM app_starts
         WHERE machine=?1 AND request=?2 AND project=?3 AND session=?4 AND run=?5 AND conversation=?6",
        params![call.session.machine_id.to_string(),call.request_id.to_string(),call.journal_project().as_ref(),
            call.session.name,call.session.run_id,call.session.conversation_id],
        |row| Ok((row.get(0)?,row.get(1)?)))
        .optional().map_err(|_| Refusal::LocalUnavailable)
}

pub(super) fn accept(
    db: &mut Connection,
    call: &ApprovedCall<'_>,
    app: &str,
    launch: Option<&str>,
    response: &Value,
) -> Decision<()> {
    let txn = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| Refusal::LocalUnavailable)?;
    let machine = call.session.machine_id.to_string();
    let request = call.request_id.to_string();
    let inserted = txn
        .execute(
            "INSERT INTO calls(machine_id,request_id) VALUES(?1,?2) ON CONFLICT DO NOTHING",
            params![machine, request],
        )
        .map_err(|_| Refusal::LocalUnavailable)?;
    if inserted != 1 {
        return Err(Refusal::DuplicateRequest);
    }
    if let Some(id) = launch {
        txn.execute("INSERT INTO app_launches(project,app,id,started,status)
            VALUES(?1,?2,?3,?4,'reserved') ON CONFLICT(project,app) DO UPDATE SET
              id=excluded.id,started=excluded.started,status='reserved',pid=NULL,birth=NULL,exit=NULL,seen_ready=0",
            params![call.journal_project().as_ref(),app,id,clock()]).map_err(|_| Refusal::LocalUnavailable)?;
    }
    txn.execute(
        "INSERT INTO app_starts VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            machine,
            request,
            call.journal_project().as_ref(),
            call.session.name,
            call.session.run_id,
            call.session.conversation_id,
            app,
            response.to_string()
        ],
    )
    .map_err(|_| Refusal::LocalUnavailable)?;
    txn.commit().map_err(|_| Refusal::OutcomeUnknown)
}

pub(super) fn save_process(
    db: &Connection,
    project: &str,
    app: &str,
    id: &str,
    pid: u32,
    birth: &str,
) -> Decision<()> {
    match db.execute(
        "UPDATE app_launches SET status='launched',pid=?1,birth=?2
        WHERE project=?3 AND app=?4 AND id=?5 AND status='reserved'",
        params![pid, birth, project, app, id],
    ) {
        Ok(1) => Ok(()),
        _ => Err(Refusal::OutcomeUnknown),
    }
}

pub(super) fn settled(
    db: &Connection,
    project: &str,
    app: &str,
    id: &str,
    state: &str,
    exit: Option<i32>,
) -> Decision<()> {
    db.execute(
        "UPDATE app_launches SET status=?1,exit=?2 WHERE project=?3 AND app=?4 AND id=?5",
        params![state, exit, project, app, id],
    )
    .map_err(|_| Refusal::OutcomeUnknown)?;
    Ok(())
}

pub(super) fn update_response(
    db: &Connection,
    call: &ApprovedCall<'_>,
    response: &Value,
) -> Decision<()> {
    db.execute(
        "UPDATE app_starts SET response=?1 WHERE machine=?2 AND request=?3",
        params![
            response.to_string(),
            call.session.machine_id.to_string(),
            call.request_id.to_string()
        ],
    )
    .map_err(|_| Refusal::OutcomeUnknown)?;
    Ok(())
}

pub(super) fn mark_ready(db: &Connection, project: &str, app: &str, record: Option<&Launch>) {
    if let Some(record) = record.filter(|record| !record.seen_ready) {
        let _ = db.execute(
            "UPDATE app_launches SET seen_ready=1 WHERE project=?1 AND app=?2 AND id=?3",
            params![project, app, record.id],
        );
    }
}
