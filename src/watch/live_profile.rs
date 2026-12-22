//! Attribute one observed status transition to its actual row refresh, even
//! when a tool burst spans several reads. Private counter stream only.
use super::RefreshProfile;
use serde_json::Value;
use std::collections::VecDeque;
use std::time::Duration;

#[derive(Default, serde::Serialize)]
pub(super) struct Focus {
    #[serde(skip)]
    run: String,
    // (exclusive lower cursor, inclusive upper cursor, observation time).
    // Only the driver knows which interval covers its own journal event.
    polls: VecDeque<(i64, i64, u128)>,
    changes: u64,
    refresh: u64,
    busy: Option<bool>,
    start_us: u128,
    finish_us: u128,
    wait_us: Option<u128>,
}

impl Focus {
    pub(super) fn configured() -> Option<Box<Self>> {
        let run = std::env::var("ZERUS_WATCH_PROFILE_RUN").ok()?;
        let run = uuid::Uuid::parse_str(&run).ok()?.to_string();
        Some(Box::new(Self {
            run,
            ..Self::default()
        }))
    }

    pub(super) fn polled(&mut self, before: i64, through: i64, seen: u128) {
        if self.polls.len() == 8 {
            self.polls.pop_front();
        }
        self.polls.push_back((before, through, seen));
    }

    pub(super) fn applied(&mut self, refresh: u64, old: &Value, row: &Value) {
        if row["run_id"].as_str() != Some(&self.run)
            || old["run_id"] != row["run_id"]
            || old["activity"] == row["activity"]
        {
            return;
        }
        self.changes = self.changes.saturating_add(1);
        self.refresh = refresh;
        self.busy = match row["activity"].as_str() {
            Some("busy") => Some(true),
            Some("idle") => Some(false),
            _ => None,
        };
    }

    pub(super) fn finished(&mut self, refresh: u64, timing: &RefreshProfile, wait: Duration) {
        if self.refresh == refresh {
            self.start_us = timing.start_us;
            self.finish_us = timing.finish_us;
            // storage::watch_lock measures contention only on macOS.
            self.wait_us = cfg!(target_os = "macos").then_some(wait.as_micros());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_transition_by_the_timed_run_replaces_the_read() {
        let mut focus = Focus {
            run: "target".into(),
            ..Default::default()
        };
        let row = |run: &str, activity: &str| json!({"run_id":run, "activity":activity});
        let idle = row("target", "idle");
        let busy = row("target", "busy");
        let timing = RefreshProfile {
            start_us: 40,
            finish_us: 60,
            ..Default::default()
        };
        focus.applied(1, &row("other", "idle"), &busy);
        focus.applied(1, &idle, &idle);
        focus.applied(1, &row("other", "idle"), &row("other", "busy"));
        assert_eq!(focus.changes, 0);
        focus.applied(2, &idle, &busy);
        focus.finished(2, &timing, Duration::from_micros(4));
        focus.applied(3, &busy, &busy);
        focus.finished(3, &RefreshProfile::default(), Duration::ZERO);
        assert_eq!(
            (focus.changes, focus.refresh, focus.busy),
            (1, 2, Some(true))
        );
        assert_eq!((focus.start_us, focus.finish_us), (40, 60));
        assert_eq!(focus.wait_us, cfg!(target_os = "macos").then_some(4));
        for n in 0..12 {
            focus.polled(n, n + 1, 42);
        }
        assert_eq!(focus.polls.len(), 8);
        assert_eq!(focus.polls.front(), Some(&(4, 5, 42)));
        assert!(!serde_json::to_string(&focus).unwrap().contains("target"));
    }
}
