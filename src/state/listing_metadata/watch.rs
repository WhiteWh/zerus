//! Admission for a complete Watch catalog assembled across short read transactions.
use super::*;

const START_RETRY_BUDGET: Duration = Duration::from_millis(400);

// Only an admission timeout can carry this marker. Once a walk opens,
// a later failure must pay the normal backoff for all the work it did.
#[derive(Debug)]
struct AdmissionSleep(Duration);

impl std::fmt::Display for AdmissionSleep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waiting for the initial catalog publication")
    }
}

fn profile_time(at: Instant) -> u128 {
    static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    at.saturating_duration_since(*ORIGIN.get_or_init(|| at)).as_millis()
}

#[derive(Clone)]
pub(crate) struct WatchCut {
    cut: coverage::Cut,
    writes: i64,
}

pub(super) type PageWires = Vec<Option<Box<serde_json::value::RawValue>>>;

pub(crate) struct WatchWalk {
    pub(super) wires: std::cell::RefCell<PageWires>,
    pub(crate) saved_checks: std::cell::RefCell<listing::SavedChecks>,
    original: WatchCut,
    pub(super) reader: pages::Reader,
    witnesses: std::cell::RefCell<listing::SourceWitnesses>,
    row_bytes: std::cell::Cell<usize>,
}

