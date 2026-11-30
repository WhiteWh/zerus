//! The semantic graph. Canvas positions and collapsed groups live in a
//! separate layout record, so moving a node never changes this revision.

use serde::{Deserialize, Serialize};

/// The only schema this crate reads and writes.
pub const SCHEMA: u32 = 1;

/// Start's single outcome.
pub const NEXT: &str = "next";
/// A loop's edge to the first step of its body.
pub const ENTER: &str = "enter";
/// A loop's edge taken when its iterations run out and it exits.
pub const EXIT: &str = "exit";
/// A list's edge taken after its last item.
pub const DONE: &str = "done";

/// Bounds a definition must stay within (plan section 6).
pub const MAX_NODES: usize = 500;
pub const MAX_EDGES: usize = 2000;
pub const MAX_LOOP_DEPTH: usize = 8;
pub const MAX_ID_BYTES: usize = 64;
pub const MAX_ITERATIONS: u32 = 1000;
pub const MAX_RULES: usize = 32;
/// The most items one For each walks.
pub const MAX_ITEMS: u32 = 1000;

/// One immutable semantic revision of a workflow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub schema: u32,
    /// Increases with every applied change; runs pin the revision they use.
    #[serde(default)]
    pub revision: u64,
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    /// Stable across revisions: lowercase letters, digits, `-` and `_`.
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// The loop or list that owns this node, when it is inside one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub kind: NodeKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodeKind {
    /// Receives the request; one outgoing `next` edge.
    Start,
    /// Produces the run's result; no outgoing edge.
    Finish,
    /// An agent in `role` reports one of `outcomes` with a result.
    Agent {
        role: String,
        #[serde(default)]
        instructions: String,
        outcomes: Vec<String>,
    },
    /// A configured command; its decoder maps the run to one of `outcomes`.
    Command {
        command: String,
        outcomes: Vec<String>,
    },
    /// Evaluated by the engine: the first matching rule's outcome, else `otherwise`.
    Decision { rules: Vec<Rule>, otherwise: String },
    /// A named reviewer decides; the decision is bound to the reviewed attempt.
    Review {
        reviewer: Reviewer,
        outcomes: Vec<String>,
    },
    /// A container: `enter` starts an iteration, an edge from its body back to
    /// the loop starts the next one, and `max_iterations` bounds them.
    Loop {
        max_iterations: u32,
        #[serde(default)]
        on_exhausted: OnExhausted,
    },
    /// A container that walks an ordered list, one item an iteration. The
    /// list is the array at `field` of `input`'s latest result, snapshotted
    /// on entry; `enter` starts the body with the next item, an edge from
    /// the body back to it moves on, and `done` leaves after the last item.
    ForEach {
        input: String,
        /// A path of object keys to the array, separated by `.`.
        field: String,
        max_items: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reviewer {
    Person,
    Role { role: String },
}

/// What happens when a loop would start an iteration past its cap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnExhausted {
    /// Hold the run and ask the person how to proceed.
    #[default]
    AskPerson,
    /// Take the loop's `exit` edge.
    Exit,
}

/// `when` holds: the decision takes `outcome`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub when: Vec<Condition>,
    pub outcome: String,
}

/// A numeric field of the latest result of node `input` compared with `value`.
/// All conditions of a rule must hold; a missing or non-numeric field fails it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub input: String,
    /// A path of object keys into the result, separated by `.`.
    pub field: String,
    pub op: Op,
    pub value: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    #[serde(rename = "<")]
    Lt,
    #[serde(rename = "<=")]
    Le,
    #[serde(rename = ">")]
    Gt,
    #[serde(rename = ">=")]
    Ge,
    #[serde(rename = "==")]
    Eq,
    #[serde(rename = "!=")]
    Ne,
}

impl Op {
    pub fn holds(self, left: f64, right: f64) -> bool {
        match self {
            Op::Lt => left < right,
            Op::Le => left <= right,
            Op::Gt => left > right,
            Op::Ge => left >= right,
            Op::Eq => left == right,
            Op::Ne => left != right,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub from: String,
    pub outcome: String,
    pub to: String,
}

impl NodeKind {
    /// The outcomes this node may leave by, each needing exactly one edge.
    pub fn outcomes(&self) -> Vec<&str> {
        match self {
            NodeKind::Start => vec![NEXT],
            NodeKind::Finish => Vec::new(),
            NodeKind::Agent { outcomes, .. }
            | NodeKind::Command { outcomes, .. }
            | NodeKind::Review { outcomes, .. } => outcomes.iter().map(String::as_str).collect(),
            NodeKind::Decision { rules, otherwise } => {
                let mut all: Vec<&str> = rules.iter().map(|rule| rule.outcome.as_str()).collect();
                all.push(otherwise);
                all.sort_unstable();
                all.dedup();
                all
            }
            NodeKind::Loop { on_exhausted, .. } => match on_exhausted {
                OnExhausted::Exit => vec![ENTER, EXIT],
                OnExhausted::AskPerson => vec![ENTER],
            },
            NodeKind::ForEach { .. } => vec![ENTER, DONE],
        }
    }

    /// Loops and lists: they own a body of steps.
    pub fn contains(&self) -> bool {
        matches!(self, NodeKind::Loop { .. } | NodeKind::ForEach { .. })
    }

    /// Steps whose latest result a decision or a list may read: the steps
    /// that report, and a list's current item.
    pub fn produces(&self) -> bool {
        self.waits() || matches!(self, NodeKind::ForEach { .. })
    }

    /// Steps an executor or a person performs; the engine stops at them.
    pub fn waits(&self) -> bool {
        matches!(
            self,
            NodeKind::Agent { .. } | NodeKind::Command { .. } | NodeKind::Review { .. }
        )
    }
}

impl Definition {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn route(&self, from: &str, outcome: &str) -> Option<&str> {
        self.edges
            .iter()
            .find(|edge| edge.from == from && edge.outcome == outcome)
            .map(|edge| edge.to.as_str())
    }

    /// The loops that contain `id`, innermost first.
    pub fn loops_of(&self, id: &str) -> Vec<&str> {
        let mut chain = Vec::new();
        let mut current = self.node(id).and_then(|node| node.parent.as_deref());
        while let Some(parent) = current {
            if chain.contains(&parent) || chain.len() > MAX_LOOP_DEPTH {
                break;
            }
            chain.push(parent);
            current = self.node(parent).and_then(|node| node.parent.as_deref());
        }
        chain
    }

    /// Whether `id` is `container` or nested anywhere inside it.
    pub fn within(&self, id: &str, container: &str) -> bool {
        id == container || self.loops_of(id).contains(&container)
    }
}
