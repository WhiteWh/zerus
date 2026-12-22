//! An indexed replacement can spend seconds admitting and paging saved rows.
//! Keep the last complete roster authoritative while sampling its live runs.
//! Only the controller can expose a sample. Seal it before accepting a walk.
use super::*;

#[cfg(test)]
mod tests;

#[derive(Default)]
enum Window {
    #[default]
    Closed,
    Open,
    Sampled(Option<i64>),
    Confirming,
    Retry,
}

#[derive(Default)]
pub(super) struct Progress {
    window: Window,
    // A read can outlive its walk. Keep the slot occupied until it returns.
    reading: Option<Instant>,
    exposed: BTreeSet<String>,
}

impl Progress {
    pub(super) fn begin(&mut self) {
        // An ambiguous confirmation cannot starve roster replacement.
        self.window = match self.window {
            Window::Retry => Window::Closed,
            _ => Window::Open,
        };
        self.exposed.clear();
    }
}

pub(super) struct Sample {
    started: Instant,
    result: RefreshResult,
    requests: source::deferred::Requests,
}

fn sample(names: BTreeSet<String>, shape: u64) -> Sample {
    let started = Instant::now();
    let (result, requests) = source::deferred::capture(|| {
        std::panic::catch_unwind(|| {
            Ok(
                source::display_rows(&names)?.and_then(|(rows, observed, wait)| {
                    (observed == shape && rows.len() == names.len()).then_some((rows, wait))
                }),
            )
        })
        .unwrap_or(Ok(None))
    });
    Sample {
        started,
        result,
        requests,
    }
}

// Neither the journal name nor a slot number proves the current identity.
fn same_run(key: &str, old: &Value, row: &Value) -> bool {
    key.starts_with("run:")
        && catalog::key(row) == key
        && catalog::refreshable(row)
        && row["name"] == old["name"]
        && row["run_id"] == old["run_id"]
        && row["session_id"] == old["session_id"]
        && row["conversation_id"] == old["conversation_id"]
}

