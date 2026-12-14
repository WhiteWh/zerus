use super::*;
use regex::{Regex, RegexBuilder};
use std::collections::VecDeque;

const MAX_TREE: usize = 256;
const SCAN_BYTES: usize = 4 * MAX_FILE;
const MAX_HITS: usize = 48;
const MAX_CONTEXT: usize = 3;
const MAX_LINE: usize = 640;

enum Query<'a> {
    Exact(&'a str),
    Pattern(Regex),
}

impl Query<'_> {
    fn find(&self, line: &str) -> Option<usize> {
        match self {
            Self::Exact(text) => line.find(text),
            Self::Pattern(regex) => regex.find(line).map(|found| found.start()),
        }
    }
}

fn regex(pattern: &str) -> Decision<Regex> {
    RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .map_err(|_| Refusal::InvalidRequest)
}

fn file_pattern(pattern: &str) -> Decision<Regex> {
    if pattern.is_empty() || pattern.len() > 256 || pattern.contains(['\\', ':', '\0']) {
        return Err(Refusal::InvalidRequest);
    }
    let mut expression = String::from("^");
    let mut input = pattern.chars().peekable();
    while let Some(character) = input.next() {
        match character {
            '*' if input.next_if_eq(&'*').is_some() => {
                if input.next_if_eq(&'/').is_some() {
                    expression.push_str("(?:.*/)?");
                } else {
                    expression.push_str(".*");
                }
            }
            '*' => expression.push_str("[^/]*"),
            '?' => expression.push_str("[^/]"),
            literal => expression.push_str(&regex::escape(&literal.to_string())),
        }
    }
    expression.push('$');
    regex(&expression)
}

fn clip(line: &str) -> &str {
    let mut length = line.len().min(MAX_LINE);
    while !line.is_char_boundary(length) {
        length -= 1;
    }
    &line[..length]
}

pub(super) fn run(
    request: &Request,
    root: &Root,
    folder: &str,
    deadline: Instant,
    max: usize,
) -> Decision<Value> {
    let term = required(&request.query)?;
    let context = request.context.unwrap_or(1);
    if term.is_empty() || term.len() > 512 || context > MAX_CONTEXT {
        return Err(Refusal::InvalidRequest);
    }
    let query = if request.regex.unwrap_or(false) {
        Query::Pattern(regex(term)?)
    } else {
        Query::Exact(term)
    };
    let pattern = request.pattern.as_deref().unwrap_or("*");
    let selector = file_pattern(pattern)?;
    let start = root.folder(&components(folder, true)?)?;
    let mut pending = VecDeque::from([String::from(".")]);
    let mut entries_seen = 0;
    let mut bytes = 0;
    let mut used = 0;
    let mut hits = Vec::new();
    let mut truncated = false;
    'scan: while let Some(relative) = pending.pop_front() {
        if before(deadline).is_err() || entries_seen >= MAX_TREE || bytes >= SCAN_BYTES {
            truncated = true;
            break;
        }
        let path = relative_child(folder, &relative);
        let path = if relative == "." { folder } else { &path };
        let dir = match components(path, true).and_then(|parts| root.folder(&parts)) {
            Ok(dir) => dir,
            Err(_) => {
                truncated = true;
                continue;
            }
        };
        let (mut entries, more) =
            native::entries(&dir, MAX_TREE - entries_seen).map_err(|_| Refusal::FileUnavailable)?;
        truncated |= more;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries_seen += entries.len();
        for entry in entries
            .into_iter()
            .filter(|entry| valid_component(&entry.name))
        {
            let child = relative_child(&relative, &entry.name);
            let logical = relative_child(folder, &child);
            if components(&logical, false).is_err() {
                truncated = true;
                continue;
            }
            if entry.directory {
                pending.push_back(child);
                continue;
            }
            let selected = if pattern.contains('/') {
                child.as_str()
            } else {
                entry.name.as_str()
            };
            if !selector.is_match(selected) {
                continue;
            }
            if before(deadline).is_err() || bytes >= SCAN_BYTES {
                truncated = true;
                break 'scan;
            }
            let observed = match snapshot(
                &dir,
                &entry.name,
                Access::Read,
                MAX_FILE.min(SCAN_BYTES - bytes),
            ) {
                Ok(observed) => observed,
                Err(_) => {
                    truncated = true;
                    continue;
                }
            };
            bytes += observed.data.len();
            let Ok(text) = std::str::from_utf8(&observed.data) else {
                continue;
            };
            let lines: Vec<_> = text.lines().collect();
            for (index, line) in lines.iter().enumerate() {
                if before(deadline).is_err() {
                    truncated = true;
                    break 'scan;
                }
                let Some(column) = query.find(line) else {
                    continue;
                };
                let row = json!({"path":logical,"line":index+1,"byte_column":column+1,"text":clip(line),
                    "before":lines[index.saturating_sub(context)..index].iter().map(|line| clip(line)).collect::<Vec<_>>(),
                    "after":lines[index+1..(index+1+context).min(lines.len())].iter().map(|line| clip(line)).collect::<Vec<_>>()
                });
                if hits.len() == MAX_HITS || !push_bounded(&mut hits, &mut used, row, max) {
                    truncated = true;
                    break 'scan;
                }
            }
            root.check(&dir)?;
        }
        if more {
            break;
        }
    }
    root.check(&start)?;
    Ok(json!({"root":request.root,"path":folder,"matches":hits,"truncated":truncated}))
}
