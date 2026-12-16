//! Native key hints as agents print and restyle them. A hint is compared by
//! its bindings: letter case and whitespace never matter. The words do.
//!
//! `parse` reads a hint as its bindings, each the keys it names and the words
//! of its action, so that a parser asks which key does what instead of
//! matching one sentence. The three functions below it compare hint text.

/// The text as one line: lowercased, split at `·`, each part trimmed and
/// with its inner whitespace collapsed, empty parts dropped.
pub(super) fn normalized(text: &str) -> String {
    text.to_lowercase()
        .split('·')
        .map(|part| part.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A row is exactly this hint.
pub(super) fn same_hint(row: &str, hint: &str) -> bool {
    normalized(row) == normalized(hint)
}

/// Some row of the screen contains this text. Each row is read on its own:
/// a hint that Claude wrapped onto two rows is not found here.
pub(super) fn shows(screen: &str, text: &str) -> bool {
    let text = normalized(text);
    !text.is_empty() && screen.lines().any(|row| normalized(row).contains(&text))
}

/// One binding of a key hint: the keys it names, in canonical form, and the
/// words that say what they do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    pub keys: Vec<String>,
    pub action: String,
}

/// A key hint: its bindings in the order the agent printed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hint {
    pub bindings: Vec<Binding>,
}

/// The actions by which an agent says that a key confirms the choice on
/// screen. Any other action (`save`, `decline`, `expand`, …) is another
/// meaning, and a panel that prints it is not confirmed by that key.
pub(super) const CONFIRMING: [&str; 5] = ["select", "confirm", "continue", "submit", "choose"];

/// The text as one key hint, or `None` when it is not one. A hint is one or
/// more bindings, separated by `·` or by two or more spaces. Every binding
/// starts with a key; the action of the last one may be cut off by a wrap.
pub(super) fn parse(text: &str) -> Option<Hint> {
    let mut bindings = Vec::new();
    for part in parts(text) {
        bindings.push(binding(part)?);
    }
    bindings
        .iter()
        .any(|binding| !binding.action.is_empty())
        .then_some(Hint { bindings })
}

impl Hint {
    /// Every expected key has exactly one action, with no extra or grouped
    /// keys. The order and spelling of the native shortcuts may change.
    pub fn matches_exactly(&self, expected: &[(&str, &str)]) -> bool {
        self.bindings.len() == expected.len()
            && self.bindings.iter().all(|binding| binding.keys.len() == 1)
            && expected.iter().all(|&(key, action)| self.binds(key, action))
    }

    /// The action of the first binding that names this canonical key.
    pub fn action(&self, key: &str) -> Option<&str> {
        self.named(key).map(|binding| binding.action.as_str())
    }

    /// Whether a binding names this canonical key with exactly this action.
    pub fn binds(&self, key: &str, action: &str) -> bool {
        self.named(key).is_some_and(|binding| binding.action == action)
    }

    /// Whether a binding gives this key an action that confirms a choice.
    pub fn confirms(&self, key: &str) -> bool {
        self.action(key).is_some_and(|action| CONFIRMING.contains(&action))
    }

    /// Whether a binding gives a modified key (`ctrl+g`, `shift+tab`, …) an
    /// action that begins with `edit`.
    pub fn edits(&self) -> bool {
        self.bindings.iter().any(|binding| {
            binding.action.starts_with("edit") && binding.keys.iter().any(|key| key.contains('+'))
        })
    }

