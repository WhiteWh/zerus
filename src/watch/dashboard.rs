//! A visible Dashboard renews this lease every ten seconds. An abandoned
//! webview must not keep the faster sampling rate on a resident service.
use std::time::{Duration, Instant};

const PERIOD: Duration = Duration::from_millis(zerus_watch_protocol::DASHBOARD_INTERVAL_MS);
const LEASE: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Dashboard {
    until: Option<Instant>,
    next: Option<Instant>,
    last: Option<Instant>,
    manual: Option<Instant>,
    sampling: bool,
}

impl Dashboard {
    pub fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now < until)
    }

    /// Returns true only for an explicit, paced session catalog refresh.
    /// Renewals never postpone a sample or trigger a listing.
    pub fn renew(&mut self, now: Instant, refresh: bool) -> bool {
        let manual = refresh && self.manual.is_none_or(|at| now >= at + PERIOD);
        if manual {
            self.manual = Some(now);
        }
        if !self.active(now) || manual {
            self.next = Some(self.last.map_or(now, |at| now.max(at + super::LISTING_GAP)));
        }
        self.until = Some(now + LEASE);
        manual
    }

    pub fn release(&mut self) {
        self.until = None;
    }

    pub fn start(&mut self, now: Instant) -> bool {
        if self.sampling || !self.active(now) || self.next.is_none_or(|at| at > now) {
            return false;
        }
        self.sampling = true;
        self.last = Some(now);
        self.next = Some(now + PERIOD);
        true
    }

    pub fn finish(&mut self) {
        self.sampling = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renewals_keep_the_deadline_and_abandoned_leases_expire() {
        let t = Instant::now();
        let mut d = Dashboard::default();
        assert!(!d.start(t));
        assert!(!d.renew(t, false));
        assert!(d.start(t));
        assert!(!d.renew(t + PERIOD / 2, false));
        assert!(!d.start(t + PERIOD)); // one sample in flight
        d.finish();
        assert!(d.start(t + PERIOD));
        d.finish();
        assert!(!d.start(t + PERIOD + LEASE));
        assert!(d.renew(t + PERIOD + LEASE, true));
        assert!(d.start(t + PERIOD + LEASE));
        d.finish();
        d.release();
        assert!(!d.start(t + PERIOD * 2 + LEASE));
    }

    #[test]
    fn manual_refresh_is_prompt_but_repeated_keys_cannot_flood_the_stream() {
        let t = Instant::now();
        let mut d = Dashboard::default();
        d.renew(t, false);
        assert!(d.start(t));
        d.finish();
        assert!(d.renew(t, true));
        assert!(!d.renew(t, true));
        assert!(!d.start(t));
        assert!(d.start(t + super::super::LISTING_GAP));
        d.finish();
        assert!(!d.start(t + PERIOD));
        assert!(d.renew(t + PERIOD, true));
        assert!(d.start(t + PERIOD));
    }
}
