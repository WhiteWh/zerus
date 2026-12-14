//! Bounded Team projection of project-host work. Authority remains with the
//! original job, scope and attempt. Observation never starts or replays work.
use super::*;
use crate::state::teams::{
    model::{Attempt, Member, MemberState, Team},
    project_execution,
    project_workspace::RunReceipt,
    store::Store,
};
use anyhow::{Context, Result, anyhow, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use sha2::Digest;
use std::collections::BTreeMap;

mod recovery;
pub(crate) use recovery::{WorkspaceLock, evidence, guard_idle_workspace, workspace_lock};
pub(super) use recovery::{guard_mutation, operation};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub(crate) team: String,
    pub(crate) attempt: String,
    pub(crate) member: String,
    pub(crate) task: u32,
    pub(crate) project: String,
    pub(crate) workspace: String,
    pub(crate) checkout: String,
    pub(crate) computer: String,
    pub(crate) machine: Uuid,
    pub(crate) session: String,
    pub(crate) run: String,
    pub(crate) conversation: String,
}

impl Binding {
    pub(crate) fn new(
        config: &Config,
        team: &Team,
        member: &Member,
        task: u32,
        attempt: &Attempt,
    ) -> Option<Self> {
        let session = member.session.as_ref()?;
        let approval = member.project_tools_approval.as_ref()?;
        let workspace = attempt.workspace.as_ref()?;
        let RunReceipt::Granted { run } = member.project_tools_run.as_ref()? else {
            return None;
        };
        if member.state == MemberState::Removed
            || member.id != attempt.member
            || approval.project() != team.project_id
            || approval.checkout.as_ref() != Some(&workspace.checkout)
            || session.name != run.name
            || session.run_id != run.run_id
        {
            return None;
        }
        Some(Self {
            team: team.id.clone(),
            attempt: attempt.id.clone(),
            member: member.id.clone(),
            task,
            project: team.project_id.clone(),
            workspace: workspace.checkout.review_id()?,
            checkout: workspace.checkout.path().to_str()?.to_owned(),
            computer: config.host().to_owned(),
            machine: approval.selection.peer,
            session: session.name.clone(),
            run: session.run_id.clone(),
            conversation: session.conversation_id.clone(),
        })
    }

    fn current(&self, team: &Team) -> bool {
        team.id == self.team && team.project_id == self.project
            && team.task(self.task).and_then(|task| task.open_attempt()).is_some_and(|attempt| {
                attempt.id == self.attempt && attempt.member == self.member
                    && attempt.workspace.as_ref().and_then(|scope| scope.checkout.review_id()).as_deref() == Some(&self.workspace)
            })
            && team.member(&self.member).filter(|member| member.state != MemberState::Removed)
                .is_some_and(|member| {
                    member.session.as_ref().is_some_and(|session| session.name == self.session
                        && session.run_id == self.run && session.conversation_id == self.conversation)
                        && matches!(&member.project_tools_run, Some(RunReceipt::Granted { run }) if run.run_id == self.run)
                })
    }
}

