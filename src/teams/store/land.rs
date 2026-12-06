//! Immutable source-bound Land audits. Historical reads never claim that a
//! recorded local-main observation is still fresh; readiness is a separate
//! bounded native read. No Git command or task mutation belongs in this module.
use super::*;
use serde::{Deserialize, Serialize};
use zerus_team_plan::land::{Receipt, MAX_RECEIPT_BYTES};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepositoryWitness {
    pub worktree: String,
    pub common: String,
    pub metadata: String,
    pub worktree_object: (u64, u64),
    pub common_object: (u64, u64),
    pub metadata_object: (u64, u64),
    pub ownership_nonce: String,
    pub ownership_sha256: String,
    pub branch: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskWitness {
    pub revision: String,
    pub attempt_sha256: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Witness {
    pub repository: RepositoryWitness,
    pub copy_sha256: String,
    pub stage: TaskWitness,
    pub target: TaskWitness,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Recorded {
    pub receipt: Receipt,
    pub witness: Witness,
}

fn bytes(value: &impl Serialize, cap: usize) -> Result<String> {
    let text = encode(value)?;
    if text.len() > cap {
        return Err(Problem::new(
            code::OVER_CAP,
            "Land receipt evidence exceeds its byte bound.",
        ));
    }
    Ok(text)
}

pub(crate) fn insert(db: &Connection, receipt: &Receipt, witness: &Witness) -> Result<()> {
    receipt.validate()?;
    let data = bytes(receipt, MAX_RECEIPT_BYTES)?;
    let witness = bytes(witness, 16_384)?;
    db.execute(
        "INSERT INTO land_receipts(id,team,node,generation,data,witness) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            receipt.request_id,
            receipt.team,
            receipt.qualification.stage.node,
            receipt.qualification.stage.generation,
            data,
            witness
        ],
    )
    .map_err(storage)?;
    Ok(())
}

/// Both bodies are charged before either is materialized. Every selector is
/// an indexed exact identity; no full receipt journal is read.
pub(crate) fn by_id(db: &Connection, team: &str, id: &str) -> Result<Option<Recorded>> {
    let sizes = db.query_row("SELECT length(CAST(data AS BLOB)),length(CAST(witness AS BLOB)) FROM land_receipts WHERE id=?1 AND team=?2",params![id,team],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?))).optional().map_err(storage)?;
    let Some((data, witness)) = sizes else {
        return Ok(None);
    };
    if data > MAX_RECEIPT_BYTES as u64 || witness > 16_384 {
        return Err(Problem::new(
            code::OVER_CAP,
            "Stored Land receipt evidence exceeds its byte bound.",
        ));
    }
    let (node, generation, receipt, witness): (u32, u32, Receipt, Witness) = db
        .query_row(
            "SELECT node,generation,data,witness FROM land_receipts WHERE id=?1 AND team=?2",
            params![id, team],
            |r| Ok((r.get(0)?, r.get(1)?, sql_json(r, 2)?, sql_json(r, 3)?)),
        )
        .map_err(storage)?;
    receipt.validate()?;
    if receipt.request_id != id
        || receipt.team != team
        || receipt.qualification.stage.node != node
        || receipt.qualification.stage.generation != generation
    {
        return Err(storage(
            "The Land receipt row and its source identity disagree.",
        ));
    }
    Ok(Some(Recorded { receipt, witness }))
}

/// One historical public receipt, charged to the whole evidence read before
/// its body is loaded. Native witnesses never enter the GUI/CLI evidence view.
pub(crate) fn for_stage(
    db: &Connection,
    team: &str,
    node: u32,
    generation: u32,
    used: bool,
    remaining: &mut usize,
) -> Result<Option<Receipt>> {
    let id: Option<String> = if used {
        db.query_row(
            "SELECT receipt FROM land_verdict_receipts WHERE team=?1 AND node=?2 AND generation=?3",
            params![team, node, generation],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?
    } else {
        db.query_row("SELECT id FROM land_receipts WHERE team=?1 AND node=?2 AND generation=?3 ORDER BY seq DESC LIMIT 1",params![team,node,generation],|r|r.get(0)).optional().map_err(storage)?
    };
    let Some(id) = id else {
        return if used {
            Err(storage(
                "A qualified Land verdict has no source-bound receipt.",
            ))
        } else {
            Ok(None)
        };
    };
    let size:u64=db.query_row("SELECT length(CAST(data AS BLOB)) FROM land_receipts WHERE id=?1 AND team=?2 AND node=?3 AND generation=?4",params![id,team,node,generation],|r|r.get(0)).map_err(storage)?;
    if size > MAX_RECEIPT_BYTES as u64 || size > *remaining as u64 {
        return Err(Problem::new(
            code::OVER_CAP,
            "The Land evidence exceeds this read's shared byte bound.",
        ));
    }
    *remaining -= size as usize;
    let receipt: Receipt = db
        .query_row(
            "SELECT data FROM land_receipts WHERE id=?1 AND team=?2 AND node=?3 AND generation=?4",
            params![id, team, node, generation],
            |r| sql_json(r, 0),
        )
        .map_err(storage)?;
    receipt.validate()?;
    if receipt.team != team
        || receipt.request_id != id
        || receipt.qualification.stage.node != node
        || receipt.qualification.stage.generation != generation
    {
        return Err(storage(
            "The Land receipt header and source identity disagree.",
        ));
    }
    Ok(Some(receipt))
}
#[cfg(test)]
mod tests;