impl WatchWalk {
    /// Only short-circuit work that cannot pass verify_finish or its one
    /// predecessor repair. This probe cannot authorize a row or a cursor.
    #[cfg(target_os = "linux")]
    pub(crate) fn retired(&self, root: &Path) -> bool {
        let original = &self.original.cut;
        let probe = || -> anyhow::Result<bool> {
            let store = WatchCut::read(root, Some(original.database), #[cfg(test)] None)?;
            self.original.retired_in(&store)
        };
        // A busy or ambiguous probe leaves the normal end checks in charge.
        probe().unwrap_or(false)
    }

    /// Check new sources on the original cut for provisional display only.
    /// The final check still covers every witness, starting at zero.
    pub(crate) fn verify_prefix(&self, root: &Path, start: usize) -> anyhow::Result<usize> {
        let until = Instant::now() + Duration::from_millis(150);
        let scope = storage::listing_scope::Scope::enter(until);
        let end = self.witnesses.borrow().verify_from(start, root, self.reader.source_checks(true), until, false)?;
        self.original.reopen(root)?;
        scope.verify().map_err(anyhow::Error::msg)?;
        anyhow::ensure!(Instant::now() < until, "Startup page timed out");
        Ok(end)
    }

    pub(crate) fn admission_sleep(error: &anyhow::Error) -> Duration {
        error.downcast_ref::<AdmissionSleep>().map_or(Duration::ZERO, |s| s.0)
    }

    pub(crate) fn start(root: &Path, initial: bool) -> anyhow::Result<Self> {
        Self::start_with_retry(
            root,
            initial,
            #[cfg(all(test, target_os = "linux"))]
            || {},
        )
    }

    pub(super) fn start_with_retry(
        root: &Path,
        initial: bool,
        #[cfg(all(test, target_os = "linux"))] mut before_reopen: impl FnMut(),
    ) -> anyhow::Result<Self> {
        let started = Instant::now();
        let until = started + START_RETRY_BUDGET;
        let until = storage::listing_scope::deadline().map_or(until, |outer| until.min(outer));
        let profile = std::env::var_os("ZERUS_WATCH_PROFILE").is_some();
        let mut certificate = profile.then(coverage::CertificateObservation::default);
        let mut retries = 0;
        let mut slept = Duration::ZERO;
        let mut delay = Duration::from_millis(20);
        let mut waiting_since = None;
        let mut result = Self::start_once(root, certificate.as_mut());
        while result.as_ref().is_err_and(publication_pending) {
            waiting_since.get_or_insert_with(Instant::now);
            // Give short publications a quick retry, then space out opens
            // while a cold publisher is scanning thousands of records.
            if initial {
                let before = Instant::now();
                let left = until.saturating_duration_since(before);
                if left <= Duration::from_millis(20) {
                    break;
                }
                std::thread::sleep(delay.min(left - Duration::from_millis(10)));
                slept += before.elapsed();
                delay = (delay * 2).min(Duration::from_millis(100));
                if Instant::now() >= until {
                    break;
                }
            } else if !wait_for_publication(until) {
                break;
            }
            #[cfg(all(test, target_os = "linux"))]
            before_reopen();
            retries += 1;
            // Drop every failed read before waiting. A new observation must
            // prove full coverage again, including membership and the gap.
            let _scope = storage::listing_scope::Scope::enter(until);
            certificate = profile.then(coverage::CertificateObservation::default);
            let attempt = Self::start_once(root, certificate.as_mut());
            if attempt.is_ok() && Instant::now() >= until {
                break;
            }
            result = attempt;
        }
        if profile {
            let finished = Instant::now();
            let outcome = match &result {
                Ok(_) => "admitted",
                Err(error) if publication_pending(error) => "timeout",
                Err(_) => "refused",
            };
            eprintln!("ZERUS_WATCH_WALK={}", json!({
                "stage": "start",
                "start_ms": profile_time(started),
                "finish_ms": profile_time(finished),
                "start_wait_count": retries,
                "initial_sleep_ms": slept.as_millis(),
                "start_wait_ms": waiting_since.map_or(0, |since| finished.duration_since(since).as_millis()),
                "outcome": outcome,
                "certificate": certificate,
            }));
        }
        match result {
            Err(error) if initial && publication_pending(&error) => Err(error.context(AdmissionSleep(slept))),
            other => other,
        }
    }

    fn start_once(
        root: &Path,
        profile: Option<&mut coverage::CertificateObservation>,
    ) -> anyhow::Result<Self> {
        let store = WatchCut::read(
            root,
            None,
            #[cfg(test)]
            Some(("initial", None)),
        )?;
        let original = WatchCut::admit_with(&store, None, repair::directories_match_for_new_cut, profile)?;
        Ok(Self {
            original,
            reader: pages::Reader::open_watch(store),
            witnesses: Default::default(),
            row_bytes: Default::default(),
            wires: Default::default(),
            saved_checks: Default::default(),
        })
    }

    /// A timeout can follow a burst of different writers that has already
    /// invalidated this walk. This check can only reject the walk.
    pub(super) fn check_after_writer_timeout(&self, root: &Path) -> anyhow::Result<()> {
        #[cfg(test)]
        pause("writer-timeout", None)?;
        self.original.reopen(root).map(drop)
    }

    pub(super) fn page(&self, cursor: Option<&pages::Cursor>, limit: usize) -> anyhow::Result<pages::Page> {
        self.reader.cut_page(&self.original.cut, cursor, limit)
    }

    pub(super) fn resume_after(&self, source: &str) -> pages::Cursor {
        pages::Cursor::after_cut(&self.original.cut, source)
    }

    // Only the most recent bounded page can be pending assembly.
    pub(crate) fn take_wires(&self) -> PageWires {
        self.wires.take()
    }

    pub(super) fn retain_page(&self, witnesses: listing::SourceWitnesses, bytes: usize) -> anyhow::Result<()> {
        let total = self.row_bytes.get().saturating_add(bytes);
        anyhow::ensure!(total <= 512 << 20, "Indexed watch listing exceeds its 512-MiB bound");
        self.witnesses.borrow_mut().extend(witnesses)?;
        self.row_bytes.set(total);
        Ok(())
    }

    pub(crate) fn finish(mut self, root: &Path) -> anyhow::Result<(WatchCut, Vec<SavedRow>)> {
        let started = Instant::now();
        let profile = std::env::var_os("ZERUS_WATCH_PROFILE").is_some();
        let mut certificate = profile.then(coverage::CertificateObservation::default);
        let mut updates = Vec::new();
        let result = self
            .verify_finish(root, certificate.as_mut())
            .or_else(|error| {
                // A write behind the page cursor used to discard the entire
                // walk. Only the exact retained predecessor can repair it.
                if !matches!(
                    error.downcast_ref::<PublicationPending>(),
                    Some(PublicationPending::Listing(_))
                ) {
                    return Err(error);
                }
                // A retired predecessor is an ordinary reason for the original
                // full retry. An optional repair cannot turn it into listing_failed.
                let Ok(SavedChange::Replace(change)) = self.original.saved_change(root) else {
                    return Err(error);
                };
                let stamps: std::collections::BTreeMap<_, _> = change
                    .rows
                    .iter()
                    .map(|r| (r.source.as_str(), r.stamp.as_str()))
                    .collect();
                let extra: usize = change.rows.iter().map(|r| r.row.to_string().len()).sum();
                if stamps.is_empty()
                    || stamps.len() != change.rows.len()
                    || self.row_bytes.get().saturating_add(extra) > 512 << 20
                    || !self.witnesses.borrow_mut().advance(&stamps)
                {
                    return Err(error);
                }
                if change.verify(root).is_err() {
                    return Err(error);
                }
                self.original = change.cut;
                updates = change.rows;
                // Repeat all source and membership checks. Never loop under
                // a racing writer or substitute a changed membership.
                self.verify_finish(root, certificate.as_mut())
            });
        if profile {
            let outcome = match &result {
                Ok(()) => "validated",
                Err(error) if publication_pending(error) => "publication_pending",
                Err(_) => "refused",
            };
            eprintln!(
                "ZERUS_WATCH_WALK={}",
                json!({
                    "stage": "finish",
                    "start_ms": profile_time(started),
                    "finish_ms": profile_time(Instant::now()),
                    "outcome": outcome,
                    "reprojected": updates.len(),
                    "admitted_generation": self.original.cut.generation,
                    "admitted_revision": self.original.cut.high_water,
                    "certificate": certificate,
                })
            );
        }
        result.map(|()| (self.original, updates))
    }

    fn verify_finish(
        &self,
        root: &Path,
        profile: Option<&mut coverage::CertificateObservation>,
    ) -> anyhow::Result<()> {
        const STALE: &str = "Watch listing changed before publication";
        check_disable_marker(root)?;
        #[cfg(test)]
        pause("final", Some(self.original.revision()))?;
        check_disable_marker(root)?;
        let until = Instant::now() + Duration::from_secs(10);
        let observation = storage::listing_scope::Scope::enter(until);
        self.witnesses.borrow().verify_watch(root, &self.reader, until)?;
        observation.verify().map_err(anyhow::Error::msg)?;
        let original = &self.original.cut;
        let store = WatchCut::read(
            root,
            Some(original.database),
            #[cfg(test)]
            None,
        )?;
        let Some(current) = store.ready_certified_cut(None, Some(original), profile)? else {
            return Err(PublicationPending::Listing(STALE).into());
        };
        check_disable_marker(root)?;
        if !current.follows_within(original, 1)
            || current.generation == original.generation
                && current.high_water > original.high_water.saturating_add(1)
        {
            return Err(PublicationPending::Listing(STALE).into());
        }
        Ok(())
    }
}

pub(crate) enum SavedChange {
    Unchanged,
    Regular,
    Rebuild,
    Replace(SavedReplacement),
}

pub(crate) struct SavedReplacement {
    pub(crate) cut: WatchCut,
    pub(crate) rows: Vec<SavedRow>,
}

pub(crate) struct SavedRow {
    pub(crate) source: String,
    pub(crate) row: Value,
    stamp: String,
}

/// A bounded set of individually witnessed display rows. This never proves
/// membership or advances a reader's applied catalog cut or revision cursor.
#[cfg(target_os = "linux")]
pub(crate) struct SavedProgress {
    cut: coverage::Cut,
    dirs: String,
    gap: String,
    writes: i64,
    pub through: i64,
    pub rows: Vec<SavedRow>,
}

#[cfg(target_os = "linux")]
impl SavedProgress {
    pub(crate) fn verify(&self, root: &Path) -> anyhow::Result<()> {
        let store = WatchCut::read(root, Some(self.cut.database), #[cfg(test)] None)?;
        let current = repair::directories(&store)?;
        let ready: bool = store.db.query_row(
            "SELECT ready=1 AND revision=?1 AND writes=?2 FROM meta WHERE id=1",
            params![self.cut.high_water, self.writes], |r| r.get(0))?;
        if !ready || store.active_cut()?.as_ref() != Some(&self.cut) || !store.covers_watch(&self.cut, None)?
            || repair::gap_stamp(&store)? != self.gap
        {
            return Err(pending());
        }
        for row in &self.rows {
            let key = Key(row.source.clone());
            // Only the timestamp of this binding's parent can drift. Its
            // object, every control directory and the row itself must match.
            if !repair::same_point_namespace(&self.dirs, &current, &key)?
                || store.source_stamp(&key)?.as_deref() != Some(&row.stamp)
            {
                return Err(pending());
            }
        }
        check_disable_marker(root)?;
        store.verify()
    }
}

impl SavedReplacement {
    pub(crate) fn verify(&self, root: &Path) -> anyhow::Result<()> {
        let store = self.cut.reopen(root)?;
        for row in &self.rows {
            if store.source_stamp(&Key(row.source.clone()))?.as_deref() != Some(&row.stamp) {
                return Err(pending());
            }
        }
        check_disable_marker(root)?;
        store.verify()
    }
}

#[derive(Debug)]
pub(crate) struct WatchIndexDisabled;

impl std::fmt::Display for WatchIndexDisabled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The Watch listing index was disabled")
    }
}

