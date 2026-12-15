//! Optional team routing metadata. This field deliberately has no schema
//! upgrade: an older reader preserves unknown field-map entries on edits.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTeam {
    pub team: String,
    pub home: String,
}

/// Forward-compatible metadata is parsed only within this UTF-8 byte bound.
const MAX_TEAM_FIELD_BYTES: usize = 2048;

impl TaskTeam {
    fn validate(&self) -> Result<()> {
        if !ids::is_uuid(&self.team) || !ids::is_uuid(&self.home) {
            return Err(Error::new("a task team needs team and home computer UUIDs"));
        }
        Ok(())
    }
}

impl TaskView {
    /// Only the one applied result from this attempt's executor can
    /// authorize a team decision. An old report can still be displayed.
    pub fn team_report_index(&self) -> Option<usize> {
        let execution = self.execution.as_ref()?;
        let current = execution.current.as_ref()?;
        let holder = current.executor.as_ref()?;
        if !matches!(self.stage, Stage::Review | Stage::Done)
            || !self.writable
            || self.cancelled_at.is_some()
            || execution.conflict
            || !execution.unknown.is_empty()
            || !execution.unexplained.is_empty()
            || current.legacy
            || current.phase != execution::Phase::Ready
            || current.requirement != execution.requirement
            || holder.session_id.is_empty()
            || self.session.as_ref() != Some(holder)
        {
            return None;
        }
        let mut reports = self.log.iter().enumerate().filter(|(_, entry)| {
            entry.kind == "report"
                && entry.stale.is_none()
                && entry.report_applied != Some(false)
                && entry.reported_attempt.as_deref() == Some(&current.id)
        });
        let (index, report) = reports.next()?;
        (reports.next().is_none()
            && matches!(&report.actor, Actor::Agent(key) if key == holder)
            && (self.stage == Stage::Done || report.at == self.stage_at)
            && report.text == self.summary
            && report
                .considered
                .is_none_or(|rev| rev == execution.requirement))
        .then_some(index)
    }
}

impl TaskDoc {
    /// Only a canonical queued assignment can be taken into the reviewed
    /// queue. Never reinterpret a report classification or a newer policy.
    pub fn queued_team_review(&self) -> Result<(ReviewAssignment, String)> {
        let invalid = || Error::new("A current queued Tasks review is required.");
        let assignment = self.review_assignment().ok_or_else(invalid)?;
        let (view, ids) = self.view_with_history_ids()?;
        let i = view
            .log
            .iter()
            .rposition(|e| e.kind == "review_assignment")
            .ok_or_else(invalid)?;
        if self.fields().get(REPORTED_REVIEW).is_some()
            || view.review_assignment.as_ref() != Some(&assignment)
            || string(&self.fields(), QUEUED_REVIEW) != Some(serde_json::to_string(&assignment)?)
            || view.log[i].text
                != format!("{}: {}", assignment.owner.as_str(), assignment.criterion)
        {
            return Err(invalid());
        }
        Ok((assignment, ids[i].clone()))
    }

    /// The caller holds the project writer and checks the corresponding
    /// queue binding. Keep a monotonic floor even after release.
    pub fn link_team_review(&mut self, link: &str) -> Result<()> {
        self.writable()?;
        self.require_unlinked_review()?;
        self.queued_team_review()?;
        if !crate::ids::is_uuid(link)
            || self.team()?.is_none()
            || !matches!(self.stage()?, Stage::Backlog | Stage::Todo)
        {
            return Err(Error::new("Only a queued team task can retain review."));
        }
        self.meta().insert(TEAM_REVIEW, 1_i64)?;
        self.fields().insert(TEAM_REVIEW, link)?;
        self.commit()
    }

    pub fn team_review_link(&self) -> Result<Option<String>> {
        if self.fields().get(TEAM_REVIEW).is_none() {
            return Ok(None);
        }
        string(&self.fields(), TEAM_REVIEW)
            .filter(|s| {
                crate::ids::is_uuid(s) && self.supports_schema() && !self.needs_schema_repair()
            })
            .map(Some)
            .ok_or_else(|| Error::new("The task review link is not valid."))
    }

