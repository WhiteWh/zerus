//! Provenance for one frozen native Composer send. This does not send input.
use super::{creation_clone::Scope, digest};
use serde::{Deserialize, Serialize};
use zerus_desktop_migration::canonical_uuid;

fn identity(id: &str) -> bool {
    canonical_uuid(id) && id != uuid::Uuid::nil().to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub scope: Scope,
    pub request_id: String,
    pub session: String,
    pub run_id: String,
    pub conversation_id: String,
    pub input_sha256: String,
}

impl Intent {
    pub fn valid(&self) -> bool {
        self.session.starts_with("codex/") && self.valid_person_input()
    }

    /// The window requests this separately from an Advisor-only admission.
    pub fn valid_person_input(&self) -> bool {
        self.scope.valid()
            && identity(&self.request_id)
            && (self.session.starts_with("codex/") || self.session.starts_with("claude/"))
            && self.session.len() <= 512
            && !self.session.chars().any(char::is_control)
            && identity(&self.run_id)
            && identity(&self.conversation_id)
            && digest(&self.input_sha256)
    }
}
