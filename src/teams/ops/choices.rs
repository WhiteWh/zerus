//! Task-bound design preferences. The service may select only the exact
//! recommendation already shown on a lead's owner card. Neither path
//! dispatches an action or answers a native prompt.
use super::*;
use store::choices::{by_card, Stored};
use zerus_team_plan::choice::{Display, Mode};

pub(super) const KIND: &str = "implementation_choice";

fn delay(team: &Team) -> Option<i64> {
    if !routine::enabled(team) {
        return None;
    }
    team.settings.delegations.autonomy?.choice_delay_ms()
}

fn deadline(team: &Team, mode: Mode, recommended: Option<&str>, opened: i64) -> Option<i64> {
    recommended?;
    if mode != Mode::Routine {
        return None;
    }
    opened.checked_add(delay(team)?)
}

fn body(display: &Display, recommended: Option<&str>, due: Option<i64>) -> String {
    let mut text = display.prompt.clone();
    for option in &display.options {
        text.push_str(&format!("\n{} — {}", option.id, option.label));
    }
    if let Some(id) = recommended {
        text.push_str(&format!("\nThe lead recommends {id}."));
    }
    if let Some(ms) = due {
        let time = chrono::DateTime::from_timestamp_millis(ms)
            .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
            .unwrap_or_else(|| format!("{ms} ms since Unix epoch"));
        text.push_str(&format!(
            " Original team policy deadline {time}. Check the current choice for changes."
        ));
    } else {
        text.push_str(" A manual answer is needed.");
    }
    text
}

struct Binding {
    holder: String,
    session: SessionKey,
    lead_session: SessionKey,
    revision: String,
    task: String,
}

fn binding(ctx: &Context<'_>, node: u32, generation: u32, attempt: &str) -> Result<Binding> {
    let lead = ctx.member(&ctx.team.lead)?;
    let holder = handout::holder(ctx, node)?.ok_or_else(stale)?;
    let task = ctx.live_node(node)?;
    if lead.state != MemberState::Active
        || holder == lead.id && !store::phase_controls::lead_work(ctx.db, ctx.team, &task)?
    {
        return Err(stale());
    }
    let session = ctx.member(&holder)?.session.ok_or_else(stale)?;
    let revision = routine::current(ctx, node, generation, attempt, &holder, &session)?;
    Ok(Binding {
        holder,
        session,
        lead_session: lead.session.ok_or_else(stale)?,
        revision,
        task: task.task.ok_or_else(stale)?.uuid,
    })
}

pub(super) fn ask(ctx: &mut Context<'_>) -> Result<()> {
    let Operation::AskOwner {
        node,
        generation,
        attempt,
        question,
    } = ctx.op
    else {
        unreachable!()
    };
    let Actor::Session { session, .. } = ctx.actor else {
        return Err(stale());
    };
    uuid(attempt)?;
    let display = question.display()?;
    let b = binding(ctx, *node, *generation, attempt)?;
    if *session != b.lead_session {
        return Err(stale());
    }
    let open: bool = ctx
        .db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_choices WHERE team=?1 AND node=?2)",
            params![ctx.team.id, node],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if open {
        return Err(invalid("This task already has an unanswered owner choice."));
    }

    let recommended = question.recommended.as_deref();
    let due = deadline(ctx.team, question.mode, recommended, ctx.now);
    let ids: Vec<_> = display.options.iter().map(|o| o.id.as_str()).collect();
    let card = talk::card(
        ctx,
        KIND,
        &body(&display, recommended, due),
        Some(*node),
        None,
        &ids,
        &[],
    )?;
    ctx.db.execute(
        "INSERT INTO implementation_choices(seq,team,node,generation,task_uuid,attempt,revision,holder,session,lead_session,question,opened_ms,due_ms,state)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![card,ctx.team.id,node,generation,b.task,attempt,b.revision,b.holder,encode(&b.session)?,encode(&b.lead_session)?,encode(question)?,ctx.now,due,if due.is_some() {"waiting"} else {"manual"}]).map_err(storage)?;
    ctx.reply.item = Some(card);
    Ok(())
}

