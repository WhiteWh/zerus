//! Validation on apply. Every problem names its node so the editor can show
//! it there; an empty list means the definition may be attached.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::model::{self, Definition, NodeKind, OnExhausted};
use crate::problem::{code, Problem};

pub fn validate(def: &Definition) -> Vec<Problem> {
    let mut problems = Vec::new();
    if def.schema != model::SCHEMA {
        problems.push(Problem::new(
            code::SCHEMA,
            format!("Workflow schema {} is not supported.", def.schema),
        ));
        return problems;
    }
    if def.nodes.len() > model::MAX_NODES || def.edges.len() > model::MAX_EDGES {
        problems.push(Problem::new(
            code::LIMIT,
            format!(
                "A workflow holds at most {} steps and {} connections.",
                model::MAX_NODES,
                model::MAX_EDGES
            ),
        ));
        return problems;
    }
    let mut ids = BTreeSet::new();
    for node in &def.nodes {
        if !valid_id(&node.id) {
            problems.push(
                Problem::new(
                    code::BAD_ID,
                    "A step ID uses lowercase letters, digits, - and _ (at most 64).",
                )
                .at(&node.id),
            );
        }
        if !ids.insert(node.id.as_str()) {
            problems
                .push(Problem::new(code::DUPLICATE_ID, "Two steps share this ID.").at(&node.id));
        }
    }
    if !problems.is_empty() {
        return problems;
    }

    let starts: Vec<&str> = kinds(def, |kind| matches!(kind, NodeKind::Start));
    if starts.len() != 1 {
        problems.push(Problem::new(
            code::START,
            "A workflow has exactly one Start.",
        ));
    }
    if kinds(def, |kind| matches!(kind, NodeKind::Finish)).is_empty() {
        problems.push(Problem::new(code::FINISH, "A workflow needs a Finish."));
    }

    parents(def, &mut problems);
    for edge in &def.edges {
        for end in [&edge.from, &edge.to] {
            if def.node(end).is_none() {
                problems.push(Problem::new(
                    code::UNKNOWN_NODE,
                    format!("A connection names the missing step {end}."),
                ));
            }
        }
    }
    if !problems.is_empty() {
        return problems;
    }

    for node in &def.nodes {
        node_rules(def, node, &mut problems);
    }
    for edge in &def.edges {
        loop_edge(def, edge, &mut problems);
    }
    if problems.is_empty() {
        if let Some(start) = starts.first() {
            reachability(def, start, &mut problems);
        }
    }
    problems
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= model::MAX_ID_BYTES
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
}

fn kinds(def: &Definition, pick: impl Fn(&NodeKind) -> bool) -> Vec<&str> {
    def.nodes
        .iter()
        .filter(|node| pick(&node.kind))
        .map(|node| node.id.as_str())
        .collect()
}

fn parents(def: &Definition, problems: &mut Vec<Problem>) {
    for node in &def.nodes {
        let Some(parent) = &node.parent else { continue };
        if !def
            .node(parent)
            .is_some_and(|parent| parent.kind.contains())
        {
            problems.push(
                Problem::new(code::PARENT, "A step can only be inside a loop or a list.")
                    .at(&node.id),
            );
            continue;
        }
        if matches!(node.kind, NodeKind::Start | NodeKind::Finish) {
            problems.push(
                Problem::new(code::PARENT, "Start and Finish stay outside loops.").at(&node.id),
            );
        }
        // Walk the chain: a cycle or one deeper than the bound is refused.
        let mut seen = vec![node.id.as_str()];
        let mut current = Some(parent.as_str());
        while let Some(id) = current {
            if seen.contains(&id) || seen.len() > model::MAX_LOOP_DEPTH {
                problems.push(
                    Problem::new(
                        code::PARENT,
                        format!(
                            "Loops nest at most {} deep and never inside themselves.",
                            model::MAX_LOOP_DEPTH
                        ),
                    )
                    .at(&node.id),
                );
                break;
            }
            seen.push(id);
            current = def.node(id).and_then(|node| node.parent.as_deref());
        }
    }
}

