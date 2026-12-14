//! The pure transition function. The owner's service persists the returned
//! state and reserves the next step's effect before dispatching it; preview
//! calls the same functions with sample reports and dispatches nothing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{self, Condition, Definition, NodeKind, OnExhausted};
use crate::problem::{code, Problem};

/// What a run is doing between transitions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunState {
    /// The definition revision the run is pinned to.
    pub revision: u64,
    /// The step the run waits at, or holds at, or finished at.
    pub at: String,
    pub status: Status,
    /// The current iteration of each active loop frame, and the current
    /// item (from 1) of each active list. Entering a loop or a list from
    /// outside starts at 1 and clears the frames nested inside it.
    #[serde(default)]
    pub iterations: BTreeMap<String, u32>,
    /// The list each active For each walks, as it was on entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items: BTreeMap<String, Vec<Value>>,
    /// The latest result each step reported, for decisions and inputs.
    #[serde(default)]
    pub results: BTreeMap<String, Value>,
    /// Every arrival at a step counts as a new visit.
    #[serde(default)]
    pub visits: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Waiting,
    /// A loop ran out of iterations, or a list is longer than its limit:
    /// the person decides.
    Held,
    Finished,
    /// The person stopped the run before it finished.
    Stopped,
}

/// The step a transition stopped at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "next", rename_all = "snake_case")]
pub enum Next {
    /// An executor or a person performs `node`; its visit is `visit`.
    Wait {
        node: String,
        visit: u64,
    },
    /// Loop `node` would pass its cap: the person decides how to go on.
    AskPerson {
        node: String,
        reason: String,
    },
    Finished {
        node: String,
    },
    /// The person stopped the run while it stood at `node`.
    Stopped {
        node: String,
    },
}

/// The outcome a waiting step reported.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub node: String,
    pub outcome: String,
    #[serde(default)]
    pub result: Value,
}

/// Engine-evaluated steps a single transition may pass before it stops.
/// A valid graph never needs more; a malformed one cannot spin.
fn step_budget(def: &Definition) -> usize {
    def.nodes.len().saturating_mul(4).max(16)
}

/// Starts a run of a valid definition: from Start to the first waiting step.
pub fn start(def: &Definition) -> Result<(RunState, Next), Problem> {
    let start = def
        .nodes
        .iter()
        .find(|node| matches!(node.kind, NodeKind::Start))
        .ok_or_else(|| Problem::new(code::START, "A workflow has exactly one Start."))?;
    let mut state = RunState {
        revision: def.revision,
        ..RunState::default()
    };
    let target = route(def, &start.id, model::NEXT)?;
    let next = settle(def, &mut state, &start.id.clone(), target)?;
    Ok((state, next))
}

/// Applies `report` from the step the run waits at and moves to the next
/// waiting step. A report for another step, a held or finished run, or an
/// undeclared outcome changes nothing.
pub fn advance(
    def: &Definition,
    state: &RunState,
    report: &Report,
) -> Result<(RunState, Next), Problem> {
    if state.status != Status::Waiting || state.at != report.node {
        return Err(
            Problem::new(code::NOT_WAITING, "The run does not wait for this step.")
                .at(&report.node),
        );
    }
    let node = def.node(&report.node).ok_or_else(|| {
        Problem::new(code::UNKNOWN_NODE, "The step is not in this revision.").at(&report.node)
    })?;
    if !node.kind.waits() || !node.kind.outcomes().contains(&report.outcome.as_str()) {
        return Err(Problem::new(
            code::OUTCOME,
            format!("This step has no outcome {}.", report.outcome),
        )
        .at(&report.node));
    }
    let mut next_state = state.clone();
    next_state
        .results
        .insert(report.node.clone(), report.result.clone());
    let target = route(def, &report.node, &report.outcome)?;
    let next = settle(def, &mut next_state, &report.node, target)?;
    Ok((next_state, next))
}

/// Goes on from a held loop or list the way the person chose: a loop starts
/// a fresh round of its iterations, a list too long for its limit walks its
/// first `max_items` items.
pub fn resume(def: &Definition, state: &RunState) -> Result<(RunState, Next), Problem> {
    if state.status != Status::Held {
        return Err(Problem::new(code::NOT_WAITING, "The run is not held.").at(&state.at));
    }
    let node = def.node(&state.at).ok_or_else(|| {
        Problem::new(code::UNKNOWN_NODE, "The step is not in this revision.").at(&state.at)
    })?;
    let mut next = state.clone();
    next.status = Status::Waiting;
    let at = state.at.clone();
    clear_inner(def, &mut next, &at);
    match &node.kind {
        NodeKind::Loop { .. } => {
            next.iterations.insert(at.clone(), 1);
        }
        NodeKind::ForEach {
            input,
            field,
            max_items,
        } => {
            let mut list = list_of(&next.results, input, field);
            list.truncate(*max_items as usize);
            if list.is_empty() {
                let target = route(def, &at, model::DONE)?.to_owned();
                let moved = settle(def, &mut next, &at, &target)?;
                return Ok((next, moved));
            }
            enter_item(&mut next, &at, list, 1);
        }
        _ => {
            return Err(
                Problem::new(code::NOT_WAITING, "Only a loop or a list holds a run.").at(&at),
            );
        }
    }
    let target = route(def, &at, model::ENTER)?.to_owned();
    let moved = settle(def, &mut next, &at, &target)?;
    Ok((next, moved))
}

