//! Refresh has independent Stop and Start allocations inside the unchanged outer
//! bound. Deadlines are local timing limits, never native authority.
use super::*;
use std::time::{Duration, Instant};

pub(in crate::desktop) const PHASES: [Budget; 6] = [
    Budget::Preflight,
    Budget::Hold,
    Budget::Stop,
    Budget::Start,
    Budget::Readiness,
    Budget::Release,
];
pub(in crate::desktop) fn duration(phase: Budget) -> Result<Duration> {
    Ok(match phase {
        Budget::Stop => Duration::from_secs(4),
        // Only the pre-RunEx StartOffered publication may use the six
        // otherwise unallocated seconds. Keep the three-second reserve.
        Budget::Start => phase.duration() + Duration::from_secs(6),
        Budget::Preflight | Budget::Hold | Budget::Readiness | Budget::Release => phase.duration(),
        Budget::Rollback | Budget::Update => {
            bail!("Refresh cannot spend a Rollback or Update phase.")
        }
    })
}

pub(in crate::desktop) struct Deadlines {
    overall: Instant,
    until: Instant,
    next: usize,
}
impl Deadlines {
    pub(in crate::desktop) fn new(now: Instant, overall: Instant) -> Result<Self> {
        ensure!(
            overall
                .checked_duration_since(now)
                .is_some_and(|remaining| remaining > Duration::ZERO
                    && remaining <= Budget::exchange_timeout()),
            "Original refresh overall deadline expired or exceeds the runner bound."
        );
        Ok(Self {
            overall,
            until: (now + duration(Budget::Preflight)?).min(overall),
            next: 1,
        })
    }
    pub(in crate::desktop) fn until(&self) -> Instant {
        self.until
    }
    pub(in crate::desktop) fn check(&self, now: Instant) -> Result<()> {
        ensure!(
            now < self.until && now < self.overall,
            "Original refresh deadline expired; retain its original UUID."
        );
        Ok(())
    }
    /// After publishing StartOffered, cap all remaining work through the
    /// GUID save. This can only shorten the current phase and overall bounds.
    pub(in crate::desktop) fn limit_runex(&mut self, now: Instant) -> Result<Instant> {
        self.check(now)?;
        ensure!(
            matches!(PHASES.get(self.next - 1), Some(Budget::Start)),
            "Original refresh RunEx requires the Start phase."
        );
        self.until = self.until.min(Budget::Start.deadline(now));
        Ok(self.until)
    }
    pub(in crate::desktop) fn enter(&mut self, phase: Budget, now: Instant) -> Result<Instant> {
        self.check(now)?;
        ensure!(
            self.next < PHASES.len()
                && std::mem::discriminant(&PHASES[self.next]) == std::mem::discriminant(&phase),
            "Original refresh phase cannot be repeated, renewed or skipped."
        );
        let until = (now + duration(phase)?).min(self.overall);
        self.until = until;
        self.next += 1;
        Ok(until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_one_allocation_keeps_ordinary_and_outer_budgets_and_forbids_spending_update_again() {
        assert_eq!(Budget::Stop.duration(), Duration::from_secs(4));
        assert_eq!(duration(Budget::Stop).unwrap(), Duration::from_secs(4));
        let total = PHASES
            .into_iter()
            .map(|p| duration(p).unwrap())
            .sum::<Duration>();
        assert_eq!(Budget::Start.duration(), Duration::from_secs(2));
        assert_eq!(duration(Budget::Start).unwrap(), Duration::from_secs(8));
        assert_eq!(total, Duration::from_secs(27));
        assert_eq!(Budget::exchange_timeout(), Duration::from_secs(30));
        assert!(total + Duration::from_secs(3) <= Budget::exchange_timeout());
        assert!(duration(Budget::Update).is_err() && duration(Budget::Rollback).is_err());
        let now = Instant::now();
        let mut clock = Deadlines::new(now, now + Budget::exchange_timeout()).unwrap();
        clock.enter(Budget::Hold, now).unwrap();
        let stop = clock.enter(Budget::Stop, now).unwrap();
        assert_eq!(stop, now + Duration::from_secs(4));
        for elapsed in [1, 2, 3] {
            let at = now + Duration::from_secs(elapsed);
            clock.check(at).unwrap();
            assert!(clock.enter(Budget::Stop, at).is_err());
            assert!(clock.enter(Budget::Update, at).is_err());
            assert!(clock.enter(Budget::Rollback, at).is_err());
            assert_eq!(clock.until(), stop, "a refused phase changed the deadline");
        }
        assert!(clock.check(stop).is_err());
        assert!(clock.enter(Budget::Start, stop).is_err());
        assert_eq!(clock.until(), stop, "expiry renewed the original deadline");
    }
    #[test]
    fn runex_limit_never_extends_a_phase_or_the_original_overall_deadline() {
        let now = Instant::now();
        for seconds in [1, 8, 30] {
            let overall = now + Duration::from_secs(seconds);
            let mut clock = Deadlines::new(now, overall).unwrap();
            clock.enter(Budget::Hold, now).unwrap();
            clock.enter(Budget::Stop, now).unwrap();
            assert!(clock.limit_runex(now).is_err());
            clock.enter(Budget::Start, now).unwrap();
            let limit = Budget::Start.deadline(now).min(overall);
            assert_eq!(clock.limit_runex(now).unwrap(), limit);
            assert_eq!(
                clock.limit_runex(now + Duration::from_millis(500)).unwrap(),
                limit
            );
            assert!(clock.limit_runex(limit).is_err());
            assert!(clock.enter(Budget::Readiness, limit).is_err());
            assert_eq!(clock.until(), limit);
        }
    }
    #[test]
    fn every_phase_is_clipped_to_the_same_declared_overall_deadline() {
        let now = Instant::now();
        assert!(Deadlines::new(now, now).is_err());
        assert!(Deadlines::new(now, now + Duration::from_secs(31)).is_err());
        let overall = now + Duration::from_secs(6);
        let mut clock = Deadlines::new(now, overall).unwrap();
        clock
            .enter(Budget::Hold, now + Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            clock
                .enter(Budget::Stop, now + Duration::from_secs(3))
                .unwrap(),
            overall
        );
        assert!(clock.check(overall).is_err());
        assert!(clock.enter(Budget::Start, overall).is_err());
        assert_eq!(clock.until(), overall);
    }
}
