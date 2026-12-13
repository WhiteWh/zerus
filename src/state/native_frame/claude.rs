//! Claude Code's layout. A prompt is the bottom panel of the pane: it ends
//! the screen, and the nearest boundary row above its options closes off the
//! transcript.
use super::{Frame, FrameOption, Kind};
use crate::state::key_hint::{self, Hint};
use crate::state::kimi_tui_choice::PLAIN_SCREEN_LIMIT;

/// The characters Claude Code draws a rule with, and those it draws a dashed
/// separator with: a separator divides sections inside one panel.
const RULES: [char; 4] = ['─', '▔', '═', '━'];
const DASHES: [char; 3] = ['╌', '╍', '┄'];
/// The shortest run of line-drawing characters that draws a rule.
const RULE_LENGTH: usize = 20;

/// The screen's rows: trailing whitespace removed, trailing blank rows
/// dropped. A screen over the capture bound, or with a control character
/// other than tab, is not read.
pub(super) fn rows(screen: &str) -> Option<Vec<String>> {
    if screen.len() > PLAIN_SCREEN_LIMIT {
        return None;
    }
    let mut rows = Vec::new();
    for row in screen.split('\n') {
        let row = row.strip_suffix('\r').unwrap_or(row);
        if row.chars().any(|character| character.is_control() && character != '\t') {
            return None;
        }
        rows.push(row.trim_end().to_owned());
    }
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    Some(rows)
}

/// A boundary row begins and ends with one line-drawing character, in a run
/// long enough that a label printed inside the rule still leaves it one.
pub(super) fn rule(row: &str) -> bool {
    lined(row, &RULES)
}

/// A dashed separator: drawn like a rule, but it divides sections inside one
/// panel and is no boundary.
pub(super) fn dashed_rule(row: &str) -> bool {
    lined(row, &DASHES)
}

fn lined(row: &str, characters: &[char]) -> bool {
    let row = row.trim();
    let Some(first) = row.chars().next() else { return false };
    let run = row.chars().take_while(|character| *character == first).count();
    characters.contains(&first) && run >= RULE_LENGTH && row.ends_with(first)
}

/// Claude Code's welcome header.
pub(super) fn header(row: &str) -> bool {
    let Some(version) = row.trim().strip_prefix("Welcome to Claude Code v") else {
        return false;
    };
    let (mut digits, mut groups) = (0, 0);
    for character in version.chars() {
        if character.is_ascii_digit() {
            digits += 1;
        } else if character == '.' && digits > 0 {
            groups += 1;
            digits = 0;
        } else {
            return digits > 0 && groups == 2;
        }
    }
    digits > 0 && groups == 2
}

/// Artwork: dots, stars and shade blocks, and nothing else.
pub(super) fn decoration(row: &str) -> bool {
    !row.trim().is_empty() && row.chars().all(|character| " .*█▓▒░▄▖▗".contains(character))
}

/// A marker row: Claude's marker, a plain space, and a label. The composer
/// follows its marker with a non-breaking space and is no marker row.
pub(super) fn marker(row: &str) -> bool {
    row.trim_start().strip_prefix("❯ ").is_some_and(|label| !label.trim().is_empty())
}

/// An option row of a numbered list: its number and its label. Whitespace
/// parts them, so a text that begins with a decimal (`2.5 GHz`) is no number.
pub(super) fn numbered(row: &str) -> Option<(usize, &str)> {
    let row = row.trim();
    let row = row.strip_prefix("❯ ").unwrap_or(row);
    let digits = row.chars().take_while(char::is_ascii_digit).count();
    if !(1..=2).contains(&digits) {
        return None;
    }
    let label = row[digits..].strip_prefix(['.', ')'])?.strip_prefix(char::is_whitespace)?.trim();
    (!label.is_empty()).then(|| (row[..digits].parse().unwrap(), label))
}

/// A count row: `↓ 3 more`, `▸ 2 more`. It folds options and stays with the
/// option above it; it never reads as a key hint.
pub(super) fn count(row: &str) -> bool {
    let row = row.trim();
    let Some(rest) = ["↓", "↑", "▸", "▾"].iter().find_map(|mark| row.strip_prefix(mark)) else {
        return false;
    };
    let Some(digits) = rest.strip_prefix(' ') else {
        return false;
    };
    let length = digits.bytes().take_while(u8::is_ascii_digit).count();
    length > 0 && &digits[length..] == " more"
}

/// A label that carries its own option state: a state glyph, or a bracketed one.
pub(super) fn state(label: &str) -> bool {
    let label = label.trim_start();
    ["☐", "☒", "☑", "◇", "◆", "◻", "◼", "●", "○", "◉", "✔"].iter().any(|glyph| label.starts_with(glyph))
        || ["[ ]", "[x]", "[X]", "[✔]", "[✓]"].iter().any(|bracket| label.starts_with(bracket))
}