/// Ends a run that has not finished, where it stands. Nothing else changes.
pub fn stop(state: &RunState) -> Result<(RunState, Next), Problem> {
    if matches!(state.status, Status::Finished | Status::Stopped) {
        return Err(Problem::new(code::NOT_WAITING, "The run has already ended.").at(&state.at));
    }
    let mut next = state.clone();
    next.status = Status::Stopped;
    Ok((next.clone(), Next::Stopped { node: next.at }))
}

/// Moves a waiting or held run to `def`, a later revision of its workflow,
/// so a step not reached yet can change while the run goes on. The step the
/// run stands at and every loop frame it is inside must keep their kind and
/// nesting; results of steps the new revision drops are left behind.
pub fn rebase(def: &Definition, state: &RunState) -> Result<RunState, Vec<Problem>> {
    let problems = crate::validate(def);
    if !problems.is_empty() {
        return Err(problems);
    }
    let refuse = |message: String| Err(vec![Problem::new(code::REBASE, message).at(&state.at)]);
    if matches!(state.status, Status::Finished | Status::Stopped) {
        return refuse("A run that ended stays on its revision.".into());
    }
    if def.revision <= state.revision {
        return refuse(format!(
            "Revision {} is not newer than the run's {}.",
            def.revision, state.revision
        ));
    }
    let Some(node) = def.node(&state.at) else {
        return refuse(format!(
            "The new revision has no step {}, where the run stands.",
            state.at
        ));
    };
    let stands = match state.status {
        Status::Waiting => node.kind.waits(),
        Status::Held => node.kind.contains(),
        Status::Finished | Status::Stopped => false,
    };
    if !stands {
        return refuse(format!(
            "Step {} is no longer a step the run can stand at.",
            state.at
        ));
    }
    let mut frames: Vec<&str> = def.loops_of(&state.at);
    if state.status == Status::Held {
        frames.insert(0, state.at.as_str());
    }
    let active: Vec<&str> = state.iterations.keys().map(String::as_str).collect();
    for frame in &active {
        if !frames.contains(frame) {
            return refuse(format!(
                "Loop {frame} no longer contains step {}.",
                state.at
            ));
        }
    }
    let mut next = state.clone();
    next.revision = def.revision;
    next.results.retain(|id, _| def.node(id).is_some());
    next.items.retain(|id, _| def.node(id).is_some());
    Ok(next)
}

fn route<'a>(def: &'a Definition, from: &str, outcome: &str) -> Result<&'a str, Problem> {
    def.route(from, outcome).ok_or_else(|| {
        Problem::new(
            code::OUTCOME_ROUTE,
            format!("Outcome {outcome} goes nowhere."),
        )
        .at(from)
    })
}

