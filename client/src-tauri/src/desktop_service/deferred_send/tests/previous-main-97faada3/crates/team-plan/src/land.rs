//! Versioned Land evidence. Gate outcomes are member reports, not proof that
//! the engine ran a test. Native readers attest only the bound local facts.
use crate::{
    model::{SessionKey, TaskRef},
    problem::code,
    Problem,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const VERSION: u32 = 1;
pub const MAX_GATES: usize = 32;
pub const MAX_RECEIPT_BYTES: usize = 65_536;
pub const MAIN_REFS: [&str; 2] = ["refs/heads/main", "refs/remotes/origin/main"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskScope {
    pub node: u32,
    pub generation: u32,
    pub task: TaskRef,
    /// The original managed attempt, never a latest-attempt lookup.
    pub attempt_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub reported_commit: String,
    pub qualified_commit: String,
    pub main_ref: String,
    pub main_base: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateReport {
    pub name: String,
    pub pass: bool,
    /// A member-supplied digest of its retained evidence. Not an engine seal.
    pub evidence_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Qualification {
    pub stage: TaskScope,
    pub target: TaskScope,
    pub source: Source,
    pub gates: Vec<GateReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub version: u32,
    pub request_id: String,
    pub team: String,
    pub member: String,
    pub session: SessionKey,
    pub qualification: Qualification,
    /// Exact local observation time, never a claim about GitHub's main.
    pub main_observed_at_ms: i64,
    /// Every wire/history rendering carries explicit report provenance.
    pub reported_by: String,
}

pub fn report_provenance(session: &SessionKey) -> String {
    format!("reported by {} on {}", session.session_id, session.machine)
}

pub fn commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
        })
}
fn invalid(text: &str) -> Problem {
    Problem::new(code::INVALID_STATE, text)
}

impl Qualification {
    pub fn validate(&self) -> Result<(), Problem> {
        for scope in [&self.stage, &self.target] {
            if scope.node == 0
                || scope.generation == 0
                || !uuid(&scope.task.uuid)
                || !uuid(&scope.attempt_id)
                || scope.task.project.is_empty()
                || scope.task.project.len() > 256
                || crate::forbidden_char(&scope.task.project).is_some()
            {
                return Err(invalid(
                    "Land needs both exact task and managed attempt identities.",
                ));
            }
        }
        if self.stage.node == self.target.node
            || self.stage.task == self.target.task
            || self.stage.task.project != self.target.task.project
        {
            return Err(invalid(
                "Land must name distinct stage and target tasks in one project.",
            ));
        }
        if !commit(&self.source.reported_commit)
            || !commit(&self.source.qualified_commit)
            || !commit(&self.source.main_base)
            || !MAIN_REFS.contains(&self.source.main_ref.as_str())
        {
            return Err(invalid(
                "Land needs full commit IDs and one admitted local main ref.",
            ));
        }
        if self.gates.is_empty() || self.gates.len() > MAX_GATES {
            return Err(invalid(
                "Land needs between one and 32 member-reported gates.",
            ));
        }
        let mut names = BTreeSet::new();
        for gate in &self.gates {
            if gate.name.trim().is_empty()
                || gate.name.len() > 128
                || crate::forbidden_char(&gate.name).is_some()
                || !names.insert(&gate.name)
                || gate.evidence_sha256.len() != 64
                || !commit(&gate.evidence_sha256)
            {
                return Err(invalid(
                    "Land gate reports need distinct bounded names and SHA-256 evidence digests.",
                ));
            }
        }
        Ok(())
    }
}

impl Receipt {
    pub fn validate(&self) -> Result<(), Problem> {
        self.qualification.validate()?;
        if self.version != VERSION
            || !uuid(&self.request_id)
            || !uuid(&self.team)
            || self.member.is_empty()
            || self.member.len() > 256
            || crate::forbidden_char(&self.member).is_some()
            || self.session.session_id.is_empty()
            || self.session.session_id.len() > 256
            || crate::forbidden_char(&self.session.session_id).is_some()
            || !uuid(&self.session.machine)
            || self.main_observed_at_ms < 0
            || self.reported_by != report_provenance(&self.session)
        {
            return Err(invalid(
                "The Land receipt version, identity or member-report provenance is invalid.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn qualification() -> Qualification {
        serde_json::from_value(json!({
            "stage":{"node":2,"generation":1,"task":{"project":"example","uuid":"00000000-0000-4000-8000-000000000002"},"attempt_id":"00000000-0000-4000-8000-000000000012"},
            "target":{"node":1,"generation":1,"task":{"project":"example","uuid":"00000000-0000-4000-8000-000000000001"},"attempt_id":"00000000-0000-4000-8000-000000000011"},
            "source":{"reported_commit":"a".repeat(40),"qualified_commit":"b".repeat(40),"main_ref":"refs/heads/main","main_base":"c".repeat(40)},
            "gates":[{"name":"core tests","pass":true,"evidence_sha256":"d".repeat(64)}]
        })).unwrap()
    }
    #[test]
    fn land_v1_requires_exact_source_and_both_original_attempts() {
        let original = qualification();
        original.validate().unwrap();
        for field in ["attempt", "same-task", "project", "commit", "main"] {
            let mut q = original.clone();
            match field {
                "attempt" => q.stage.attempt_id = "latest".into(),
                "same-task" => q.stage.task = q.target.task.clone(),
                "project" => q.stage.task.project = "another".into(),
                "commit" => q.source.qualified_commit = "HEAD".into(),
                "main" => q.source.main_ref = "refs/heads/feature".into(),
                _ => unreachable!(),
            }
            assert!(q.validate().is_err(), "{field}");
        }
    }
    #[test]
    fn member_gate_reports_are_bounded_unique_and_not_execution_proof() {
        let mut q = qualification();
        q.gates[0].pass = false;
        q.validate().unwrap(); // A failure may be recorded, never a passing seal.
        q.gates.push(q.gates[0].clone());
        assert!(q.validate().is_err());
        q.gates.clear();
        assert!(q.validate().is_err());
        q = qualification();
        q.gates[0].evidence_sha256 = "not a digest".into();
        assert!(q.validate().is_err());
    }
    #[test]
    fn receipt_provenance_cannot_be_promoted_to_engine_verified() {
        let session = SessionKey {
            machine: "00000000-0000-4000-8000-000000000099".into(),
            session_id: "launch_id:original-member".into(),
        };
        let mut receipt = Receipt {
            version: VERSION,
            request_id: "00000000-0000-4000-8000-000000000088".into(),
            team: "00000000-0000-4000-8000-000000000077".into(),
            member: "m1".into(),
            reported_by: report_provenance(&session),
            session,
            qualification: qualification(),
            main_observed_at_ms: 100,
        };
        receipt.validate().unwrap();
        assert!(serde_json::to_string(&receipt)
            .unwrap()
            .contains("reported by launch_id:original-member"));
        receipt.reported_by = "engine verified".into();
        assert!(receipt.validate().is_err());
        receipt.reported_by = report_provenance(&receipt.session);
        receipt.version += 1;
        assert!(receipt.validate().is_err());
    }
    #[test]
    fn versioned_land_and_legacy_land_are_distinct_wire_contracts() {
        use crate::StageKind;
        assert_eq!(serde_json::to_string(&StageKind::Land).unwrap(), "\"land\"");
        assert_eq!(
            serde_json::to_string(&StageKind::LandV1).unwrap(),
            "\"land_v1\""
        );
        assert!(StageKind::LandV1.is_land());
        assert!(serde_json::from_str::<StageKind>("\"land_v2\"").is_err());
    }
}