pub(crate) fn due(store: &Store, team: &Team, now: i64) -> Result<Vec<Operation>> {
    if delay(team).is_none() {
        return Ok(vec![]);
    }
    let db = store.db.as_ref().ok_or_else(missing)?;
    let mut statement = db
        .prepare(
            "SELECT seq,node,generation FROM implementation_choices INDEXED BY choice_due
         WHERE team=?1 AND state='waiting' AND due_ms<=?2 ORDER BY due_ms,seq LIMIT 8",
        )
        .map_err(storage)?;
    let rows = statement
        .query_map(params![team.id, now], |r| {
            Ok(Operation::AnswerChoice {
                card: r.get(0)?,
                node: r.get(1)?,
                generation: r.get(2)?,
            })
        })
        .map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

fn current(ctx: &Context<'_>, row: &Stored) -> Result<bool> {
    let q = &row.view;
    let card = rows::card(ctx.db, &ctx.team.id, q.card)?.ok_or_else(stale)?;
    let lead = Actor::Session {
        team: ctx.team.id.clone(),
        person: ctx.team.owner.clone(),
        member: ctx.team.lead.clone(),
        session: row.lead_session.clone(),
    };
    if card.kind != KIND
        || card.state != "open"
        || card.node != Some(q.node)
        || card.created_ms != q.opened_ms
        || card.decision.is_some()
        || card.actor != serde_json::to_value(lead).map_err(storage)?
        || card.text != body(&q.display, q.recommended.as_deref(), row.original_due)
        || !card
            .decisions
            .iter()
            .eq(q.display.options.iter().map(|o| &o.id))
    {
        return Ok(false);
    }
    let live = binding(ctx, q.node, q.generation, &q.attempt)?;
    Ok(live.holder == q.holder
        && live.session == row.session
        && live.lead_session == row.lead_session
        && live.task == q.task_uuid
        && live.revision == row.revision)
}

/// Only the internal operation carries a generation. Only a verified
/// person decision carries an ID. The service cannot supply its own ID.
pub(super) fn answer(
    ctx: &mut Context<'_>,
    card: u64,
    node: u32,
    generation: Option<u32>,
    manual: Option<&str>,
) -> Result<()> {
    let row = by_card(ctx.db, &ctx.team.id, card)?.ok_or_else(stale)?;
    let q = &row.view;
    if q.node != node
        || !matches!(q.state.as_str(), "manual" | "waiting")
        || ctx.team.status != TeamStatus::Running
    {
        return Err(stale());
    }
    let (choice, source) = match (ctx.actor, generation, manual) {
        (Actor::Person { .. }, None, Some(id)) => (id, "person"),
        (Actor::Service { .. }, Some(g), None)
            if g == q.generation
                && q.state == "waiting"
                && q.deadline_ms.is_some_and(|due| due <= ctx.now)
                && q.deadline_ms
                    == deadline(ctx.team, q.mode, q.recommended.as_deref(), q.opened_ms) =>
        {
            (q.recommended.as_deref().ok_or_else(stale)?, "team_policy")
        }
        _ => return Err(stale()),
    };
    let option = q
        .display
        .options
        .iter()
        .find(|o| o.id == choice)
        .ok_or_else(stale)?;
    match current(ctx, &row) {
        Ok(true) => {}
        Err(problem) if problem.code == code::STORE_BUSY => return Err(problem),
        _ => {
            // A stale timer is consumed without recording any answer. A
            // stale manual submission must never look like a successful vote.
            if manual.is_some() {
                return Err(stale());
            }
            ctx.db
                .execute(
                    "UPDATE implementation_choices SET state='superseded' WHERE seq=?1",
                    [card],
                )
                .map_err(storage)?;
            ctx.event = Some("choice_superseded");
            return Ok(());
        }
    }
    let changed = ctx.db.execute(
        "UPDATE implementation_choices SET state='answered',chosen_id=?2,source=?3,settled_ms=?4 WHERE seq=?1 AND state IN ('waiting','manual')",
        params![card,choice,source,ctx.now]).map_err(storage)?;
    let closed = ctx.db.execute(
        "UPDATE cards SET decision=?3,decided_actor=?4,state='closed' WHERE team=?1 AND seq=?2 AND state='open' AND decision IS NULL",
        params![ctx.team.id,card,choice,encode(ctx.actor)?]).map_err(storage)?;
    if changed != 1 || closed != 1 {
        return Err(stale());
    }
    ctx.event = Some(if manual.is_some() {
        "choice_answered"
    } else {
        "choice_recommended"
    });
    let who = if manual.is_some() {
        "Person"
    } else {
        "Team policy"
    };
    ctx.inbox(
        node,
        &format!("choice_answer:{card}"),
        &format!(
            "{} {who} selected {choice} — {}. Design preference only.",
            q.display.prompt, option.label
        ),
    )?;
    timers::mark_holder(ctx, node, q.generation, &q.holder)
}

pub(super) fn audit(ctx: &Context<'_>, card: u64) -> Result<String> {
    let row = by_card(ctx.db, &ctx.team.id, card)?.ok_or_else(stale)?;
    let q = &row.view;
    let result = match (&q.source, &q.chosen_id) {
        (Some(source), Some(id)) => {
            let label = &q
                .display
                .options
                .iter()
                .find(|o| &o.id == id)
                .ok_or_else(stale)?
                .label;
            let who = if source == "team_policy" {
                "Team policy"
            } else {
                "Person"
            };
            format!("{} {who} selected {id} — {label}.", q.display.prompt)
        }
        _ if q.state == "superseded" => "Superseded without an answer.".into(),
        _ => body(&q.display, q.recommended.as_deref(), row.original_due),
    };
    Ok(format!(
        "Task {} attempt {} choice {card}. {result}",
        q.node, q.attempt
    ))
}
