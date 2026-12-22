//! Immutable observed generations with a separate read-only listing view.
use super::*;
use serde::{Deserialize, Serialize};
use zerus_client_core::source;
pub(super) const TERMINAL_CANDIDATES: &str = "SELECT substr(s.source,1,257),CASE WHEN length(CAST(s.seed AS BLOB))<=262144 THEN s.seed ELSE NULL END,substr(s.stamp,1,1025) FROM sources AS locator INDEXED BY sources_name CROSS JOIN snapshots AS s WHERE locator.tombstone=0 AND json_extract(locator.seed,'$.record.name')=?1 AND s.generation=?2 AND s.source=locator.source LIMIT 3";
const ROWS: usize = 128;
const WATCH_ROWS: usize = 512;
const BYTES: usize = 512 << 10;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cursor {
    epoch: String,
    generation: i64,
    high_water: i64,
    after: String,
}
pub(super) struct Page {
    pub rows: Vec<(String, Value)>,
    pub next: Option<Cursor>,
    pub fresh: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevisionCursor {
    epoch: String,
    generation: i64,
    since: i64,
    through: i64,
    after_revision: i64,
    after_source: String,
}

#[derive(Debug)]
pub(crate) struct SourceRevision {
    pub revision: i64,
    pub source: String,
    pub value: Option<Value>,
    pub stamp: Option<String>,
    pub tombstone: bool,
}

#[derive(Debug)]
pub(crate) struct RevisionPage {
    pub items: Vec<SourceRevision>,
    pub next: Option<RevisionCursor>,
    pub through: i64,
    pub bytes: usize,
    pub fresh: bool,
    /// Only for collecting names to re-read from canonical bindings.
    /// Historical payloads can be stale even when this flag is true.
    pub invalidations_fresh: bool,
    /// Separate an incomplete publication from an unmatched source stamp.
    pub publication_current: bool,
}

#[derive(Debug)]
pub(crate) struct RevisionGap;
impl std::fmt::Display for RevisionGap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Listing revision history has a retention gap; a new snapshot is required")
    }
}
impl std::error::Error for RevisionGap {}
impl Store {
    pub(super) fn page(&self, cursor: Option<&Cursor>) -> anyhow::Result<Page> {
        self.page_limit(cursor, ROWS)
    }
    pub(super) fn page_limit(&self, cursor: Option<&Cursor>, limit: usize) -> anyhow::Result<Page> {
        self.read_page(cursor, limit, true)
    }

