use super::*;
use std::fs::{File, OpenOptions};

pub(crate) enum WorkspaceLock {
    Operation,
    Transfer,
}

/// Admissions share the lock. Changing the Team's run or branch needs it
/// exclusively, so a transfer cannot pass an already admitted mutation.
pub(crate) fn workspace_lock(state: &Path, workspace: &str, mode: WorkspaceLock) -> Decision<File> {
    let dir = state.join("project-tools");
    platform::owner_only_dir(&dir).map_err(|_| Refusal::LocalUnavailable)?;
    if !platform::verify_private(&dir, platform::Private::Directory).unwrap_or(false) {
        return Err(Refusal::LocalUnavailable);
    }
    let file = platform::no_follow(platform::private_open(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
    ))
    .open(dir.join(format!("team-workspace-{workspace}.lock")))
    .map_err(|_| Refusal::LocalUnavailable)?;
    match mode {
        WorkspaceLock::Operation => fs2::FileExt::try_lock_shared(&file),
        WorkspaceLock::Transfer => fs2::FileExt::try_lock_exclusive(&file),
    }
    .map_err(|_| Refusal::WorkspaceBusy)?;
    Ok(file)
}

fn same_attempt(scope: &Binding, original: &Binding) -> bool {
    scope.team == original.team
        && scope.task == original.task
        && scope.attempt == original.attempt
        && scope.member == original.member
        && scope.project == original.project
        && scope.workspace == original.workspace
        && scope.checkout == original.checkout
        && scope.machine == original.machine
}

pub(crate) fn guard_idle_workspace(state: &Path, project: &str, workspace: &str) -> Result<()> {
    guard_workspace(
        state,
        &format!("{project}\n{workspace}"),
        workspace,
        None,
        None,
    )
}

pub(in crate::project_tool) fn guard_mutation(
    config: &Config,
    call: &ApprovedCall<'_>,
) -> Decision<()> {
    let workspace = call.workspace.ok_or(Refusal::WorktreeUnverified)?;
    let binding = (call.operation == Operation::Team && matches!(call.tool, "run" | "commit"))
        .then(|| for_call(config, call))
        .transpose()?
        .flatten();
    guard_workspace(
        &config.state,
        &call.journal_project(),
        workspace,
        Some(call.session),
        binding.as_ref(),
    )
    .map_err(|_| Refusal::WorkspaceBusy)
}

fn guard_workspace(
    state: &Path,
    journal_project: &str,
    workspace: &str,
    caller: Option<&SessionRef>,
    templates: Option<&Binding>,
) -> Result<()> {
    let db = jobs::ledger::open(state).map_err(|reason| anyhow!(reason.message()))?;
    ensure!(
        !jobs::ledger::unfinished_in_worktree(&db, journal_project, caller)
            .map_err(|reason| anyhow!(reason.message()))?,
        "A registered job in this worktree has no settled outcome"
    );
    guard_templates(state, &db, workspace, templates)
}

