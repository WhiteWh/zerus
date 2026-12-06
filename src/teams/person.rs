//! Local CLI admission for an action the person may perform. The request
//! travels in memory from the proved caller to the first durable effect.
use super::{caller::Caller, ops::PersonOrigin};
use crate::caller::PersonRequest;
use std::time::{Duration, Instant};
use zerus_team_plan::{problem::code, Problem};

pub(super) enum CliPerson {
    Terminal,
    Request(PersonRequest),
}

impl CliPerson {
    pub(super) fn prove(caller: &Caller) -> Result<Self, Problem> {
        match caller {
            Caller::Person => Ok(Self::Terminal),
            Caller::Refused(problem) => Err(problem.clone()),
            Caller::Session(session) => {
                let proof = crate::caller::person_request().map_err(refusal)?;
                let key = proof.reference();
                if key.machine != session.machine || key.session_id != session.session_id {
                    return Err(refusal(format!(
                        "The person's request belongs to another session; {}",
                        crate::caller::ASK
                    )));
                }
                Ok(Self::Request(proof))
            }
        }
    }

    pub(super) fn origin(&self) -> PersonOrigin {
        match self {
            Self::Terminal => PersonOrigin::CliInterim,
            Self::Request(proof) => PersonOrigin::AgentRequest(Box::new(proof.reference())),
        }
    }

    pub(super) fn delegated(&self) -> bool {
        matches!(self, Self::Request(_))
    }

    pub(super) fn recheck(&self) -> Result<(), Problem> {
        match self {
            Self::Terminal => Ok(()),
            Self::Request(proof) => proof.recheck().map_err(refusal),
        }
    }

    pub(super) fn hold(
        &self,
        state: &std::path::Path,
        deadline: Instant,
        request: &str,
    ) -> Result<Option<crate::state::PersonAuthority>, Problem> {
        let Self::Request(proof) = self else {
            return Ok(None);
        };
        crate::tasks::attempts::pause_at(request, "person_before_commit");
        if Instant::now() >= deadline {
            return Err(refusal("Teams admission timed out before any write."));
        }
        let guard = crate::state::person_authority_until(deadline).map_err(refusal)?;
        proof.recheck().map_err(refusal)?;
        if !super::enabled(state) {
            return Err(Problem::new(code::TEAMS_INACTIVE, "Teams preview is off."));
        }
        crate::tasks::attempts::pause_at(request, "person_commit");
        Ok(Some(guard))
    }

    pub(super) fn hold_preview(&self) -> Result<crate::state::PersonAuthority, Problem> {
        let guard = crate::state::person_authority_until(deadline()).map_err(refusal)?;
        self.recheck()?;
        Ok(guard)
    }
}

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn refusal(reason: impl std::fmt::Display) -> Problem {
    Problem::new(code::NOT_ALLOWED, reason.to_string())
}
