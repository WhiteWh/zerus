//! The native composer's current text, read from one terminal frame
//! (zerus-wkj9l). Empty follows each agent's verified empty prompt
//! (`composer_empty_for_model`); otherwise the text is recognized per agent or
//! not at all, and an unrecognized layout is never cleared.
use super::*;

/// What one frame shows in the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Composer {
    /// The agent's verified empty prompt (a dim placeholder counts as empty).
    Empty,
    /// Recognized text, bounded to `settle::RESIDUE_CHARS` characters.
    Text(String),
    /// A layout this reader does not recognize: never cleared.
    Unknown,
}

/// The agents whose composer can be read and cleared.
pub(crate) fn supported(agent: &str) -> bool {
    matches!(agent, "claude" | "codex" | "kimi" | "qwen" | "hermes" | "agy")
}

/// Read-only listing precheck, never an input/admission proof. An unfamiliar
/// draft/layout retains the canonical path rather than proving no native menu.
pub(in crate::state) fn codex_public_frame(record: &Value, screen: &str) -> bool {
    let lines: Vec<_> = screen.trim_end().lines().collect();
    let Some(last) = lines.last() else {
        return false;
    };
    if !(codex_status_row(last, codex_footer_model(record))
        || codex_shortcuts_footer(last)
        || codex_warning_footer(last))
    {
        return false;
    }
    let Some(y) = lines
        .iter()
        .enumerate()
        .rev()
        .find_map(|(n, row)| codex_prompt(row).map(|_| n))
    else {
        return false;
    };
    codex_draft(record, &lines.join("\n"), y, CodexRead::Listing)
        .is_some_and(|draft| draft.is_empty() || draft == "Ask Codex to do anything")
}