/// Follows engine-evaluated steps (decisions, loop entries and returns) from
/// `from` to `target` until a step waits, the run finishes or a loop holds.
fn settle(
    def: &Definition,
    state: &mut RunState,
    from: &str,
    target: &str,
) -> Result<Next, Problem> {
    let mut from = from.to_owned();
    let mut target = target.to_owned();
    for _ in 0..step_budget(def) {
        let node = def.node(&target).ok_or_else(|| {
            Problem::new(code::UNKNOWN_NODE, "A connection names a missing step.").at(&from)
        })?;
        // Leaving a loop by any edge ends its frame.
        let leaving: Vec<String> = state
            .iterations
            .keys()
            .filter(|id| def.within(&from, id) && !def.within(&target, id))
            .cloned()
            .collect();
        for id in leaving {
            state.iterations.remove(&id);
            state.items.remove(&id);
        }
        match &node.kind {
            NodeKind::Finish => {
                state.at = target.clone();
                state.status = Status::Finished;
                state.visits += 1;
                return Ok(Next::Finished { node: target });
            }
            NodeKind::Start => {
                return Err(Problem::new(code::START, "A connection returns to Start.").at(&from));
            }
            kind if kind.waits() => {
                state.at = target.clone();
                state.status = Status::Waiting;
                state.visits += 1;
                return Ok(Next::Wait {
                    node: target,
                    visit: state.visits,
                });
            }
            NodeKind::Decision { rules, otherwise } => {
                let outcome = rules
                    .iter()
                    .find(|rule| {
                        rule.when
                            .iter()
                            .all(|condition| holds(condition, &state.results))
                    })
                    .map_or(otherwise.as_str(), |rule| rule.outcome.as_str());
                from = target.clone();
                target = route(def, &from, outcome)?.to_owned();
            }
            NodeKind::Loop {
                max_iterations,
                on_exhausted,
            } => {
                let returning = from != target && def.within(&from, &target);
                let iteration = if returning {
                    state.iterations.get(&target).copied().unwrap_or(0) + 1
                } else {
                    // A fresh frame: nested loops restart within this iteration.
                    state
                        .iterations
                        .retain(|id, _| !def.within(id, &target) || *id == target);
                    1
                };
                if iteration > *max_iterations {
                    state.iterations.remove(&target);
                    match on_exhausted {
                        OnExhausted::Exit => {
                            from = target.clone();
                            target = route(def, &from, model::EXIT)?.to_owned();
                            continue;
                        }
                        OnExhausted::AskPerson => {
                            state.at = target.clone();
                            state.status = Status::Held;
                            return Ok(Next::AskPerson {
                                node: target,
                                reason: format!("The loop used all {max_iterations} iterations."),
                            });
                        }
                    }
                }
                state.iterations.insert(target.clone(), iteration);
                // Steps inside this loop restart within the new iteration.
                clear_inner(def, state, &target);
                from = target.clone();
                target = route(def, &from, model::ENTER)?.to_owned();
            }
            NodeKind::ForEach {
                input,
                field,
                max_items,
            } => {
                let returning = from != target && def.within(&from, &target);
                let (list, cursor) = if returning {
                    let list = state.items.get(&target).cloned().unwrap_or_default();
                    (
                        list,
                        state.iterations.get(&target).copied().unwrap_or(0) + 1,
                    )
                } else {
                    state
                        .iterations
                        .retain(|id, _| !def.within(id, &target) || *id == target);
                    let list = list_of(&state.results, input, field);
                    if list.len() > *max_items as usize {
                        state.at = target.clone();
                        state.status = Status::Held;
                        return Ok(Next::AskPerson {
                            reason: format!(
                                "The list has {} items, more than its limit of {max_items}.",
                                list.len()
                            ),
                            node: target,
                        });
                    }
                    (list, 1)
                };
                clear_inner(def, state, &target);
                if cursor as usize > list.len() {
                    // After the last item the frame ends and the list is done.
                    state.iterations.remove(&target);
                    state.items.remove(&target);
                    from = target.clone();
                    target = route(def, &from, model::DONE)?.to_owned();
                    continue;
                }
                enter_item(state, &target, list, cursor);
                from = target.clone();
                target = route(def, &from, model::ENTER)?.to_owned();
            }
            _ => unreachable!("every node kind is handled above"),
        }
    }
    Err(Problem::new(
        code::RUNAWAY,
        "Decisions and loops keep routing without reaching a step that waits.",
    )
    .at(&target))
}

/// The frames nested inside `container` end: a new iteration or item
/// starts them afresh.
fn clear_inner(def: &Definition, state: &mut RunState, container: &str) {
    let inner: Vec<String> = state
        .iterations
        .keys()
        .chain(state.items.keys())
        .filter(|id| id.as_str() != container && def.within(id, container))
        .cloned()
        .collect();
    for id in inner {
        state.iterations.remove(&id);
        state.items.remove(&id);
    }
}

/// Item `cursor` (from 1) of `list` becomes the list's current result, so
/// steps and decisions read it as `<list>.item`.
fn enter_item(state: &mut RunState, list_id: &str, list: Vec<Value>, cursor: u32) {
    let item = list
        .get(cursor as usize - 1)
        .cloned()
        .unwrap_or(Value::Null);
    state.results.insert(
        list_id.to_owned(),
        serde_json::json!({"item": item, "index": cursor, "count": list.len()}),
    );
    state.iterations.insert(list_id.to_owned(), cursor);
    state.items.insert(list_id.to_owned(), list);
}

/// The value at the dotted `field` of `input`'s latest result.
fn lookup<'a>(results: &'a BTreeMap<String, Value>, input: &str, field: &str) -> Option<&'a Value> {
    let mut value = results.get(input)?;
    for key in field.split('.') {
        value = value.get(key)?;
    }
    Some(value)
}

/// The array a list walks; anything else is an empty list.
fn list_of(results: &BTreeMap<String, Value>, input: &str, field: &str) -> Vec<Value> {
    lookup(results, input, field)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn holds(condition: &Condition, results: &BTreeMap<String, Value>) -> bool {
    lookup(results, &condition.input, &condition.field)
        .and_then(Value::as_f64)
        .is_some_and(|number| condition.op.holds(number, condition.value))
}
