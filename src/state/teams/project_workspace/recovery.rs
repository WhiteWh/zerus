use super::*;
use crate::state::teams::model::{AttemptState, TeamStatus};

pub(in crate::state::teams) fn replace(store: &mut Store, input: &Value) -> Result<Value> {
    let request = input["request_id"]
        .as_str()
        .context("A request UUID is required")?;
    if let Some(receipt) = store.receipt(request, input)? {
        return Ok(receipt);
    }
    let team_id = input["team"].as_str().context("A Team is required")?;
    let id = input["member"]
        .as_str()
        .context("A Team member is required")?;
    let target: SessionRef = serde_json::from_value(input["session"].clone())?;
    ensure!(
        !target.name.is_empty() && !target.run_id.is_empty() && !target.conversation_id.is_empty(),
        "Choose an exact live replacement session and conversation"
    );
    let config = config()?;
    let team = store.load(team_id)?.context("Unknown Team")?;
    let member = team.member(id).context("Unknown Team member")?;
    let approved = member
        .project_tools_approval
        .as_ref()
        .context("The Team worktree has no approval")?;
    ensure!(
        matches_plan(&team, member, approved) && target.host == member.computer,
        "The replacement must use the approved Team project and peer"
    );
    let checkout = approved
        .checkout
        .as_ref()
        .context("The Team worktree is unavailable")?;
    let workspace = checkout
        .review_id()
        .context("The Team worktree cannot be verified")?;
    let _guard = crate::project_tool::activity::workspace_lock(
        &config.state,
        &workspace,
        crate::project_tool::activity::WorkspaceLock::Transfer,
    )
    .map_err(|reason| anyhow!(reason.message()))?;
    let task = active_task(&team, id)?;
    let attempt = task.open_attempt().unwrap();
    let (previous, reserved) = match &member.project_tools_run {
        Some(RunReceipt::Granted { run }) => (run, false),
        Some(RunReceipt::Replacing {
            request: expected,
            previous,
            run,
            attempt: open,
        }) if expected == request
            && run.name == target.name
            && run.run_id == target.run_id
            && run.conversation_id == target.conversation_id
            && *open == attempt.id =>
        {
            (previous, true)
        }
        _ => return Err(anyhow!("The Team has an unresolved Project Tools binding")),
    };
    ensure!(
        input["previous_run_id"] == previous.run_id && previous.run_id != target.run_id,
        "The source run changed. Reopen Swap member and select the replacement again."
    );
    ensure!(
        member
            .session
            .as_ref()
            .is_some_and(|session| session.run_id == previous.run_id
                && session.name == previous.name
                && session.conversation_id == previous.conversation_id),
        "The source session no longer matches the attempt"
    );
    unoccupied(store, &team, id, approved)?;
    let sessions = super::super::commands::live_sessions()?;
    ensure!(
        !sessions.iter().any(|seen| seen.host == member.computer
            && seen.name == previous.name
            && seen.run_id == previous.run_id
            && seen.live),
        "The source run is still live. Pause it before attaching a replacement."
    );
    let seen =
        super::super::commands::verify_replacement(store, &team, member, &target, &sessions)?;
    let replacement = native(seen);
    let verified = approved.verify_run(&config, &replacement, None)?;
    verify_branch(&team, checkout, attempt)?;
    let intent = RunReceipt::Replacing {
        request: request.into(),
        previous: previous.clone(),
        run: replacement.clone(),
        attempt: attempt.id.clone(),
    };
    if !reserved {
        store.mutate(None, team_id, None, |current, _| {
            ensure!(
                active_task(current, id)?.open_attempt().unwrap().id == attempt.id,
                "The Team attempt changed before recovery"
            );
            let row = current
                .members
                .iter_mut()
                .find(|row| row.id == id)
                .context("Unknown member")?;
            ensure!(
                row.state == MemberState::Paused
                    && row.project_tools_run == member.project_tools_run
                    && row.session == member.session
                    && row.project_tools_approval.as_ref() == Some(approved),
                "Pause the member before transferring its attempt to a new run"
            );
            row.project_tools_run = Some(intent.clone());
            Ok(Value::Null)
        })?;
    }
    if !reserved
        || !approved.has_grant(&config, &replacement)?
        || approved.has_grant(&config, previous)?
    {
        approved.transfer(&config, previous, verified)?;
    }
    ensure!(
        approved.has_grant(&config, &replacement)? && !approved.has_grant(&config, previous)?,
        "The replacement access could not be confirmed"
    );
    store.mutate_working(team_id, |tx, current, _| {
        super::super::working::keep_recovered_handout(tx, team_id, id, &attempt.id)?;
        super::super::working::refresh(tx, current, id, crate::state::now())
    })?;
    store.mutate(Some((request, input)), team_id, None, |current, events| {
        ensure!(
            active_task(current, id)?.open_attempt().unwrap().id == attempt.id,
            "The Team attempt changed during recovery"
        );
        verify_branch(current, checkout, attempt)?;
        let row = current
            .members
            .iter_mut()
            .find(|row| row.id == id)
            .context("Unknown member")?;
        ensure!(
            row.project_tools_run.as_ref() == Some(&intent)
                && row.state == MemberState::Paused
                && row.project_tools_approval.as_ref() == Some(approved),
            "The replacement plan changed"
        );
        row.session = Some(target.clone());
        row.project_tools_run = Some(RunReceipt::Granted {
            run: replacement.clone(),
        });
        row.launch_id.clear();
        row.seen = None;
        row.relaunch_exited = false;
        row.state = MemberState::Active;
        row.error.clear();
        let open = current
            .task_mut(task.id)
            .and_then(|task| task.open_attempt_mut())
            .context("The Team attempt is no longer open")?;
        if open.state == AttemptState::Delivering {
            open.state = AttemptState::Unconfirmed;
            open.error = "The original delivery has no confirmed receipt".into();
        }
        events.push(Event::new(
            "member_adopted",
            json!({"member":id, "session":target.name,
            "attempt":attempt.id, "previous_run":previous.run_id, "run":replacement.run_id}),
        ));
        Ok(
            json!({"status":"attached","member":id,"task":task.id,"attempt":attempt.id,
            "delivery":open.state,"run_id":replacement.run_id}),
        )
    })
}

fn active_task<'a>(team: &'a Team, member: &str) -> Result<&'a super::super::model::Task> {
    ensure!(
        matches!(team.status, TeamStatus::Running | TeamStatus::Paused) && member != team.lead,
        "This Team member cannot recover an attempt"
    );
    let mut tasks = team
        .tasks
        .iter()
        .filter(|task| task.open_attempt().is_some_and(|row| row.member == member));
    let task = tasks
        .next()
        .context("This member has no open attempt to recover")?;
    ensure!(
        tasks.next().is_none(),
        "More than one attempt claims this member"
    );
    Ok(task)
}

fn verify_branch(
    team: &Team,
    checkout: &crate::state::project_worktrees::Checkout,
    attempt: &super::super::model::Attempt,
) -> Result<()> {
    let work = attempt
        .workspace
        .as_ref()
        .context("The attempt has no verified worktree receipt")?;
    ensure!(
        &work.checkout == checkout,
        "The attempt's original checkout changed"
    );
    let folder = work.historical_folder(&team.folder)?;
    let branch = dispatcher::git_at(&folder, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
    ensure!(
        branch.as_deref() == Some(work.branch.as_str()),
        "The attempt's original branch changed"
    );
    Ok(())
}
