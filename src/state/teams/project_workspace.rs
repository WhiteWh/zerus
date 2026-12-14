//! A Team's launch folder belongs to the agent computer. Its Project Tools
//! authority belongs to one verified worktree of the catalog project.
use super::{
    dispatcher::{self, Seen},
    model::{Member, MemberFolder, MemberState, SessionRef, Team, TeamStatus},
    ops::Actor,
    store::{Event, Store},
};
use crate::{
    config::Config,
    project_tool::{
        team::{Approved, NativeRun, Worktree},
        Refusal,
    },
};
use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, time::Duration};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum RunReceipt {
    Intent {
        run: NativeRun,
        #[serde(default)]
        retry_at: u64,
    },
    Granted { run: NativeRun },
    Blocked {
        run: NativeRun,
        // A retry date is recorded only after a refusal before any grant write.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_at: Option<u64>,
    },
    Replacing { request: String, previous: NativeRun, run: NativeRun, attempt: String },
}

impl RunReceipt {
    // A resumed native conversation can only be reconciled against an
    // existing grant. A pending write must stay pinned to its original run.
    fn accepts(&self, candidate: &NativeRun, now: f64) -> bool {
        self.binding_run(now).is_some_and(|original| {
            original == candidate
                || (matches!(self, Self::Intent { .. })
                    && original.session_id == candidate.session_id
                    && original.name == candidate.name
                    && original.conversation_id == candidate.conversation_id)
        })
    }

    fn binding_run(&self, now: f64) -> Option<&NativeRun> {
        match self {
            Self::Intent { run, retry_at } | Self::Blocked { run, retry_at: Some(retry_at) }
                if now >= *retry_at as f64 => Some(run),
            _ => None,
        }
    }
}

fn before_handout(team: &Team, id: &str) -> bool {
    team.status == TeamStatus::Running
        && !team.tasks.iter().any(|task| {
            task.open_attempt().is_some_and(|attempt| attempt.member == id)
        })
        && !super::stages::busy(team).contains(&id)
        && super::stages::held(team, id).is_none()
}

pub(super) fn review_existing_grant(team: &mut Team, id: &str) -> bool {
    if !team.member(id).is_some_and(|row| row.project_tools_approval.is_some())
        || !before_handout(team, id)
    {
        return false;
    }
    let Some(member) = team.members.iter_mut().find(|member| member.id == id) else {
        return false;
    };
    if matches!(member.state, MemberState::Removed | MemberState::Paused) {
        return false;
    }
    let run = match &member.project_tools_run {
        Some(RunReceipt::Blocked { run, .. } | RunReceipt::Granted { run }) => run,
        _ => return false,
    };
    // Retry can observe an owner-approved grant. It cannot recreate a grant
    // when the earlier admission may have reached the writer.
    member.project_tools_run = Some(RunReceipt::Intent { run: run.clone(), retry_at: 0 });
    member.relaunch_exited = false;
    true
}

mod recovery;
pub(super) use recovery::replace;

// Display only. Handout still revalidates the exact grant and checkout.
pub(crate) fn status_view(member: &Member) -> Option<Value> {
    member.project_tools.as_ref()?;
    let approval = member.project_tools_approval.as_ref();
    let checkout = approval.and_then(|scope| scope.checkout.as_ref());
    let (stage, action) = readiness(member);
    Some(json!({
        "checkout": checkout.map(|tree| tree.path()),
        "launch_folder": member.directory,
        "stage": stage,
        "action_text": action,
        "reserved": !member.launch_id.is_empty() || member.project_tools_run.is_some(),
    }))
}

