//! Opt-in timings for the first local snapshot and a synthetic live run.
//! No names, paths, packet bodies or identifiers in the reports.
use super::*;
use crate::desktop::fleet::FleetEvent;

/// scripts/bench/live-status.py follows one local run across the Watch
/// reader and the service commit. Report transitions only. The driver
/// checks the committed row separately and uses the same host clock.
pub(super) struct Live {
    key: String,
    busy: bool,
}

impl Live {
    pub(super) fn enabled() -> Option<Self> {
        let run = std::env::var("ZERUS_DESKTOP_LIVE_PROFILE").ok()?;
        let run = uuid::Uuid::parse_str(&run).ok()?;
        Some(Self { key: format!("run:{run}"), busy: false })
    }

    fn transition(&mut self, computer: &str, body: &Body) -> Option<(i64, bool)> {
        let Body::Delta(delta) = body else { return None };
        if !computer.is_empty() || delta.topic != watch::topic::CATALOG {
            return None;
        }
        let item = delta.upsert.iter().find(|row| row.key == self.key)?;
        let busy = match item.row["activity"].as_str()? {
            "busy" => true,
            "idle" => false,
            _ => return None,
        };
        (std::mem::replace(&mut self.busy, busy) != busy).then_some((delta.cursor, busy))
    }

    fn report(&mut self, event: &FleetEvent, start: Instant) {
        use std::{io::Write, time::SystemTime};
        let end = Instant::now();
        let Ok(at) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else { return };
        let Packet::Watch { computer, frame, .. } = &event.packet else { return };
        let Some(received) = event.received else { return };
        let Some((cursor, busy)) = self.transition(computer, &frame.body) else { return };
        let report = json!({
            "cursor": cursor, "busy": busy, "end_us": at.as_micros(),
            "queue_us": start.saturating_duration_since(received).as_micros(),
            "write_us": end.saturating_duration_since(start).as_micros(),
        });
        let _ = writeln!(std::io::stderr(), "ZERUS_DESKTOP_LIVE={report}");
    }
}

#[derive(Default)]
pub(super) struct Walk {
    previous: Option<Instant>,
    active: bool,
    rows: usize,
    pages: u64,
    pre_read: Duration,
    after_read: Duration,
    apply: Duration,
    peak: Duration,
    longest_gap: Duration,
    gap_before_read: Duration,
    gap_after_rows: usize,
    read_ahead: u64,
    writes: catalog::WriteTimes,
}

impl Walk {
    pub(super) fn enabled() -> Option<Self> {
        (std::env::var_os("ZERUS_DESKTOP_PROFILE").as_deref() == Some("1".as_ref()))
            .then(Self::default)
    }

    pub(super) fn times(&mut self) -> Option<&mut catalog::WriteTimes> {
        self.active.then_some(&mut self.writes)
    }

    fn begin(&mut self, event: &FleetEvent) -> Option<(Instant, bool)> {
        let Packet::Watch {
            computer, frame, ..
        } = &event.packet
        else {
            return None;
        };
        let Body::Snapshot(snapshot) = &frame.body else {
            return None;
        };
        if !computer.is_empty() || snapshot.topic != watch::topic::CATALOG {
            return None;
        }
        let received = event.received?;
        if snapshot.page == 0 {
            *self = Self::default();
        }
        if u64::from(snapshot.page) != self.pages {
            return None;
        }
        let start = Instant::now();
        self.gap(received, start);
        self.pages += 1;
        self.rows += snapshot.items.as_ref().map_or(0, Vec::len);
        self.active = true;
        Some((start, snapshot.last))
    }

    // The stream stamps the line before decoding or reserving ingress.
    // Count only the part of its age outside the previous application.
    fn gap(&mut self, received: Instant, start: Instant) {
        let previous = self.previous.unwrap_or(received);
        let before_read = received.saturating_duration_since(previous);
        let gap = start.saturating_duration_since(previous);
        if self.previous.is_some() && gap > self.longest_gap {
            self.longest_gap = gap;
            self.gap_before_read = before_read;
            self.gap_after_rows = self.rows;
        }
        self.read_ahead += u64::from(received < previous);
        self.pre_read += before_read;
        self.after_read += start.saturating_duration_since(previous.max(received));
    }

