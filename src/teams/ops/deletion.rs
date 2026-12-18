//! Retire an archive without releasing its ID, reusing a paging high-water
//! mark or breaking immutable Land and timing receipts. A valid project can
//! never be empty. Only the FK anchor survives in teams, excluded by both
//! the point reader and the indexed list. Terminal status stays terminal.
use super::*;

pub(crate) fn validate(
    db: &Connection,
    actor: &Actor,
    first: &str,
    targets: &[ArchivedTeam],
) -> Result<()> {
    let mut ids = std::collections::BTreeSet::new();
    if targets.len() > DELETE_BATCH || targets.first().is_none_or(|t| t.id != first) {
        return Err(invalid("Review the selected archived teams again."));
    }
    for target in targets {
        uuid(&target.id)?;
        if !ids.insert(&target.id) || target.revision >= i64::MAX as u64 {
            return Err(invalid("Review the selected archived teams again."));
        }
        let current: Option<(String, String, String, u64)> = db
            .query_row(
                "SELECT owner,name,status,revision FROM teams WHERE id=?1 AND project<>''",
                [&target.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(storage)?;
        let Some((owner, name, status, revision)) = current else {
            return Err(stale());
        };
        if actor.person() != owner || status != encode(&TeamStatus::Archived)? {
            return Err(invalid("Only your archived teams can be deleted."));
        }
        if name != target.name || revision != target.revision {
            return Err(stale());
        }
        if pending(db, &target.id)? {
            return Err(invalid("This team still has pending work or decisions. Check its status before deleting it."));
        }
    }
    Ok(())
}

/// A submitted hand-out with a receipt can stay submitted after a terminal
/// cancel. Its request survives deletion. Missing and uncertain outcomes stay
/// protected. The closed-key sweep depends on node_archive until its last page.
pub(crate) fn pending(db: &Connection, team: &str) -> Result<bool> {
    db.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM effects WHERE team=?1 AND state IN {}
             AND (outcome IS NULL OR state<>'submitted'))
         OR EXISTS(SELECT 1 FROM decisions WHERE team=?1 AND state<>'settled')
         OR EXISTS(SELECT 1 FROM key_clear_work WHERE team=?1)
         OR (EXISTS(SELECT 1 FROM node_identity WHERE team=?1)
             AND NOT EXISTS(SELECT 1 FROM key_clear_finished WHERE team=?1))
         OR EXISTS(SELECT 1 FROM live_tasks WHERE team=?1)
         OR EXISTS(SELECT 1 FROM cards WHERE team=?1 AND state='open')",
            store::OPEN_EFFECT_STATES
        ),
        [team],
        |r| r.get(0),
    )
    .map_err(storage)
}

pub(super) fn remove(ctx: &Context<'_>, targets: &[ArchivedTeam]) -> Result<()> {
    let db = ctx.db;
    validate(db, ctx.actor, &ctx.team.id, targets)?;
    db.execute_batch("CREATE INDEX IF NOT EXISTS teams_visible ON teams(id) WHERE project<>'';")
        .map_err(storage)?;
    for target in targets {
        let id = &target.id;
        // These companions have a primary key on the parent item only.
        db.execute(
            "DELETE FROM routine_questions WHERE item IN (SELECT seq FROM inbox WHERE team=?1)",
            [id],
        )
        .map_err(storage)?;
        db.execute("DELETE FROM handout_bases WHERE effect IN (SELECT request_id FROM effects WHERE team=?1)", [id]).map_err(storage)?;
        // Fixed, child-first list. Some companions exist only after first
        // use. All predicates use a team-leading key. Keep receipt tables,
        // immutable observations, and their node_identity anchors intact.
        for table in [
            "task_reviews",
            "task_review_bindings",
            "task_results",
            "implementation_choices",
            "phase_pause_episodes",
            "phase_reworks",
            "phase_publication_nodes",
            "phase_publications",
            "phase_draft_dependencies",
            "phase_draft_previous",
            "phase_draft_nodes",
            "phase_drafts",
            "phase_draft_counters",
            "phase_reviews",
            "phase_cards",
            "phases",
            "planning_startup",
            "integration_facts",
            "decisions",
            "reports",
            "effects",
            "effect_outcomes",
            "suggestions",
            "dependencies",
            "stage_tasks",
            "pipeline_runs",
            "target_implementers",
            "verdicts",
            "nodes",
            "node_archive",
            "task_observations",
            "validation_settings",
            "answer_marks",
            "member_handles",
            "members",
            "late_sessions",
            "inbox",
            "cards",
            "journal",
            "journal_archive",
            "non_delivery_progress",
            "timer_firings",
            "key_clear_teams",
            "key_clear_finished",
        ] {
            if db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
                    [table],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(storage)?
            {
                db.execute(&format!("DELETE FROM {table} WHERE team=?1"), [id])
                    .map_err(storage)?;
            }
        }
        db.execute(
            "UPDATE teams SET project='',name='',goal='',lead='',settings='',bundle='',
            integration_branch='',base_commit='',revision=revision+1 WHERE id=?1",
            [id],
        )
        .map_err(storage)?;
    }
    Ok(())
}
