//! Remove worktree after Terminate, and the batch cleanup review behind it,
//! ported from the Qt client (`SessionsWindow::terminateSession`,
//! `reviewTerminatedWorktrees`, `WorktreeBatchCleanupDialog`,
//! `WorktreeCleanupStatus`) as a pure state machine the view drives.
//!
//! The rules `AGENTS.md` asks for: removal only after the explicit Remove
//! worktree choice and an exactly successful termination; each folder is
//! reviewed first, and the background pass removes it only when the review
//! is verified, ready for exit cleanup, and its checkout ownership matches
//! the owner recorded at launch; anything else is kept for review with its
//! reason. An unknown outcome is final and never replayed; only a verified
//! refusal is reviewed again ("Check again").
use crate::actions::WorktreeCleanup;
use crate::worktree_review::{
    discardable_with_processes, exit_cleanup_ready, local_data, process_reviewable, removable,
    Removal, Removed,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod capture;
pub use capture::Capture;
mod report;
pub use report::{retained_notice, ArchiveIdentity};

/// The Terminate dialog's removal option and its texts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalOption {
    pub label: String,
    pub tooltip: String,
    pub informative: String,
}

/// Whether Terminate offers to remove the working folder: a live session
/// that keeps its archive (a tracked codex, claude or kimi session) in a
/// linked worktree, as its row says or an inspection of the exact run.
pub fn removal_offered(
    live: bool,
    tracked: bool,
    cmd: &str,
    row_worktree: bool,
    exact_inspection_worktree: bool,
) -> bool {
    let keeps_archive = live
        && tracked
        && matches!(
            cmd,
            "codex" | "claude" | "kimi" | "qwen" | "hermes" | "cursor" | "agy"
        );
    keeps_archive && (row_worktree || exact_inspection_worktree)
}

pub fn removal_option(machine: &str) -> RemovalOption {
    RemovalOption {
        label: "Remove the working folder after stopping".into(),
        tooltip: "Cleanup runs in the background. Unsaved work, unknown local files and folders in use are kept for review.".into(),
        informative: format!(
            "Computer: {machine}\nThe conversation and branch are kept. Folders that need review stay on disk."
        ),
    }
}

/// The confirm button with the option shown.
pub fn removal_button(checked: bool) -> &'static str {
    if checked {
        "Stop and remove folder"
    } else {
        "Stop and archive"
    }
}

/// Why a folder whose removal stopped partway stays.
pub const LEFTOVER: &str =
    "Git no longer tracks this folder, but files remain. Review them in Projects > Worktrees.";

/// After the dialog the session must still be the one asked about.
pub const STATE_CHANGED: &str = "The session state changed. Open its actions again.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Removed,
    Kept,
    /// Unknown: never repeated.
    Unconfirmed,
}

/// One folder of a cleanup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub host: String,
    pub machine: String,
    pub common_dir: String,
    /// A cleanup after Terminate (no branch deletion; archive restore kept).
    pub exit_cleanup: bool,
    /// The checkout owner recorded at launch; removal needs the same one.
    pub expected_owner_id: String,
    /// The worktree's review row; `{path, kind}` until reviewed.
    pub row: Value,
    pub status: Option<Status>,
    pub detail: String,
    pub review_error: String,
    pub verified: bool,
    pub offline: bool,
    pub forgotten: bool,
}

impl Entry {
    /// The folder of a session that terminated with the Remove choice
    /// (`reviewTerminatedWorktrees`). `reported` is the cleanup line the
    /// termination itself printed, if any: a removal or an unknown outcome
    /// there is final; a kept folder is reviewed.
    pub fn terminated(
        host: &str,
        machine: &str,
        root: &str,
        common_dir: &str,
        owner_id: &str,
        reported: Option<&WorktreeCleanup>,
    ) -> Option<Entry> {
        if root.is_empty() || common_dir.is_empty() {
            return None;
        }
        let mut entry = Entry {
            host: host.into(),
            machine: machine.into(),
            common_dir: common_dir.into(),
            exit_cleanup: true,
            expected_owner_id: owner_id.into(),
            row: serde_json::json!({"path": root, "kind": "linked"}),
            status: None,
            detail: String::new(),
            review_error: String::new(),
            verified: false,
            offline: false,
            forgotten: false,
        };
        if let Some(reported) = reported {
            if reported.path != root
                || reported.common_dir != common_dir
                || reported.status != "kept"
            {
                entry.status = Some(
                    if reported.path == root
                        && reported.common_dir == common_dir
                        && reported.status == "removed"
                    {
                        Status::Removed
                    } else {
                        Status::Unconfirmed
                    },
                );
                entry.detail = reported.reason.clone().unwrap_or_default();
            }
        }
        Some(entry)
    }

    fn path(&self) -> &str {
        self.row["path"].as_str().unwrap_or("")
    }

    fn terminal(&self) -> bool {
        matches!(self.status, Some(Status::Removed | Status::Unconfirmed))
    }

    fn discardable(&self) -> bool {
        (self.row["discardable"] == Value::Bool(true)
            && !self.row["discard_fingerprint"]
                .as_str()
                .unwrap_or("")
                .is_empty())
            || discardable_with_processes(&self.row)
    }