    /// Team pipelines cannot discharge a queued Tasks review. Check raw
    /// presence too, so a newer or malformed policy cannot silently vanish.
    /// A valid post-report classification applies only to its old report.
    pub fn check_team_review(&self) -> Result<()> {
        self.require_unlinked_review()?;
        if self.fields().get(QUEUED_REVIEW).is_some()
            || (self.fields().get(REPORTED_REVIEW).is_some()
                && (self.report_review_assignment().is_none()
                    || self.view()?.review_assignment.is_some()))
        {
            return Err(Error::new(
                "This task requires a separate review. Keep it in Tasks for personal or technical review. Teams cannot satisfy that requirement.",
            ));
        }
        Ok(())
    }

    /// The caller proves the team's stored acceptance before entering here.
    /// No report is invented on behalf of the attempt's holder.
    pub fn finish_team_accepted(&mut self, actor: &Actor, now: i64) -> Result<()> {
        self.writable()?;
        self.check_team_review()?;
        self.finish_team(actor, now, "Finished by the team")
    }

    /// The caller verifies the exact approved result in the team writer and
    /// retains both locks. This separate entry never accepts an active task.
    pub fn finish_team_reviewed(
        &mut self,
        actor: &Actor,
        now: i64,
        link: &str,
        attempt: &str,
        verdict: &str,
    ) -> Result<()> {
        self.writable()?;
        self.queued_team_review()?;
        let view = self.view()?;
        if self.team_review_link()?.as_deref() != Some(link)
            || view.stage != Stage::Review
            || view.execution_id().as_deref() != Some(attempt)
            || !crate::ids::is_uuid(verdict)
        {
            return Err(Error::new("The approved task review changed."));
        }
        self.finish_team(
            actor,
            now,
            &format!("Finished by the team after Tasks review {verdict}"),
        )
    }