    /// The bindings in canonical form: each binding's keys joined by `/`, a
    /// colon and its action, parted by ` · `. Two hints that differ only in
    /// letter case or spacing have the same form.
    pub fn canonical(&self) -> String {
        self.bindings
            .iter()
            .map(|binding| format!("{}:{}", binding.keys.join("/"), binding.action))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn named(&self, key: &str) -> Option<&Binding> {
        self.bindings
            .iter()
            .find(|binding| binding.keys.iter().any(|name| name == key))
    }
}

/// Whether a row ends inside a binding, so the row under it continues the
/// same hint: after `·`, after a key token, or after `to` or `for`.
pub(super) fn cut(row: &str) -> bool {
    let row = row.trim();
    if row.is_empty() {
        return false;
    }
    if row.ends_with('·') {
        return true;
    }
    let words: Vec<&str> = row.rsplit('·').next().unwrap_or(row).split_whitespace().collect();
    let keys = words.iter().take_while(|word| key(word).is_some()).count();
    let link = words.last().is_some_and(|word| word.eq_ignore_ascii_case("to") || word.eq_ignore_ascii_case("for"));
    keys == words.len() || (link && keys == words.len() - 1)
}

/// The bindings of the hint, each trimmed; empty ones are dropped.
fn parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut spaces = 0;
    for (at, character) in text.char_indices() {
        match character {
            '·' => {
                parts.push(text[start..at].trim_end());
                start = at + character.len_utf8();
                spaces = 0;
            }
            _ if character.is_whitespace() => {
                spaces += 1;
                if spaces == 2 {
                    parts.push(text[start..at].trim_end());
                    start = at + character.len_utf8();
                }
            }
            _ => spaces = 0,
        }
    }
    parts.push(&text[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// `press`, the keys, an optional `to` or `for`, then the action.
fn binding(part: &str) -> Option<Binding> {
    let mut words = part.split_whitespace().peekable();
    if words.peek().is_some_and(|word| word.eq_ignore_ascii_case("press")) {
        words.next();
    }
    let mut keys = Vec::new();
    while let Some(names) = words.peek().and_then(|word| key(word)) {
        keys.extend(names);
        words.next();
    }
    if keys.is_empty() {
        return None;
    }
    if words
        .peek()
        .is_some_and(|word| word.eq_ignore_ascii_case("to") || word.eq_ignore_ascii_case("for"))
    {
        words.next();
    }
    let action = words.map(|word| word.to_lowercase()).collect::<Vec<_>>().join(" ");
    Some(Binding {
        keys,
        action: action.trim_matches(punctuation).to_owned(),
    })
}

/// The punctuation an action does not begin or end with. Claude Code 2.1.296
/// to 2.1.314 print the first-run notice as `Press Enter to continue…`, where
/// 2.1.346 prints `Press Enter to continue`.
fn punctuation(character: char) -> bool {
    character.is_ascii_punctuation() || matches!(character, '…' | '‘' | '’' | '“' | '”' | '„' | '‹' | '›' | '«' | '»' | '–' | '—')
}

/// The canonical keys one word names: one key, or the members of a group
/// such as `↑/↓`. Letter case never matters.
fn key(word: &str) -> Option<Vec<String>> {
    if word == "↑↓" || word == "←→" {
        return word.chars().map(|arrow| one(&arrow.to_string())).collect();
    }
    if word.contains('/') {
        return word.split('/').map(one).collect();
    }
    one(word).map(|name| vec![name])
}

/// One canonical key, or `None` when the word names none.
fn one(word: &str) -> Option<String> {
    let word = word.to_lowercase();
    match word.as_str() {
        "↵" | "return" => Some("enter".to_owned()),
        "escape" => Some("esc".to_owned()),
        "↑" => Some("up".to_owned()),
        "↓" => Some("down".to_owned()),
        "←" => Some("left".to_owned()),
        "→" => Some("right".to_owned()),
        name @ ("enter" | "esc" | "tab" | "space" | "up" | "down" | "left" | "right" | "home"
        | "end" | "pageup" | "pagedown" | "delete" | "backspace" | "insert" | "arrow"
        | "arrows") => Some(name.to_owned()),
        _ => combined(&word),
    }
}

/// A modifier combination (`ctrl+g`, `shift+tab`, `^g`, `⌃g`), a function key from
/// `f1` to `f24`, or one printable character.
fn combined(word: &str) -> Option<String> {
    if let Some((modifier, base)) = word.split_once('+') {
        return ["ctrl", "shift", "alt", "opt", "cmd", "meta", "super", "win"]
            .contains(&modifier)
            .then(|| {
                one(base)
                    .filter(|single| !single.contains('+'))
                    .map(|single| format!("{modifier}+{single}"))
            })
            .flatten();
    }
    let mut characters = word.chars();
    match (characters.next(), characters.next(), characters.next()) {
        (Some('^' | '⌃'), Some(character), None) if character.is_ascii_graphic() => {
            Some(format!("ctrl+{character}"))
        }
        _ if word.strip_prefix('f').is_some_and(|digits| {
            (1..=2).contains(&digits.len()) && digits.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n))
        }) => Some(word.to_owned()),
        _ => match word.chars().collect::<Vec<_>>()[..] {
            [single] if single.is_ascii_graphic() => Some(single.to_string()),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HINT: &str = "Enter to confirm · Esc to cancel";
    #[test]
    fn letter_case_and_spacing_do_not_change_a_hint() {
        for row in [HINT, "enter to confirm · esc to cancel", "ENTER TO CONFIRM · ESC TO CANCEL",
            "  Enter  to confirm   ·   Esc to cancel  ", "Enter to confirm ·esc to cancel"] {
            assert!(same_hint(row, HINT), "{row}");
        }
        for row in ["Enter to confirm", "Enter to exit · Esc to cancel", "Esc to cancel · Enter to confirm",
            "Enter to confirm  Esc to cancel", ""] {
            assert!(!same_hint(row, HINT), "{row}");
        }
    }
    #[test]
    fn shows_finds_the_text_in_any_row() {
        let screen = " Accessing workspace:\n\n❯ No, exit\n\n enter to confirm · esc to cancel\n";
        assert!(shows(screen, HINT));
        assert!(shows("  Enter  to confirm", "Enter to confirm"));
        assert!(shows("…\nESC TO RESUME", "Esc to resume"));
        assert!(!shows(" Accessing workspace:\n Ready for your first message", HINT));
    }
    #[test]
    fn a_hint_split_onto_two_rows_is_not_this_hint() {
        let screen = " Enter to confirm · Esc to\n cancel";
        assert!(!shows(screen, HINT));
    }
    fn binding(keys: &[&str], action: &str) -> Binding {
        Binding { keys: keys.iter().map(|key| key.to_string()).collect(), action: action.into() }
    }
    #[test]
    fn a_hint_is_its_bindings_with_canonical_keys() {
        let hint = parse("Enter to confirm · Esc to cancel").unwrap();
        assert_eq!(hint.bindings, [binding(&["enter"], "confirm"), binding(&["esc"], "cancel")]);
        assert_eq!(hint.action("enter"), Some("confirm"));
        assert_eq!(hint.action("esc"), Some("cancel"));
        assert_eq!(hint.action("tab"), None);
        assert!(hint.binds("esc", "cancel") && !hint.binds("esc", "decline"));
    }
    #[test]
    fn letter_case_order_and_wrapping_do_not_change_a_hint() {
        let old = parse("Esc to cancel · Tab to amend").unwrap();
        let new = parse("  tab to amend · esc to cancel  ").unwrap();
        for hint in [&old, &new] {
            assert_eq!(hint.bindings.len(), 2);
            assert!(hint.binds("esc", "cancel") && hint.binds("tab", "amend"));
        }
        // Ink wraps a hint anywhere: after the separator, after a key, after "to".
        for wrapped in ["tab to amend · esc to\ncancel", "tab to amend · esc\nto cancel",
            "tab to amend ·\nesc to cancel", "tab to\namend · esc to cancel"] {
            let hint = parse(wrapped.replace('\n', " ").as_str()).unwrap();
            assert!(hint.binds("esc", "cancel") && hint.binds("tab", "amend"), "{wrapped}");
        }
        // A row that ends inside its last binding still names that key.
        for partial in ["tab to amend · esc to", "tab to amend · esc"] {
            assert!(parse(partial).unwrap().action("esc").is_some(), "{partial}");
        }
        // A row that ends on the separator has one binding so far.
        assert_eq!(parse("tab to amend ·").unwrap().bindings.len(), 1);
    }
    #[test]
    fn keys_are_named_arrows_combinations_groups_or_single_characters() {
        let legend = parse("↑/↓ to navigate · enter to submit · ctrl+g to edit in VS Code · esc to cancel").unwrap();
        assert_eq!((legend.action("up"), legend.action("down")), (Some("navigate"), Some("navigate")));
        assert_eq!(legend.action("enter"), Some("submit"));
        assert_eq!(legend.action("ctrl+g"), Some("edit in vs code"));
        let older = parse("Enter to select · Tab/Arrow keys to navigate · Esc to cancel").unwrap();
        assert_eq!((older.action("tab"), older.action("enter")), (Some("keys to navigate"), Some("select")));
        assert_eq!(parse("Press Enter to continue").unwrap().action("enter"), Some("continue"));
        assert_eq!(parse("? for shortcuts").unwrap().action("?"), Some("shortcuts"));
        assert_eq!(parse("←/→ to switch · space to toggle").unwrap().action("space"), Some("toggle"));
        assert_eq!(parse("^g to edit · Return to save · Escape to quit").unwrap().action("ctrl+g"), Some("edit"));
        assert_eq!(parse("s to use this session only · shift+tab to cycle").unwrap().action("s"), Some("use this session only"));
        // Two or more spaces separate bindings as the dot does.
        assert_eq!(parse("enter approve   esc cancel").unwrap().bindings.len(), 2);
    }
    #[test]
    fn mac_control_glyph_names_the_same_key_as_caret() {
        let expected = parse("Ctrl+C to quit").unwrap();
        assert_eq!(parse("⌃c quit"), Some(expected.clone()));
        assert_eq!(parse("⌃C quit"), Some(expected));
        for invalid in ["⌃ quit", "⌃cc quit", "⌘c quit", "⌃ c quit"] {
            assert!(parse(invalid).is_none(), "{invalid}");
        }
    }
    #[test]
    fn a_key_confirms_only_for_the_actions_that_confirm() {
        for hint in ["Enter to select · Esc to cancel", "enter to submit · esc to cancel",
            "enter to confirm · esc to decline", "Press Enter to continue", "↑/↓ to navigate · enter to choose"] {
            let hint = parse(hint).unwrap();
            assert!(hint.confirms("enter"), "{}", hint.bindings[0].action);
            assert!(!hint.confirms("esc") && !hint.confirms("tab") && !hint.confirms("up"));
        }
        for hint in ["enter to decline · esc to confirm", "tab to amend · esc to cancel",
            "↑/↓ to navigate · space to toggle · esc to cancel", "Enter to save · Esc to cancel",
            "enter to expand"] {
            assert!(!parse(hint).unwrap().confirms("enter"), "{hint}");
        }
    }
    #[test]
    fn an_action_ends_before_its_punctuation() {
        // Claude Code 2.1.296 to 2.1.314 print the first-run notice as `Press Enter to continue…`.
        for row in ["Press Enter to continue…", "Press Enter to continue.", "Enter to select! · Esc to cancel…",
            "↑/↓ to navigate · enter to “choose” · esc to cancel"] {
            let hint = parse(row).unwrap();
            assert!(hint.confirms("enter"), "{row}");
            if row.contains("esc") {
                assert!(hint.binds("esc", "cancel"), "{row}");
            }
        }
        assert!(parse("Enter to select · Esc to cancel.").unwrap().binds("esc", "cancel"));
        assert_eq!(parse("Press Enter to continue…").unwrap().canonical(), "enter:continue");
        assert_eq!(parse("Press Enter to continue").unwrap().canonical(), "enter:continue");
        // Punctuation inside an action and another meaning stay.
        assert_eq!(parse("Enter to save, then exit").unwrap().action("enter"), Some("save, then exit"));
        assert!(!parse("Enter to exit…").unwrap().confirms("enter"));
        assert!(!parse("Enter to continue to settings").unwrap().confirms("enter"));
    }
    #[test]
    fn a_row_that_ends_inside_a_binding_is_cut() {
        // Ink wraps a hint after the separator, after a key, or after "to" or "for".
        for row in ["enter to", "esc", "tab to amend ·", "tab to amend · esc to", "tab to amend · esc",
            "tab to amend · for", "·", "enter to confirm · ↑/↓", "to", "for", "esc to", "↑/↓ for"] {
            assert!(cut(row), "{row}");
        }
        for row in ["", "   ", "enter to confirm", "tab to amend · esc to cancel", "❯ 1. Yes",
            "Do you want to proceed?", "to cancel", "ctrl+ to cancel", "Notes to", "first for"] {
            assert!(!cut(row), "{row}");
        }
    }
    #[test]
    fn an_edit_binding_names_a_modified_key_and_an_edit_action() {
        let legend = parse("↑/↓ to navigate · enter to select · ctrl+g to edit in VS Code · esc to cancel").unwrap();
        assert!(legend.edits());
        assert!(parse("^g to edit · Return to save").unwrap().edits());
        assert!(parse("shift+tab to edit the answer · esc to cancel").unwrap().edits());
        assert!(!parse("enter to edit the command · esc to cancel").unwrap().edits());
        assert!(!parse("ctrl+g to open settings · esc to cancel").unwrap().edits());
    }
    #[test]
    fn the_canonical_form_joins_the_keys_and_the_action_of_each_binding() {
        let hint = parse("Enter to Confirm · ESC to cancel").unwrap();
        assert_eq!(hint.canonical(), "enter:confirm · esc:cancel");
        assert_eq!(parse("↑/↓ to navigate").unwrap().canonical(), "up/down:navigate");
        assert_eq!(parse("Press Enter to continue").unwrap().canonical(), "enter:continue");
        assert_eq!(parse("Tab/Arrow keys to navigate").unwrap().canonical(), "tab/arrow:keys to navigate");
    }
    #[test]
    fn text_that_is_not_a_key_hint_is_none() {
        for row in ["", "   ", "Do you want to proceed?", "❯ 1. Yes",
            "Yes, and switch to auto mode · auto mode handles these prompts for you",
            "Ask · Release", "Use stable build", "enter", "enter to", "to cancel", "Esc",
            "ctrl+ to cancel", "a", "tab to amend · 2. No"] {
            assert!(parse(row).is_none(), "{row}");
        }
    }
}