    fn read_page(&self, cursor: Option<&Cursor>, limit: usize, check_live: bool) -> anyhow::Result<Page> {
        anyhow::ensure!((1..=WATCH_ROWS).contains(&limit), "Invalid display page size");
        self.verify()?;
        let (epoch, active, ready): (String, i64, bool) = self.db.query_row(
            "SELECT epoch,generation,ready FROM meta WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let generation = cursor.map_or(active, |c| c.generation);
        if generation <= 0 {
            return Err(PublicationPending::Listing("Listing metadata is still rebuilding").into());
        }
        if let Some(c) = cursor {
            anyhow::ensure!(
                c.epoch == epoch && c.after.len() <= 256,
                "Listing metadata cursor is stale"
            );
        }
        let (dirs, gap, published): (String, String, i64) = self.db.query_row(
            "SELECT dirs,gap,high_water FROM generations WHERE generation=?1 AND complete=1",
            [generation],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let high_water = cursor.map_or(published, |cursor| cursor.high_water);
        let previous = if high_water != published {
            anyhow::ensure!(high_water < published, "Display snapshot cut changed");
            Some(point::predecessor(self, &epoch, generation, high_water, published)?)
        } else {
            None
        };
        let mut fresh = !check_live || ready
            && generation == active
            && previous.is_none()
            && repair::directories_match(self, &dirs)?
            && repair::gap_stamp(self)? == gap;
        let after = cursor.map_or("", |c| c.after.as_str());
        let mut statement=self.db.prepare_cached("SELECT substr(source,1,257),CASE WHEN length(CAST(seed AS BLOB))<=262144 THEN seed ELSE NULL END,substr(stamp,1,1025) FROM snapshots WHERE generation=?1 AND source>?2 ORDER BY source LIMIT ?3")?;
        let mut query = statement.query(params![generation, after, limit])?;
        let mut rows = Vec::new();
        let mut bytes = 0;
        let until = Instant::now() + Duration::from_millis(250);
        while let Some(row) = query.next()? {
            anyhow::ensure!(
                Instant::now() < until,
                "Display page verification timed out"
            );
            let source = row.get_ref(0)?.as_str()?;
            let (seed, stamp) = match previous.as_ref().and_then(|versions| versions.iter().find(|v| v.source == source)) {
                Some(previous) => (previous.seed.as_str(), previous.stamp.as_str()),
                _ => (row.get_ref(1)?.as_str()?, row.get_ref(2)?.as_str()?),
            };
            anyhow::ensure!(
                source.len() <= 256 && seed.len() <= model::SEED_BYTES && stamp.len() <= 1024,
                "Invalid display page row"
            );
            if bytes + source.len() + seed.len() + stamp.len() > BYTES {
                break;
            }
            bytes += source.len() + seed.len() + stamp.len();
            let key = Key(source.to_owned());
            let mut value = model::display_decode(&key, seed)?;
            if value.get("damaged").is_some() {
                damage::legacy_route_absent(&self.root, &key)?;
            }
            value["native_stamp"] = json!(stamp);
            if check_live {
                fresh &= self.source_stamp(&key).ok().flatten().as_deref() == Some(stamp);
            }
            rows.push((key.0, value));
        }
        anyhow::ensure!(
            rows.len() <= limit && bytes <= BYTES,
            "Display page exceeds its bound"
        );
        let last = rows.last().map(|r| r.0.as_str()).unwrap_or(after);
        let more: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM snapshots WHERE generation=?1 AND source>?2)",
            params![generation, last],
            |r| r.get(0),
        )?;
        anyhow::ensure!(!more || !rows.is_empty(), "Display page cannot advance");
        let next = more.then(|| Cursor {
            epoch,
            generation,
            high_water,
            after: last.into(),
        });
        self.verify()?;
        Ok(Page { rows, next, fresh })
    }
}

/// The public reader surface intentionally exposes no reservation, settlement,
/// recovery or canonical effect method.
pub(crate) struct Reader(
    Store,
    std::cell::Cell<usize>,
    Option<coverage::CanonicalWrites>,
);

/// One ordered pass over Watch sources. Only the directory is shared.
/// Each file gets a fresh no-follow open and descriptor stamp, even if a
/// source occurs twice. A successful pass must finish before publication.
#[must_use]
pub(super) struct SourceChecks<'a> {
    pub reader: &'a Reader,
    watch: Option<WatchChecks<'a>>,
}

// Only the selected root path can cross into a verification helper.
// Each range owns its directory pin and never receives a SQLite reader.
#[must_use]
pub(super) struct WatchChecks<'a> {
    root: &'a Path,
    parent: Option<(String, Directory)>,
    remaining: usize,
}

impl WatchChecks<'_> {
    fn close_parent(&mut self) -> anyhow::Result<()> {
        if let Some((_, parent)) = self.parent.take() {
            checked(parent.verify_listing()).map_err(|_| PublicationPending::ListingDirectoryStamp(
                "Session listing changed before publication; no complete body returned",
            ))?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> anyhow::Result<()> {
        self.close_parent()
    }

    pub fn matches(&mut self, source: &str, stamp: &str) -> anyhow::Result<bool> {
        let (folder, name) = Key::parts(source)?;
        if self.remaining == 0 || self.parent.as_ref().is_none_or(|(path, _)| path != folder) {
            self.close_parent()?;
            let parent = store::binding_parent(self.root, folder)?;
            self.parent = Some((folder.to_owned(), parent));
            self.remaining = WATCH_ROWS;
        }
        self.remaining -= 1;
        let (_, parent) = self.parent.as_ref().unwrap();
        let Some(file) = checked(parent.open_existing_optional(name))? else {
            return Ok(false);
        };
        Ok(stamp.len() <= 1024 && store::version(&file)? == stamp)
    }
}

impl SourceChecks<'_> {
    pub fn finish(self) -> anyhow::Result<()> {
        self.watch.map_or(Ok(()), WatchChecks::finish)
    }

    pub fn matches(&mut self, source: &str, stamp: &str) -> anyhow::Result<bool> {
        match &mut self.watch {
            Some(checks) => checks.matches(source, stamp),
            None => self.reader.source_matches(source, stamp),
        }
    }

    pub fn verify(&mut self, source: &str, stamp: &str) -> anyhow::Result<()> {
        if !self.matches(source, stamp)? {
            return Err(PublicationPending::Listing(source!("Public listing source changed before publication")).into());
        }
        Ok(())
    }
}