    fn finish_team(&mut self, actor: &Actor, now: i64, message: &str) -> Result<()> {
        let key = self
            .team()?
            .ok_or_else(|| Error::new("A valid team key is required."))?;
        if !matches!(actor, Actor::Agent(session) if session.machine == key.home && !session.session_id.is_empty())
        {
            return Err(Error::new(
                "The team finish must be recorded as its local lead.",
            ));
        }
        if self.execution_managed()
            && (!self.executes_attempts()
                || self.needs_schema_repair()
                || (self.meta().get("floor").is_some() && self.floor_record().is_none()))
        {
            return Err(Error::new(
                "This task is cutting over to execution attempts.",
            ));
        }
        let view = self.view()?;
        if view.cancelled_at.is_some() || !matches!(view.stage, Stage::Active | Stage::Review) {
            return Err(Error::new(
                "Only an active or reviewed team task can finish.",
            ));
        }
        if view.stage == Stage::Review
            && !view.team_report_index().is_some_and(|index| {
                let entry = &view.log[index];
                entry.report_applied == Some(true)
                    && entry.report_outcome == Some(ReportKind::Ready)
            })
        {
            return Err(Error::new(
                "The team needs one confirmed ready report for this attempt.",
            ));
        }
        self.not_held()?;
        let execution = view
            .execution
            .as_ref()
            .filter(|e| !e.conflict)
            .ok_or_else(|| Error::new("Exactly one current recorded attempt is required."))?;
        let current = execution
            .current
            .as_ref()
            .filter(|c| !c.legacy && !c.id.is_empty())
            .ok_or_else(|| Error::new("Exactly one current recorded attempt is required."))?;
        let phase = match view.stage {
            Stage::Active => matches!(
                current.phase,
                execution::Phase::Submitted | execution::Phase::Running
            ),
            Stage::Review => current.phase == execution::Phase::Ready,
            _ => false,
        };
        if !phase {
            return Err(Error::new(
                "The current attempt cannot be finished by the team.",
            ));
        }
        if self.content_len() + 1024 > MAX_DOCUMENT {
            return Err(Error::new("task history is full"));
        }
        // All rule refusals precede mutation. Ready closes this exact attempt;
        // the ordinary stage entry and readable team sentence preserve both
        // existing history forms, without a synthetic holder report.
        if view.stage == Stage::Active {
            self.push_event(&current.id, execution::EventKind::Ready, actor, now)?;
        }
        self.fields().insert("stage", Stage::Done.as_str())?;
        self.fields().insert("stage_at", now)?;
        self.log("stage", actor, now, Stage::Done.as_str(), None)?;
        self.log("team", actor, now, message, None)?;
        self.commit()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_raw_team_for_test(&mut self, raw: &str) {
        self.fields().insert("team", raw).unwrap();
        self.doc.commit();
    }
    fn team_field(&self) -> (Option<TaskTeam>, bool) {
        let Some(value) = self.fields().get("team") else {
            return (None, false);
        };
        let Ok(LoroValue::String(raw)) = value.into_value() else {
            return (None, true);
        };
        if raw.len() > MAX_TEAM_FIELD_BYTES {
            return (None, true);
        }
        match serde_json::from_str::<TaskTeam>(&raw) {
            Ok(team) if team.validate().is_ok() => (Some(team), false),
            _ => (None, true),
        }
    }

    pub fn team(&self) -> Result<Option<TaskTeam>> {
        Ok(self.team_field().0)
    }

    /// An invalid marker is preserved and exposed, never treated as damage
    /// to the task or as permission to bypass a team.
    pub fn team_invalid(&self) -> bool {
        self.team_field().1
    }

    /// Changes only the optional field and its history. Target and schema
    /// stay independent; a hand-out still uses the ordinary task writer.
    pub fn set_team(&mut self, team: Option<&TaskTeam>, actor: &Actor, now: i64) -> Result<()> {
        let name = team
            .cloned()
            .or_else(|| self.team_field().0)
            .map_or_else(|| "unknown team".into(), |t| t.team);
        self.set_team_named(team, &name, actor, now)
    }

    pub fn set_team_named(
        &mut self,
        team: Option<&TaskTeam>,
        name: &str,
        actor: &Actor,
        now: i64,
    ) -> Result<()> {
        self.writable()?;
        if let Some(team) = team {
            team.validate()?;
        }
        if name.trim().is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
            return Err(Error::new("invalid team display name"));
        }
        if !self.team_invalid() && self.team()?.as_ref() == team {
            // An unchanged binding still clears a stale mark: the team takes
            // the task anew (zerus-63rru.36 round 2). A repeat of a task
            // without a mark stays the no-op it was.
            if self.fields().get("cancelled_at").is_some() {
                self.fields().delete("cancelled_at")?;
                self.fields().delete("cancel_reason")?;
                // A successful mutator must finalize these operations before
                // the store freezes versions and inspects committed history.
                self.commit()?;
            }
            return Ok(());
        }
        if self.content_len() + 1024 > MAX_DOCUMENT {
            return Err(Error::new("task history is full"));
        }
        let raw = team
            .map(serde_json::to_string)
            .transpose()?
            .unwrap_or_default();
        if team.is_some() {
            self.require_unlinked_review()?;
            self.fields().insert("team", raw.as_str())?;
            // A task that a team takes is not cancelled: the mark and its
            // reason go with the binding, in the same commit
            // (zerus-63rru.36). The ordinary send already clears them.
            self.fields().delete("cancelled_at")?;
            self.fields().delete("cancel_reason")?;
        } else {
            self.fields().delete("team")?;
            self.fields().delete(TEAM_REVIEW)?;
        }
        let text = format!(
            "{} team {}",
            if team.is_some() {
                "Sent to"
            } else {
                "Removed from"
            },
            name.trim()
        );
        self.log("team", actor, now, &text, None)?;
        self.commit()
    }

    /// Clears the team key without a history entry (zerus-63rru.32 round 2):
    /// a closed task's history stays as it was, only the key changes. The
    /// revision advances, which is inherent to any replica write and is how
    /// the clear reaches other computers. No display name or actor enters
    /// the document. `None` is already clear: a no-op.
    pub fn clear_team_silent(&mut self) -> Result<()> {
        self.writable()?;
        if !self.team_invalid() && self.team()?.is_none() {
            return Ok(());
        }
        if self.content_len() + 1024 > MAX_DOCUMENT {
            return Err(Error::new("task history is full"));
        }
        self.fields().delete("team")?;
        self.fields().delete(TEAM_REVIEW)?;
        self.commit()
    }
}
