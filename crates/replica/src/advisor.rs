//! Advisor consultation facts bound to task attempts. The local caller, the
//! advisor binding verification and the policy admission happen in the CLI
//! before this module records a consultation. The private wait journal stays
//! transport evidence; these records are the authoritative consultation
//! metadata, and they are advisory only — the gate-grade typed verdict and
//! its settlement are later design work.
use crate::{Error, Result, SessionKey, TaskDoc, TaskView};
use serde::{Deserialize, Serialize};

/// The outcome fact of one consultation. `Late` records a reply that arrived
/// after the wait was cancelled or timed out; it never revives the
/// consultation, and a late reply that matches no recorded consultation
/// stays unattributed and never enters this record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Consulted,
    Unavailable,
    Cancelled,
    Late,
}

impl Outcome {
    /// The stable snake_case fact word this outcome serializes to. The history
    /// message and the Activity projection both name the outcome with this one
    /// source, so the wire never carries a quoted JSON string and the
    /// interface's label switch always matches. The test below pins it to the
    /// serde form.
    pub fn as_str(&self) -> &'static str {
        match self {
            Outcome::Consulted => "consulted",
            Outcome::Unavailable => "unavailable",
            Outcome::Cancelled => "cancelled",
            Outcome::Late => "late",
        }
    }
}

/// One consultation's durable metadata: the checkpoint, the task reference,
/// the attempt and the immutable input digest; the wait and delivery facts;
/// the advisor identity verified at selection time (name, agent, account
/// label and the run and conversation IDs of that exact binding); and the
/// exact `zerus://` session reference of both parties, so the connection
/// resolves through a reference and `hgs inspect`, never through prose alone.
/// Ticket secrets and consultation bodies stay out; durable facts carry
/// minimal IDs and outcome only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consultation {
    pub checkpoint: String,
    pub task_ref: String,
    pub attempt: String,
    pub input_digest: String,
    pub wait_id: String,
    pub outcome: Outcome,
    pub advisor_name: String,
    pub advisor_agent: String,
    pub advisor_account: String,
    pub advisor_run: String,
    pub advisor_conversation: String,
    /// The exact `zerus://session?...` reference of the advisor binding this
    /// consultation was made with, verified at selection time.
    pub advisor_reference: String,
    /// The exact `zerus://session?...` reference of the requesting session:
    /// the writer that owns this task attempt record.
    pub requester_reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_request_id: Option<String>,
}

/// The shape check the CLI policy applies before a record is written. Every
/// field carries a bound; the digest is bounded hex; the delivery receipt is
/// an exact request UUID when present.
impl Consultation {
    pub fn check(&self) -> Result<()> {
        let fields = [
            &self.checkpoint,
            &self.task_ref,
            &self.attempt,
            &self.input_digest,
            &self.wait_id,
            &self.advisor_name,
            &self.advisor_agent,
            &self.advisor_account,
            &self.advisor_run,
            &self.advisor_conversation,
            &self.advisor_reference,
            &self.requester_reference,
        ];
        if fields.iter().any(|value| value.is_empty()) {
            return Err(Error::new("The consultation record is incomplete."));
        }
        for reference in [&self.advisor_reference, &self.requester_reference] {
            if reference.chars().count() > 1024 || !reference.starts_with("zerus://session?") {
                return Err(Error::new(
                    "A consultation session reference is not bounded.",
                ));
            }
        }
        if self.input_digest.len() > 128
            || !self.input_digest.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err(Error::new(
                "The consultation input digest is not bounded hex.",
            ));
        }
        if let Some(request) = &self.delivery_request_id {
            if !crate::ids::is_uuid(request) {
                return Err(Error::new("The delivery request is not a UUID."));
            }
        }
        Ok(())
    }
}

impl TaskDoc {
    /// Records one consultation fact under the owning writer: the actor is
    /// the requesting session's writer, the same writer that already owns
    /// the task attempt record. Each record keeps the advisor identity
    /// verified at its own binding time; a later reselection never rewrites
    /// history.
    pub fn record_consultation(
        &mut self,
        consultation: &Consultation,
        writer: &SessionKey,
        message: &str,
        now: i64,
    ) -> Result<()> {
        consultation.check()?;
        self.record_advisor_consultation(consultation, writer, message, now)
    }
}

impl TaskView {
    /// Every recorded consultation, oldest first. The production correlation
    /// of a late reply reads this wait's records oldest first: the original
    /// record stays first as its identity source, and a later `Late` record
    /// attaches after it without reviving the consultation.
    pub fn consultations(&self) -> impl Iterator<Item = &Consultation> {
        self.log
            .iter()
            .filter_map(|entry| entry.advisor_consultation.as_ref())
    }
}