pub(crate) fn read(record: &Value, screen: &str, cursor_x: usize, cursor_y: usize) -> Composer {
    let agent = string(record, "agent");
    if !supported(agent) {
        return Composer::Unknown;
    }
    if composer_empty_for_model(agent, screen, cursor_x, cursor_y, codex_footer_model(record)) {
        return Composer::Empty;
    }
    let text = match agent {
        "claude" => claude_text(screen, cursor_y),
        "agy" => agy_text(screen, cursor_y),
        // `codex_draft` reads plain rows; the empty check above needs the styles.
        "codex" => {
            let plain = screen
                .lines()
                .map(|row| styled_row(row).iter().map(|(ch, _)| ch).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            codex_blank_draft(record, &plain, cursor_y)
                .or_else(|| codex_bordered_text(record, screen, CodexRead::Interactive(cursor_x), cursor_y))
        }
        "qwen" => qwen_draft(screen, cursor_y),
        "hermes" => hermes_draft(screen, cursor_y),
        _ => kimi_text(screen, cursor_y),
    };
    match text.map(|text| text.chars().take(settle::RESIDUE_CHARS).collect::<String>()) {
        Some(text) if !text.trim().is_empty() => Composer::Text(text),
        _ => Composer::Unknown,
    }
}

// Codex 0.174 encloses its unshaded composer in matching rules. Every
// continuation stays indented. A rule-shaped continuation is still text.
pub(super) fn codex_bordered_text(record: &Value, screen: &str, mode: CodexRead, y: usize) -> Option<String> {
    use unicode_width::UnicodeWidthStr;
    let rows: Vec<_> = screen.lines().collect();
    let plain = |row: &str| styled_row(row).iter().map(|(ch, _)| ch).collect::<String>();
    // Codex can show "~" alone for the home folder. Only the explanation
    // after Stop may use that footer, never Clear or the listing precheck.
    let allow_home = matches!(mode, CodexRead::AfterStop);
    let footer = (rows.len().saturating_sub(if allow_home { 3 } else { 2 })..rows.len())
        .find(|&i| codex_draft_status(&plain(rows[i]), codex_footer_model(record), allow_home))?;
    let bottom = footer.checked_sub(1)?;
    let width = codex_rule_width(rows[bottom])?;
    if width < 12 || y >= bottom {
        return None;
    }
    let mut tail = &rows[footer + 1..];
    if let Some((last, rest)) = tail.split_last() {
        let label = plain(last);
        if codex_warning_footer(last) || codex_shortcuts_footer(&label) || label.trim() == "tab to queue message" {
            tail = rest;
        }
    }
    // At 95 columns Codex can wrap the thread title above its warnings.
    // Only the read-only Stop explanation accepts a necessary word wrap
    // after this session's full folder. Never treat it as permission to type.
    if !tail.is_empty() {
        let [next] = tail else { return None };
        let cwd = string(record, "cwd");
        if !allow_home || cwd.is_empty() {
            return None;
        }
        let first = plain(rows[footer]);
        let next = plain(next);
        let home = crate::platform::home().and_then(|home| shown_path::home_alias(cwd, &home));
        if !std::iter::once(cwd).chain(home.as_deref()).any(|folder| {
            wrapped_title::matches(folder, &first, &next, width, shown_path::drive(cwd))
        }) {
            return None;
        }
    }
    let start = (0..=y).rev().find(|&i| codex_prompt(&plain(rows[i])).is_some())?;
    if codex_rule_width(rows[start.checked_sub(1)?])? != width {
        return None;
    }
    let mut style = TerminalStyle::default();
    let cells = styled_cells(rows[start], &mut style);
    let [('›' | '»', marker), (' ', _), text @ ..] = cells.as_slice() else { return None };
    if marker.dim || marker.inverse || text.iter().any(|(_, cell)| cell.dim || cell.inverse || cell.background) {
        return None;
    }
    let mut lines = vec![text.iter().map(|(ch, _)| ch).collect::<String>()];
    for row in &rows[start + 1..bottom] {
        let cells = styled_cells(row, &mut style);
        if cells.iter().any(|(_, cell)| cell.dim || cell.inverse || cell.background) {
            return None;
        }
        let line: String = cells.iter().map(|(ch, _)| ch).collect();
        lines.push(if line.is_empty() { line } else { line.strip_prefix("  ")?.to_owned() });
    }
    if matches!(mode, CodexRead::Interactive(column) if column < 2 || column > lines[y - start].width() + 2) {
        return None;
    }
    Some(lines.join("\n").trim_end().to_owned())
}

/// Claude Code's composer between its two rules (zerus-wkj9l.3): the cursor
/// row lies below an unindented rule whose next row is the `❯` prompt, and
/// above the next such rule, as `composer_empty_for_model` requires of the
/// empty prompt. A past prompt that history draws as `❯ text`, or a picker or
/// dialog without both rules around the cursor, is never read as composer text.
/// The send path keeps `settle::composer_text`, which also reads simpler layouts.
fn claude_text(screen: &str, cursor_y: usize) -> Option<String> {
    let rows: Vec<String> = screen.lines().map(settle::plain).collect();
    if cursor_y >= rows.len() {
        return None;
    }
    let top = (0..cursor_y)
        .rev()
        .find(|&index| settle::separator(&rows[index]))?;
    let bottom = (cursor_y + 1..rows.len()).find(|&index| settle::separator(&rows[index]))?;
    let mut prompt = rows[top + 1].chars();
    if !matches!(prompt.next(), Some('❯' | '>')) || !prompt.next().is_none_or(char::is_whitespace)
    {
        return None;
    }
    let text = rows[top + 1..bottom]
        .iter()
        .enumerate()
        .map(|(n, row)| {
            let row: String = if n == 0 {
                row.chars().skip(2).collect()
            } else {
                row.strip_prefix("  ").unwrap_or(row).to_owned()
            };
            row.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(text.trim().to_owned())
}

/// Google Antigravity's composer between its two `─` rules: reads non-placeholder
/// user text (ignoring SGR 90 / dim placeholder cells).
fn agy_text(screen: &str, cursor_y: usize) -> Option<String> {
    let raw_rows: Vec<&str> = screen.lines().collect();
    let plain_rows: Vec<String> = raw_rows.iter().map(|row| settle::plain(row)).collect();
    if cursor_y >= plain_rows.len() {
        return None;
    }
    let top = (0..cursor_y)
        .rev()
        .find(|&index| settle::separator(&plain_rows[index]))?;
    let bottom = (cursor_y + 1..plain_rows.len()).find(|&index| settle::separator(&plain_rows[index]))?;
    let first_plain = &plain_rows[top + 1];
    if !(first_plain.starts_with("> ") || first_plain == ">") {
        return None;
    }
    let mut style = TerminalStyle::default();
    for row in raw_rows.iter().take(top + 1) {
        styled_cells(row, &mut style);
    }
    let mut out = Vec::new();
    for (n, row) in raw_rows[top + 1..bottom].iter().enumerate() {
        let cells = styled_cells(row, &mut style);
        let skip = if n == 0 { 2 } else { 0 };
        let line: String = cells
            .iter()
            .skip(skip)
            .filter(|(ch, cell)| ch.is_whitespace() || (!cell.dim && !cell.muted_fg))
            .map(|(ch, _)| *ch)
            .collect();
        let trimmed = if n == 0 {
            line.trim_end().to_owned()
        } else {
            line.strip_prefix("  ").unwrap_or(&line).trim_end().to_owned()
        };
        out.push(trimmed);
    }
    Some(out.join("\n").trim().to_owned())
}

/// Kimi Code 2.x's boxed composer: ` │ > first` and ` │   more` rows inside
/// its border, from the prompt row at or above the cursor to the bottom edge.
fn kimi_text(screen: &str, cursor_y: usize) -> Option<String> {
    let rows: Vec<String> = screen
        .lines()
        .map(|row| styled_row(row).iter().map(|(ch, _)| ch).collect())
        .collect();
    let inner = |row: &str| -> Option<String> {
        let body = row.strip_prefix(" │")?;
        let end = body.rfind('│')?;
        Some(body[..end].to_owned())
    };
    let start = (0..=cursor_y.min(rows.len().checked_sub(1)?))
        .rev()
        .take_while(|&index| inner(&rows[index]).is_some())
        .find(|&index| inner(&rows[index]).is_some_and(|body| body.starts_with(" > ")))?;
    let mut lines = vec![inner(&rows[start])?[3..].trim_end().to_owned()];
    for row in &rows[start + 1..] {
        if row.starts_with(" ╰") {
            return Some(lines.join("\n").trim().to_owned());
        }
        let body = inner(row)?;
        lines.push(body.strip_prefix("   ").unwrap_or(&body).trim_end().to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(agent: &str) -> Value {
        json!({"agent": agent})
    }

    #[test]
    fn each_agent_reads_its_residue_or_its_empty_prompt() {
        let rule = "─".repeat(40);
        let claude = format!("● done\n{rule}\n❯ [Image #1] [Image #2][Pasted text #3 +33 lines]\n{rule}\n  paste again to expand\n");
        assert_eq!(read(&record("claude"), &claude, 50, 2), Composer::Text("[Image #1] [Image #2][Pasted text #3 +33 lines]".into()));
        let empty = format!("● done\n{rule}\n❯ \n{rule}\n  ⏵⏵ bypass permissions on\n");
        assert_eq!(read(&record("claude"), &empty, 2, 2), Composer::Empty);
        // Codex 0.167.1 as captured with styles: its prompt glyph is bold.
        let codex = "\x1b[1m›\x1b[0m [Pasted Content 2684 chars]\n\n  GPT-6.1-Sol default · /fixture\n  ? for shortcuts";
        assert_eq!(read(&record("codex"), codex, 30, 0), Composer::Text("[Pasted Content 2684 chars]".into()));
        let kimi = " ╭──────────────────────────────╮\n │ > [paste #1 +36 lines]       │\n │   second line                │\n ╰──────────────────────────────╯\n Never Ask  fixture";
        assert_eq!(read(&record("kimi"), kimi, 26, 1), Composer::Text("[paste #1 +36 lines]\nsecond line".into()));
        let kimi_empty = " ╭──────────────────────────────╮\n │ >                            │\n ╰──────────────────────────────╯\n Never Ask  fixture";
        assert_eq!(read(&record("kimi"), kimi_empty, 5, 1), Composer::Empty);
    }

    #[test]
    fn codex_bordered_paste_needs_its_own_cursor_rules_and_status() {
        let rule = "─".repeat(95);
        let frame = format!("{rule}\n\x1b[1m›\x1b[0m [Pasted Content 2684 chars]\n{rule}\n  GPT-6.1-Sol default · /fixture\n    ⚠ 1 warning · f2 to view");
        let record = record("codex");
        assert_eq!(read(&record, &frame, 29, 1), Composer::Text("[Pasted Content 2684 chars]".into()));
        assert_eq!(read(&record, &frame, 29, 2), Composer::Unknown);
        for bad in [
            frame.replacen('─', " ", 1),
            frame.replace("GPT-6.1-Sol", "unknown"),
            frame.replace("/fixture", "~"),
            frame.replace("⚠ 1 warning · f2 to view", "unrecognized menu"),
            frame.replace("[Pasted", "\x1b[2m[Pasted"),
            frame.replace("›", "› hidden\n  continuation"),
        ] {
            assert_eq!(read(&record, &bad, 29, 1), Composer::Unknown, "{bad}");
        }
    }

    #[test]
    fn codex_0174_bordered_drafts_include_indented_rows_and_busy_text() {
        let codex = record("codex");
        let startup = include_str!("../../../tests/fixtures/codex-composer-bordered-startup-0174.txt");
        let queued = include_str!("../../../tests/fixtures/codex-composer-bordered-queued-0174.txt");
        let draft = include_str!("../../../tests/fixtures/codex-composer-bordered-draft-0174.txt");
        let two = include_str!("../../../tests/fixtures/codex-composer-bordered-two-line-draft-0174.txt");
        let plain = |screen: &str| screen.lines().map(settle::plain).collect::<Vec<_>>().join("\n");
        for (frame, y) in [(startup, 20), (queued, 31)] {
            assert_eq!(read(&codex, frame, 2, y), Composer::Empty);
            assert!(codex_public_frame(&codex, &plain(frame)));
        }
        assert_eq!(read(&codex, draft, 24, 20), Composer::Text("single line draft 4171".into()));
        for frame in [
            include_str!("../../../tests/fixtures/codex-composer-bordered-busy-draft-0174.txt"),
            include_str!("../../../tests/fixtures/codex-composer-bordered-after-turn-draft-0174.txt"),
        ] {
            assert_eq!(read(&codex, frame, 23, 31), Composer::Text("user draft while busy".into()));
        }
        let expected = "first pasted line 4172\nsecond pasted line 4173";
        assert_eq!(codex_draft(&codex, &plain(two), 20, CodexRead::AfterStop).as_deref(), Some(expected));
        assert!(!codex_public_frame(&codex, &plain(two)));
        for (x, y) in [(2, 19), (24, 19), (2, 20), (25, 20)] {
            assert_eq!(read(&codex, two, x, y), Composer::Text(expected.into()));
        }
        let rule = "─".repeat(78);
        let line = two.replace("second pasted line 4173", &rule);
        assert_eq!(read(&codex, &line, 25, 20), Composer::Text(format!("first pasted line 4172\n{rule}")));
        assert_eq!(read(&codex, two, 2, 21), Composer::Unknown);
        for bad in [
            two.replacen(&"─".repeat(80), &"─".repeat(79), 1),
            two.replace("  second", "unexpected"),
            two.replace("  second", "  \x1b[2msecond"),
            two.replace("  second", "\x1b[7m  second"),
            two.replace("3 warnings", "0 warnings"),
            two.replace("GPT-6.1-Sol", "unknown"),
        ] {
            assert_eq!(read(&codex, &bad, 2, 19), Composer::Unknown, "{bad}");
        }
    }

    #[test]
    fn listing_codex_negative_needs_the_complete_known_composer_footer() {
        let record = json!({"agent":"codex","model":"gpt-6"});
        let frame = "› \n\n  gpt-6 high · /srv/example\n";
        assert!(codex_public_frame(&record, frame));
        for frame in [
            "",
            "unknown frame",
            "› 1. Yes\n  2. No\n\n  gpt-6 high · /srv/example\n",
            "› \n\n  gpt-6 high · /srv/example\nUnrecognized choice",
            "› \n\nnot a model footer",
            "› incomplete",
        ] {
            assert!(!codex_public_frame(&record, frame), "{frame:?}");
        }
    }

    #[test]
    fn claude_text_is_read_only_between_its_composer_rules() {
        let rule = "─".repeat(40);
        // A past prompt in history above a picker that hides the composer: no
        // rule surrounds the cursor, so nothing is read (zerus-wkj9l.3).
        let picker = "❯ Ask questions with the tool now.\n● Which one?\n  1. Yes\n  2. No\n";
        assert_eq!(read(&record("claude"), picker, 3, 2), Composer::Unknown);
        // A rule above the cursor but none below is no composer either.
        let open = format!("● done\n{rule}\n❯ 1. Yes\n  2. No\n");
        assert_eq!(read(&record("claude"), &open, 4, 2), Composer::Unknown);
        // The history prompt above is never taken; the composer below is.
        let both = format!(
            "❯ old prompt\n● done\n{rule}\n❯ new text\n  second line\n{rule}\n  ? for shortcuts\n"
        );
        assert_eq!(
            read(&record("claude"), &both, 13, 4),
            Composer::Text("new text\nsecond line".into())
        );
        // A cursor below the composer's bottom rule reads nothing.
        assert_eq!(read(&record("claude"), &both, 4, 6), Composer::Unknown);
        // The row under the top rule must be the prompt itself.
        let other = format!("{rule}\n  continuation without a prompt\n{rule}\n");
        assert_eq!(read(&record("claude"), &other, 4, 1), Composer::Unknown);
    }

    #[test]
    fn an_unrecognized_layout_or_agent_is_never_clearable() {
        assert_eq!(
            read(
                &record("claude"),
                "Do you trust this folder?\n 1. Yes\n",
                3,
                1
            ),
            Composer::Unknown
        );
        assert_eq!(read(&record("opencode"), "❯ text", 6, 0), Composer::Unknown);
        // A Kimi box without its bottom edge is not a composer.
        assert_eq!(
            read(&record("kimi"), " │ > text │\n", 9, 0),
            Composer::Unknown
        );
    }

    #[test]
    fn agy_composer_treats_sgr90_placeholder_as_empty_and_rejects_busy_footer() {
        let rule = "─".repeat(40);
        let idle_placeholder = format!(
            "{rule}\n> \x1b[90mAuto mode: edits & safe commands auto-approved\x1b[0m\n{rule}\n? for shortcuts   auto · Gemini 4 Neon · high\n"
        );
        assert_eq!(read(&record("agy"), &idle_placeholder, 2, 1), Composer::Empty);

        // Windows ConPTY 256-color first-turn placeholder (`38;5;103` slate gray).
        let conpty_placeholder = format!(
            "\x1b[38;5;239m{rule}\n\x1b[38;5;111m>\x1b[39m \x1b[38;5;103mAuto mode: edits & safe commands auto-approved (shift+tab to cycle)\x1b[39m\n\x1b[38;5;239m{rule}\n\x1b[38;5;103m? for shortcuts\x1b[39m   \x1b[38;5;215mauto\x1b[38;5;103m · Gemini 4 Neon · high\n"
        );
        assert_eq!(
            read(&record("agy"), &conpty_placeholder, 2, 1),
            Composer::Empty
        );

        // Truecolor muted placeholder (`38;2;135;135;175`).
        let rgb_placeholder = format!(
            "{rule}\n\x1b[38;2;135;175;255m>\x1b[39m \x1b[38;2;135;135;175mAuto mode: edits & safe commands auto-approved\x1b[39m\n{rule}\n? for shortcuts   auto · Gemini 4 Neon · high\n"
        );
        assert_eq!(read(&record("agy"), &rgb_placeholder, 2, 1), Composer::Empty);

        let user_draft = format!(
            "{rule}\n\x1b[38;5;111m>\x1b[39m hello world\n{rule}\n? for shortcuts   auto · Gemini 4 Neon · high\n"
        );
        assert_eq!(
            read(&record("agy"), &user_draft, 13, 1),
            Composer::Text("hello world".into())
        );

        // Bright white or saturated syntax-colored draft text must never be mistaken for a placeholder.
        let bright_draft = format!(
            "{rule}\n\x1b[38;5;111m>\x1b[39m \x1b[38;5;231m/help\x1b[39m\n{rule}\n? for shortcuts   auto · Gemini 4 Neon · high\n"
        );
        assert_eq!(
            read(&record("agy"), &bright_draft, 7, 1),
            Composer::Text("/help".into())
        );
        let mention = "@README.md";
        let colored_draft = format!(
            "{rule}\n\x1b[38;5;111m>\x1b[39m \x1b[38;5;111m{mention}\x1b[39m\n{rule}\n? for shortcuts   auto · Gemini 4 Neon · high\n"
        );
        assert_eq!(
            read(&record("agy"), &colored_draft, 12, 1),
            Composer::Text("@README.md".into())
        );

        let busy_footer = format!(
            "⣻ Generating...\n{rule}\n> \n{rule}\nesc to cancel   auto · Gemini 4 Neon · high\n"
        );
        assert!(!composer_empty("agy", &busy_footer, 2, 2));
    }
}
