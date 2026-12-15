//! Structured owner-card details. Keep private bindings out of every projection.
use super::*;
use rusqlite::{params, OptionalExtension};
use zerus_team_plan::choice::{Question, View, RECENT};

pub(crate) struct Stored {
    pub view: View,
    pub original_due: Option<i64>,
    pub revision: String,
    pub session: SessionKey,
    pub lead_session: SessionKey,
}

pub(super) const COLUMNS: &str = "seq,node,generation,task_uuid,attempt,holder,question,opened_ms,due_ms,state,chosen_id,source,settled_ms,revision,session,lead_session";

pub(super) fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Stored> {
    let question: Question = sql_json(row, 6)?;
    let display = question
        .display()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let state: String = row.get(9)?;
    let original_due: Option<i64> = row.get(8)?;
    Ok(Stored {
        view: View {
            card: row.get(0)?,
            node: row.get(1)?,
            generation: row.get(2)?,
            task_uuid: row.get(3)?,
            attempt: row.get(4)?,
            holder: row.get(5)?,
            kind: question.kind,
            mode: question.mode,
            display,
            recommended: question.recommended,
            opened_ms: row.get(7)?,
            deadline_ms: original_due.filter(|_| state == "waiting"),
            state,
            chosen_id: row.get(10)?,
            source: row.get(11)?,
            settled_ms: row.get(12)?,
        },
        original_due,
        revision: row.get(13)?,
        session: sql_json(row, 14)?,
        lead_session: sql_json(row, 15)?,
    })
}

pub(crate) fn by_card(db: &Connection, team: &str, card: u64) -> Result<Option<Stored>> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM implementation_choices WHERE seq=?1 AND team=?2"),
        params![card, team],
        read,
    )
    .optional()
    .map_err(storage)
}

pub(crate) fn pending_card(db: &Connection, team: &str, card: &Card) -> Result<Option<View>> {
    if card.state != "open" {
        return Ok(None);
    }
    card_choice(db, team, card)
}

/// One indexed lookup. A card can settle between a page read and this
/// lookup. Keep its exact state and decision, including for history rows.
pub(crate) fn card_choice(db: &Connection, team: &str, card: &Card) -> Result<Option<View>> {
    if card.kind != "implementation_choice" {
        return Ok(None);
    }
    Ok(by_card(db, team, card.seq)?
        .map(|row| row.view)
        .filter(|view| {
            view.consistent()
                && match (card.state.as_str(), view.state.as_str()) {
                    ("open", "waiting" | "manual") => card.decision.is_none(),
                    ("closed", "answered") => card.decision == view.chosen_id,
                    ("closed", "superseded") => card.decision.as_deref() == Some("stale"),
                    _ => false,
                }
                && card.node == Some(view.node)
                && card.created_ms == view.opened_ms
                && card
                    .decisions
                    .iter()
                    .eq(view.display.options.iter().map(|o| &o.id))
        }))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recent {
    pub choices: Vec<View>,
    pub more_choices: bool,
}

pub(crate) fn recent(
    db: &Connection,
    team: &str,
    node: u32,
    holder: Option<(u32, &str, &SessionKey)>,
) -> Result<Recent> {
    let sql = format!("SELECT {COLUMNS} FROM implementation_choices WHERE team=?1 AND node=?2 {} ORDER BY seq DESC LIMIT {limit}",
        if holder.is_some() { "AND generation=?3 AND holder=?4 AND session=?5" } else { "" }, limit=RECENT+1);
    let mut statement = db.prepare(&sql).map_err(storage)?;
    let rows = match holder {
        Some((generation, member, session)) => statement.query_map(
            params![team, node, generation, member, encode(session)?],
            read,
        ),
        None => statement.query_map(params![team, node], read),
    }
    .map_err(storage)?;
    let mut choices = rows
        .map(|row| row.map(|r| r.view))
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    let more_choices = choices.len() > RECENT;
    choices.truncate(RECENT);
    Ok(Recent {
        choices,
        more_choices,
    })
}
