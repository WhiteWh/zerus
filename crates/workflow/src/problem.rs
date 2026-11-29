//! A validation or transition problem, with a stable code and the node it
//! belongs to so the editor can show it at the affected node.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    /// One of the constants in [`code`]. Callers match on it, never on `message`.
    pub code: String,
    /// A short explanation for a person.
    pub message: String,
    /// The node the problem is shown at, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

impl Problem {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            node: None,
        }
    }

    pub fn at(mut self, node: &str) -> Self {
        self.node = Some(node.to_owned());
        self
    }
}

pub mod code {
    pub const SCHEMA: &str = "schema";
    pub const LIMIT: &str = "limit";
    pub const BAD_ID: &str = "bad_id";
    pub const DUPLICATE_ID: &str = "duplicate_id";
    pub const START: &str = "start";
    pub const FINISH: &str = "finish";
    pub const UNKNOWN_NODE: &str = "unknown_node";
    pub const OUTCOME_ROUTE: &str = "outcome_route";
    pub const PARENT: &str = "parent";
    pub const LOOP: &str = "loop";
    pub const LOOP_EDGE: &str = "loop_edge";
    pub const UNREACHABLE: &str = "unreachable";
    pub const NO_EXIT: &str = "no_exit";
    pub const DECISION: &str = "decision";
    pub const NOT_WAITING: &str = "not_waiting";
    pub const OUTCOME: &str = "outcome";
    pub const RUNAWAY: &str = "runaway";
    pub const REBASE: &str = "rebase";
}