impl Watch<'_> {
    pub(super) fn sample_targets(&self) -> Option<&[usize]> {
        let live = self.live_subset.as_ref()?.indices();
        (1..=LIVE_REFRESH_LIMIT).contains(&live.len()).then_some(live)
    }

    fn walk_rows_ready(&self) -> bool {
        self.catalog_job == Some(CatalogJob::List)
            && matches!(self.walk_live.window, Window::Open | Window::Sampled(_))
            && self.indexed
            && self.listed
            && self.snapshot_sent
            && self.snapshot_page.is_none()
            && !self.pending
            && !self.catalog_resync
            && self.out.writer.backlog() <= DEFER_BYTES
    }

    pub(super) fn sample_walk_rows(&mut self, now: Instant) {
        if !self.walk_rows_ready()
            || self.walk_live.reading.is_some()
            || self
                .refreshed_at
                .is_some_and(|at| now < at + PULSE.max(self.refresh_cost * 4))
        {
            return;
        }
        let (Some(live), Some(shape), Some(walk)) =
            (self.sample_targets(), self.structure, self.listed_at)
        else {
            return;
        };
        // One sample covers activity already consumed before dispatch. Later
        // samples need a new hint. Never move the ordinary journal cursor.
        let version = self
            .journal
            .as_ref()
            .and_then(|db| source::data_version(db).ok());
        if matches!(self.walk_live.window, Window::Sampled(old) if version.is_none() || old == version)
        {
            return;
        }
        let mut names = BTreeSet::new();
        for &i in live {
            let (key, row) = &self.rows[i];
            let Some(name) = row["name"].as_str() else {
                return;
            };
            if !key.starts_with("run:") || !names.insert(name.to_owned()) {
                return;
            }
        }
        if !small_live_batch(&names, &self.by_name, &self.rows) {
            return;
        }
        let sender = self.git_results.clone();
        if std::thread::Builder::new()
            .name("hgs-watch-live".into())
            .spawn(move || {
                let _ = sender.send(Input::WalkRows(sample(names, shape)));
            })
            .is_ok()
        {
            self.walk_live.reading = Some(walk);
            self.walk_live.window = Window::Sampled(version);
            if let Some(counters) = &mut self.listing_counters {
                counters.walk_reads += 1;
            }
        }
    }

    pub(super) fn finish_walk_rows(&mut self, sample: Sample) {
        let Some(walk) = self.walk_live.reading.take() else {
            return;
        };
        if self.listed_at != Some(walk)
            || !self.walk_rows_ready()
            || !crate::state::listing_watch_enabled(&self.root)
        {
            return;
        }
        let wait = sample
            .result
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map_or(Duration::ZERO, |r| r.1);
        self.record_refresh_cost(sample.started, sample.started.elapsed(), wait);
        let Ok(Some((rows, _))) = sample.result else {
            return;
        };
        self.publish_walk_rows(rows, &sample.requests);
    }

    fn publish_walk_rows(&mut self, rows: Vec<Value>, requests: &source::deferred::Requests) {
        let Some(live) = self.sample_targets() else {
            return;
        };
        if rows.len() != live.len() {
            return;
        }
        let mut seen = BTreeSet::new();
        let mut updates = BTreeMap::new();
        for mut row in rows {
            let key = catalog::key(&row);
            let Some(slot) = self.slots.get(&key) else {
                return;
            };
            let i = slot.index;
            if live.binary_search(&i).is_err()
                || !seen.insert(i)
                || !same_run(&key, &self.rows[i].1, &row)
            {
                return;
            }
            let old = &self.rows[i].1;
            // Parent state depends on membership, identity and process
            // liveness. Keep its full-roster decoration only when those
            // inputs and the parent link itself are unchanged.
            if self.parents && row["process_state"] != old["process_state"] {
                return;
            }
            if row["parent"].is_object() && old["parent"].is_object() {
                row["parent"]["state"] = old["parent"]["state"].clone();
            }
            if row["parent"] != old["parent"] {
                return;
            }
            let digest = catalog::row_digest(&row);
            if self.digests[i] != digest {
                updates.insert(i, (row, digest));
            }
        }
        if updates.is_empty() {
            return;
        }
        // No listing worker holds the old roster. Never clone the catalog
        // or advance its source cut to publish these verified live slots.
        let Some(roster) = Arc::get_mut(&mut self.rows) else {
            return;
        };
        let mut change = catalog::Change::default();
        for (i, (row, digest)) in updates {
            let (key, old) = &mut roster[i];
            self.workspaces.plan.replace(i, old, &row, requests);
            *old = row;
            self.digests[i] = digest;
            self.walk_live.exposed.insert(key.clone());
            change.upsert.push(i);
        }
        if let Some(counters) = &mut self.listing_counters {
            counters.walk_updates += 1;
        }
        let removed = self.delta(change);
        self.follow_catalog(&removed);
    }

    pub(super) fn settle_listing(&mut self, result: anyhow::Result<Listing>, pages: u32) {
        self.walk_live.window = match self.walk_live.window {
            Window::Confirming if result.is_err() => Window::Retry,
            _ => Window::Closed,
        };
        let exposed = std::mem::take(&mut self.walk_live.exposed);
        let Ok(mut listing) = result else {
            return self.finish_listing(result, pages);
        };
        let conflicts = listing.conflicts(&exposed, &self.slots, &self.digests);
        if conflicts.is_empty() {
            return self.finish_listing(Ok(listing), pages);
        }
        // A terminal might have been sampled by the walk before the delta.
        // Derive only conflicting live rows again, strictly after both reads.
        // The second Listed result arrives with the window already sealed.
        debug_assert_eq!(pages, 0);
        self.walk_live.window = Window::Confirming;
        if let Some(counters) = &mut self.listing_counters {
            counters.walk_confirmations += 1;
        }
        let sender = self.git_results.clone();
        if std::thread::Builder::new()
            .name("hgs-watch-confirm".into())
            .spawn(move || {
                let confirmed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    listing.confirm_live(&conflicts)
                }))
                .unwrap_or(false);
                let result = if confirmed {
                    Ok(listing)
                } else {
                    Err(crate::state::WatchCut::retry_listing())
                };
                let _ = sender.send(Input::Listed(Box::new(result), 0));
            })
            .is_err()
        {
            self.walk_live.window = Window::Retry;
            self.finish_listing(Err(crate::state::WatchCut::retry_listing()), 0);
        }
    }
}

impl Listing {
    fn conflicts(
        &self,
        exposed: &BTreeSet<String>,
        old: &BTreeMap<String, catalog::Slot>,
        digests: &[Digest32],
    ) -> BTreeSet<String> {
        exposed
            .iter()
            .filter(|key| {
                let Some(slot) = self.slots.get(*key) else {
                    return false;
                };
                slot.saved_source.is_none()
                    && catalog::refreshable(&self.rows[slot.index].1)
                    && self.digests[slot.index] != digests[old[*key].index]
            })
            .cloned()
            .collect()
    }

    fn confirm_live(&mut self, keys: &BTreeSet<String>) -> bool {
        let Some(shape) = self.structure else {
            return false;
        };
        let names: BTreeSet<_> = keys
            .iter()
            .filter_map(|key| {
                let name = self.rows[self.slots[key].index].1["name"].as_str()?;
                (self.by_name.get(name)?.len() == 1).then(|| name.to_owned())
            })
            .collect();
        if names.len() != keys.len() {
            return false;
        }
        self.merge_live(keys, sample(names, shape))
    }

    fn merge_live(&mut self, keys: &BTreeSet<String>, sample: Sample) -> bool {
        let Ok(Some((rows, _))) = sample.result else {
            return false;
        };
        let mut updated = BTreeSet::new();
        for row in rows {
            let key = catalog::key(&row);
            if !keys.contains(&key) {
                return false;
            }
            let i = self.slots[&key].index;
            if !updated.insert(i) || !same_run(&key, &self.rows[i].1, &row) {
                return false;
            }
            self.workspaces
                .replace(i, &self.rows[i].1, &row, &sample.requests);
            self.parents |= row["parent"].is_object();
            self.digests[i] = catalog::row_digest(&row);
            self.rows[i].1 = row;
        }
        if self.parents {
            catalog::redecorate(&mut self.rows, &mut self.digests, &updated);
        }
        updated.len() == keys.len()
    }
}
