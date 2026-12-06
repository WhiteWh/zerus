//! Linux verified input adds the ordinary input state gates to the launch proof.
use super::*;
pub(super) use crate::state::native_launch::Witness;

pub(super) fn witness(record: &Value) -> Option<Witness> {
    Witness::read_checked(record, established)
}

pub(in crate::state) fn witness_for_inspection(record: &Value) -> bool {
    witness(record).is_some()
}

pub(in crate::state) fn established(record: &Value) -> bool {
    string(record, "expected_id").is_empty()
        && string(record, "error").is_empty()
        && record["last_event_at"].as_f64().is_some_and(|at| at > 0.0)
        && ["paused", "starting", "clearing", "resuming"]
            .iter()
            .all(|key| record[*key].is_null() || record[*key] == false)
        && [
            "pausing",
            "terminating",
            "resume_pending",
            "restore_archive_id",
            "restore_archive_cleanup",
            "session_end",
            "exited_at",
            "pending_settings",
        ]
        .iter()
        .all(|key| record[*key].is_null())
        && !resume_input::pending(record)
        && !resume_input::fork_pending(record)
        && !codex_tasks::multiple(record)
}