/// The tab row of Claude's question panel: its first tab is named `Ask`, and
/// the names are parted by two spaces or by a dot.
pub(super) fn tab_row(row: &str) -> bool {
    let row = row.trim();
    row.starts_with("Ask  ") || row.starts_with("Ask · ")
}

/// The row is a key hint.
fn hint(row: &str) -> bool {
    !count(row) && key_hint::parse(row).is_some()
}

/// Whether the row closes a panel or names one of its options.
fn panel_row(row: &str) -> bool {
    rule(row) || marker(row) || numbered(row).is_some()
}

/// The hint that ends the row block `first..=last`: the row its text starts
/// on, and its bindings. A hint wraps after the separator, after a key or
/// after `to`, so the rows above its last one join it while each ends inside
/// a binding. A hint never contains a rule, a marker row or a numbered row.
pub(super) fn hint_suffix(rows: &[String], first: usize, last: usize) -> Option<(usize, Hint)> {
    if panel_row(&rows[last]) || count(&rows[last]) {
        return None;
    }
    let mut start = last;
    while start > first && key_hint::cut(&rows[start - 1]) && !panel_row(&rows[start - 1]) {
        start -= 1;
    }
    let text = rows[start..=last].iter().map(|row| row.trim()).collect::<Vec<_>>().join(" ");
    Some((start, key_hint::parse(&text)?))
}

/// The frame's first row, and whether its top is on screen: the row under
/// the nearest rule above the first option, or else the welcome header when
/// nothing but blank rows precedes it. Anything above a rule is transcript
/// or launcher output.
pub(super) fn top(rows: &[String], first_option: usize) -> Option<(usize, bool)> {
    if let Some(at) = (0..first_option).rev().find(|&at| rule(&rows[at])) {
        return Some((at + 1, true));
    }
    // Without a rule, the welcome header closes off the screen when nothing
    // but blank rows precedes it.
    let first = (0..rows.len()).find(|&at| !rows[at].is_empty())?;
    header(&rows[first]).then_some((first, true))
}

/// The options of one list that reaches the bottom of the frame.
pub(super) struct List {
    pub first: usize,
    pub options: Vec<FrameOption>,
    pub selected: Option<usize>,
    /// A full rule divides the options.
    pub sectioned: bool,
    /// A dashed separator stands inside the options.
    pub dashed: bool,
    pub footer: Vec<String>,
}

/// The number of columns before a row's text.
pub(super) fn column(row: &str) -> usize {
    row.len() - row.trim_start_matches(' ').len()
}

/// The list around the marked row. It must reach `limit`, the last row of
/// the frame; a frame that prints a hint may end its list with footer rows.
pub(super) fn list(rows: &[String], marked: usize, limit: usize, hinted: bool) -> Option<List> {
    if numbered(&rows[marked]).is_some() {
        numbered_list(rows, marked, limit, hinted)
    } else {
        unnumbered_list(rows, marked, limit, hinted)
    }
}

/// The first non-blank row under `at`, not beyond `limit`.
fn under(rows: &[String], at: usize, limit: usize) -> Option<usize> {
    (at + 1..=limit).find(|&at| !rows[at].is_empty())
}

/// The rows of a list's footer, from its first row: they follow the options
/// across a blank row, belong to no option and must end the frame.
fn footer_rows(rows: &[String], first: usize, limit: usize) -> Option<Vec<String>> {
    let mut footer = Vec::new();
    let mut at = first;
    while at <= limit && !rows[at].is_empty() {
        if rule(&rows[at]) || hint(&rows[at]) {
            return None;
        }
        footer.push(rows[at].trim().to_owned());
        at += 1;
    }
    (at == limit + 1).then_some(footer)
}

/// An option row: its label follows the marker, a fold glyph (`▾`, `▸`) that
/// shows the list continues, and the number a row of the unnumbered form may
/// carry — the list is numbered and the marker is on another of its rows.
fn push_option(options: &mut Vec<FrameOption>, option_rows: &mut Vec<usize>, rows: &[String], at: usize) {
    let text = rows[at].trim_start();
    let text = text.strip_prefix("❯ ").unwrap_or(text);
    let text = ["▾", "▸"].iter().find_map(|glyph| text.strip_prefix(*glyph)).map(str::trim_start).unwrap_or(text);
    let label = numbered(text).map_or(text, |(_, label)| label);
    options.push(FrameOption { label: shown(label), description: Vec::new() });
    option_rows.push(at);
}

fn push_description(options: &mut [FrameOption], row: &str, dashed: &mut bool) -> Option<()> {
    *dashed |= dashed_rule(row);
    options.last_mut()?.description.push(row.trim().to_owned());
    Some(())
}