    /// Whether an explicit removal may target this folder now. Every desktop
    /// dialog shows exactly these folders as ready, so what it counts and what
    /// [`Cleanup::remove`] removes cannot drift apart.
    pub fn eligible(&self) -> bool {
        !self.terminal()
            && self.verified
            && (removable(&self.row) || self.discardable() || process_reviewable(&self.row))
    }

    /// Only the exact launch-owned archive or the original Done+Remove
    /// scope can use classified permission denials. Missing evidence blocks.
    fn ignores_permission_denials(&self, owned_exit: bool) -> bool {
        owned_exit
            && self.verified
            && self.exit_cleanup
            && !self.expected_owner_id.is_empty()
            && self.row["ownership_id"].as_str() == Some(self.expected_owner_id.as_str())
            && crate::worktree_review::permission_denials_complete(&self.row)
            && self.row["unreadable_processes"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
    }

    /// Ready for the original exit pass, with the same launch ownership and
    /// every file, session and readable process protection still enforced.
    fn automatic_ready(&self, confirmed_remove: bool) -> bool {
        let row = if self.ignores_permission_denials(confirmed_remove)
            && self.row["process_fingerprint"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        {
            std::borrow::Cow::Owned(crate::worktree_review::without_permission_denials(
                &self.row,
            ))
        } else {
            std::borrow::Cow::Borrowed(&self.row)
        };
        self.eligible()
            && self.exit_cleanup
            && !self.expected_owner_id.is_empty()
            && self.row["ownership_id"].as_str() == Some(self.expected_owner_id.as_str())
            && exit_cleanup_ready(&row)
    }
}

/// The user's explicit consents for a manual removal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consents {
    pub local_files: bool,
    pub discard_changes: bool,
    /// Remove even if some running programs cannot be checked (five minutes,
    /// this folder only, held by `hgs`).
    pub unchecked_processes: bool,
    pub merged_branches: bool,
}

/// What the cleanup asks of its caller.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Review this folder: `hgs worktrees review --path COMMON_DIR --worktree
    /// PATH` on `host`.
    Review {
        index: usize,
        host: String,
        common_dir: String,
        worktree: String,
    },
    /// Remove this folder.
    Remove {
        index: usize,
        host: String,
        removal: Removal,
    },
    /// Waiting for the user.
    Idle,
    /// Nothing left.
    Done,
}

/// A cleanup of several folders: reviews first, then removals one at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct Cleanup {
    pub entries: Vec<Entry>,
    background: bool,
    archived: bool,
    review_index: usize,
    index: usize,
    running: bool,
    automatic: bool,
    auto_scheduled: bool,
    stop: bool,
    consents: Consents,
}

impl Cleanup {
    /// The background cleanup after Terminate.
    pub fn after_termination(entries: Vec<Entry>) -> Cleanup {
        Cleanup::new(entries, true)
    }

    /// A cleanup the user started from a review.
    pub fn manual(entries: Vec<Entry>) -> Cleanup {
        Cleanup::new(entries, false)
    }

    /// Outcomes already observed by Archive. Inspecting them never reviews or
    /// removes again; a verified refusal needs the existing Check again flow.
    pub fn retained(entries: Vec<Entry>) -> Cleanup {
        let count = entries.len();
        let mut cleanup = Cleanup::new(entries, false);
        cleanup.review_index = count;
        cleanup.auto_scheduled = true;
        cleanup
    }

    /// Ordinary Archive has no program-stop permit. A fresh manual file
    /// review still uses the host's complete permission-denial proof.
    pub fn archived(entry: Entry) -> Cleanup {
        let mut cleanup = Self::retained(vec![entry]);
        cleanup.archived = true;
        cleanup
    }

    fn new(entries: Vec<Entry>, background: bool) -> Cleanup {
        Cleanup {
            entries,
            background,
            archived: false,
            review_index: 0,
            index: 0,
            running: false,
            automatic: false,
            auto_scheduled: false,
            stop: false,
            consents: Consents::default(),
        }
    }

    pub fn busy(&self) -> bool {
        self.running || self.review_index < self.entries.len()
    }

