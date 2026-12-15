//! Codex's numbered startup menus and Kimi's bounded startup panels.
//! Normalize only their option prefixes. The list, key bindings, fingerprint
//! and checks before each key are shared with Claude.
use super::{claude, key_hint, Frame, FrameOption, Kind};

pub(super) fn parse(agent: &str, screen: &str) -> Option<Frame> {
    let mut rows = claude::rows(screen)?;
    let kimi = agent == "kimi";
    if kimi {
        if !claude::rule(&rows.pop()?) {
            return None;
        }
        let top = rows.iter().rposition(|row| claude::rule(row))?;
        rows.drain(..=top);
    }
    let start = rows.iter().position(|row| !row.is_empty())?;
    rows.drain(..start);
    trim_bottom(&mut rows);
    let title = rows.first()?.trim().to_owned();
    if rows.iter().any(|row| {
        let text = row.trim();
        text.ends_with(['…', '⋯'])
            || text.ends_with("...")
            || text.starts_with("←→ ")
            || text.starts_with("Enlarge terminal to review sources")
            || claude::count(text)
            || claude::rule(text)
            || claude::dashed_rule(text)
    }) {
        return None;
    }
    // A Kimi hint may instead be immediately below the title.
    let mut hint = None;
    if kimi {
        if let Some(at) = (1..rows.len()).find(|&at| !rows[at].is_empty()) {
            let text = rows[at].trim();
            if text.starts_with(['↑', '↓', '↵']) || text.to_ascii_lowercase().starts_with("enter ")
            {
                hint = Some(key_hint::parse(text)?);
                rows.remove(at);
            }
        }
    }
    if let Some((at, bottom)) = claude::hint_suffix(&rows, 1, rows.len().checked_sub(1)?) {
        if hint.is_some() {
            return None;
        }
        hint = Some(bottom);
        rows.truncate(at);
        trim_bottom(&mut rows);
    }
    let cursor = if kimi {
        &["❯ ", "▶ ", "→ "][..]
    } else {
        &["› "][..]
    };
    let mut marked = None;
    for (at, row) in rows.iter_mut().enumerate() {
        let text = row.trim_start();
        if text.is_empty() {
            continue;
        }
        let indent = claude::column(row);
        let label = cursor.iter().find_map(|prefix| text.strip_prefix(prefix));
        // A leading triangle on Kimi's title is decoration.
        if at == 0 && kimi && text.starts_with("▶ ") {
            continue;
        }
        if label.is_some() {
            if at == 0 || marked.replace(at).is_some() || (!kimi && ![0, 2, 7].contains(&indent)) {
                return None;
            }
        } else if text.starts_with(['❯', '›', '▶', '→', '↑', '↓', '↵', '•'])
            || (text.starts_with('>') && !(at == 0 && text.starts_with(">_ OpenAI Codex (v")))
            || text.to_ascii_lowercase().starts_with("enter ")
        {
            return None;
        }
        let contents = label.unwrap_or(text);
        let numbered = contents
            .strip_prefix('[')
            .and_then(|line| line.split_once("] "))
            .filter(|(digits, _)| {
                kimi && (1..=2).contains(&digits.len())
                    && digits.bytes().all(|c| c.is_ascii_digit())
            });
        if let Some((digits, rest)) = numbered {
            *row = format!(
                "{}{}{digits}. {rest}",
                " ".repeat(indent),
                if label.is_some() { "❯ " } else { "" }
            );
        } else if let Some(label) = label {
            *row = format!("{}❯ {label}", " ".repeat(indent));
        }
    }
    let marked = marked?;
    let end = rows.len() - 1;
    let list = if claude::numbered(&rows[marked]).is_some() {
        claude::list(&rows, marked, end, hint.is_some())?
    } else if kimi {
        kimi_options(&rows, marked, end)?
    } else {
        return None;
    };
    if !(2..=30).contains(&list.options.len())
        || list.first == 0
        || rows[..list.first]
            .iter()
            .any(|row| claude::numbered(row).is_some())
        || (!kimi && !list.footer.is_empty())
    {
        return None;
    }
    let mut body: Vec<_> = rows[1..list.first]
        .iter()
        .skip_while(|row| row.is_empty())
        .map(|row| row.trim().to_owned())
        .collect();
    trim_bottom(&mut body);
    body.extend(list.footer);
    Some(Frame {
        kind: Kind::Choice,
        title,
        body,
        multi: list.dashed
            || hint
                .as_ref()
                .is_some_and(|hint| hint.action("space").is_some())
            || list
                .options
                .iter()
                .any(|option| claude::state(&option.label)),
        editor: hint
            .as_ref()
            .is_some_and(|hint| hint.edits() || hint.action("tab").is_some()),
        sectioned: list.sectioned,
        complete: true,
        selected: Some(list.selected?),
        options: list.options,
        hint,
        hint_row: None,
        fingerprint: String::new(),
    })
}

fn trim_bottom(rows: &mut Vec<String>) {
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
}

/// Kimi 2.1 separates choices with blank rows and aligns descriptions
/// with labels. In the compact layout each aligned row is a choice.
fn kimi_options(rows: &[String], marked: usize, end: usize) -> Option<claude::List> {
    let column = claude::column(&rows[marked]) + 2;
    let mut first = end;
    while first > 0 {
        let prior = &rows[first - 1];
        if !prior.is_empty() && first - 1 != marked && claude::column(prior) < column {
            break;
        }
        first -= 1;
    }
    while rows[first].is_empty() {
        first += 1;
    }
    if first > marked {
        return None;
    }
    if !rows[first..].iter().any(String::is_empty) {
        return claude::list(rows, marked, end, false);
    }
    let mut options = Vec::new();
    let mut selected = None;
    for block in rows[first..]
        .split(String::is_empty)
        .filter(|block| !block.is_empty())
    {
        let (head, rest) = block.split_first()?;
        if claude::marker(head) {
            selected = Some(options.len());
        } else if claude::column(head) != column {
            return None;
        }
        if rest.iter().any(|row| claude::column(row) < column) {
            return None;
        }
        options.push(FrameOption {
            label: head.trim().trim_start_matches("❯ ").to_owned(),
            description: rest.iter().map(|row| row.trim().to_owned()).collect(),
        });
    }
    Some(claude::List {
        first,
        options,
        selected,
        dashed: false,
        sectioned: false,
        footer: Vec::new(),
    })
}
