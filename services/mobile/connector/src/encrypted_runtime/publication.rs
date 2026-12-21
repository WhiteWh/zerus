//! A successful snapshot POST is evidence only for this process and this
//! route/recipient. The durable journal also contains unacknowledged sends.
use super::{encoded, Result, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::time::Instant;
use zerus_relay::json::digest;

const REFRESH: Duration = Duration::from_secs(30);

struct Confirmed {
    key: String,
    sent: Instant,
    wall: u64,
}

#[derive(Default)]
pub(super) struct Acknowledgements(HashMap<String, Confirmed>);

impl Acknowledgements {
    pub(super) fn current(&mut self, slot: &str, key: &str, now: u64) -> bool {
        if self.0.get(slot).is_some_and(|previous| {
            // Monotonic time covers clock corrections and wall time covers suspend.
            previous.key == key
                && previous.sent.elapsed() < REFRESH
                && now
                    .checked_sub(previous.wall)
                    .is_some_and(|age| age < REFRESH.as_secs())
        }) {
            return true;
        }
        // Invalidate before any new send. If B replaced A but its reply was
        // lost, changing back to A must publish again.
        self.0.remove(slot);
        false
    }

    pub(super) fn acknowledged(&mut self, slot: String, key: String, now: u64) {
        if self.0.len() < crate::journal::SNAPSHOT_SLOTS {
            self.0.insert(
                slot,
                Confirmed {
                    key,
                    sent: Instant::now(),
                    wall: now,
                },
            );
        }
    }

    pub(super) fn retain(&mut self, slots: &HashSet<String>) {
        self.0.retain(|slot, _| slots.contains(slot));
    }
}

// Match the desktop watcher's observation fields. The connector already
// removes process_work.sampled_at and sends presence separately. Mask only
// the comparison, never the encrypted bytes or retained inventory rows.
pub(super) fn listing_digest(row: &mut Value) -> Result<String> {
    let metrics = row["snapshot"].get_mut("metrics").map(Value::take);
    let mut clocks = Vec::new();
    if let Some(rows) = row["snapshot"]
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
    {
        for (index, item) in rows.iter_mut().enumerate() {
            if let Some(clock) = item.get_mut("goal_observed_at") {
                clocks.push((index, clock.take()));
            }
        }
    }
    let key = encoded(row).map(digest);
    if let Some(metrics) = metrics {
        row["snapshot"]["metrics"] = metrics;
    }
    for (index, clock) in clocks {
        row["snapshot"]["sessions"][index]["goal_observed_at"] = clock;
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn only_recent_confirmations_for_the_same_slot_suppress_posts() {
        let mut sent = Acknowledgements::default();
        sent.acknowledged("a".into(), "x".into(), 10);
        assert!(sent.current("a", "x", 39));
        assert!(!sent.current("b", "x", 39));
        assert!(!sent.current("a", "x", 40));
        sent.acknowledged("a".into(), "x".into(), 40);
        assert!(!sent.current("a", "x", 39));
        sent.acknowledged("a".into(), "x".into(), 40);
        tokio::time::advance(REFRESH).await;
        assert!(!sent.current("a", "x", 40));
        sent.acknowledged("a".into(), "x".into(), 70);
        sent.retain(&HashSet::new());
        assert!(!sent.current("a", "x", 71));
    }

    #[test]
    fn only_observation_fields_are_masked_and_the_packet_is_preserved() {
        let mut row = json!({"snapshot":{"sessions":[{"goal_observed_at":1,"goal":"first",
            "last_event_at":1,"mobile_attention":[{"goal_observed_at":1}]}],"metrics":{"cpu":1}}});
        let key = listing_digest(&mut row).unwrap();
        row["snapshot"]["sessions"][0]["goal_observed_at"] = json!(2);
        row["snapshot"]["metrics"]["cpu"] = json!(2);
        let before = row.clone();
        assert_eq!(listing_digest(&mut row).unwrap(), key);
        assert_eq!(row, before);
        for path in [
            "/goal",
            "/last_event_at",
            "/mobile_attention/0/goal_observed_at",
        ] {
            let mut changed = row.clone();
            *changed["snapshot"]["sessions"][0]
                .pointer_mut(path)
                .unwrap() = json!("next");
            assert_ne!(listing_digest(&mut changed).unwrap(), key);
        }
    }
}