    fn finish(&mut self, start: Instant, last: bool) {
        let end = Instant::now();
        self.active = false;
        self.previous = Some(end);
        self.apply += end.duration_since(start);
        self.peak = self.peak.max(end.duration_since(start));
        if last {
            let summary = json!({
                "pages": self.pages, "rows": self.rows, "read_ahead": self.read_ahead,
                "pre_read_us": self.pre_read.as_micros(), "after_read_us": self.after_read.as_micros(),
                "apply_us": self.apply.as_micros(), "peak_apply_us": self.peak.as_micros(),
                "longest_gap_us": self.longest_gap.as_micros(),
                "gap_before_read_us": self.gap_before_read.as_micros(),
                "gap_after_rows": self.gap_after_rows,
                "bind_us": self.writes.bind.as_micros(), "execute_us": self.writes.execute.as_micros(),
                "commit_us": self.writes.commit.as_micros(),
            });
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "ZERUS_DESKTOP_STAGE={summary}");
        }
    }
}

impl Broker {
    pub(in crate::desktop) fn apply_fleet(
        &mut self,
        store: &mut Store,
        producer: &Producer,
        event: &FleetEvent,
    ) -> Result<Option<Value>> {
        let page = self.profile.as_mut().and_then(|walk| walk.begin(event));
        let start = self.live_profile.as_ref().map(|_| Instant::now());
        let result = self.apply(store, producer, &event.packet);
        if let (Some(profile), Some(start), Ok(Some(_))) = (&mut self.live_profile, start, &result) {
            profile.report(event, start);
        }
        if let (Some(walk), Some((start, last))) = (self.profile.as_mut(), page) {
            if result.is_err() {
                *walk = Walk::default();
            } else {
                walk.finish(start, last);
                if last {
                    self.profile = None;
                }
            }
        }
        result
    }
}

#[test]
fn live_probe_requires_a_transition_for_the_selected_local_run() {
    let mut profile = Live { key: "run:chosen".into(), busy: false };
    let delta = |topic: &str, key: &str, activity: &str| Body::Delta(watch::Delta {
        topic: topic.into(),
        cursor: 9,
        upsert: vec![watch::CatalogItem {
            key: key.into(),
            row: json!({"activity": activity}),
        }],
        remove: Vec::new(),
    });
    let busy = delta(watch::topic::CATALOG, "run:chosen", "busy");
    let idle = delta(watch::topic::CATALOG, "run:chosen", "idle");
    assert_eq!(profile.transition("", &idle), None);
    assert_eq!(profile.transition("peer", &busy), None);
    assert_eq!(profile.transition("", &delta("other", "run:chosen", "busy")), None);
    assert_eq!(profile.transition("", &delta(watch::topic::CATALOG, "run:other", "busy")), None);
    assert_eq!(profile.transition("", &busy), Some((9, true)));
    assert_eq!(profile.transition("", &busy), None);
    assert_eq!(profile.transition("", &delta(watch::topic::CATALOG, "run:chosen", "unknown")), None);
    assert_eq!(profile.transition("", &idle), Some((9, false)));
}

#[test]
fn read_ahead_does_not_double_count_the_previous_write() {
    let ms = Duration::from_millis;
    let base = Instant::now();
    let mut walk = Walk::default();
    walk.gap(base, base + ms(2));
    assert_eq!(walk.longest_gap, Duration::ZERO);
    walk.previous = Some(base + ms(20));
    walk.gap(base + ms(5), base + ms(22));
    assert_eq!(walk.longest_gap, ms(2));
    assert_eq!(walk.gap_before_read, Duration::ZERO);
    walk.previous = Some(base + ms(25));
    walk.rows = 100;
    walk.gap(base + ms(30), base + ms(31));
    assert_eq!(walk.gap_after_rows, 100);
    assert_eq!(walk.longest_gap, ms(6));
    assert_eq!(walk.gap_before_read, ms(5));
    assert_eq!(walk.read_ahead, 1);
    assert_eq!(walk.pre_read, ms(5));
    assert_eq!(walk.after_read, ms(5));
}