fn readiness(member: &Member) -> (&'static str, &'static str) {
    if member.state == MemberState::Paused {
        return ("paused", "Resume the member when its original conversation is available.");
    }
    let Some(approved) = &member.project_tools_approval else {
        return ("setup", "Review the project registration, pairing and worktree in the Team plan.");
    };
    let error = member.error.to_ascii_lowercase();
    if member.error.contains(Refusal::CatalogBusy.message()) {
        return ("catalog", "Wait for the next catalog check.");
    }
    if error.contains("worktree") && !error.starts_with("waiting for") && !error.contains("session access") {
        return ("worktree", "Review the assigned worktree and its ownership on the project computer.");
    }
    if error.contains("registration") || error.contains("pair") || error.contains("catalog project folder")
        || error.contains("registered project tools profile")
    {
        return ("setup", "Check the registered checkout and pairing in Project tools.");
    }
    if member.session.is_some() && member.seen.is_some_and(|seen| !seen.live) {
        return ("stopped", "Resume the original conversation, review its current run in Session access, then retry the pending task.");
    }
    match &member.project_tools_run {
        Some(RunReceipt::Granted { run }) if member.error.is_empty()
            && approved.checkout.is_some() && member.state == MemberState::Active
            && member.seen.is_some_and(|seen| seen.live)
            && member.session.as_ref().is_some_and(|session| {
                session.host == member.computer && session.name == run.name
                    && session.run_id == run.run_id && session.conversation_id == run.conversation_id
            }) => ("ready", ""),
        Some(RunReceipt::Blocked { retry_at: None, .. }) =>
            ("access", "Review the current run and assigned worktree in Session access, then retry the pending task."),
        Some(RunReceipt::Intent { .. } | RunReceipt::Blocked { .. } | RunReceipt::Replacing { .. }) =>
            ("access", "Waiting for verification of the current run and worktree."),
        None if member.session.is_none() && member.launch_id.is_empty() && member.error.is_empty() =>
            ("launch", "The session starts with its first task."),
        None if !member.launch_id.is_empty() =>
            ("launch", "Check the original launch receipt before starting another session."),
        _ => ("unknown", "Check the current session and Project Tools access."),
    }
}

#[cfg(test)]
thread_local! {
    static TEST_CONFIG: std::cell::RefCell<Option<Config>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_test_config<T>(config: Config, run: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_CONFIG.with(|slot| slot.replace(None));
        }
    }
    assert!(
        TEST_CONFIG
            .with(|slot| slot.replace(Some(config)))
            .is_none()
    );
    let _reset = Reset;
    run()
}

pub(super) fn config() -> Result<Config> {
    #[cfg(test)]
    if let Some(config) = TEST_CONFIG.with(|slot| slot.borrow().clone()) {
        return Ok(config);
    }
    Config::load().map_err(|error| anyhow!(error.message))
}

/// The approved worktree and the branch observed immediately before hand-out.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Work {
    pub(crate) checkout: crate::state::project_worktrees::Checkout,
    pub(crate) branch: String,
    pub(crate) starting_commit: String,
}

impl Work {
    pub(super) fn historical_folder(&self, anchor: &str) -> Result<String> {
        ensure!(self.checkout.verify(
            &super::super::state_root(), Path::new(anchor),
            std::time::Instant::now() + Duration::from_secs(3)
        ), "The recorded Team worktree changed");
        Ok(self.checkout.path().to_str().context("The worktree path is unavailable")?.into())
    }
}

pub(super) fn scoped_folder(team: &Team, member: &Member) -> Result<Option<String>> {
    if member.project_tools.is_none() {
        return Ok(None);
    }
    let approved = member.project_tools_approval.as_ref().context("The Team member has no approved worktree")?;
    ensure!(matches_plan(team, member, approved), "The approved Team worktree binding changed");
    check_handout(member)?;
    let checkout = approved.checkout.as_ref().context("The Team member has no verified worktree")?;
    Ok(Some(checkout.path().to_str().context("The worktree path is unavailable")?.into()))
}

pub(super) fn task_folder(team: &Team, member: &Member) -> Result<String> {
    match scoped_folder(team, member)? {
        Some(path) => Ok(path),
        None => dispatcher::member_folder_path(team, member),
    }
}

pub(super) fn relative_file(folder: &str, name: &str) -> bool {
    if name.is_empty() || name.contains(':') || name.chars().any(char::is_control) {
        return false;
    }
    let mut path = std::path::PathBuf::from(folder);
    let root = path.clone();
    for part in Path::new(name).components() {
        let std::path::Component::Normal(part) = part else { return false };
        if part.to_string_lossy().eq_ignore_ascii_case(".git") { return false }
        path.push(part);
        match path.symlink_metadata() {
            Ok(_) if crate::platform::canonical(&path).is_ok_and(|resolved| resolved.starts_with(&root)) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return false,
        }
    }
    true
}