/// The history message one consultation record writes. The actor is the
/// writer; the typed record carries the facts.
pub fn consultation_message(consultation: &Consultation) -> String {
    format!(
        "Advisor consultation {} at checkpoint {} (wait {}).",
        consultation.outcome.as_str(),
        consultation.checkpoint,
        consultation.wait_id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, NewTask, Stage, Target};

    fn consultation(wait: &str, outcome: Outcome) -> Consultation {
        Consultation {
            checkpoint: "before-report-attempt".into(),
            task_ref: "T-000001".into(),
            attempt: "a1".into(),
            input_digest: "ab12".into(),
            wait_id: wait.into(),
            outcome,
            advisor_name: "codex/zerus-work-a5495212/advisor-review".into(),
            advisor_agent: "codex".into(),
            advisor_account: "advisor@example.invalid".into(),
            advisor_run: "r1".into(),
            advisor_conversation: "c1".into(),
            advisor_reference:
                "zerus://session?machine=m1&host=arch&name=codex%2Fexample%2Fadvisor&conversation=c1&run=r1"
                    .into(),
            requester_reference:
                "zerus://session?machine=m1&host=arch&name=claude%2Fexample%2Frequester&conversation=q1&run=rq1"
                    .into(),
            delivery_request_id: Some("9d724474-4cf6-4be3-a00a-ae4b6feb064e".into()),
        }
    }

    fn task() -> TaskDoc {
        TaskDoc::create(NewTask {
            project: "p",
            id: "T-000001",
            text: "Add rate limiting",
            stage: Stage::Todo,
            target: Target::Any,
            author: Actor::Person,
            rank: "V",
            now: 1,
        })
        .unwrap()
    }

    fn writer() -> SessionKey {
        SessionKey {
            machine: "m1".into(),
            session: "claude/zerus-work-a5495212/advisor".into(),
            session_id: "s1".into(),
        }
    }

    #[test]
    fn a_recorded_consultation_reads_back_under_its_writer() {
        let mut task = task();
        let writer = writer();
        task.record_consultation(
            &consultation("w1", Outcome::Consulted),
            &writer,
            "consulted",
            2,
        )
        .unwrap();
        let view = task.view().unwrap();
        let records: Vec<_> = view.consultations().cloned().collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].wait_id, "w1");
        assert_eq!(records[0].outcome, Outcome::Consulted);
        assert_eq!(
            records[0].delivery_request_id.as_deref(),
            Some("9d724474-4cf6-4be3-a00a-ae4b6feb064e")
        );
        let entry = view
            .log
            .iter()
            .find(|entry| entry.kind == "advisor_consultation")
            .unwrap();
        assert_eq!(entry.actor, Actor::Agent(writer));
    }

    #[test]
    fn a_late_reply_correlates_with_its_wait_and_keeps_the_cancellation_final() {
        let mut task = task();
        let writer = writer();
        task.record_consultation(
            &consultation("w1", Outcome::Cancelled),
            &writer,
            "cancelled",
            2,
        )
        .unwrap();
        let mut late = consultation("w1", Outcome::Late);
        late.delivery_request_id = Some("11111111-2222-3333-4444-555555555555".into());
        task.record_consultation(&late, &writer, "late", 3).unwrap();
        let view = task.view().unwrap();
        // The production correlation reads this wait's records oldest first:
        // the original cancellation stays first as the identity source and
        // the late record attaches after it, never reviving the consultation.
        let records: Vec<_> = view
            .consultations()
            .filter(|consultation| consultation.wait_id == "w1")
            .cloned()
            .collect();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].outcome, Outcome::Cancelled);
        assert_eq!(records[1].outcome, Outcome::Late);
        assert_eq!(
            records[1].delivery_request_id.as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
        // The other wait matches nothing: unattributable stays out.
        assert!(view
            .consultations()
            .all(|consultation| consultation.wait_id != "w2"));
        assert_eq!(view.consultations().count(), 2);
    }

    #[test]
    fn the_shape_check_bounds_every_field() {
        let mut bad = consultation("w1", Outcome::Consulted);
        bad.input_digest = "not-hex!".into();
        assert!(bad.check().is_err());
        let mut bad = consultation("w1", Outcome::Consulted);
        bad.delivery_request_id = Some("nope".into());
        assert!(bad.check().is_err());
        let mut bad = consultation("w1", Outcome::Consulted);
        bad.advisor_conversation = String::new();
        assert!(bad.check().is_err());
        let mut bad = consultation("w1", Outcome::Consulted);
        bad.advisor_reference = String::new();
        assert!(bad.check().is_err());
        let mut bad = consultation("w1", Outcome::Consulted);
        bad.requester_reference = "not a reference".into();
        assert!(bad.check().is_err());
        let mut bad = consultation("w1", Outcome::Consulted);
        bad.advisor_reference = format!("zerus://session?{}", "x".repeat(1024));
        assert!(bad.check().is_err());
        let mut good = consultation("w1", Outcome::Consulted);
        good.delivery_request_id = None;
        assert!(good.check().is_ok());
    }

    #[test]
    fn the_outcome_word_is_the_bare_snake_case_fact_the_wire_and_ui_share() {
        // The wire and the interface label switch both key on this exact word:
        // a quoted JSON string or a drifted spelling would silently fall
        // through to the raw default. Pin it to the serde form.
        for (outcome, word) in [
            (Outcome::Consulted, "consulted"),
            (Outcome::Unavailable, "unavailable"),
            (Outcome::Cancelled, "cancelled"),
            (Outcome::Late, "late"),
        ] {
            assert_eq!(outcome.as_str(), word);
            assert_eq!(
                serde_json::to_value(outcome).unwrap(),
                serde_json::json!(word)
            );
        }
        // The history message carries the bare word, never a quoted string.
        let message = consultation_message(&consultation("w1", Outcome::Consulted));
        assert!(message.contains(" consulted at checkpoint "), "{message}");
        assert!(!message.contains('"'), "{message}");
    }
}