fn node_rules(def: &Definition, node: &model::Node, problems: &mut Vec<Problem>) {
    let declared = node.kind.outcomes();
    let mut routes: BTreeMap<&str, usize> = BTreeMap::new();
    for edge in def.edges.iter().filter(|edge| edge.from == node.id) {
        *routes.entry(edge.outcome.as_str()).or_default() += 1;
        if !declared.contains(&edge.outcome.as_str()) {
            problems.push(
                Problem::new(
                    code::OUTCOME_ROUTE,
                    format!("This step has no outcome {} to connect.", edge.outcome),
                )
                .at(&node.id),
            );
        }
    }
    for outcome in &declared {
        match routes.get(outcome).copied().unwrap_or(0) {
            1 => {}
            0 => problems.push(
                Problem::new(
                    code::OUTCOME_ROUTE,
                    format!("Outcome {outcome} goes nowhere."),
                )
                .at(&node.id),
            ),
            _ => problems.push(
                Problem::new(
                    code::OUTCOME_ROUTE,
                    format!("Outcome {outcome} has more than one destination."),
                )
                .at(&node.id),
            ),
        }
    }
    match &node.kind {
        NodeKind::Agent { outcomes, .. }
        | NodeKind::Command { outcomes, .. }
        | NodeKind::Review { outcomes, .. } => {
            let unique: BTreeSet<&String> = outcomes.iter().collect();
            if outcomes.is_empty()
                || unique.len() != outcomes.len()
                || outcomes.iter().any(|o| !valid_id(o))
            {
                problems.push(
                    Problem::new(
                        code::OUTCOME_ROUTE,
                        "A step lists distinct outcomes named like IDs.",
                    )
                    .at(&node.id),
                );
            }
        }
        NodeKind::Decision { rules, otherwise } => {
            if rules.len() > model::MAX_RULES || !valid_id(otherwise) {
                problems.push(
                    Problem::new(
                        code::DECISION,
                        format!(
                            "A decision has at most {} rules and an otherwise outcome.",
                            model::MAX_RULES
                        ),
                    )
                    .at(&node.id),
                );
            }
            for rule in rules {
                if rule.when.is_empty() || !valid_id(&rule.outcome) {
                    problems.push(
                        Problem::new(code::DECISION, "Each rule has conditions and an outcome.")
                            .at(&node.id),
                    );
                }
                for condition in &rule.when {
                    let producer = def
                        .node(&condition.input)
                        .map(|input| input.kind.produces());
                    if producer != Some(true)
                        || condition.field.is_empty()
                        || !condition.value.is_finite()
                    {
                        problems.push(
                            Problem::new(
                                code::DECISION,
                                format!("A condition reads a field of a step that reports results, not {}.", condition.input),
                            )
                            .at(&node.id),
                        );
                    }
                }
            }
        }
        NodeKind::Loop {
            max_iterations,
            on_exhausted,
        } => {
            if !(1..=model::MAX_ITERATIONS).contains(max_iterations) {
                problems.push(
                    Problem::new(
                        code::LOOP,
                        format!("A loop runs 1 to {} iterations.", model::MAX_ITERATIONS),
                    )
                    .at(&node.id),
                );
            }
            enters_its_body(def, node, problems);
            if *on_exhausted == OnExhausted::Exit {
                leaves_outside(def, node, model::EXIT, problems);
            }
        }
        NodeKind::ForEach {
            input,
            field,
            max_items,
        } => {
            if !(1..=model::MAX_ITEMS).contains(max_items) {
                problems.push(
                    Problem::new(
                        code::LOOP,
                        format!("A list walks 1 to {} items.", model::MAX_ITEMS),
                    )
                    .at(&node.id),
                );
            }
            let producer = def.node(input).map(|input| input.kind.produces());
            if producer != Some(true) || field.is_empty() || def.within(input, &node.id) {
                problems.push(
                    Problem::new(
                        code::LOOP,
                        "A list reads a field of a step before it that reports results.",
                    )
                    .at(&node.id),
                );
            }
            enters_its_body(def, node, problems);
            leaves_outside(def, node, model::DONE, problems);
        }
        NodeKind::Start | NodeKind::Finish => {}
    }
}

/// A loop or list's `enter` goes to a step of its own body.
fn enters_its_body(def: &Definition, node: &model::Node, problems: &mut Vec<Problem>) {
    if let Some(first) = def.route(&node.id, model::ENTER) {
        if def.node(first).and_then(|first| first.parent.as_deref()) != Some(node.id.as_str()) {
            problems.push(
                Problem::new(code::LOOP_EDGE, "A loop enters a step of its own body.").at(&node.id),
            );
        }
    }
}

/// A loop or list leaves by `outcome` to a step outside it.
fn leaves_outside(
    def: &Definition,
    node: &model::Node,
    outcome: &str,
    problems: &mut Vec<Problem>,
) {
    if let Some(after) = def.route(&node.id, outcome) {
        if def.within(after, &node.id) {
            problems.push(
                Problem::new(code::LOOP_EDGE, "A loop exits to a step outside it.").at(&node.id),
            );
        }
    }
}

/// A connection into a loop's body comes from inside that loop: the loop's
/// own `enter`, a body step, or a return to the loop itself.
fn loop_edge(def: &Definition, edge: &model::Edge, problems: &mut Vec<Problem>) {
    for container in def.loops_of(&edge.to) {
        if !def.within(&edge.from, container) {
            problems.push(
                Problem::new(
                    code::LOOP_EDGE,
                    format!("Only loop {container} itself enters its body."),
                )
                .at(&edge.from),
            );
        }
    }
}

fn reachability(def: &Definition, start: &str, problems: &mut Vec<Problem>) {
    let forward = walk(def, start, |edge| (&edge.from, &edge.to));
    for node in &def.nodes {
        if !forward.contains(node.id.as_str()) {
            problems.push(
                Problem::new(code::UNREACHABLE, "No path from Start reaches this step.")
                    .at(&node.id),
            );
        }
    }
    let mut backward = BTreeSet::new();
    for finish in kinds(def, |kind| matches!(kind, NodeKind::Finish)) {
        backward.extend(walk(def, finish, |edge| (&edge.to, &edge.from)));
    }
    for node in &def.nodes {
        if forward.contains(node.id.as_str()) && !backward.contains(node.id.as_str()) {
            problems.push(
                Problem::new(code::NO_EXIT, "No path from this step reaches a Finish.")
                    .at(&node.id),
            );
        }
    }
}

fn walk<'a>(
    def: &'a Definition,
    from: &'a str,
    direction: impl Fn(&'a model::Edge) -> (&'a String, &'a String),
) -> BTreeSet<&'a str> {
    let mut seen = BTreeSet::from([from]);
    let mut queue = VecDeque::from([from]);
    while let Some(id) = queue.pop_front() {
        for edge in &def.edges {
            let (near, far) = direction(edge);
            if near == id && seen.insert(far.as_str()) {
                queue.push_back(far.as_str());
            }
        }
    }
    seen
}