pub(super) fn revision(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn pin(team: &Team, member: &Member, task: u32) -> Result<Option<Work>> {
    let Some(folder) = scoped_folder(team, member)? else { return Ok(None) };
    let checkout = member.project_tools_approval.as_ref().and_then(|plan| plan.checkout.clone())
        .context("The Team member has no verified worktree")?;
    if let Some(previous) = team.task(task).and_then(|task| task.attempts.last())
        .filter(|attempt| attempt.member == member.id).and_then(|attempt| attempt.workspace.as_ref())
    {
        ensure!(previous.checkout == checkout, "The worktree for this task's rework changed");
    }
    ensure!(dispatcher::git_at(&folder, &["status", "--porcelain", "--untracked-files=no"]).as_deref() == Some(""),
        "The verified worktree has uncommitted changes");
    let branch = dispatcher::git_at(&folder, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .context("The verified worktree has no checked out branch")?;
    let starting_commit = dispatcher::git_at(&folder, &["rev-parse", "--verify", "HEAD"])
        .context("The verified worktree has no starting revision")?;
    ensure!(revision(&starting_commit), "The worktree returned an invalid revision");
    if let Some(expected) = dispatcher::task_branch(team, task, &member.id) {
        ensure!(branch == expected, "The verified worktree is no longer on the task branch");
    }
    Ok(Some(Work { checkout, branch, starting_commit }))
}

pub(super) fn active_folder(team: &Team, member: &Member, attempt: &super::model::Attempt) -> Result<String> {
    let Some(folder) = scoped_folder(team, member)? else {
        ensure!(attempt.workspace.is_none(), "The attempt's verified worktree binding is missing");
        return dispatcher::member_folder_path(team, member)
    };
    let scope = attempt.workspace.as_ref().context("This attempt has no verified worktree receipt")?;
    let approved = member.project_tools_approval.as_ref().and_then(|plan| plan.checkout.as_ref());
    ensure!(approved == Some(&scope.checkout), "The approved worktree changed after hand-out");
    let branch = dispatcher::git_at(&folder, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
    ensure!(branch.as_deref() == Some(scope.branch.as_str()), "The worktree is no longer on this attempt's branch");
    Ok(folder)
}

fn native(seen: &Seen) -> NativeRun {
    NativeRun {
        session_id: seen.session_id.clone(),
        name: seen.name.clone(),
        run_id: seen.run_id.clone(),
        conversation_id: seen.conversation_id.clone(),
    }
}

pub(crate) fn eligible(member: &Member, seen: &Seen) -> bool {
    if member.project_tools.is_none() {
        return true;
    }
    matches!(&member.project_tools_run, Some(RunReceipt::Granted { run })
        if run.session_id == seen.session_id && run.run_id == seen.run_id)
}

pub(super) fn candidate(member: &Member, seen: &[Seen], now: f64) -> Option<NativeRun> {
    // Before the checkout receipt is durable the reservation belongs only
    // to local worktree creation. No peer has been asked to launch yet.
    member.project_tools_approval.as_ref()?.checkout.as_ref()?;
    if member.state == MemberState::Paused {
        return None;
    }
    let receipt = member.project_tools_run.as_ref();
    if let Some(receipt) = receipt {
        receipt.binding_run(now)?;
    }
    let mut matching = seen.iter().filter(|record| {
        record.host == member.computer
            && record.live
            && !record.session_id.is_empty()
            && !record.run_id.is_empty()
            && !record.conversation_id.is_empty()
            && (member.launch_id.is_empty() || record.launch_id == member.launch_id)
            && match &member.session {
                Some(session) => {
                    record.name == session.name
                        && (record.run_id == session.run_id
                            || matches!(receipt, Some(RunReceipt::Intent { .. })))
                        && record.conversation_id == session.conversation_id
                }
                None => !member.launch_id.is_empty() && record.launch_id == member.launch_id,
            }
    });
    let run = native(matching.next()?);
    if matching.next().is_some() || receipt.is_some_and(|saved| !saved.accepts(&run, now)) {
        return None;
    }
    Some(run)
}

fn matches_plan(team: &Team, member: &Member, approved: &Approved) -> bool {
    approved.project() == team.project_id
        && member.project_tools.as_ref() == Some(&approved.selection)
        && member.computer == approved.computer
        && member.agent == approved.agent
        && member.directory == approved.directory
}

pub(crate) fn review(
    team: &Team,
    op: &str,
    input: &Value,
    actor: &Actor,
) -> Result<BTreeMap<String, Approved>> {
    let pending = match op {
        "approve" => team.members.clone(),
        "draft" if input["action"] == "create" => team.members.clone(),
        "add-member" if input["member"]["project_tools"].is_object() => {
            vec![serde_json::from_value::<Member>(input["member"].clone())?]
        }
        _ => Vec::new(),
    };
    let pending: Vec<_> = pending
        .iter()
        .filter(|member| member.project_tools.is_some() && member.project_tools_approval.is_none())
        .collect();
    if pending.is_empty() {
        return Ok(BTreeMap::new());
    }
    ensure!(
        matches!(actor, Actor::Human),
        "The owner must approve the Team's Project Tools worktrees"
    );
    let config = config()?;
    let mut approved = BTreeMap::new();
    for member in pending {
        let selection = member.project_tools.as_ref().unwrap();
        ensure!(
            member.id != team.lead,
            "The planning lead starts in the Team folder"
        );
        ensure!(
            !team.settings.worktrees_forbidden || selection.worktree != Worktree::Create,
            "This Team's settings prohibit creating a worktree"
        );
        let scope = Approved::review(
            &config,
            &team.project_id,
            Path::new(&team.folder),
            selection,
            &member.agent,
            &member.computer,
            &member.directory,
        )
        .with_context(|| format!("Project Tools for member {}", member.id))?;
        if let Some(session) = &member.session {
            ensure!(
                scope.checkout.is_some(),
                "An attached session needs an existing verified worktree"
            );
            let listing = super::commands::live_sessions()?;
            let found = listing
                .iter()
                .find(|seen| {
                    seen.live
                        && seen.host == member.computer
                        && seen.name == session.name
                        && seen.run_id == session.run_id
                        && seen.conversation_id == session.conversation_id
                })
                .ok_or_else(|| anyhow!("The selected Team session is no longer live"))?;
            scope.verify_run(&config, &native(found), None)?;
        }
        approved.insert(member.id.clone(), scope);
    }
    Ok(approved)
}

pub(crate) fn apply_reviews(team: &mut Team, approvals: &BTreeMap<String, Approved>) -> Result<()> {
    for (id, approved) in approvals {
        let member = team
            .member(id)
            .context("The reviewed Team member disappeared")?;
        ensure!(
            matches_plan(team, member, approved),
            "The reviewed Team member changed"
        );
        let member = team.members.iter_mut().find(|row| row.id == *id).unwrap();
        member.project_tools_approval = Some(approved.clone());
        if member.session.is_some() && member.project_tools_run.is_none() {
            member.state = MemberState::NotCreated;
            member.error = "Waiting to verify this session's Project Tools access".into();
        }
    }
    let mut worktrees = std::collections::BTreeSet::new();
    for member in team
        .members
        .iter()
        .filter(|row| row.state != MemberState::Removed)
    {
        if let Some(checkout) = member
            .project_tools_approval
            .as_ref()
            .and_then(|scope| scope.checkout.as_ref())
        {
            ensure!(
                worktrees.insert(checkout.path()),
                "Two Team members chose the same Project Tools worktree"
            );
        }
    }
    Ok(())
}

// Flush the dispatcher's working copy before any irreversible request. A
// crash can then recover the observed run but cannot replay a launch or grant.
fn persist(
    store: &mut Store,
    team: &str,
    member: &str,
    update: impl FnOnce(&mut Member, &mut Vec<Event>) -> Result<()>,
) -> Result<()> {
    store.end_batch()?;
    store.mutate(None, team, None, |team, events| {
        // A pause, an assignment or a stage may have landed during peer I/O.
        // Never let pre-dispatch recovery replace an in-flight attempt.
        if matches!(team.member(member).and_then(|row| row.project_tools_run.as_ref()),
            Some(RunReceipt::Intent { .. }))
        {
            ensure!(before_handout(team, member), "The Team paused or this member already has work");
        }
        let member = team
            .members
            .iter_mut()
            .find(|row| row.id == member)
            .context("Unknown member")?;
        update(member, events)?;
        Ok(Value::Null)
    })?;
    store.begin_batch(team)
}

fn unoccupied(store: &Store, team: &Team, id: &str, approved: &Approved) -> Result<()> {
    let Some(checkout) = &approved.checkout else {
        return Ok(());
    };
    let path = checkout.path();
    for other in store.active_teams(super::commands::ACTIVE_TEAMS)? {
        for member in other.members.iter().filter(|row| {
            row.state != MemberState::Removed && (other.id != team.id || row.id != id)
        }) {
            let claimed = member
                .project_tools_approval
                .as_ref()
                .and_then(|scope| scope.checkout.as_ref());
            let scoped = claimed.is_some_and(|tree| tree.path() == path);
            let local = member.project_tools.is_none()
                && member.computer.is_empty()
                && member.id != other.lead
                && member.folder == MemberFolder::Worktree
                && dispatcher::member_folder_path(&other, member)
                    .ok()
                    .is_some_and(|folder| {
                        crate::platform::canonical(folder).ok().as_deref() == Some(path)
                    });
            ensure!(
                !scoped && !local,
                "The worktree is already assigned to another Team member"
            );
        }
    }
    Ok(())
}

/// Reserve only the effect that is about to run. A worktree creation and
/// a native launch have independent receipts. If either outcome is unknown,
/// the reservation stays in place and cannot be dispatched a second time.
fn reserve_effect(store: &mut Store, team: &Team, member: &mut Member, message: &str) -> Result<()> {
    let reservation = uuid::Uuid::new_v4().to_string();
    store.end_batch()?;
    store.mutate(None, &team.id, None, |current, _| {
        ensure!(
            before_handout(current, &member.id)
                && current.project_id == team.project_id
                && current.folder == team.folder
                && current.settings == team.settings,
            "The Team launch plan changed before dispatch"
        );
        let row = current.members.iter_mut().find(|row| row.id == member.id)
            .context("The Team member disappeared")?;
        ensure!(
            row == member && row.launch_id.is_empty() && row.error.is_empty()
                && row.session.is_none() && row.project_tools_run.is_none()
                && !matches!(row.state, MemberState::Removed | MemberState::Paused),
            "The Team launch reservation changed"
        );
        row.launch_id = reservation.clone();
        row.error = message.into();
        Ok(Value::Null)
    })?;
    member.launch_id = reservation;
    member.error = message.into();
    Ok(())
}

pub(super) fn launch(store: &mut Store, team: &Team, id: &str) -> Result<()> {
    let mut member = team.member(id).context("Unknown member")?.clone();
    let mut approved = member.project_tools_approval.clone()
        .context("Team Project Tools approval is missing")?;
    let result = (|| -> Result<()> {
        ensure!(
            before_handout(team, id) && matches_plan(team, &member, &approved)
                && member.launch_id.is_empty() && member.session.is_none()
                && member.project_tools_run.is_none()
                && !matches!(member.state, MemberState::Removed | MemberState::Paused),
            "The launch plan changed after approval"
        );
        let config = config()?;
        approved.check(&config)?;
        crate::state::iron_rules::for_team(team, &member)?;
        if approved.checkout.is_none() {
            ensure!(
                approved.selection.worktree == Worktree::Create
                    && !team.settings.worktrees_forbidden,
                "The Team has no worktree creation approval"
            );
            let mut source = member.clone();
            source.project_tools = None;
            source.directory.clear();
            source.computer.clear();
            source.folder = MemberFolder::Worktree;
            let destination = dispatcher::member_folder_path(team, &source)?;
            ensure!(
                !Path::new(&destination).try_exists()?,
                "The proposed Team worktree already exists. Select the verified existing worktree."
            );
            reserve_effect(store, team, &mut member,
                "Worktree creation is unconfirmed. Review the checkout before starting another launch.")?;
            let created = dispatcher::member_folder(team, &source)?;
            let branch = format!(
                "team/{}/{}",
                &team.id[..8.min(team.id.len())],
                dispatcher::tag(id)
            );
            approved.record_created(&config, Path::new(&created), &branch)?;
            // Commit the verified owner nonce and clear only the creation
            // reservation. A restart can now preflight the saved worktree.
            persist(store, &team.id, id, |current, _| {
                ensure!(
                    current.launch_id == member.launch_id
                        && current.project_tools_approval == member.project_tools_approval
                        && current.project_tools_run.is_none() && current.session.is_none()
                        && current.state != MemberState::Removed,
                    "The Team worktree reservation changed"
                );
                current.project_tools_approval = Some(approved.clone());
                current.launch_id.clear();
                current.error.clear();
                Ok(())
            })?;
            member.project_tools_approval = Some(approved.clone());
            member.launch_id.clear();
            member.error.clear();
            approved.check(&config)?;
        }
        // Nothing after this final preflight may create another worktree.
        unoccupied(store, team, id, &approved)?;
        reserve_effect(store, team, &mut member,
            "Waiting for the exact native launch and Project Tools access")?;
        let mut args = dispatcher::launch_args(team, &member, &approved.directory);
        let at = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
        args.splice(
            at..at,
            [
                "--team-project-tools".into(),
                json!([approved.project(), approved.executor(), approved.selection.peer]).to_string(),
            ],
        );
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let output = dispatcher::hgs(&member.computer, &args, None, Duration::from_secs(120))
            .context("Native Team launch outcome could not be confirmed")?;
        ensure!(
            output.status.success(),
            "The Team launch did not confirm: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    })();
    if let Err(error) = result {
        if catalog_busy(&error) && member.launch_id.is_empty() {
            return Ok(());
        }
        return persist(store, &team.id, id, |current, events| {
            if current == &member {
                record_failure(current, events, id, &error);
            }
            Ok(())
        });
    }
    store.begin_batch(&team.id)
}

pub(super) fn bind(store: &mut Store, team: &Team, id: &str, run: &NativeRun) -> Result<()> {
    let member = team.member(id).context("Unknown member")?;
    ensure!(
        before_handout(team, id) && !matches!(member.state, MemberState::Removed | MemberState::Paused),
        "The Team member cannot be admitted while paused or holding work"
    );
    let approved = member
        .project_tools_approval
        .as_ref()
        .context("Team Project Tools approval is missing")?;
    let previous = member.project_tools_run.as_ref();
    if let Some(receipt) = previous {
        ensure!(
            receipt.accepts(run, crate::state::now()),
            "The Team session's previous approval belongs to another run"
        );
    }
    let mut expected = previous.cloned();
    let mut before_grant = may_write_grant(previous);
    let result = (|| -> Result<()> {
        ensure!(
            matches_plan(team, member, approved),
            "The Team member changed after approval"
        );
        ensure!(
            store
                .active_teams(super::commands::ACTIVE_TEAMS)?
                .iter()
                .all(|other| {
                    other.members.iter().all(|row| {
                        row.state == MemberState::Removed
                            || (other.id == team.id && row.id == id)
                            || !row.session.as_ref().is_some_and(|session| {
                                session.host == member.computer && session.name == run.name
                            })
                    })
                }),
            "The exact native session is already reserved by another Team member"
        );
        unoccupied(store, team, id, approved)?;
        let config = config()?;
        let launch = (!member.launch_id.is_empty()).then_some(member.launch_id.as_str());
        if !before_grant {
            // An interrupted write or legacy block can only be reconciled
            // against a grant that already exists for this exact worktree.
            ensure!(
                approved.has_grant(&config, run)?,
                "Project Tools admission was interrupted. Resume the same conversation if stopped, grant the current run its assigned worktree in Session access, then retry the pending task."
            );
        }
        let verified = approved.verify_run(&config, run, launch)?;
        if before_grant {
            let intent = Some(RunReceipt::Intent { run: run.clone(), retry_at: 0 });
            persist(store, &team.id, id, |current, _| {
                ensure!(
                    current.project_tools_run.as_ref() == previous
                        && current.project_tools_approval.as_ref() == Some(approved)
                        && current.launch_id == member.launch_id
                        && current.session == member.session
                        && !matches!(current.state, MemberState::Removed | MemberState::Paused),
                    "The binding changed before Project Tools admission"
                );
                current.project_tools_run = intent.clone();
                Ok(())
            })?;
            expected = intent;
            let grant = approved.grant(&config, verified);
            // Only the catalog checks before the profile writer can report
            // contention. A failed or interrupted write otherwise stays read-only.
            before_grant = grant.as_ref().is_err_and(catalog_busy);
            grant?;
        }
        ensure!(
            approved.has_grant(&config, run)?,
            "The exact Team Project Tools grant is missing"
        );
        persist(store, &team.id, id, |current, events| {
            ensure!(
                current.project_tools_approval.as_ref() == Some(approved)
                    && current.project_tools_run == expected
                    && current.launch_id == member.launch_id
                    && current.session == member.session
                    && !matches!(current.state, MemberState::Removed | MemberState::Paused),
                "The Team binding changed before admission"
            );
            current.project_tools_run = Some(RunReceipt::Granted { run: run.clone() });
            current.session = Some(SessionRef {
                host: approved.computer.clone(),
                name: run.name.clone(),
                run_id: run.run_id.clone(),
                conversation_id: run.conversation_id.clone(),
            });
            current.state = MemberState::Active;
            current.error.clear();
            events.push(Event::new("member_started", json!({"member":id,"session":run.name,
                "project_id":approved.project(),"worktree":approved.checkout.as_ref().map(|tree| tree.path())})));
            Ok(())
        })
    })();
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            persist(store, &team.id, id, |current, events| {
                if current.project_tools_run != expected
                    || current.project_tools_approval.as_ref() != Some(approved)
                    || current.launch_id != member.launch_id
                    || current.session != member.session
                    || matches!(current.state, MemberState::Removed | MemberState::Paused)
                {
                    return Ok(());
                }
                // Keep the original admission identity through a failed
                // review. A resumed run is only adopted on verified success.
                let original = match previous {
                    Some(RunReceipt::Intent { run, .. }) => run,
                    _ => run,
                };
                current.project_tools_run = Some(binding_failure(
                    original, previous, before_grant, &error, crate::state::now() as u64,
                ));
                record_failure(current, events, id, &error);
                Ok(())
            })
        }
    }
}

fn catalog_busy(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>() == Some(&Refusal::CatalogBusy)
}

fn may_write_grant(receipt: Option<&RunReceipt>) -> bool {
    matches!(receipt, None | Some(RunReceipt::Blocked { retry_at: Some(_), .. }))
}

fn binding_failure(
    run: &NativeRun,
    previous: Option<&RunReceipt>,
    before_grant: bool,
    error: &anyhow::Error,
    now: u64,
) -> RunReceipt {
    let run = run.clone();
    if catalog_busy(error) {
        let retry_at = now + 5;
        return if before_grant {
            RunReceipt::Blocked { run, retry_at: Some(retry_at) }
        } else {
            RunReceipt::Intent { run, retry_at }
        };
    }
    if !before_grant && may_write_grant(previous) {
        return RunReceipt::Intent { run, retry_at: 0 };
    }
    RunReceipt::Blocked { run, retry_at: None }
}

fn record_failure(member: &mut Member, events: &mut Vec<Event>, id: &str, error: &anyhow::Error) {
    let reason = format!("{error:#}");
    if member.error != reason {
        events.push(Event::new("launch_failed", json!({"member":id,"error":reason})));
        member.error = reason;
    }
}


pub(super) fn check_handout(member: &Member) -> Result<()> {
    if member.project_tools.is_none() {
        return Ok(());
    }
    let approved = member
        .project_tools_approval
        .as_ref()
        .context("The Team member has no Project Tools approval")?;
    let Some(RunReceipt::Granted { run }) = &member.project_tools_run else {
        return Err(anyhow!(
            "The Team member is waiting for verified Project Tools access"
        ));
    };
    let config = config()?;
    ensure!(
        member
            .session
            .as_ref()
            .is_some_and(|session| session.run_id == run.run_id && session.name == run.name)
            && approved.has_grant(&config, run)?,
        "The Team member's exact Project Tools access is unavailable"
    );
    Ok(())
}

pub(super) fn reserve_idle_workspace(member: &Member) -> Result<Option<std::fs::File>> {
    let Some(scope) = &member.project_tools_approval else { return Ok(None) };
    let Some(checkout) = &scope.checkout else { return Ok(None) };
    let workspace = checkout.review_id().context("The worktree identity is unavailable")?;
    let state = config()?.state;
    let guard = crate::project_tool::activity::workspace_lock(&state, &workspace,
        crate::project_tool::activity::WorkspaceLock::Transfer)
        .map_err(|reason| anyhow!(reason.message()))?;
    crate::project_tool::activity::guard_idle_workspace(&state, scope.project(), &workspace)?;
    Ok(Some(guard))
}
