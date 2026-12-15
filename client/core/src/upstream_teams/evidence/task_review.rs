//! Optional, read-only projection of the retained Tasks review. Never use
//! a projected pass to authorize a write. The writer reloads both stores.
use super::*;
use serde::Deserialize;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskReview {
    pub task: zerus_team_plan::model::TaskRef,
    pub owner: String,
    pub criterion: String,
    pub reviewer: Option<String>,
    pub generation: u64,
    pub state: String,
    pub digest: Option<String>,
    pub commit: Option<String>,
    pub attempt: Option<String>,
    pub report_id: Option<String>,
    pub card: Option<u64>,
    pub opened_ms: Option<i64>,
    pub verdict: Option<String>,
    pub actor: Option<Reviewer>,
    pub findings: Option<String>,
    pub decided_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reviewer {
    pub kind: String,
    pub member: Option<String>,
}

fn label(s: &str, limit: usize) -> bool {
    s.len() <= limit && !s.trim().is_empty() && !s.chars().any(char::is_control)
}

fn hex(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

impl TaskReview {
    /// Bounds for a service-read native confirmation. Admission checks the
    /// actual report and review packet again under both writers.
    pub(crate) fn pending_personal(&self, card: u64) -> bool {
        self.owner == "person"
            && self.state == "awaiting_review"
            && self.card == Some(card)
            && self.attempt.as_deref().is_some_and(valid_team)
            && self.valid_packet()
    }

    fn valid(&self, report: Option<&ReportEvidence>) -> bool {
        if !self.valid_packet() {
            return false;
        }
        if self.state == "no_ready_report" {
            return true;
        }
        let Some(report) = report else { return false };
        report.generation == self.generation
            && report.outcome == "ready"
            && (self.state == "awaiting_stages"
                || (self.attempt == report.attempt && self.commit.as_ref() == Some(&report.commit)))
    }

    fn valid_packet(&self) -> bool {
        let person = match (self.owner.as_str(), self.reviewer.as_deref()) {
            ("person", None) => true,
            ("technical", Some(id)) if label(id, 256) => false,
            _ => return false,
        };
        if !label(&self.task.project, 256)
            || !valid_team(&self.task.uuid)
            || !label(&self.criterion, 512)
            || self.generation > u64::from(u32::MAX)
        {
            return false;
        }
        let decided = matches!(self.state.as_str(), "passed" | "returned");
        if decided {
            if !self.verdict.as_deref().is_some_and(valid_team)
                || self.decided_ms.is_none()
                || !self
                    .findings
                    .as_ref()
                    .is_some_and(|s| !s.trim().is_empty() && s.len() <= 16_384)
                || !self.actor.as_ref().is_some_and(|a| {
                    a.member == self.reviewer && a.kind == if person { "person" } else { "session" }
                })
            {
                return false;
            }
        } else if self.verdict.is_some()
            || self.decided_ms.is_some()
            || self.findings.is_some()
            || self.actor.is_some()
        {
            return false;
        }
        if matches!(self.state.as_str(), "no_ready_report" | "awaiting_stages") {
            return self.digest.is_none()
                && self.commit.is_none()
                && self.attempt.is_none()
                && self.report_id.is_none()
                && self.card.is_none()
                && self.opened_ms.is_none();
        }
        (decided || matches!(self.state.as_str(), "awaiting_review" | "superseded"))
            && self.attempt.is_some()
            && self
                .commit
                .as_ref()
                .is_some_and(|c| matches!(c.len(), 40 | 64) && hex(c))
            && self
                .digest
                .as_ref()
                .is_some_and(|s| s.len() == 64 && hex(s))
            && self.report_id.as_deref().is_some_and(|s| label(s, 256))
            && self.opened_ms.is_some()
            && self.card.is_some() == person
            && self.card != Some(0)
    }
}

pub(super) fn project_review(
    reply: &Value,
    report: Option<&ReportEvidence>,
) -> Result<Option<TaskReview>, TeamError> {
    let Some(value) = reply.get("task_review") else {
        return Ok(None);
    };
    let view: TaskReview =
        serde_json::from_value(value.clone()).map_err(|_| invalid("Invalid task review."))?;
    if !view.valid(report) {
        return Err(invalid("The task review does not match this report."));
    }
    Ok(Some(view))
}