fn guard_templates(
    state: &Path,
    db: &Connection,
    workspace: &str,
    current: Option<&Binding>,
) -> Result<()> {
    let mut select = db.prepare(
        "SELECT binding,id,label,kind,status,reason,at FROM team_project_activity
         WHERE kind='template' AND status IN ('active','unresolved') AND json_extract(binding,'$.workspace')=?1
           AND (status='unresolved' OR ?2 IS NULL OR team!=?2 OR attempt!=?3 OR member!=?4
                OR json_extract(binding,'$.run')!=?5) LIMIT 33",
    )?;
    let rows = select
        .query_map(
            params![
                workspace,
                current.map(|row| row.team.as_str()),
                current.map(|row| row.attempt.as_str()),
                current.map(|row| row.member.as_str()),
                current.map(|row| row.run.as_str())
            ],
            read_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(select);
    for (index, row) in rows.into_iter().enumerate() {
        let value = outcome(state, db, &row).unwrap_or_default();
        ensure!(
            index < 32
                && matches!(
                    value["status"].as_str(),
                    Some("ran" | "refused" | "failed" | "cancelled")
                ),
            "A Team template in this worktree has no settled outcome"
        );
        settle_template(
            state,
            &row.binding.team,
            &row.binding.member,
            &row.binding.attempt,
            &row.id,
            &value,
        );
    }
    Ok(())
}

pub(crate) fn evidence(config: &Config, scope: &Binding, request: Uuid) -> Result<Value> {
    let unknown = || json!({"status":"unknown","request_id":request});
    let Some(db) = read_db(&config.state, false)? else {
        return Ok(unknown());
    };
    let mut select = db.prepare(
        "SELECT binding,id,label,kind,status,reason,at FROM team_project_activity
         WHERE team=?1 AND attempt=?2 AND member=?3 AND id=?4
         AND kind IN ('operation','template','registered') ORDER BY kind",
    )?;
    let rows = select.query_map(
        params![scope.team, scope.attempt, scope.member, request.to_string()],
        read_row,
    )?;
    for row in rows {
        let row = row?;
        if !same_attempt(scope, &row.binding) {
            continue;
        }
        if row.kind != Kind::Operation.name() {
            let mut value = outcome(&config.state, &db, &row).unwrap_or_else(&unknown);
            if value.get("request_id").is_none() {
                value["request_id"] = json!(request);
            }
            return Ok(value);
        }
        let prior = &row.binding;
        let call = ApprovedCall {
            request_id: request,
            root: Path::new(&prior.checkout),
            project: &Project {
                id: prior.project.clone(),
                root: String::new(),
            },
            workspace: Some(&prior.workspace),
            session: &SessionRef {
                name: prior.session.clone(),
                run_id: prior.run.clone(),
                conversation_id: prior.conversation.clone(),
                machine_id: prior.machine,
            },
            managed: true,
            operation: Operation::Call,
            permitted_tools: &[],
            tool: &row.label,
            arguments: &Value::Null,
            started: Instant::now(),
            deadline: Instant::now(),
            max_bytes: MAX_RESULT,
        };
        let result = match row.label.as_str() {
            jobs::START => jobs::ledger::recover(&db, &call),
            apps::START => apps::recover_start(&db, &call),
            _ => files::recover(config, &call),
        };
        if let Ok(Some(result)) = result {
            return Ok(result);
        }
        if row.state == "settled" {
            return Ok(serde_json::from_str(&row.reason)?);
        }
        return Ok(unknown());
    }
    Ok(unknown())
}

/// The original journals remain authoritative if the executor exits before
/// recording its reply. The Team journal supplies the original author scope.
pub(in crate::project_tool) fn operation(
    config: &Config,
    call: &ApprovedCall<'_>,
    execute: impl FnOnce() -> Decision<Value>,
) -> Decision<Value> {
    if !(call.tool == apps::START
        || call.tool == jobs::START
        || files::tool(call.tool).is_some_and(files::FileTool::mutates))
    {
        return execute();
    }
    let Some(scope) = for_call(config, call)? else {
        return execute();
    };
    let db = request_database(&config.state).map_err(|_| Refusal::LocalUnavailable)?;
    schema(&db).map_err(|_| Refusal::LocalUnavailable)?;
    let inserted = admit(
        &db,
        &scope,
        Kind::Operation,
        call.request_id,
        call.tool,
        now(),
    )
    .map_err(|_| Refusal::LocalUnavailable)?;
    if !inserted {
        let equivalent: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM team_project_activity
             WHERE team=?1 AND attempt=?2 AND member=?3 AND kind='operation' AND id=?4
               AND label=?5 AND binding=?6)",
                params![
                    scope.team,
                    scope.attempt,
                    scope.member,
                    call.request_id.to_string(),
                    call.tool,
                    serde_json::to_string(&scope).map_err(|_| Refusal::LocalUnavailable)?
                ],
                |row| row.get(0),
            )
            .map_err(|_| Refusal::LocalUnavailable)?;
        if !equivalent {
            return Err(Refusal::DuplicateRequest);
        }
        let admission = match call.tool {
            jobs::START => jobs::ledger::recover(&db, call),
            apps::START => apps::recover_start(&db, call),
            _ => return Err(Refusal::DuplicateRequest),
        };
        if !matches!(admission, Ok(Some(_))) {
            return Err(Refusal::OutcomeUnknown);
        }
        return execute();
    }
    let result = execute();
    let mut saved = match &result {
        Ok(value) if value.to_string().len() <= 8192 => value.clone(),
        Err(Refusal::OutcomeUnknown | Refusal::DuplicateRequest) => return result,
        Err(why) => json!({"status":"refused","code":why,"error":why.message()}),
        _ => return result,
    };
    if saved.get("status").is_none() {
        saved["status"] = json!("completed");
    }
    if call.tool == apps::START {
        if matches!(
            saved["status"].as_str(),
            Some("configuration_unavailable" | "desktop_unavailable")
        ) {
            saved["original_status"] = saved["status"].clone();
            saved["status"] = json!("refused");
        }
    }
    saved["request_id"] = json!(call.request_id);
    let _ = db.execute(
        "UPDATE team_project_activity SET status='settled',reason=?4
         WHERE team=?1 AND attempt=?2 AND member=?3 AND kind='operation' AND id=?5 AND status='active'",
        params![scope.team,scope.attempt,scope.member,saved.to_string(),call.request_id.to_string()],
    );
    result
}