pub(super) fn for_call(config: &Config, call: &ApprovedCall<'_>) -> Decision<Option<Binding>> {
    let Some(workspace) = call.workspace else {
        return Ok(None);
    };
    let path = config.state.join("teams/teams.sqlite3");
    if !path.is_file() {
        return Ok(None);
    }
    let store = Store::open_at(&path, false).map_err(|_| Refusal::LocalUnavailable)?;
    let teams = store
        .exact_session_teams(
            &call.session.name,
            &call.session.run_id,
            &call.session.conversation_id,
        )
        .map_err(|_| Refusal::LocalUnavailable)?;
    let mut binding = None;
    for team in teams
        .iter()
        .filter(|team| team.project_id == call.project.id)
    {
        for task in &team.tasks {
            let Some(attempt) = task.open_attempt() else {
                continue;
            };
            let Some(member) = team.member(&attempt.member) else {
                continue;
            };
            let Some(found) = Binding::new(config, team, member, task.id, attempt) else {
                continue;
            };
            if found.machine == call.session.machine_id
                && found.session == call.session.name
                && found.run == call.session.run_id
                && found.conversation == call.session.conversation_id
                && found.workspace == workspace
                && Path::new(&found.checkout) == call.root
            {
                if binding.is_some() {
                    return Err(Refusal::StaleSession);
                }
                binding = Some(found);
            }
        }
    }
    Ok(binding)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Registered,
    Template,
    Blocker,
    Operation,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::Template => "template",
            Self::Blocker => "blocker",
            Self::Operation => "operation",
        }
    }
}

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS team_project_activity (
            team TEXT NOT NULL, attempt TEXT NOT NULL, member TEXT NOT NULL,
            kind TEXT NOT NULL, id TEXT NOT NULL, binding TEXT NOT NULL, label TEXT NOT NULL,
            status TEXT NOT NULL, reason TEXT NOT NULL, at REAL NOT NULL,
            PRIMARY KEY(team,attempt,member,kind,id)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS team_project_activity_by_state ON team_project_activity(team,kind,status,at DESC,id);
        CREATE INDEX IF NOT EXISTS team_project_activity_by_job ON team_project_activity(kind,id);
        CREATE INDEX IF NOT EXISTS team_project_templates_by_workspace
            ON team_project_activity(json_extract(binding, '$.workspace'), status)
            WHERE kind='template';
        CREATE INDEX IF NOT EXISTS team_project_activity_owner ON team_project_activity(kind,status,at DESC,id);"
    )?;
    Ok(())
}

fn now() -> f64 {
    crate::state::now()
}

pub(super) fn admit(
    db: &Connection,
    row: &Binding,
    kind: Kind,
    id: Uuid,
    label: &str,
    at: f64,
) -> Result<bool> {
    let inserted = db.execute(
        "INSERT INTO team_project_activity(team,attempt,member,kind,id,binding,label,status,reason,at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,'active','',?8)
         ON CONFLICT DO NOTHING",
        params![row.team,row.attempt,row.member,kind.name(),id.to_string(),serde_json::to_string(row)?,label,at],
    )?;
    Ok(inserted == 1)
}

pub(crate) fn admit_template(state: &Path, row: &Binding, id: Uuid, label: &str) -> Result<()> {
    let db = request_database(state)?;
    schema(&db)?;
    admit(&db, row, Kind::Template, id, label, now()).map(drop)
}

pub(super) fn settle_registered(db: &Connection, id: &str) -> Result<()> {
    db.execute(
        "UPDATE team_project_activity SET status='settled' WHERE kind='registered' AND id=?1",
        [id],
    )?;
    Ok(())
}

pub(crate) fn settle_template(
    state: &Path,
    team: &str,
    member: &str,
    attempt: &str,
    id: &str,
    outcome: &Value,
) {
    let saved = json!({"status":outcome["status"],"exit":outcome["exit"],
        "tail":clip(&outcome["tail"],4000),"error":clip(&outcome["error"],512),
        "workspace_revision":clip(&outcome["workspace_revision"],64)});
    if let Ok(db) = read_db(state, true) {
        if let Some(db) = db {
            let _ = db.execute(
                "UPDATE team_project_activity SET status=?6,reason=?5
                 WHERE team=?1 AND member=?2 AND attempt=?3 AND kind='template' AND id=?4",
                params![team, member, attempt, id, saved.to_string(),
                    if outcome["status"] == "unknown" { "unresolved" } else { "settled" }],
            );
        }
    }
}

fn read_db(state: &Path, write: bool) -> Result<Option<Connection>> {
    let directory = state.join("project-tools");
    let path = directory.join("calls.sqlite3");
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(
        platform::verify_private(&directory, platform::Private::Directory)?,
        "The project activity directory is not private"
    );
    let access = if write {
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, access | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.busy_timeout(Duration::from_millis(250))?;
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='team_project_activity')",
        [],
        |row| row.get(0),
    )?;
    Ok(exists.then_some(db))
}

struct Row {
    binding: Binding,
    id: String,
    label: String,
    kind: String,
    state: String,
    reason: String,
    at: f64,
}

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let raw: String = row.get(0)?;
    let binding = serde_json::from_str(&raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(Row {
        binding,
        id: row.get(1)?,
        label: row.get(2)?,
        kind: row.get(3)?,
        state: row.get(4)?,
        reason: row.get(5)?,
        at: row.get(6)?,
    })
}