/// The numbered list around the marked row: numbered from 1 without a gap.
/// A row directly under an option describes it. A blank row or a rule is
/// crossed only to the next option; crossing a rule divides the options.
fn numbered_list(rows: &[String], marked: usize, limit: usize, hinted: bool) -> Option<List> {
    let mut first = marked;
    let mut sectioned = false;
    while numbered(&rows[first])?.0 > 1 {
        let expected = numbered(&rows[first])?.0 - 1;
        let mut at = first.checked_sub(1)?;
        loop {
            if rows[at].is_empty() {
                at = above(rows, at)?;
            }
            if rule(&rows[at]) {
                // A rule is crossed only to the previous option.
                at = above(rows, at)?;
                sectioned = true;
                if numbered(&rows[at]).map(|(number, _)| number) != Some(expected) {
                    return None;
                }
            }
            if numbered(&rows[at]).map(|(number, _)| number) == Some(expected) {
                first = at;
                break;
            }
            // Any other row describes the option above it, which stands
            // directly above: across a blank row only an option or a rule may.
            at = at.checked_sub(1)?;
            if rows[at].is_empty() {
                return None;
            }
        }
    }
    let mut options = Vec::new();
    let mut option_rows = Vec::new();
    let mut footer = Vec::new();
    let mut dashed = false;
    let mut after_blank = false;
    let mut at = first;
    while at <= limit {
        let row = &rows[at];
        if row.is_empty() {
            after_blank = true;
            at += 1;
            continue;
        }
        if let Some((number, label)) = numbered(row) {
            // Once the footer starts, no option follows.
            if number != options.len() + 1 || !footer.is_empty() {
                return None;
            }
            options.push(FrameOption { label: shown(label), description: Vec::new() });
            option_rows.push(at);
        } else if rule(row) {
            // A rule inside the list is crossed only to the next option.
            let next = under(rows, at, limit)?;
            if numbered(&rows[next]).map(|(number, _)| number) != Some(options.len() + 1) {
                return None;
            }
            sectioned = true;
            at = next;
            continue;
        } else if after_blank {
            // A row after a blank row that is neither the next option nor a
            // hint row starts the footer, in a frame that prints a hint.
            if !hinted {
                return None;
            }
            footer = footer_rows(rows, at, limit)?;
            break;
        } else if !footer.is_empty() {
            footer.push(row.trim().to_owned());
        } else {
            push_description(&mut options, row, &mut dashed)?;
        }
        after_blank = false;
        at += 1;
    }
    Some(List { first, options, selected: option_rows.iter().position(|&at| at == marked), sectioned, dashed, footer })
}

/// The unnumbered list around the marked row: the contiguous non-blank rows
/// whose text starts no further left than the marked row's label. A row
/// whose label starts at that column is an option; a row further in
/// describes the option above it. So a label that wraps onto the row under
/// it reads as another option.
fn unnumbered_list(rows: &[String], marked: usize, limit: usize, hinted: bool) -> Option<List> {
    let label_column = column(&rows[marked]) + 2;
    let at_label = |at: usize| column(&rows[at]) + if marker(&rows[at]) { 2 } else { 0 } == label_column;
    let in_list = |at: usize| column(&rows[at]) >= label_column && !rule(&rows[at]);
    let mut first = marked;
    while first > 0 && in_list(first - 1) && !rows[first - 1].is_empty() && !hint(&rows[first - 1]) {
        first -= 1;
    }
    // The row before the first option describes nothing.
    if !at_label(first) {
        return None;
    }
    let mut options = Vec::new();
    let mut option_rows = Vec::new();
    let mut dashed = false;
    // A count row stays with the option above it, at whatever column it starts.
    let is_option = |at: usize| at_label(at) && !count(&rows[at]);
    // The marked row's own column is its marker's; its label starts two columns further in.
    for at in first..marked {
        if is_option(at) {
            push_option(&mut options, &mut option_rows, rows, at);
        } else {
            push_description(&mut options, &rows[at], &mut dashed)?;
        }
    }
    push_option(&mut options, &mut option_rows, rows, marked);
    let mut at = marked + 1;
    while at <= limit && in_list(at) {
        if is_option(at) {
            push_option(&mut options, &mut option_rows, rows, at);
        } else {
            push_description(&mut options, &rows[at], &mut dashed)?;
        }
        at += 1;
    }
    let footer = if at > limit {
        Vec::new()
    } else if hinted {
        // Across the blank row under the options only the footer follows.
        footer_rows(rows, under(rows, at, limit)?, limit)?
    } else {
        return None;
    };
    Some(List { first, options, selected: option_rows.iter().position(|&at| at == marked), sectioned: false, dashed, footer })
}

