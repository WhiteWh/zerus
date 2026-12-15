//! One layout parser per agent reads a pane's text into the frame the agent
//! shows. It reads layout only: no title, label or explanation is compared
//! here.

mod claude;
mod startup;
#[cfg(test)]
mod tests;

use super::key_hint;
use serde_json::json;
use sha2::{Digest, Sha256};

/// What the agent shows: a notice to read on, or a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Notice,
    Choice,
}

/// One option of a choice: its label and the rows that describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FrameOption {
    pub label: String,
    pub description: Vec<String>,
}

/// A prompt the agent shows in the pane instead of its composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Frame {
    pub kind: Kind,
    /// The first text row of the frame.
    pub title: String,
    /// The rows between the title and the options, then the footer rows.
    pub body: Vec<String>,
    pub options: Vec<FrameOption>,
    /// The index of the marked option.
    pub selected: Option<usize>,
    /// The key bindings the frame prints.
    pub hint: Option<key_hint::Hint>,
    /// The hint's rows as the person reads them, joined with one space.
    pub hint_row: Option<String>,
    /// Whether the top of the frame is on screen.
    pub complete: bool,
    /// An option carries a state glyph, or a dashed separator divides the options.
    pub multi: bool,
    /// The hint offers a key that opens an editor.
    pub editor: bool,
    /// A full rule divides the options.
    pub sectioned: bool,
    /// The identity of everything shown.
    pub fingerprint: String,
}

impl Frame {
    /// What Enter does in this frame: the action its hint gives Enter. A
    /// frame that prints no hint, or whose hint gives Enter no action,
    /// confirms by the agent's convention.
    pub fn confirm(&self) -> &str {
        self.hint.as_ref().and_then(|hint| hint.action("enter")).unwrap_or("confirm")
    }

    /// Whether one Enter submits this frame: it continues a notice, or it
    /// confirms the highlighted option of a choice that needs no other key.
    pub fn answerable(&self) -> bool {
        if !self.complete {
            return false;
        }
        match self.kind {
            Kind::Notice => self.confirm() == "continue",
            Kind::Choice => {
                !self.multi && !self.editor && !self.sectioned && key_hint::CONFIRMING.contains(&self.confirm())
            }
        }
    }
}

/// The frame an agent shows at the bottom of a pane's plain text.
pub(super) fn parse(agent: &str, screen: &str) -> Option<Frame> {
    let frame = match agent {
        "claude" => claude::parse(screen)?,
        "codex" | "kimi" => startup::parse(agent, screen)?,
        _ => return None,
    };
    Some(Frame { fingerprint: fingerprint(agent, &frame), ..frame })
}

/// The rows as the person reads them: each whitespace run is one space,
/// blank rows are gone, and the rest follow each other parted by one space.
fn words(rows: &[String]) -> String {
    rows.iter()
        .map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|row| !row.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The identity of everything the person reads in the frame: its agent, its
/// kind, its words, its options, its key bindings and its flags. Layout never
/// changes it: spacing, wrapping, blank rows, the letter case of a hint and
/// the marked option are left out.
fn fingerprint(agent: &str, frame: &Frame) -> String {
    let kind = match frame.kind {
        Kind::Notice => "notice",
        Kind::Choice => "choice",
    };
    let options = frame.options.iter().map(|option| [option.label.clone(), words(&option.description)]).collect::<Vec<_>>();
    format!(
        "{:x}",
        Sha256::digest(
            json!([
                agent,
                kind,
                words(std::slice::from_ref(&frame.title)),
                words(&frame.body),
                options,
                frame.hint.as_ref().map(key_hint::Hint::canonical),
                [frame.multi, frame.editor, frame.sectioned],
            ])
            .to_string()
        )
    )
}