    pub fn count(&self, status: Status) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.status == Some(status))
            .count()
    }

    /// Whether a refused folder can be reviewed again.
    pub fn can_refresh(&self) -> bool {
        self.entries.iter().any(|entry| !entry.terminal())
    }

    /// The next step: the next review, then (all reviewed) the background
    /// pass or waiting for the user.
    pub fn step(&mut self) -> Step {
        if self.running {
            return self.next_removal();
        }
        while self.review_index < self.entries.len() {
            let index = self.review_index;
            let entry = &mut self.entries[index];
            if entry.terminal() {
                self.review_index += 1;
                continue;
            }
            entry.verified = false;
            if entry.offline || entry.common_dir.is_empty() {
                entry.review_error = "Reconnect this computer to check the folder.".into();
                self.finish_review();
                continue;
            }
            return Step::Review {
                index,
                host: entry.host.clone(),
                common_dir: entry.common_dir.clone(),
                worktree: entry.path().to_owned(),
            };
        }
        let automatic = !self.auto_scheduled
            && (self.background
                || (!self.entries.is_empty()
                    && self
                        .entries
                        .iter()
                        .all(|entry| entry.automatic_ready(false))));
        if automatic {
            self.auto_scheduled = true;
            return self.start(true, Consents::default());
        }
        if self.entries.iter().all(Entry::terminal) {
            Step::Done
        } else {
            Step::Idle
        }
    }

    /// A review's reply for the folder under review: verified only when it
    /// names exactly one row for that path in that repository. Returns the
    /// next step.
    pub fn reviewed(
        &mut self,
        host: &str,
        common_dir: &str,
        reply: Result<&Value, String>,
    ) -> Step {
        let Some(entry) = self.entries.get_mut(self.review_index) else {
            return self.step();
        };
        match reply {
            Ok(data) => {
                let target = entry.path().to_owned();
                let same = host == entry.host
                    && common_dir == entry.common_dir
                    && data["state"] == "ok"
                    && data["common_dir"].as_str() == Some(entry.common_dir.as_str());
                let matching = |key: &str| -> Vec<&Value> {
                    if !same {
                        return Vec::new();
                    }
                    data[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|row| row["path"].as_str() == Some(target.as_str()))
                        .collect()
                };
                let rows = matching("worktrees");
                let leftovers = matching("leftovers");
                if rows.len() == 1 {
                    entry.row = rows[0].clone();
                    entry.verified = true;
                } else if rows.is_empty()
                    && leftovers.len() == 1
                    && leftovers[0]["kind"] == "leftover"
                    && leftovers[0]["verdict"] == "partially_removed"
                {
                    // Git stopped tracking the folder while files remain: never
                    // removable here, kept for review where leftovers are handled.
                    entry.row = leftovers[0].clone();
                    entry.verified = true;
                    entry.detail = LEFTOVER.into();
                } else {
                    entry.review_error =
                        "Could not verify this folder. Check again after reconnecting.".into();
                }
            }
            Err(error) => entry.review_error = error,
        }
        self.finish_review();
        self.step()
    }

    fn finish_review(&mut self) {
        if let Some(entry) = self.entries.get_mut(self.review_index) {
            if !entry.eligible() {
                entry.status = Some(Status::Kept);
            }
        }
        self.review_index += 1;
    }

    /// The consents the reviewed folders need before the user may remove
    /// them: local files, uncommitted changes, unchecked programs.
    pub fn required(&self) -> Consents {
        let mut required = Consents::default();
        for entry in self.entries.iter().filter(|entry| entry.eligible()) {
            required.local_files |= local_data(&entry.row);
            required.discard_changes |= entry.discardable();
            required.unchecked_processes |= !entry
                .ignores_permission_denials(self.background || self.archived)
                && (process_reviewable(&entry.row) || discardable_with_processes(&entry.row));
        }
        required
    }

    /// The user removes the reviewed folders with these consents; nothing
    /// starts while one the folders need is missing.
    pub fn remove(&mut self, consents: Consents) -> Step {
        let required = self.required();
        let missing = (required.local_files && !consents.local_files)
            || (required.discard_changes && !consents.discard_changes)
            || (required.unchecked_processes && !consents.unchecked_processes);
        if self.busy() || missing || !self.entries.iter().any(Entry::eligible) {
            return Step::Idle;
        }
        self.start(false, consents)
    }

    fn start(&mut self, automatic: bool, consents: Consents) -> Step {
        self.running = true;
        self.automatic = automatic;
        self.consents = consents;
        self.index = 0;
        self.next_removal()
    }

    fn next_removal(&mut self) -> Step {
        while self.index < self.entries.len() {
            let index = self.index;
            let automatic = self.automatic;
            let consents = self.consents;
            let entry = &mut self.entries[index];
            if entry.terminal() {
                self.index += 1;
                continue;
            }
            if self.stop
                || !entry.eligible()
                || (automatic && !entry.automatic_ready(self.background))
            {
                entry.status = Some(Status::Kept);
                if self.stop {
                    entry.verified = false;
                }
                self.index += 1;
                continue;
            }
            let row = &entry.row;
            let text = |key: &str| row[key].as_str().unwrap_or("").to_owned();
            let removal = Removal {
                path: text("path"),
                common_dir: entry.common_dir.clone(),
                fingerprint: text("fingerprint"),
                delete_branch: !automatic
                    && consents.merged_branches
                    && row["merged"] == Value::Bool(true),
                ignored_fingerprint: if (automatic || consents.local_files) && local_data(row) {
                    text("ignored_fingerprint")
                } else {
                    String::new()
                },
                discard_fingerprint: if !automatic && consents.discard_changes {
                    text("discard_fingerprint")
                } else {
                    String::new()
                },
                process_fingerprint: if entry
                    .ignores_permission_denials(self.background || self.archived)
                    && !text("process_fingerprint").is_empty()
                {
                    format!(
                        "{}{}",
                        crate::worktree_review::PERMISSION_DENIALS_PREFIX,
                        text("process_fingerprint")
                    )
                } else if !automatic
                    && consents.unchecked_processes
                    && (process_reviewable(row) || discardable_with_processes(row))
                {
                    text("process_fingerprint")
                } else {
                    String::new()
                },
                preserve_archive_restore: entry.exit_cleanup
                    && row["archive_restore_ready"] == Value::Bool(true),
            };
            return Step::Remove {
                index,
                host: entry.host.clone(),
                removal,
            };
        }
        self.running = false;
        self.automatic = false;
        if self.entries.iter().all(Entry::terminal) {
            Step::Done
        } else {
            Step::Idle
        }
    }

    /// The removal's outcome for the folder in flight, and the next step. A
    /// verified refusal needs a new review before another attempt.
    pub fn removed(&mut self, outcome: &Removed) -> Step {
        let Some(entry) = self.entries.get_mut(self.index) else {
            return self.step();
        };
        match outcome {
            Removed::Done { reply } => {
                entry.status = Some(Status::Removed);
                entry.detail = reply["branch_error"].as_str().unwrap_or("").into();
                entry.forgotten = reply["status"] == "forgotten";
            }
            Removed::Refused { reply, detail } => {
                entry.status = Some(if reply["status"] == "kept" {
                    Status::Kept
                } else {
                    Status::Unconfirmed
                });
                entry.detail = detail.clone();
                entry.verified = false;
            }
            Removed::Unknown { detail } => {
                entry.status = Some(Status::Unconfirmed);
                entry.detail = detail.clone();
                entry.verified = false;
            }
        }
        self.index += 1;
        self.next_removal()
    }

    /// Keep the folders not yet removed; the one in flight finishes.
    pub fn stop(&mut self) {
        self.stop = true;
    }

    /// "Check again": review every folder that is not final.
    pub fn review_remaining(&mut self) {
        if self.busy() || !self.can_refresh() {
            return;
        }
        self.auto_scheduled = true;
        self.stop = false;
        self.index = 0;
        self.review_index = 0;
        for entry in &mut self.entries {
            if !entry.terminal() {
                entry.verified = false;
                entry.review_error.clear();
                entry.detail.clear();
                entry.status = None;
            }
        }
    }

    /// An exact archive or original Done+Remove may hide classified denials.
    /// Generic manual reviews never infer that scope from a row status.
    pub fn presentation_row<'a>(&self, entry: &'a Entry) -> std::borrow::Cow<'a, Value> {
        if entry.ignores_permission_denials(self.background || self.archived) {
            std::borrow::Cow::Owned(crate::worktree_review::without_permission_denials(
                &entry.row,
            ))
        } else {
            std::borrow::Cow::Borrowed(&entry.row)
        }
    }

    /// Why the first kept folder stayed.
    pub fn retained_reason(&self) -> Option<String> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.status == Some(Status::Kept))?;
        let first = |text: &str| -> String {
            text.split('\n')
                .next()
                .unwrap_or("")
                .chars()
                .take(180)
                .collect()
        };
        if !entry.detail.is_empty() {
            return Some(first(&entry.detail));
        }
        if !entry.review_error.is_empty() {
            return Some(first(&entry.review_error));
        }
        let row = self.presentation_row(entry);
        let has = |code: &str| crate::worktree_review::has_reason(&row, &[code]);
        Some(if has("processes") {
            "A running program uses the folder.".into()
        } else if has("sessions") {
            "Another session uses the folder.".into()
        } else if has("processes_unavailable") {
            "Some running programs could not be checked.".into()
        } else if entry.discardable() {
            "Uncommitted changes need review.".into()
        } else if local_data(&row) {
            "Local files need review.".into()
        } else if entry.expected_owner_id.is_empty()
            || row["ownership_id"].as_str() != Some(entry.expected_owner_id.as_str())
        {
            "Checkout ownership needs review.".into()
        } else {
            crate::worktree_review::summary(&row)
                .join(" ")
                .chars()
                .take(180)
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ready_row(owner: &str) -> Value {
        json!({"kind": "linked", "verdict": "ready", "path": "/home/example/repo-work-1", "fingerprint": "f1",
               "ownership_id": owner, "zerus_owned": true, "archive_restore_ready": true, "reasons": [],
               "changes": 0, "untracked": 0, "disk_complete": true, "ignored_complete": true, "ignored_count": 0,
               "integration": {"kind": "ancestor", "base": "main"}, "merged": true})
    }

    fn review_of(row: Value) -> Value {
        json!({"state": "ok", "common_dir": "/home/example/repo/.git", "worktrees": [row]})
    }

    fn terminated(owner: &str) -> Entry {
        Entry::terminated(
            "studio",
            "studio",
            "/home/example/repo-work-1",
            "/home/example/repo/.git",
            owner,
            None,
        )
        .unwrap()
    }

    fn denied_row() -> Value {
        let mut row = ready_row("owner-1");
        row["verdict"] = json!("blocked");
        row["reasons"] = json!([{"code":"processes_unavailable","message":"hidden paths"}]);
        row["process_fingerprint"] = json!("v2:1000:original-proof");
        row["unreadable_processes"] = json!([{"pid":7,"command":"protected","identity":"original-birth","cwd":true,"executable":false,"files":true}]);
        row["process_coverage"] = json!({"abi":crate::worktree_review::PERMISSION_DENIALS_ABI,
            "complete":true,"open_files_checked":true,"permission_denials":1});
        row
    }

    #[test]
    fn original_done_remove_uses_only_the_strict_permission_denial_proof() {
        let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
        assert!(matches!(cleanup.step(), Step::Review { .. }));
        let row = denied_row();
        let Step::Remove { removal, .. } = cleanup.reviewed(
            "studio",
            "/home/example/repo/.git",
            Ok(&review_of(row.clone())),
        ) else {
            panic!("original confirmed Remove should ignore classified permission denials");
        };
        assert_eq!(
            removal.process_fingerprint,
            format!(
                "{}v2:1000:original-proof",
                crate::worktree_review::PERMISSION_DENIALS_PREFIX
            )
        );
        assert!(!removal.delete_branch);
        assert!(removal.preserve_archive_restore);
        assert_eq!(
            cleanup.entries[0].row, row,
            "the original Root row/proof is unchanged"
        );
        let visible = cleanup.presentation_row(&cleanup.entries[0]);
        assert_eq!(visible["unreadable_processes"], json!([]));
        assert!(visible["reasons"].as_array().unwrap().is_empty());
    }

    #[test]
    fn exact_archive_does_not_repeat_the_hidden_process_question_or_auto_remove() {
        let mut entry = terminated("owner-1");
        entry.status = Some(Status::Kept);
        let mut cleanup = Cleanup::archived(entry);
        cleanup.review_remaining();
        assert!(matches!(cleanup.step(), Step::Review { .. }));
        let mut row = denied_row();
        row["ignored_count"] = json!(1);
        row["ignored_fingerprint"] = json!("local");
        assert_eq!(
            cleanup.reviewed("studio", "/home/example/repo/.git", Ok(&review_of(row))),
            Step::Idle
        );
        assert!(cleanup.required().local_files);
        assert!(!cleanup.required().unchecked_processes);
        assert_eq!(cleanup.remove(Consents::default()), Step::Idle);
        let Step::Remove { removal, .. } = cleanup.remove(Consents {
            local_files: true,
            ..Consents::default()
        }) else {
            panic!("expected an explicitly confirmed removal");
        };
        assert_eq!(removal.ignored_fingerprint, "local");
        assert!(!removal.delete_branch && removal.preserve_archive_restore);
        assert!(removal
            .process_fingerprint
            .starts_with(crate::worktree_review::PERMISSION_DENIALS_PREFIX));
    }

    #[test]
    fn permission_denial_scope_never_comes_from_manual_or_retained_status() {
        let row = denied_row();
        let mut manual = Cleanup::manual(vec![terminated("owner-1")]);
        assert!(matches!(manual.step(), Step::Review { .. }));
        assert_eq!(
            manual.reviewed(
                "studio",
                "/home/example/repo/.git",
                Ok(&review_of(row.clone()))
            ),
            Step::Idle
        );
        assert!(manual.required().unchecked_processes);
        assert_eq!(
            manual.presentation_row(&manual.entries[0])["unreadable_processes"],
            row["unreadable_processes"]
        );
        let mut original = Cleanup::after_termination(vec![terminated("owner-1")]);
        original.entries[0].status = Some(Status::Unconfirmed);
        original.entries[0].verified = true;
        original.entries[0].row = row;
        assert_eq!(
            original.step(),
            Step::Done,
            "unknown removal remains terminal"
        );
        let retained = Cleanup::retained(original.entries.clone());
        assert!(
            !retained.presentation_row(&retained.entries[0])["unreadable_processes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn access_denials_do_not_hide_other_blockers_or_incomplete_evidence() {
        let mutations: Vec<(&str, Value)> = vec![
            ("old/generic uncertainty", Value::Null),
            (
                "incomplete",
                json!({"abi":crate::worktree_review::PERMISSION_DENIALS_ABI,"complete":false,"open_files_checked":true,"permission_denials":1}),
            ),
            (
                "files not checked",
                json!({"abi":crate::worktree_review::PERMISSION_DENIALS_ABI,"complete":true,"open_files_checked":false,"permission_denials":1}),
            ),
            (
                "mismatched count",
                json!({"abi":crate::worktree_review::PERMISSION_DENIALS_ABI,"complete":true,"open_files_checked":true,"permission_denials":2}),
            ),
        ];
        for (label, coverage) in mutations {
            let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
            let mut row = denied_row();
            row["process_coverage"] = coverage;
            assert!(matches!(cleanup.step(), Step::Review { .. }));
            assert!(
                !matches!(
                    cleanup.reviewed("studio", "/home/example/repo/.git", Ok(&review_of(row))),
                    Step::Remove { .. }
                ),
                "{label}"
            );
        }
        for process in [
            json!({"pid":7}),
            json!({"pid":7,"identity":"original-birth","cwd":false,"executable":false,"files":false}),
            json!({"pid":7,"identity":"original-birth","cwd":true,"executable":false}),
            json!({"pid":0,"identity":"original-birth","cwd":true,"executable":false,"files":false}),
        ] {
            let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
            let mut row = denied_row();
            row["unreadable_processes"] = json!([process]);
            assert!(matches!(cleanup.step(), Step::Review { .. }));
            assert!(!matches!(
                cleanup.reviewed("studio", "/home/example/repo/.git", Ok(&review_of(row))),
                Step::Remove { .. }
            ));
        }
        for reason in [
            "processes",
            "sessions",
            "status_unavailable",
            "changes",
            "locked",
        ] {
            let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
            let mut row = denied_row();
            row["reasons"]
                .as_array_mut()
                .unwrap()
                .push(json!({"code":reason}));
            assert!(matches!(cleanup.step(), Step::Review { .. }));
            assert!(
                !matches!(
                    cleanup.reviewed("studio", "/home/example/repo/.git", Ok(&review_of(row))),
                    Step::Remove { .. }
                ),
                "{reason}"
            );
        }
        let mut cleanup = Cleanup::after_termination(vec![terminated("another-owner")]);
        assert!(matches!(cleanup.step(), Step::Review { .. }));
        assert!(!matches!(
            cleanup.reviewed(
                "studio",
                "/home/example/repo/.git",
                Ok(&review_of(denied_row()))
            ),
            Step::Remove { .. }
        ));
    }

    #[test]
    fn retained_archive_outcomes_never_start_another_review_or_removal() {
        let mut kept = terminated("owner-1");
        kept.status = Some(Status::Kept);
        kept.row = ready_row("owner-1");
        kept.verified = true;
        let mut cleanup = Cleanup::retained(vec![kept]);
        assert!(!cleanup.busy());
        assert_eq!(cleanup.step(), Step::Idle);
        assert!(cleanup.can_refresh());
        cleanup.entries[0].status = Some(Status::Unconfirmed);
        assert!(!cleanup.can_refresh());
        assert_eq!(cleanup.step(), Step::Done);
    }

    #[test]
    fn refused_follow_up_review_keeps_explicit_removal_available() {
        let mut entry = terminated("owner-1");
        entry.status = Some(Status::Kept);
        let mut cleanup = Cleanup::retained(vec![entry]);
        cleanup.review_remaining();
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!("refused follow-up must review again")
        };
        let next = cleanup.reviewed(&host, &common_dir, Ok(&review_of(ready_row("owner-1"))));
        assert_eq!(next, Step::Idle);
        assert!(!cleanup.busy());
        assert!(matches!(
            cleanup.remove(Consents::default()),
            Step::Remove { .. }
        ));
    }

    #[test]
    fn terminate_offers_removal_with_qt_texts() {
        assert!(removal_offered(true, true, "claude", true, false));
        assert!(removal_offered(true, true, "codex", false, true));
        assert!(
            !removal_offered(true, true, "opencode", true, true),
            "no archive kept"
        );
        assert!(
            !removal_offered(true, true, "claude", false, false),
            "not a worktree"
        );
        assert!(
            !removal_offered(false, true, "claude", true, true),
            "not live"
        );
        let option = removal_option("studio");
        assert_eq!(option.label, "Remove the working folder after stopping");
        assert_eq!(option.informative, "Computer: studio\nThe conversation and branch are kept. Folders that need review stay on disk.");
        assert_eq!(
            (removal_button(true), removal_button(false)),
            ("Stop and remove folder", "Stop and archive")
        );
    }

    #[test]
    fn the_background_pass_removes_only_an_owned_ready_folder() {
        let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
        let Step::Review {
            index,
            host,
            common_dir,
            worktree,
        } = cleanup.step()
        else {
            panic!("review first")
        };
        assert_eq!(
            (index, host.as_str(), worktree.as_str()),
            (0, "studio", "/home/example/repo-work-1")
        );
        cleanup.reviewed(&host, &common_dir, Ok(&review_of(ready_row("owner-1"))));
        let Step::Remove { removal, .. } = cleanup.step() else {
            panic!("removal")
        };
        assert_eq!(removal.fingerprint, "f1");
        assert!(
            removal.preserve_archive_restore && !removal.delete_branch,
            "branches stay after Terminate"
        );
        assert!(removal.process_fingerprint.is_empty() && removal.discard_fingerprint.is_empty());
        cleanup.removed(&Removed::Done {
            reply: json!({"status": "removed"}),
        });
        assert_eq!(cleanup.step(), Step::Done);
        assert_eq!(cleanup.count(Status::Removed), 1);
    }

    #[test]
    fn anything_uncertain_is_kept_for_review_with_its_reason() {
        let cases: Vec<(Value, &str)> = vec![
            (
                ready_row("someone-else"),
                "Checkout ownership needs review.",
            ),
            (
                {
                    let mut row = ready_row("owner-1");
                    row["verdict"] = json!("review");
                    row["changes"] = json!(2);
                    row
                },
                "",
            ),
            (
                {
                    let mut row = ready_row("owner-1");
                    row["verdict"] = json!("blocked");
                    row["reasons"] = json!([{"code": "processes", "message": "x"}]);
                    row
                },
                "A running program uses the folder.",
            ),
        ];
        for (row, reason) in cases {
            let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
            let Step::Review {
                host, common_dir, ..
            } = cleanup.step()
            else {
                panic!()
            };
            assert_eq!(
                cleanup.reviewed(&host, &common_dir, Ok(&review_of(row))),
                Step::Idle,
                "nothing removed"
            );
            assert_eq!(cleanup.count(Status::Kept), 1);
            if !reason.is_empty() {
                assert_eq!(cleanup.retained_reason().as_deref(), Some(reason));
            }
        }
        // A missing owner recorded at launch never removes.
        let mut cleanup = Cleanup::after_termination(vec![terminated("")]);
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        assert_eq!(
            cleanup.reviewed(&host, &common_dir, Ok(&review_of(ready_row("")))),
            Step::Idle
        );
        // An unverified review keeps the folder with its error.
        let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        cleanup.reviewed(
            &host,
            &common_dir,
            Ok(&json!({"state": "ok", "common_dir": "/other/.git", "worktrees": []})),
        );
        assert_eq!(cleanup.step(), Step::Idle);
        assert_eq!(
            cleanup.retained_reason().as_deref(),
            Some("Could not verify this folder. Check again after reconnecting.")
        );
    }

    // zerus-ty94 #2: a targeted review reports the folder's own leftover after
    // a removal stopped partway. It is kept with that reason, never removed and
    // never shown as an unverified folder; another folder's leftover is not it.
    #[test]
    fn a_partially_removed_folder_is_kept_with_its_own_reason() {
        let leftover = |path: &str| {
            json!({"path": path, "kind": "leftover", "verdict": "partially_removed",
                   "common_dir": "/home/example/repo/.git", "fingerprint": "f2", "deletable": true,
                   "reasons": [], "removal": {"path": path, "status": "partial"}})
        };
        let reply = |path: &str| {
            json!({"state": "ok", "common_dir": "/home/example/repo/.git", "worktrees": [],
                   "leftovers": [leftover(path)]})
        };
        let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        assert_eq!(
            cleanup.reviewed(&host, &common_dir, Ok(&reply("/home/example/repo-work-1"))),
            Step::Idle,
            "a leftover is never removed here"
        );
        assert_eq!(cleanup.count(Status::Kept), 1);
        assert_eq!(cleanup.retained_reason().as_deref(), Some(LEFTOVER));
        assert!(cleanup.entries[0].review_error.is_empty());
        assert_eq!(cleanup.entries[0].row["kind"], "leftover");
        // Another folder's leftover, or one from another repository, is not this one.
        for other in [reply("/home/example/repo-work-2"), {
            let mut value = reply("/home/example/repo-work-1");
            value["common_dir"] = json!("/other/.git");
            value
        }] {
            let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
            let Step::Review {
                host, common_dir, ..
            } = cleanup.step()
            else {
                panic!()
            };
            cleanup.reviewed(&host, &common_dir, Ok(&other));
            assert_eq!(
                cleanup.retained_reason().as_deref(),
                Some("Could not verify this folder. Check again after reconnecting.")
            );
        }
    }

    #[test]
    fn an_unknown_outcome_is_never_replayed() {
        let mut cleanup = Cleanup::after_termination(vec![terminated("owner-1")]);
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        cleanup.reviewed(&host, &common_dir, Ok(&review_of(ready_row("owner-1"))));
        assert!(matches!(cleanup.step(), Step::Remove { .. }));
        cleanup.removed(&Removed::Unknown {
            detail: "timed out".into(),
        });
        assert_eq!(cleanup.step(), Step::Done);
        cleanup.review_remaining();
        assert_eq!(cleanup.step(), Step::Done, "no review, no removal again");
        assert_eq!(cleanup.count(Status::Unconfirmed), 1);
        // A verified refusal can be checked again.
        let mut refused = Cleanup::after_termination(vec![terminated("owner-1")]);
        let Step::Review {
            host, common_dir, ..
        } = refused.step()
        else {
            panic!()
        };
        refused.reviewed(&host, &common_dir, Ok(&review_of(ready_row("owner-1"))));
        refused.step();
        refused.removed(&Removed::Refused {
            reply: json!({"status": "kept"}),
            detail: "A program started.".into(),
        });
        assert_eq!(refused.step(), Step::Idle);
        assert_eq!(
            refused.retained_reason().as_deref(),
            Some("A program started.")
        );
        refused.review_remaining();
        assert!(matches!(refused.step(), Step::Review { .. }));
    }

    #[test]
    fn the_termination_s_own_report_is_respected() {
        let reported = |status: &str, common_dir: &str| WorktreeCleanup {
            status: status.into(),
            path: "/r-w".into(),
            common_dir: common_dir.into(),
            reason: Some("policy".into()),
            archive: None,
            review: None,
            details_omitted: false,
        };
        let removed = Entry::terminated(
            "",
            "arch",
            "/r-w",
            "/r/.git",
            "o",
            Some(&reported("removed", "/r/.git")),
        )
        .unwrap();
        assert_eq!(removed.status, Some(Status::Removed));
        let other = Entry::terminated(
            "",
            "arch",
            "/r-w",
            "/r/.git",
            "o",
            Some(&reported("removed", "/x/.git")),
        )
        .unwrap();
        assert_eq!(other.status, Some(Status::Unconfirmed));
        let kept = Entry::terminated(
            "",
            "arch",
            "/r-w",
            "/r/.git",
            "o",
            Some(&reported("kept", "/r/.git")),
        )
        .unwrap();
        assert_eq!(kept.status, None, "a kept folder is reviewed");
        assert!(Entry::terminated("", "arch", "", "/r/.git", "o", None).is_none());
        let mut cleanup = Cleanup::after_termination(vec![removed]);
        assert_eq!(cleanup.step(), Step::Done);
    }

    /// Every dialog counts exactly `Entry::eligible`: a removed or unknown
    /// folder is never a target, and a verified refusal needs a fresh review
    /// before another removal (no retry without Check again).
    #[test]
    fn only_a_freshly_verified_folder_that_is_not_settled_is_eligible() {
        let reviewed = || {
            let mut entry = terminated("o");
            entry.exit_cleanup = false;
            entry.verified = true;
            entry.row = ready_row("o");
            entry
        };
        assert!(reviewed().eligible());
        for settled in [Status::Removed, Status::Unconfirmed] {
            let mut entry = reviewed();
            entry.status = Some(settled);
            assert!(!entry.eligible(), "{settled:?} is never a target (U4)");
        }
        let mut entry = reviewed();
        entry.verified = false;
        assert!(
            !entry.eligible(),
            "an unverified folder is never a target (U2)"
        );
        // Probe PV: after a verified refusal, Remove again without Check again
        // stays idle; only a fresh review admits the folder again.
        let mut cleanup = Cleanup::manual(vec![{
            let mut entry = terminated("o");
            entry.exit_cleanup = false;
            entry
        }]);
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        cleanup.reviewed(&host, &common_dir, Ok(&review_of(ready_row("o"))));
        let Step::Remove { .. } = cleanup.remove(Consents::default()) else {
            panic!()
        };
        assert_eq!(
            cleanup.removed(&Removed::Refused {
                reply: json!({"status": "kept"}),
                detail: "Folder kept.".into()
            }),
            Step::Idle
        );
        assert!(!cleanup.entries[0].eligible());
        assert_eq!(
            cleanup.remove(Consents::default()),
            Step::Idle,
            "no retry without a fresh review"
        );
        cleanup.review_remaining();
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        cleanup.reviewed(&host, &common_dir, Ok(&review_of(ready_row("o"))));
        assert!(matches!(
            cleanup.remove(Consents::default()),
            Step::Remove { .. }
        ));
    }

    #[test]
    fn a_manual_removal_uses_only_the_consents_given() {
        let unchecked = |fingerprint: &str| {
            let mut row = ready_row("o");
            row["verdict"] = json!("blocked");
            row["reasons"] = json!([{"code": "processes_unavailable", "message": "x"}]);
            row["process_fingerprint"] = json!(fingerprint);
            row
        };
        let mut entry = terminated("o");
        entry.exit_cleanup = false;
        let mut cleanup = Cleanup::manual(vec![entry]);
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        assert_eq!(
            cleanup.reviewed(&host, &common_dir, Ok(&review_of(unchecked("p1")))),
            Step::Idle,
            "waits for the user"
        );
        assert!(cleanup.required().unchecked_processes);
        assert_eq!(
            cleanup.remove(Consents::default()),
            Step::Idle,
            "the consent is missing"
        );
        let consents = Consents {
            unchecked_processes: true,
            merged_branches: true,
            ..Consents::default()
        };
        let Step::Remove { removal, .. } = cleanup.remove(consents) else {
            panic!()
        };
        assert_eq!(removal.process_fingerprint, "p1");
        assert!(removal.delete_branch);
        assert!(!removal.preserve_archive_restore);
        // A verified refusal is reviewed again before another removal.
        assert_eq!(
            cleanup.removed(&Removed::Refused {
                reply: json!({"status": "kept"}),
                detail: "Programs not checked.".into()
            }),
            Step::Idle
        );
        cleanup.review_remaining();
        let Step::Review {
            host, common_dir, ..
        } = cleanup.step()
        else {
            panic!()
        };
        cleanup.reviewed(&host, &common_dir, Ok(&review_of(unchecked("p2"))));
        let Step::Remove { removal, .. } = cleanup.remove(consents) else {
            panic!()
        };
        assert_eq!(
            removal.process_fingerprint, "p2",
            "the new review's fingerprint"
        );
    }

    /// zerus-k2ga: changes beside hidden programs need the discard and the
    /// process consent together; neither alone starts the removal.
    #[test]
    fn a_dirty_checkout_beside_hidden_programs_needs_both_consents() {
        let mut row = ready_row("o");
        row["verdict"] = json!("blocked");
        row["reasons"] = json!([
            {"code": "changes", "message": "x"},
            {"code": "processes_unavailable", "message": "y"}
        ]);
        row["discardable"] = json!(false);
        row["discard_fingerprint"] = json!("d1");
        row["process_fingerprint"] = json!("p1");
        let reviewed = |row: &Value| {
            let mut entry = terminated("o");
            entry.exit_cleanup = false;
            let mut cleanup = Cleanup::manual(vec![entry]);
            let Step::Review {
                host, common_dir, ..
            } = cleanup.step()
            else {
                panic!()
            };
            cleanup.reviewed(&host, &common_dir, Ok(&review_of(row.clone())));
            cleanup
        };
        // An hgs that does not offer the combined consent: nothing to accept.
        let older = reviewed(&row);
        assert_eq!(older.required(), Consents::default());
        row["discardable_with_process_consent"] = json!(true);
        let mut cleanup = reviewed(&row);
        let required = cleanup.required();
        assert!(required.discard_changes && required.unchecked_processes);
        for partial in [
            Consents {
                discard_changes: true,
                ..Consents::default()
            },
            Consents {
                unchecked_processes: true,
                ..Consents::default()
            },
        ] {
            assert_eq!(cleanup.remove(partial), Step::Idle);
        }
        let Step::Remove { removal, .. } = cleanup.remove(Consents {
            discard_changes: true,
            unchecked_processes: true,
            ..Consents::default()
        }) else {
            panic!()
        };
        assert_eq!(
            (
                removal.discard_fingerprint.as_str(),
                removal.process_fingerprint.as_str()
            ),
            ("d1", "p1")
        );
        // Local files outside Git need their own reviewed fingerprint (V2).
        let mut local = row.clone();
        local["ignored_count"] = json!(1);
        local["ignored_fingerprint"] = json!("");
        assert_eq!(reviewed(&local).required(), Consents::default());
        local["ignored_fingerprint"] = json!("i1");
        let required = reviewed(&local).required();
        assert!(required.local_files && required.discard_changes && required.unchecked_processes);
        // Another blocker is never accepted with them.
        row["reasons"]
            .as_array_mut()
            .unwrap()
            .push(json!({"code": "sessions", "message": "z"}));
        assert_eq!(reviewed(&row).required(), Consents::default());
    }
}