fn rows(db: &Connection, team: &str, kind: Kind, state: &str, limit: usize) -> Result<Vec<Row>> {
    let mut query = db.prepare(
        "SELECT binding,id,label,kind,status,reason,at FROM team_project_activity
          WHERE team=?1 AND kind=?2 AND status=?3 ORDER BY at DESC,id LIMIT ?4",
    )?;
    let rows = query
        .query_map(params![team, kind.name(), state, limit], read_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn outcome(state: &Path, db: &Connection, row: &Row) -> Option<Value> {
    match row.kind.as_str() {
        "registered" => jobs::ledger::team_job(db, &row.binding, &row.id, false)
            .ok()
            .flatten(),
        "template" if matches!(row.state.as_str(), "settled" | "unresolved") =>
            serde_json::from_str(&row.reason).ok(),
        "template" => Some(project_execution::observation(
            &project_execution::queue_by_id(state, &row.binding.team, &row.binding.member),
            &row.id,
        )),
        _ => None,
    }
}

fn active(value: &Value) -> bool {
    matches!(
        value["status"].as_str(),
        Some("accepted" | "queued" | "running")
    )
}

fn clip(value: &Value, limit: usize) -> String {
    value.as_str().unwrap_or("").chars().take(limit).collect()
}

fn project_row(row: &Row, team: &Team, outcome: &Value) -> Value {
    let scope = &row.binding;
    json!({"id":row.id,"kind":row.kind,"label":row.label,
        "task":scope.task,"attempt":scope.attempt,"member_id":scope.member,"member":team.name_of(&scope.member),
        "project":scope.project,"computer":scope.computer,"checkout":scope.checkout,"run":scope.run,
        "status":outcome["status"],"exit":outcome["exit"],"tail":clip(&outcome["tail"],4000),
        "reason":clip(&outcome["error"],512),"at":row.at,
        "cancel_requested":outcome["cancel_requested"]==true,
        "cancellable":row.kind=="registered" && active(outcome) && outcome["cancel_requested"]!=true,
        "revision":clip(&outcome["workspace_revision"],64)})
}

pub(crate) fn view(state: &Path, team: &Team) -> Result<Value> {
    let Some(db) = read_db(state, false)? else {
        return Ok(json!({"jobs":[],"blockers":[]}));
    };
    let mut jobs = Vec::new();
    for kind in [Kind::Registered, Kind::Template] {
        for (phase, limit) in [("active", 16), ("unresolved", 16), ("settled", 20)] {
            for row in rows(&db, &team.id, kind, phase, limit)? {
                if let Some(value) = outcome(state, &db, &row) {
                    jobs.push(project_row(&row, team, &value));
                }
            }
        }
    }
    jobs.sort_by(|a, b| {
        active(b).cmp(&active(a)).then_with(|| {
            b["at"]
                .as_f64()
                .unwrap_or_default()
                .total_cmp(&a["at"].as_f64().unwrap_or_default())
        })
    });
    jobs.truncate(32);
    let blockers = blockers(&db, team)?;
    Ok(json!({"jobs":jobs,"blockers":blockers}))
}

pub(crate) fn builds(state: &Path, team: &Team) -> BTreeMap<String, Value> {
    let mut result = BTreeMap::new();
    let Ok(Some(db)) = read_db(state, false) else {
        return result;
    };
    for kind in [Kind::Registered, Kind::Template] {
        for row in rows(&db, &team.id, kind, "active", 32).unwrap_or_default() {
            if !row.binding.current(team) {
                continue;
            }
            let Some(value) = outcome(state, &db, &row).filter(active) else {
                continue;
            };
            result.entry(row.binding.member.clone()).or_insert_with(|| {
                json!({"request_id":value["request_id"].as_str().unwrap_or(&row.id),
                    "job_id":row.id,"label":row.label,"since":row.at,"source":"project_tool","kind":row.kind})
            });
        }
    }
    result
}

pub(crate) fn cancel(state: &Path, team: &str, attempt: &str, id: Uuid) -> Result<Value> {
    let db = read_db(state, true)?.context("The Team has no registered job journal")?;
    let row = db
        .query_row(
            "SELECT binding,id,label,kind,status,reason,at FROM team_project_activity
          WHERE team=?1 AND attempt=?2 AND kind='registered' AND id=?3",
            params![team, attempt, id.to_string()],
            read_row,
        )
        .optional()?
        .context("No exact registered job belongs to this Team attempt")?;
    jobs::ledger::team_job(&db, &row.binding, &row.id, true)
        .map_err(|why| anyhow!(why.message()))?
        .context("The exact registered job no longer exists")
}

pub(crate) fn registered_binding(db: &Connection, id: &str) -> Result<Option<Binding>> {
    Ok(db.query_row(
        "SELECT binding,id,label,kind,status,reason,at FROM team_project_activity
         WHERE kind='registered' AND id=?1",
        [id], read_row,
    ).optional()?.map(|row| row.binding))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Observation {
    Application,
    RegisteredJob,
    TeamTemplate,
    Provider,
    NativeConfirmation,
}

pub(crate) fn observe(
    config: &Config,
    scope: Option<&Binding>,
    request: Uuid,
    label: &str,
    state: &str,
    reason: &str,
    source: Observation,
) {
    let Some(scope) = scope else { return };
    let label: String = label
        .chars()
        .filter(|ch| !ch.is_control())
        .take(128)
        .collect();
    if label.is_empty() {
        return;
    }
    let reason: String = reason
        .chars()
        .filter(|ch| !ch.is_control())
        .take(512)
        .collect();
    let interaction_id = (source == Observation::NativeConfirmation)
        .then(|| request.to_string())
        .unwrap_or_default();
    let key = format!(
        "{:x}",
        Sha256::digest(format!("{source:?}\n{label}\n{interaction_id}"))
    );
    let write = || -> Result<()> {
        if state == "cleared" {
            let Some(db) = read_db(&config.state, true)? else {
                return Ok(());
            };
            db.execute(
                "DELETE FROM team_project_activity WHERE team=?1 AND attempt=?2 AND member=?3 AND kind='blocker' AND id=?4",
                params![scope.team,scope.attempt,scope.member,key],
            )?;
        } else {
            let db = request_database(&config.state)?;
            schema(&db)?;
            db.execute(
                "INSERT INTO team_project_activity(team,attempt,member,kind,id,binding,label,status,reason,at)
                 VALUES(?1,?2,?3,'blocker',?4,?5,?6,?7,?8,?9)
                 ON CONFLICT DO UPDATE SET status=excluded.status, reason=excluded.reason, at=excluded.at
                 WHERE status<>excluded.status OR reason<>excluded.reason",
                params![scope.team,scope.attempt,scope.member,key,serde_json::to_string(&scope)?,label,state,reason,now()],
            )?;
        }
        Ok(())
    };
    let _ = write();
}

fn blockers(db: &Connection, team: &Team) -> Result<Vec<Value>> {
    let mut found = Vec::new();
    for phase in ["owner", "blocked"] {
        for row in rows(db, &team.id, Kind::Blocker, phase, 20)? {
            if row.binding.current(team) {
                found.push(project_row(
                    &row,
                    team,
                    &json!({"status":row.state,"error":row.reason}),
                ));
            }
        }
    }
    Ok(found)
}

pub(crate) fn owner_interactions(state: &Path, teams: &[Team]) -> Vec<(String, Value)> {
    let query = || -> Result<Vec<(String, Value)>> {
        let Some(db) = read_db(state, false)? else {
            return Ok(Vec::new());
        };
        let teams: BTreeMap<_, _> = teams.iter().map(|team| (team.id.as_str(), team)).collect();
        let mut stmt = db.prepare(
            "SELECT binding,id,label,kind,status,reason,at FROM team_project_activity
              WHERE kind='blocker' AND status='owner' ORDER BY at DESC,id LIMIT 64",
        )?;
        let items = stmt
            .query_map([], read_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(items
            .into_iter()
            .filter_map(|row| {
                let team = teams.get(row.binding.team.as_str())?;
                row.binding.current(team).then(|| {
                    (
                        team.id.clone(),
                        project_row(&row, team, &json!({"status":row.state,"error":row.reason})),
                    )
                })
            })
            .collect())
    };
    query().unwrap_or_default()
}

pub(crate) fn blocker_view(state: &Path, team: &Team) -> Vec<Value> {
    read_db(state, false)
        .ok()
        .flatten()
        .and_then(|db| blockers(&db, team).ok())
        .unwrap_or_default()
}
