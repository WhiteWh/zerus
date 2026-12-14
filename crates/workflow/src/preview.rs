//! Preview: the same transitions on sample outcomes. Nothing here can call a
//! provider or run a command; the function only computes states.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Definition;
use crate::problem::Problem;
use crate::step::{advance, start, Next, Report};
use crate::validate::validate;

/// The most samples one preview walks.
pub const MAX_SAMPLES: usize = 1000;

/// An example outcome for the next waiting step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub node: String,
    pub outcome: String,
    #[serde(default)]
    pub result: Value,
}

/// Where the run stood after one transition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewStep {
    pub next: Next,
    /// Loop counters at that point, innermost frames included.
    pub iterations: BTreeMap<String, u32>,
}

/// Walks `samples` from Start. Stops at Finish, at a held loop, when the
/// samples run out, or at the first sample that is not for the waiting step.
pub fn preview(def: &Definition, samples: &[Sample]) -> Result<Vec<PreviewStep>, Vec<Problem>> {
    let problems = validate(def);
    if !problems.is_empty() {
        return Err(problems);
    }
    let (mut state, mut next) = start(def).map_err(|problem| vec![problem])?;
    let mut steps = vec![PreviewStep {
        next: next.clone(),
        iterations: state.iterations.clone(),
    }];
    for sample in samples.iter().take(MAX_SAMPLES) {
        let Next::Wait { node, .. } = &next else {
            break;
        };
        if *node != sample.node {
            break;
        }
        let report = Report {
            node: sample.node.clone(),
            outcome: sample.outcome.clone(),
            result: sample.result.clone(),
        };
        (state, next) = advance(def, &state, &report).map_err(|problem| vec![problem])?;
        steps.push(PreviewStep {
            next: next.clone(),
            iterations: state.iterations.clone(),
        });
    }
    Ok(steps)
}
