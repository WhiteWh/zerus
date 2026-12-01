//! Owner, 2026-12-01 ("a team's pause must pause the team"): a team the owner
//! or the lead paused only pauses its sessions as they go idle; nothing else
//! reaches anybody. Once no session runs the pause is settled and the worker
//! stops ticking it. The resume brings back the sessions its pause closed. A
//! replan's pause leaves the lead working.
use super::*;
use super::support::*;
use crate::state::teams::ops::{self, Actor};

fn pause(team: &mut Team) {
    ops::apply(team, "pause", &json!({}), &Actor::Human, &BTreeSet::new(), &mut Vec::new()).unwrap();
}

fn resume(team: &mut Team) {
    ops::apply(team, "resume", &json!({}), &Actor::Human, &BTreeSet::new(), &mut Vec::new()).unwrap();
}

#[test]
fn a_paused_team_only_pauses_its_idle_sessions() {
    let mut team = team();
    delivered(&mut team);
    pause(&mut team);
    assert!(team.fully_paused());
    // The lead is idle, dev still works on its turn.
    let seen = vec![session("claude/x/lead", "r0", true), session("codex/x/dev", "r1", false)];
    let found = steps(&team, &seen, 4000.0);
    assert_eq!(found, vec![Step::PauseForTeam { member: "lead".into() }], "{found:?}");
    // dev's turn ends: it is paused too; nothing is told or handed out.
    let seen = vec![session("claude/x/lead", "r0", true), session("codex/x/dev", "r1", true)];
    let found = steps(&team, &seen, 4000.0);
    assert!(found.iter().all(|step| matches!(step, Step::PauseForTeam { .. })), "{found:?}");
    assert_eq!(found.len(), 2, "{found:?}");
    // A session asking a question is left alone until it is answered.
    let mut asking = session("claude/x/lead", "r0", true);
    asking.asking = true;
    assert!(!steps_with(&team, &[asking], 4000.0, None).contains(&Step::PauseForTeam { member: "lead".into() }));
}

#[test]
fn a_paused_team_settles_once_no_session_runs_and_resumes_what_it_paused() {
    let mut team = team();
    pause(&mut team);
    let seen = vec![stopped("claude/x/lead", "r0", "paused"), stopped("codex/x/dev", "r1", "paused")];
    assert_eq!(steps(&team, &seen, 4000.0), vec![Step::PauseSettled]);
    team.pause_settled = true;
    assert!(steps(&team, &seen, 4000.0).is_empty(), "a settled pause does nothing");
    // A computer that did not answer is no proof its session stopped.
    team.pause_settled = false;
    let none = BTreeSet::new();
    assert!(steps_with(&team, &seen, 4000.0, Some(&none)).is_empty());
    // The pause marked the sessions it closed; the resume brings them back.
    for member in &mut team.members {
        member.team_paused = member.id == "lead" || member.id == "dev";
    }
    resume(&mut team);
    assert!(!team.pause_settled);
    let found = steps(&team, &seen, 4000.0);
    assert!(found.contains(&Step::ResumeForTeam { member: "lead".into() }), "{found:?}");
    assert!(found.contains(&Step::ResumeForTeam { member: "dev".into() }), "{found:?}");
    assert!(!found.contains(&Step::ResumeForTeam { member: "qa".into() }), "{found:?}");
}

#[test]
fn a_paused_team_withdraws_its_usage_limit_waits() {
    let mut team = team();
    team.members.iter_mut().find(|member| member.id == "dev").unwrap().limit_resume = true;
    pause(&mut team);
    let found = steps(&team, &[], 4000.0);
    assert!(found.contains(&Step::StopLimitResume { member: "dev".into() }), "{found:?}");
}

#[test]
fn a_replan_pause_keeps_the_lead_working() {
    let mut team = team();
    team.status = TeamStatus::Paused;
    team.paused = Some(super::super::model::TeamPause { at: 1.0, by: "You".into(), reason: "replan".into() });
    assert!(!team.fully_paused());
    let seen = vec![session("claude/x/lead", "r0", true), session("codex/x/dev", "r1", true)];
    assert!(!steps(&team, &seen, 4000.0).iter().any(|step| matches!(step, Step::PauseForTeam { .. } | Step::PauseSettled)));
}
