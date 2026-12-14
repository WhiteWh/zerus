//! Session Workflow: the versioned graph a person attaches to one chat, its
//! validation, and the pure transition function that decides the next step.
//!
//! Design: `docs/superpowers/specs/2026-12-14-session-workflow-design.md`. This crate
//! has no I/O: the owning computer's service persists runs and dispatches
//! effects, and the desktop's preview runs the same transitions on sample
//! outcomes with no executor at all.

pub mod model;
pub mod preview;
pub mod problem;
pub mod step;
pub mod validate;

pub use model::{Condition, Definition, Edge, Node, NodeKind, OnExhausted, Op, Reviewer, Rule};
pub use preview::{preview, PreviewStep, Sample};
pub use problem::Problem;
pub use step::{advance, rebase, resume, start, stop, Next, Report, RunState};
pub use validate::validate;