#[cfg(test)]
fn pause_reader(root: &Path, point: &str) {
    if std::env::var("ZERUS_LISTING_PAUSE_POINT").as_deref() != Ok(point) {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};
    static CLOSED: AtomicBool = AtomicBool::new(false);
    static REOPENED: AtomicBool = AtomicBool::new(false);
    let entered = match point {
        "closed" => &CLOSED,
        "reopened" => &REOPENED,
        _ => unreachable!(),
    };
    if entered.swap(true, Ordering::SeqCst) {
        return;
    }
    std::fs::write(root.join(format!("reader-{point}")), []).unwrap();
    let release = root.join(format!("worker-{point}"));
    // The test writer publishes hundreds of files and four repair rounds
    // before it samples the WAL. Keep the fixture reader pinned throughout.
    let until = Instant::now() + Duration::from_secs(90);
    while !release.exists() {
        assert!(Instant::now() < until, "reader pause {point} timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Reader {
    pub(super) fn watch_checks(&self) -> WatchChecks<'_> {
        WatchChecks { root: &self.0.root.path, parent: None, remaining: 0 }
    }

    pub(super) fn source_checks(&self, watch: bool) -> SourceChecks<'_> {
        SourceChecks { reader: self, watch: watch.then(|| self.watch_checks()) }
    }
    pub(super) fn verify_source(&self, source: &str, stamp: &str) -> anyhow::Result<()> {
        self.source_checks(false).verify(source, stamp)
    }
    pub(super) fn open_index(root: &Path, index: store::Index) -> anyhow::Result<Self> {
        Self::with_canonical(Store::read_listing(root, index)?)
    }
    pub(super) fn open_unpaged(root: &Path) -> anyhow::Result<Self> {
        let store = Store::read_listing(root, store::Index::Certified)?;
        let (generation, ready): (i64, bool) = store.db.query_row(
            "SELECT generation,ready FROM meta WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        // A verified bootstrap cut has no rows to project or cross-check
        // with Shared. Recheck both stores as soon as a cut is available.
        if generation == 0 && !ready {
            return Err(PublicationPending::Rebuilding("Listing metadata is still rebuilding").into());
        }
        Self::with_canonical(store)
    }
    fn with_canonical(store: Store) -> anyhow::Result<Self> {
        let canonical = store.canonical_writes()?;
        Ok(Self(store, std::cell::Cell::new(BYTES), canonical))
    }
    pub fn open_certified(root: &Path) -> anyhow::Result<Self> {
        Self::open_index(root, store::Index::Certified)
    }
    pub(super) fn open_watch(store: Store) -> Self {
        Self(store, std::cell::Cell::new(BYTES), None)
    }

    pub(super) fn admit(&self, cursor: Option<&Cursor>) -> anyhow::Result<coverage::Cut> {
        const STALE: &str = "Session listing is building, stale or unavailable; no complete body returned";
        let shared = self.2.as_ref().ok_or(PublicationPending::SharedFence("listing reader has no Shared fence"))?;
        let cut = self.0.ready_certified_cut(Some(shared), None, None)?.ok_or(PublicationPending::Listing(STALE))?;
        if let Some(cursor) = cursor {
            anyhow::ensure!(cursor.epoch == cut.epoch && cursor.after.len() <= 256, "Listing metadata cursor is stale");
            if !cursor.at_cut(&cut) {
                return Err(PublicationPending::Listing(STALE).into());
            }
        }
        let (dirs, gap): (String, String) = self.0.db.query_row(
            "SELECT dirs,gap FROM generations WHERE generation=?1 AND complete=1",
            [cut.generation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let directories_match = if cursor.is_none() {
            repair::directories_match_for_new_cut(&self.0, &dirs)?
        } else {
            repair::directories_match(&self.0, &dirs)?
        };
        if !directories_match {
            return Err(PublicationPending::ListingDirectoryStamp(STALE).into());
        }
        if repair::gap_stamp(&self.0)? != gap {
            return Err(PublicationPending::Listing(STALE).into());
        }
        Ok(cut)
    }

    pub(super) fn cut_page(&self, cut: &coverage::Cut, cursor: Option<&Cursor>, limit: usize) -> anyhow::Result<Page> {
        let start = Cursor::after_cut(cut, "");
        let cursor = cursor.unwrap_or(&start);
        anyhow::ensure!(cursor.at_cut(cut), "Display snapshot cut changed");
        self.0.read_page(Some(cursor), limit, false)
    }

    pub(super) fn verify_end(&self, original: &coverage::Cut) -> anyhow::Result<()> {
        self.0.verify()?;
        #[cfg(test)]
        pause_reader(&self.0.root.path, "closed");
        let current = Store::read_index(&self.0.root.path, self.0.index)?;
        if current.ready_certified_cut(None, None, None)?.is_none_or(|cut| !cut.follows_within(original, 3)) {
            return Err(PublicationPending::Listing(
                "Session listing changed before publication; no complete body returned",
            ).into());
        }
        Ok(())
    }

    pub(super) fn source_matches(&self, source: &str, stamp: &str) -> anyhow::Result<bool> {
        let key = Key(source.into());
        key.validate()?;
        Ok(stamp.len() <= 1024 && self.0.source_stamp(&key)?.as_deref() == Some(stamp))
    }

    pub(super) fn verify_legacy_route(&self, source: &str) -> anyhow::Result<()> {
        damage::legacy_route_absent(&self.0.root, &Key(source.into()))
    }

    pub(super) fn namespace_witness(&self) -> anyhow::Result<String> {
        repair::directories(&self.0)
    }
    #[cfg(test)]
    pub(super) fn open(root: &Path) -> anyhow::Result<Self> {
        Self::open_index(root, store::Index::Shared)
    }
    pub(super) fn page(&self, cursor: Option<&Cursor>) -> anyhow::Result<Page> {
        self.page_limit(cursor, ROWS)
    }
    pub(super) fn page_limit(&self, cursor: Option<&Cursor>, limit: usize) -> anyhow::Result<Page> {
        if let Some(active) = self.0.active_cut()? {
            point::verify_active_rows(&self.0, &active)?;
        }
        let mut page = self.0.page_limit(cursor, limit)?;
        // The retained RO transaction pins generation data, not current readiness.
        // Read current metadata separately without taking the publisher gate.
        let check = || -> anyhow::Result<bool> {
            let pinned: (String, i64, i64, i64) = self.0.db.query_row(
                "SELECT epoch,generation,writes,revision FROM meta WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let current = Store::read_index(&self.0.root.path, self.0.index)?;
            #[cfg(test)]
            pause_reader(&self.0.root.path, "reopened");
            let (epoch, generation, writes, revision, ready): (String, i64, i64, i64, bool) =
                current.db.query_row(
                    "SELECT epoch,generation,writes,revision,ready FROM meta WHERE id=1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?;
            let fresh = ready
                && pinned == (epoch, generation, writes, revision)
                && current
                    .active_cut()?
                    .is_some_and(|cut| current.covers(&cut));
            drop(current);
            #[cfg(test)]
            pause_reader(&self.0.root.path, "closed");
            Ok(fresh)
        };
        page.fresh &= check().unwrap_or(false);
        Ok(page)
    }

    pub(super) fn unchanged_during_rename(
        &self,
        page: &Page,
        transaction_epoch: &str,
    ) -> anyhow::Result<bool> {
        let pinned: (String, i64, i64, i64) = self.0.db.query_row(
            "SELECT epoch,generation,writes,revision FROM meta WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        if pinned.0 != transaction_epoch {
            return Ok(false);
        }
        let current = Store::read_index(&self.0.root.path, self.0.index)?;
        let current_meta: (String, i64, i64, i64, bool) = current.db.query_row(
            "SELECT epoch,generation,writes,revision,ready FROM meta WHERE id=1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
        if pinned
            != (
                current_meta.0.clone(),
                current_meta.1,
                current_meta.2,
                current_meta.3,
            )
            || !current_meta.4
        {
            return Ok(false);
        }
        let Some(cut) = self.0.active_cut()? else {
            return Ok(false);
        };
        if current.active_cut()?.as_ref() != Some(&cut)
            || !current.covers_rename(&cut, &self.2)?
        {
            return Ok(false);
        }
        let (dirs, gap): (String, String) = self.0.db.query_row(
            "SELECT dirs,gap FROM generations WHERE generation=?1 AND complete=1",
            [pinned.1],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if repair::gap_stamp(&current)? != gap
            || !repair::directories_match_without_rename(&dirs, &self.0)?
        {
            return Ok(false);
        }
        for (source, seed) in &page.rows {
            let Some(stamp) = seed["native_stamp"].as_str() else {
                return Ok(false);
            };
            if current.source_stamp(&Key(source.clone()))?.as_deref() != Some(stamp) {
                return Ok(false);
            }
        }
        current.verify()?;
        Ok(true)
    }

    pub fn revisions(&self, since: i64, cursor: Option<&RevisionCursor>) -> anyhow::Result<RevisionPage> {
        self.0.verify()?;
        let version: i64 = self.0.db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != 4 {
            return Err(PublicationPending::Listing("Listing revision history is still being prepared").into());
        }
        let (epoch, generation, current): (String, i64, i64) = self.0.db.query_row(
            "SELECT epoch,generation,revision FROM meta WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let floor: i64 = self.0.db.query_row(
            "SELECT floor FROM source_change_state WHERE id=1",
            [],
            |row| row.get(0),
        )?;
        if since < floor {
            return Err(RevisionGap.into());
        }
        anyhow::ensure!(since >= 0 && since <= current, "Invalid listing revision");
        let after_revision = since.checked_add(1).ok_or_else(|| anyhow::anyhow!("Listing revision is exhausted"))?;
        let cursor = cursor.cloned().unwrap_or_else(|| RevisionCursor {
            epoch: epoch.clone(),
            generation,
            since,
            through: current,
            after_revision,
            after_source: String::new(),
        });
        anyhow::ensure!(
            cursor.epoch == epoch
                && cursor.generation >= 0
                && cursor.since == since
                && cursor.through >= since
                && cursor.through <= current
                && cursor.after_revision > since
                && cursor.after_revision <= cursor.through.saturating_add(1)
                && cursor.after_source.len() <= 256,
            "Listing revision cursor is stale"
        );
        let generation_bound = if cursor.generation == 0 {
            generation == 0
        } else {
            self.0.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM generations WHERE generation=?1 AND epoch=?2)",
                params![cursor.generation, cursor.epoch],
                |row| row.get(0),
            )?
        };
        anyhow::ensure!(generation_bound, "Listing revision generation is not bound to its epoch");
        if cursor.generation != 0 {
            let current = Store::read_index(&self.0.root.path, self.0.index)?;
            if cursor.through < point::retired_through(&current)? {
                return Err(RevisionGap.into());
            }
            let admitted: bool = current.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM generations WHERE generation=?1 AND epoch=?2 AND complete=1)",
                params![cursor.generation, cursor.epoch],
                |row| row.get(0),
            )?;
            anyhow::ensure!(admitted, "Listing revision generation is retired");
        }
        let mut statement = self.0.db.prepare_cached(
            "SELECT revision,source,seed,stamp,tombstone,bytes FROM source_changes
             WHERE (revision,source)>(?1,?2) AND revision<=?3
             ORDER BY revision,source LIMIT ?4",
        )?;
        let mut query = statement.query(params![
            cursor.after_revision,
            cursor.after_source,
            cursor.through,
            ROWS + 1
        ])?;
        let (mut items, mut bytes, mut more, mut fresh) = (Vec::new(), 0usize, false, true);
        let mut unmatched = std::collections::BTreeSet::new();
        // A pre-migration writer can still publish a generation without
        // recording its changes. Never advance over an unobserved revision,
        // including one missing at the end or across a page boundary.
        let mut observed = if cursor.after_source.is_empty() { since } else { cursor.after_revision };
        while let Some(row) = query.next()? {
            let charge: i64 = row.get(5)?;
            anyhow::ensure!(charge > 0 && charge as usize <= BYTES, "Invalid display revision size");
            if items.len() == ROWS || bytes + charge as usize > BYTES {
                more = true;
                break;
            }
            let revision: i64 = row.get(0)?;
            if revision != observed && observed.checked_add(1) != Some(revision) {
                return Err(RevisionGap.into());
            }
            observed = revision;
            let source: String = row.get(1)?;
            let seed: Option<String> = row.get(2)?;
            let stamp: Option<String> = row.get(3)?;
            let tombstone: bool = row.get(4)?;
            let key = Key(source.clone());
            key.validate()?;
            anyhow::ensure!(
                source.len() <= 256
                    && seed.as_ref().is_none_or(|seed| seed.len() <= model::SEED_BYTES)
                    && stamp.as_ref().is_none_or(|stamp| stamp.len() <= 1024)
                    && (!tombstone || seed.is_none())
                    && (tombstone || seed.is_some() && stamp.is_some()),
                "Invalid display revision row"
            );
            let expected = source.len() + seed.as_ref().map_or(0, String::len) + stamp.as_ref().map_or(0, String::len) + 64;
            anyhow::ensure!(charge == expected as i64, "Display revision size mismatch");
            // The complete history retains its strict stamp check. Watch
            // also needs to know whether a later update in this bounded
            // page supersedes each mismatch. It never uses the payload
            // itself as a replacement row.
            if self.0.source_stamp(&key)?.as_deref() == stamp.as_deref() {
                unmatched.remove(&source);
            } else {
                fresh = false;
                unmatched.insert(source.clone());
            }
            let value = seed
                .as_deref()
                .map(|seed| {
                    let mut value = model::display_decode(&key, seed)?;
                    value["native_stamp"] = json!(stamp);
                    Ok::<_, anyhow::Error>(value)
                })
                .transpose()?;
            bytes += charge as usize;
            items.push(SourceRevision {
                revision,
                source,
                value,
                stamp,
                tombstone,
            });
        }
        if !more && observed != cursor.through {
            return Err(RevisionGap.into());
        }
        let next = if more {
            let last = items.last().ok_or_else(|| anyhow::anyhow!("Display revision page cannot advance"))?;
            Some(RevisionCursor {
                after_revision: last.revision,
                after_source: last.source.clone(),
                ..cursor.clone()
            })
        } else {
            None
        };
        let through = cursor.through;
        let current = (|| -> anyhow::Result<bool> {
            let current = Store::read_index(&self.0.root.path, self.0.index)?;
            let (current_epoch, current_revision, ready): (String, i64, bool) = current.db.query_row(
                "SELECT epoch,revision,ready FROM meta WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            let page_current = if cursor.generation == 0 {
                current_revision == cursor.through
            } else {
                current.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM generations WHERE generation=?1 AND epoch=?2 AND complete=1)",
                    params![cursor.generation, cursor.epoch],
                    |row| row.get(0),
                )?
            };
            let (dirs, gap): (String, String) = current.db.query_row(
                "SELECT g.dirs,g.gap FROM meta m JOIN generations g ON g.generation=m.generation AND g.complete=1 WHERE m.id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            Ok(current_epoch == epoch
                && current_revision == cursor.through
                && page_current
                && ready
                && repair::directories_match(&current, &dirs)?
                && repair::gap_stamp(&current)? == gap
                && current.active_cut()?.is_some_and(|cut| current.covers(&cut)))
        })()
        .unwrap_or(false);
        self.0.verify()?;
        Ok(RevisionPage {
            items,
            next,
            through,
            bytes,
            fresh: fresh && current,
            invalidations_fresh: unmatched.is_empty() && current,
            publication_current: current,
        })
    }
}

#[derive(Clone, Copy)]
enum PointCheck {
    Cut,
    Live,
    Journal,
}

impl Reader {
    /// Only for archive display. The caller still verifies the complete
    /// generation before publishing its listing.
    pub(super) fn has_label(&self, name: &str) -> anyhow::Result<bool> {
        let mut query = self.0.db.prepare_cached(
            "SELECT EXISTS(
                SELECT 1 FROM sources AS locator INDEXED BY sources_name
                CROSS JOIN snapshots AS s
                WHERE locator.tombstone=0 AND json_extract(locator.seed,'$.record.name')=?1
                  AND s.generation=?2 AND s.source=locator.source
            )",
        )?;
        Ok(query.query_row(params![name, self.generation()?], |row| row.get(0))?)
    }

    pub fn journal_identities(&self, journal: &str) -> anyhow::Result<Vec<String>> {
        anyhow::ensure!(journal.len() <= 2048, "Journal identity exceeds its bound");
        let mut query = self.0.db.prepare_cached(
            "SELECT substr(source,1,257),CASE WHEN length(CAST(seed AS BLOB))<=262144 THEN seed ELSE NULL END,substr(stamp,1,1025)
             FROM snapshots INDEXED BY snapshots_journal
             WHERE generation=?1 AND coalesce(json_extract(seed,'$.record.journal_name'),json_extract(seed,'$.record.name'))=?2
             ORDER BY source LIMIT ?3",
        )?;
        let found = query
            .query_map(params![self.generation()?, journal, ROWS + 1], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        anyhow::ensure!(found.len() <= ROWS, "Journal identity results are ambiguous");
        found
            .into_iter()
            .map(|(source, seed, stamp)| {
                let (_, value) = self.point_row(source, seed, stamp, PointCheck::Journal)?;
                Ok(string(&value["record"], "name").to_owned())
            })
            .collect()
    }

    pub(super) fn parent(&self, link: &Value) -> anyhow::Result<Option<(String, Value)>> {
        self.read_parent(link, PointCheck::Live)
    }

    pub(super) fn cut_parent(&self, link: &Value) -> anyhow::Result<Option<(String, Value)>> {
        self.read_parent(link, PointCheck::Cut)
    }

    fn read_parent(&self, link: &Value, check: PointCheck) -> anyhow::Result<Option<(String, Value)>> {
        let generation: i64 =
            self.0
                .db
                .query_row("SELECT generation FROM meta WHERE id=1", [], |r| r.get(0))?;
        let (sql, key) = if !string(link, "session_id").is_empty() {
            (
                "SELECT substr(source,1,257),CASE WHEN length(CAST(seed AS BLOB))<=262144 THEN seed ELSE NULL END,substr(stamp,1,1025) FROM snapshots INDEXED BY snapshots_session WHERE generation=?1 AND json_extract(seed,'$.record.session_id')=?2 LIMIT 3",
                string(link, "session_id"),
            )
        } else {
            (
                "SELECT substr(source,1,257),CASE WHEN length(CAST(seed AS BLOB))<=262144 THEN seed ELSE NULL END,substr(stamp,1,1025) FROM snapshots INDEXED BY snapshots_conversation WHERE generation=?1 AND json_extract(seed,'$.record.conversation_id')=?2 LIMIT 3",
                string(link, "conversation_id"),
            )
        };
        if key.is_empty() {
            return Ok(None);
        }
        let mut query = self.0.db.prepare_cached(sql)?;
        let found = query
            .query_map(params![generation, key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        anyhow::ensure!(
            found.len() <= 1,
            "Parent display identity is ambiguous; refresh the listing"
        );
        let Some((source, seed, stamp)) = found.into_iter().next() else {
            return Ok(None);
        };
        self.point_row(source, seed, stamp, check).map(Some)
    }

    /// A label is only a bounded locator. Read the candidate from this exact
    /// immutable generation, never the mutable locator's seed or stamp.
    pub(super) fn terminal_candidates(&self, name: &str) -> anyhow::Result<Vec<(String, Value)>> {
        self.read_terminal_candidates(name, PointCheck::Live)
    }

    pub(super) fn cut_terminal_candidates(&self, name: &str) -> anyhow::Result<Vec<(String, Value)>> {
        self.read_terminal_candidates(name, PointCheck::Cut)
    }

    fn read_terminal_candidates(&self, name: &str, check: PointCheck) -> anyhow::Result<Vec<(String, Value)>> {
        anyhow::ensure!(name.len() <= 2048, "Native display label exceeds its bound");
        let generation = self.generation()?;
        let mut query = self.0.db.prepare_cached(TERMINAL_CANDIDATES)?;
        let found = query
            .query_map(params![name, generation], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        anyhow::ensure!(
            found.len() < 3,
            "Native display candidates are ambiguous; use a smaller listing after recovery"
        );
        found
            .into_iter()
            .map(|(source, seed, stamp)| self.point_row(source, seed, stamp, check))
            .collect()
    }

    fn point_row(
        &self,
        source: String,
        seed: String,
        stamp: String,
        check: PointCheck,
    ) -> anyhow::Result<(String, Value)> {
        let bytes = source.len() + seed.len() + stamp.len();
        anyhow::ensure!(
            source.len() <= 256 && seed.len() <= model::SEED_BYTES && stamp.len() <= 1024,
            "Invalid parent display row"
        );
        anyhow::ensure!(
            bytes <= self.1.get(),
            "Parent display query byte budget exceeded"
        );
        self.1.set(self.1.get() - bytes);
        let key = Key(source);
        if !matches!(check, PointCheck::Cut) {
            match self.0.source_stamp(&key)? {
                Some(current) if current == stamp => {}
                Some(_) if matches!(check, PointCheck::Journal) => {
                    // A hook can replace the binding after revisions() verified
                    // the interval. Never return the old identity in that case.
                    return Err(PublicationPending::Listing("Journal display source changed").into());
                }
                _ => anyhow::bail!("Parent display source changed"),
            }
        }
        let mut value = Seed::decode(&key, &seed)?;
        value["native_stamp"] = json!(stamp);
        Ok((key.0, value))
    }
    pub(super) fn generation(&self) -> anyhow::Result<i64> {
        Ok(self
            .0
            .db
            .query_row("SELECT generation FROM meta WHERE id=1", [], |r| r.get(0))?)
    }
    pub fn revision(&self) -> anyhow::Result<i64> {
        Ok(self
            .0
            .db
            .query_row("SELECT revision FROM meta WHERE id=1", [], |r| r.get(0))?)
    }
}

impl Cursor {
    fn at_cut(&self, cut: &coverage::Cut) -> bool {
        self.epoch == cut.epoch && self.generation == cut.generation && self.high_water == cut.high_water
    }

    pub(super) fn after_cut(cut: &coverage::Cut, source: &str) -> Self {
        Self {
            epoch: cut.epoch.clone(),
            generation: cut.generation,
            high_water: cut.high_water,
            after: source.to_owned(),
        }
    }

    pub(super) fn encode(&self) -> anyhow::Result<String> {
        use base64::Engine;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }
    pub(super) fn decode(value: &str) -> anyhow::Result<Self> {
        use base64::Engine;
        anyhow::ensure!(value.len() <= 2048, "Display cursor exceeds its bound");
        Ok(serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value)?,
        )?)
    }
    pub(super) fn generation(&self) -> i64 {
        self.generation
    }
    pub(super) fn high_water(&self) -> i64 {
        self.high_water
    }
}

impl RevisionCursor {
    pub(super) fn generation(&self) -> i64 {
        self.generation
    }

    pub(super) fn encode(&self) -> anyhow::Result<String> {
        use base64::Engine;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }

    pub(super) fn decode(value: &str) -> anyhow::Result<Self> {
        use base64::Engine;
        anyhow::ensure!(value.len() <= 2048, "Display revision cursor exceeds its bound");
        Ok(serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value)?,
        )?)
    }
}