/// A label as the person reads it: its whitespace collapsed.
fn shown(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first row of the non-blank block that ends at `last`.
fn block(rows: &[String], last: usize) -> usize {
    (0..=last).rev().take_while(|&at| !rows[at].is_empty()).last().unwrap_or(last)
}

/// The last non-blank row before `before`, if any.
fn above(rows: &[String], before: usize) -> Option<usize> {
    (0..before).rev().find(|&at| !rows[at].is_empty())
}

/// The frame's last row, and the hint that ends the frame when it prints
/// one. The screen ends with a key hint, or with a status row such as a
/// retry countdown: one plain row across at least one blank row.
fn bottom(rows: &[String], last: usize) -> Option<(usize, Option<(usize, Hint)>)> {
    if let Some(hint) = hint_suffix(rows, block(rows, last), last) {
        return Some((last, Some(hint)));
    }
    let status = block(rows, last) == last
        && !panel_row(&rows[last])
        && !hint(&rows[last]);
    if !status {
        return Some((last, None));
    }
    let end = above(rows, last)?;
    Some((end, hint_suffix(rows, block(rows, end), end)))
}

pub(super) fn parse(screen: &str) -> Option<Frame> {
    let rows = rows(screen)?;
    let last = rows.len().checked_sub(1)?;
    let (end, hint) = bottom(&rows, last)?;
    let (limit, hint) = match &hint {
        Some((hint_top, _)) => (above(&rows, *hint_top)?, hint),
        None => (end, None),
    };
    let hint_row = hint.as_ref().map(|(top, _)| rows[*top..=end].iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "));
    let mut frame = match (0..=limit).rev().find(|&at| marker(&rows[at])) {
        Some(marked) => choice(&rows, marked, limit, end, hint),
        None => notice(&rows, hint),
    }?;
    frame.hint_row = hint_row;
    Some(frame)
}

/// The text rows between the frame's top and `stop`: trimmed, without the
/// blank, welcome and decoration rows that lead and the blank rows that trail.
fn text(rows: &[String], first: usize, stop: usize) -> Vec<String> {
    let mut text: Vec<String> = rows[first..stop]
        .iter()
        .skip_while(|row| row.is_empty() || header(row) || decoration(row))
        .map(|row| row.trim().to_owned())
        .collect();
    while text.last().is_some_and(String::is_empty) {
        text.pop();
    }
    text
}

/// A notice: text to read on, and `press` with one key.
fn notice(rows: &[String], hint: Option<(usize, Hint)>) -> Option<Frame> {
    let (hint_top, hint) = hint?;
    if !rows[hint_top].trim_start().to_lowercase().starts_with("press") || hint.bindings.len() != 1 {
        return None;
    }
    let (first, complete) = top(rows, hint_top)?;
    let mut text = text(rows, first, hint_top).into_iter();
    let title = text.next()?;
    Some(Frame {
        kind: Kind::Notice,
        title,
        // A blank row under the title is layout; the rows under it are text.
        body: text.skip_while(String::is_empty).collect(),
        options: Vec::new(),
        selected: None,
        hint: Some(hint),
        hint_row: None,
        complete,
        multi: false,
        editor: false,
        sectioned: false,
        fingerprint: String::new(),
    })
}

/// A choice: one marked option of one list that reaches the bottom of the frame.
fn choice(rows: &[String], marked: usize, limit: usize, end: usize, hint: Option<(usize, Hint)>) -> Option<Frame> {
    let hint = hint.map(|(_, hint)| hint);
    let list = list(rows, marked, limit, hint.is_some())?;
    let selected = list.selected?;
    if !(2..=30).contains(&list.options.len()) {
        return None;
    }
    let (first, complete) = top(rows, list.first)?;
    if (first..=end).filter(|&at| marker(&rows[at])).count() != 1 {
        return None;
    }
    // Claude's question panel divides its options with a rule. The panel of
    // 2.1.341 has none: its tab row under the top rule names that panel too,
    // and one Enter does not finish it.
    let tabs = first > 0 && rule(&rows[first - 1]) && rows[first..list.first].iter().find(|row| !row.is_empty()).is_some_and(|row| tab_row(row));
    let text = text(rows, first, list.first);
    // A list alone under its rule is what a draft or a transcript looks like.
    if text.is_empty() && hint.is_none() {
        return None;
    }
    // An option's state glyph, or a dashed separator among the options, marks a
    // multi-select; a glyph in the frame's text marks nothing.
    let multi = list.dashed || list.options.iter().any(|option| state(&option.label));
    let mut text = text.into_iter();
    Some(Frame {
        kind: Kind::Choice,
        title: text.next().unwrap_or_default(),
        // A blank row under the title is layout; the rows under it are text.
        body: text.skip_while(String::is_empty).chain(list.footer).collect(),
        options: list.options,
        selected: Some(selected),
        complete,
        multi,
        editor: hint.as_ref().is_some_and(Hint::edits),
        sectioned: list.sectioned || tabs,
        hint,
        hint_row: None,
        fingerprint: String::new(),
    })
}