impl std::error::Error for WatchIndexDisabled {}

impl WatchIndexDisabled {
    pub(crate) fn observed(root: &Path) -> bool {
        check_disable_marker(root).is_err_and(|error| error.is::<Self>())
    }
}

pub(super) fn check_disable_marker(root: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(root.join("listing-metadata/disabled")) {
        Ok(_) => Err(WatchIndexDisabled.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn pending() -> anyhow::Error {
    PublicationPending::Listing("Watch listing coverage is still settling").into()
}

pub(super) fn require_bound_store<T>(result: anyhow::Result<T>) -> anyhow::Result<T> {
    match result {
        // Missing or empty is normal only before the walk binds a store.
        Err(error) if error.is::<PublicationPending>() => {
            anyhow::bail!("The bound Watch listing store became unavailable: {error}");
        }
        result => result,
    }
}

impl WatchCut {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn retired_in(&self, store: &Store) -> anyhow::Result<bool> {
        if point::retired_through(store)? <= self.cut.high_water {
            return Ok(false);
        }
        let current = store.ready_certified_cut(None, Some(&self.cut), None)?;
        Ok(current.is_some_and(|cut| cut.generation == self.cut.generation
            && cut.high_water > self.cut.high_water.saturating_add(1)))
    }

    pub(crate) fn retry_listing() -> anyhow::Error {
        pending()
    }

    /// During sustained writes the next complete walk can be superseded
    /// indefinitely. Use the retained journal only to find candidates. Read
    /// their values from the certified snapshot, even after a history gap.
    /// Missing hints never imply a removal or successful reconciliation.
    #[cfg(target_os = "linux")]
    pub(crate) fn saved_progress(&self, root: &Path, after: i64) -> anyhow::Result<Option<SavedProgress>> {
        let store = Self::read(root, Some(self.cut.database), #[cfg(test)] None)?;
        let Some(cut) = store.active_cut()? else { return Ok(None) };
        let since = after.max(self.revision());
        if cut.high_water <= since || cut.epoch != self.cut.epoch || cut.generation < self.cut.generation {
            return Ok(None);
        }
        let Some((dirs, gap)): Option<(String, String)> = store.db.query_row(
            "SELECT g.dirs,g.gap FROM meta m JOIN generations g ON m.generation=g.generation
             WHERE m.id=1 AND m.ready=1 AND m.revision=g.high_water AND m.writes=?1",
            [self.writes], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()? else { return Ok(None) };
        if !store.covers_watch(&cut, None)? || gap != repair::gap_stamp(&store)? {
            return Ok(None);
        }
        let mut hints = store.db.prepare(
            "SELECT revision,substr(source,1,257) FROM source_changes
             WHERE revision>?1 AND revision<=?2 ORDER BY revision,source LIMIT 128")?;
        let mut snapshot = store.db.prepare(
            "SELECT p.seed,p.stamp FROM snapshots p JOIN sources s ON s.source=p.source
             WHERE p.generation=?1 AND p.source=?2 AND s.revision=?3 AND s.tombstone=0 AND s.issue IS NULL
             AND length(CAST(p.seed AS BLOB))<=262144 AND length(CAST(p.stamp AS BLOB))<=1024
             AND s.seed=p.seed AND s.stamp=p.stamp")?;
        let mut cursor = hints.query(params![since, cut.high_water])?;
        let mut through = since;
        let mut bytes = 0;
        let mut candidates = Vec::new();
        while let Some(hint) = cursor.next()? {
            let revision: i64 = hint.get(0)?;
            let key = Key(hint.get(1)?);
            key.validate()?;
            if let Some((seed, stamp)) = snapshot.query_row(params![cut.generation, key.0, revision],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()?
            {
                bytes += key.0.len() + seed.len() + stamp.len();
                if bytes > 512 << 10 { break; }
                let seed = Seed::decode(&key, &seed)?;
                if repair::saved_prompt_eligible(&key, &seed["record"])
                    && store.source_stamp(&key)?.as_deref() == Some(&stamp)
                {
                    candidates.push((key.0, stamp, seed));
                }
            }
            through = revision;
        }
        if through == since { return Ok(None); }
        let values = listing::project_saved_points(candidates.iter().map(|(_, _, seed)| &seed["record"]))?;
        let rows = candidates.into_iter().zip(values).map(|((source, stamp, _), row)| {
            SavedRow { source, stamp, row }
        }).collect();
        Ok(Some(SavedProgress { cut, dirs, gap, writes: self.writes, through, rows }))
    }

    /// Resolve one committed batch from the cut Watch applied.
    /// The active proof authenticates the log and the retained predecessor
    /// binds the earlier seed independently of the polling cursor.
    pub(crate) fn saved_change(&self, root: &Path) -> anyhow::Result<SavedChange> {
        self.saved_change_since(root, self.revision())
    }

    pub(crate) fn saved_change_since(&self, root: &Path, since: i64) -> anyhow::Result<SavedChange> {
        #[cfg(test)]
        pause("point-open", Some(self.revision()))?;
        let store = Self::read(
            root,
            Some(self.cut.database),
            #[cfg(test)]
            None,
        )?;
        // A live refresh advances the journal cursor without moving the
        // saved-row predecessor. Preserve store and epoch checks, but never
        // replay that predecessor or rebuild solely because it retired.
        if since > self.revision() {
            let current = Self::admit(&store, None)?;
            if current.cut.epoch != self.cut.epoch || current.cut.generation < self.cut.generation
                || current.revision() < since
            {
                return Ok(SavedChange::Rebuild);
            }
            return Ok(if current.revision() == since && current.writes == self.writes {
                SavedChange::Unchanged
            } else {
                SavedChange::Regular
            });
        }
        // A retired predecessor cannot supply a replacement. Avoid a
        // foreground membership scan just to discover that it is gone.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.retired_in(&store)? {
            return Ok(SavedChange::Rebuild);
        }
        let cut = Self::admit(&store, None)?;
        if cut.cut == self.cut && cut.writes == self.writes {
            return Ok(SavedChange::Unchanged);
        }
        if cut.cut.epoch == self.cut.epoch && cut.cut.generation > self.cut.generation {
            return Ok(SavedChange::Regular);
        }
        if cut.cut.epoch != self.cut.epoch || cut.cut.generation != self.cut.generation
            || !matches!(cut.revision().checked_sub(self.revision()), Some(1..=point::PROOF_ROWS))
            || cut.writes != self.writes || !point::published(&store, &cut.cut)?
        {
            return Ok(SavedChange::Rebuild);
        }
        let old = point::predecessor(&store, &cut.cut.epoch, cut.cut.generation, self.revision(), cut.revision())?;
        let mut candidates = Vec::with_capacity(old.len());
        for (index, old) in old.into_iter().enumerate() {
            let key = Key(old.source);
            key.validate()?;
            let (seed, stamp): (String, String) = store.db.query_row(
                "SELECT seed,stamp FROM source_changes WHERE revision=?1 AND source=?2
                 AND tombstone=0 AND length(CAST(seed AS BLOB))<=262144
                 AND length(CAST(stamp AS BLOB))<=1024",
                params![self.revision() + index as i64 + 1, key.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            match repair::point_change(&key, &old.seed, &seed)? {
                Some(repair::PointChange::Saved) => (),
                // Live sessions always need the ordinary terminal and identity checks.
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                Some(repair::PointChange::Live) => return Ok(SavedChange::Regular),
                None => return Ok(SavedChange::Rebuild),
            }
            if store.source_stamp(&key)?.as_deref() != Some(&stamp) {
                return Err(pending());
            }
            let record = Seed::decode(&key, &seed)?;
            candidates.push((key.0, stamp, record));
        }
        // All members of the proof share one bounded observation of marks,
        // routing and notification preferences.
        let values = listing::project_saved_points(candidates.iter().map(|(_, _, seed)| &seed["record"]))?;
        let rows = candidates.into_iter().zip(values).map(|((source, stamp, _), row)| {
            SavedRow { source, stamp, row }
        }).collect();
        store.verify()?;
        Ok(SavedChange::Replace(SavedReplacement { cut, rows }))
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(crate) fn observe(root: &Path) -> anyhow::Result<Self> {
        Ok(WatchWalk::start(root, false)?.original)
    }

    pub(crate) fn revision(&self) -> i64 {
        self.cut.high_water
    }

    pub(crate) fn profile(&self) -> impl serde::Serialize + '_ {
        &self.cut
    }

    pub(super) fn reopen(&self, root: &Path) -> anyhow::Result<Store> {
        self.reopen_at(
            root,
            #[cfg(test)]
            None,
        )
    }

    fn reopen_at(
        &self,
        root: &Path,
        #[cfg(test)] gate: Option<(&str, Option<i64>)>,
    ) -> anyhow::Result<Store> {
        let store = Self::read(
            root,
            Some(self.cut.database),
            #[cfg(test)]
            gate,
        )?;
        Self::admit(&store, Some(self))?;
        Ok(store)
    }

    fn read(
        root: &Path,
        object: Option<(u64, u64)>,
        #[cfg(test)] gate: Option<(&str, Option<i64>)>,
    ) -> anyhow::Result<Store> {
        check_disable_marker(root)?;
        let open = || -> anyhow::Result<Store> {
            #[cfg(test)]
            if let Some((point, revision)) = gate {
                pause(point, revision)?;
            }
            Store::read_watch_index(root, object)
        };
        let store = open();
        // Disable may also win between the marker check and the SQLite open.
        check_disable_marker(root)?;
        if object.is_some() {
            require_bound_store(store)
        } else {
            store
        }
    }

    fn admit(store: &Store, original: Option<&Self>) -> anyhow::Result<Self> {
        Self::admit_with(store, original, repair::directories_match, None)
    }

    fn admit_with(
        store: &Store,
        original: Option<&Self>,
        directories_match: fn(&Store, &str) -> anyhow::Result<bool>,
        profile: Option<&mut coverage::CertificateObservation>,
    ) -> anyhow::Result<Self> {
        let (epoch, generation, writes, revision, ready): (String, i64, i64, i64, bool) =
            store.db.query_row(
                "SELECT epoch,generation,writes,revision,ready FROM meta WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        if let Some(original) = original {
            anyhow::ensure!(
                epoch == original.cut.epoch,
                "Watch listing store epoch changed"
            );
            anyhow::ensure!(
                generation >= original.cut.generation,
                "Watch listing generation moved backwards"
            );
        }
        if generation == 0 && !ready {
            return Err(pending());
        }
        anyhow::ensure!(generation > 0, "Invalid active Watch listing generation");
        let cut = store.active_cut()?.ok_or_else(|| {
            anyhow::anyhow!("The advertised Watch listing generation is missing or incomplete")
        })?;
        anyhow::ensure!(
            revision >= cut.high_water,
            "Watch listing revision moved backwards"
        );
        if let Some(original) = original {
            anyhow::ensure!(
                cut.high_water >= original.revision(),
                "Watch listing cut moved backwards"
            );
        }
        if let Some(original) = original.filter(|original| generation == original.cut.generation) {
            anyhow::ensure!(cut == original.cut || point::published(store, &cut)?,
                "Watch listing generation cut changed");
        }
        let (dirs, gap): (String, String) = store.db.query_row(
            "SELECT dirs,gap FROM generations WHERE generation=?1",
            [generation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let covered = || -> anyhow::Result<bool> {
            Ok(ready
                && revision == cut.high_water
                && require_bound_store(directories_match(store, &dirs))?
                && require_bound_store(repair::gap_stamp(store))? == gap
                && store.covers_watch(&cut, profile)?)
        };
        let covered = covered();
        check_disable_marker(&store.root.path)?;
        require_bound_store(store.verify())?;
        if !covered? {
            return Err(pending());
        }
        if let Some(original) = original {
            // A certified successor invalidates the whole walk, even if the
            // old generation could still serve a public listing cursor.
            if cut != original.cut || writes != original.writes {
                return Err(pending());
            }
        }
        Ok(Self { cut, writes })
    }
}

#[cfg(test)]
pub(crate) fn pause(point: &str, revision: Option<i64>) -> anyhow::Result<()> {
    let (Some(directory), Ok(selected)) = (
        std::env::var_os("ZERUS_WATCH_PAGING_FIXTURE"),
        std::env::var("ZERUS_WATCH_PAGING_PAUSE"),
    ) else {
        return Ok(());
    };
    if !selected.split(',').any(|gate| gate == point) {
        return Ok(());
    }
    let directory = PathBuf::from(directory);
    let armed = directory.join("armed");
    if !armed.exists() {
        return Ok(());
    }
    let minimum = std::fs::read_to_string(armed)?;
    if !minimum.is_empty() {
        let minimum = minimum.parse::<i64>()?;
        if revision.is_none_or(|revision| revision < minimum) {
            return Ok(());
        }
    }
    let entered = directory.join(format!("{point}-entered"));
    if !entered.exists() {
        checked(storage::atomic(
            &entered,
            &revision.map_or_else(String::new, |value| value.to_string()),
        ))?;
    } else if point != "initial" {
        return Ok(());
    }
    let release = directory.join(format!("{point}-release"));
    let until = Instant::now() + Duration::from_secs(20);
    while !release.exists() {
        anyhow::ensure!(
            Instant::now() < until,
            "Watch paging fixture did not release {point}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let injected = match std::fs::read_to_string(release)?.as_str() {
        "busy" => rusqlite::ffi::SQLITE_BUSY,
        "locked" => rusqlite::ffi::SQLITE_LOCKED,
        "" => return Ok(()),
        _ => anyhow::bail!("Invalid Watch paging fixture release"),
    };
    Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(injected), None).into())
}
