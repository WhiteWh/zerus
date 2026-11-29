//! Immutable observed generations with a separate read-only listing view.
use super::*;
use serde::{Deserialize, Serialize};
use zerus_client_core::source;
pub(super) const TERMINAL_CANDIDATES: &str = "SELECT substr(s.source,1,257),CASE WHEN length(CAST(s.seed AS BLOB))<=262144 THEN s.seed ELSE NULL END,substr(s.stamp,1,1025) FROM sources AS locator INDEXED BY sources_name CROSS JOIN snapshots AS s WHERE locator.tombstone=0 AND json_extract(locator.seed,'$.record.name')=?1 AND s.generation=?2 AND s.source=locator.source LIMIT 3";
const ROWS: usize = 128;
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
pub(super) struct RevisionCursor {
    epoch: String,
    generation: i64,
    since: i64,
    through: i64,
    after_revision: i64,
    after_source: String,
}

#[derive(Debug)]
pub(super) struct SourceRevision {
    pub revision: i64,
    pub source: String,
    pub value: Option<Value>,
    pub stamp: Option<String>,
    pub tombstone: bool,
}

#[derive(Debug)]
pub(super) struct RevisionPage {
    pub items: Vec<SourceRevision>,
    pub next: Option<RevisionCursor>,
    pub through: i64,
    pub bytes: usize,
    pub fresh: bool,
}

#[derive(Debug)]
pub(super) struct RevisionGap;
impl std::fmt::Display for RevisionGap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Listing revision history has a retention gap; a new snapshot is required")
    }
}
impl std::error::Error for RevisionGap {}
impl Store {
    pub fn page(&self, cursor: Option<&Cursor>) -> anyhow::Result<Page> {
        self.page_limit(cursor, ROWS)
    }
    pub fn page_limit(&self, cursor: Option<&Cursor>, limit: usize) -> anyhow::Result<Page> {
        anyhow::ensure!((1..=ROWS).contains(&limit), "Invalid display page size");
        self.verify()?;
        let (epoch, active, ready): (String, i64, bool) = self.db.query_row(
            "SELECT epoch,generation,ready FROM meta WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let generation = cursor.map_or(active, |c| c.generation);
        if generation <= 0 {
            return Err(PublicationPending("Listing metadata is still rebuilding").into());
        }
        if let Some(c) = cursor {
            anyhow::ensure!(
                c.epoch == epoch && c.after.len() <= 256,
                "Listing metadata cursor is stale"
            );
        }
        let (dirs, gap, high_water): (String, String, i64) = self.db.query_row(
            "SELECT dirs,gap,high_water FROM generations WHERE generation=?1 AND complete=1",
            [generation],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if let Some(c) = cursor {
            anyhow::ensure!(c.high_water == high_water, "Display snapshot cut changed");
        }
        let mut fresh = ready
            && generation == active
            && repair::directories(self)? == dirs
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
            let source: String = row.get(0)?;
            let seed: String = row.get(1)?;
            let stamp: String = row.get(2)?;
            anyhow::ensure!(
                source.len() <= 256 && seed.len() <= model::SEED_BYTES && stamp.len() <= 1024,
                "Invalid display page row"
            );
            if bytes + source.len() + seed.len() + stamp.len() > BYTES {
                break;
            }
            bytes += source.len() + seed.len() + stamp.len();
            let key = Key(source.clone());
            let mut value = model::display_decode(&key, &seed)?;
            if value.get("damaged").is_some() {
                damage::legacy_route_absent(&self.root, &key)?;
            }
            value["native_stamp"] = json!(stamp);
            fresh &= self.source_stamp(&key).ok().flatten().as_deref() == Some(stamp.as_str());
            rows.push((source, value));
        }
        anyhow::ensure!(
            rows.len() <= ROWS && bytes <= BYTES,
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
pub(super) struct Reader(
    Store,
    std::cell::Cell<usize>,
    Option<coverage::CanonicalWrites>,
);
impl Reader {
    pub fn verify_source(&self, source: &str, stamp: &str) -> anyhow::Result<()> {
        let key = Key(source.into());
        key.validate()?;
        if stamp.len() > 1024 || self.0.source_stamp(&key)?.as_deref() != Some(stamp) {
            return Err(PublicationPending(source!("Public listing source changed before publication")).into());
        }
        Ok(())
    }
    pub fn open_index(root: &Path, index: store::Index) -> anyhow::Result<Self> {
        let store = Store::read_listing(root, index)?;
        let canonical = store.canonical_writes()?;
        Ok(Self(store, std::cell::Cell::new(BYTES), canonical))
    }
    #[cfg(test)]
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        Self::open_index(root, store::Index::Shared)
    }
    pub fn page(&self, cursor: Option<&Cursor>) -> anyhow::Result<Page> {
        self.page_limit(cursor, ROWS)
    }
    pub fn page_limit(&self, cursor: Option<&Cursor>, limit: usize) -> anyhow::Result<Page> {
        let mut page = self.0.page_limit(cursor, limit)?;
        // The retained RO transaction pins generation data, not current readiness.
        // Read current metadata separately without taking the publisher gate.
        let check = || -> anyhow::Result<bool> {
            let pinned: (String, i64, i64) = self.0.db.query_row(
                "SELECT epoch,generation,writes FROM meta WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let current = Store::read_index(&self.0.root.path, self.0.index)?;
            let (epoch, generation, writes, ready): (String, i64, i64, bool) =
                current.db.query_row(
                    "SELECT epoch,generation,writes,ready FROM meta WHERE id=1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?;
            Ok(ready
                && pinned == (epoch, generation, writes)
                && current.active_cut()?.is_some_and(|cut| current.covers(&cut)))
        };
        page.fresh &= check().unwrap_or(false);
        Ok(page)
    }

    pub fn unchanged_during_rename(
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
        let canonical = current.canonical_writes()?;
        if current.active_cut()?.as_ref() != Some(&cut)
            || !current.covers(&cut)
            || canonical != self.2
        {
            return Ok(false);
        }
        let (dirs, gap): (String, String) = self.0.db.query_row(
            "SELECT dirs,gap FROM generations WHERE generation=?1 AND complete=1",
            [pinned.1],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if repair::gap_stamp(&current)? != gap
            || !repair::directories_match_without_rename(&dirs, &current)?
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
            return Err(PublicationPending("Listing revision history is still being prepared").into());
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
        while let Some(row) = query.next()? {
            let charge: i64 = row.get(5)?;
            anyhow::ensure!(charge > 0 && charge as usize <= BYTES, "Invalid display revision size");
            if items.len() == ROWS || bytes + charge as usize > BYTES {
                more = true;
                break;
            }
            let revision: i64 = row.get(0)?;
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
            fresh &= self.0.source_stamp(&key)?.as_deref() == stamp.as_deref();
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
                && repair::directories(&current)? == dirs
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
        })
    }
}

impl Reader {
    /// Only for archive display. The caller still verifies the complete
    /// generation before publishing its listing.
    pub fn has_label(&self, name: &str) -> anyhow::Result<bool> {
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

    pub fn parent(&self, link: &Value) -> anyhow::Result<Option<(String, Value)>> {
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
        self.point_row(source, seed, stamp).map(Some)
    }

    /// A label is only a bounded locator. Read the candidate from this exact
    /// immutable generation, never the mutable locator's seed or stamp.
    pub fn terminal_candidates(&self, name: &str) -> anyhow::Result<Vec<(String, Value)>> {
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
            .map(|(source, seed, stamp)| self.point_row(source, seed, stamp))
            .collect()
    }

    fn point_row(
        &self,
        source: String,
        seed: String,
        stamp: String,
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
        anyhow::ensure!(
            self.0.source_stamp(&key)?.as_deref() == Some(stamp.as_str()),
            "Parent display source changed"
        );
        let mut value = Seed::decode(&key, &seed)?;
        value["native_stamp"] = json!(stamp);
        Ok((key.0, value))
    }
    pub fn generation(&self) -> anyhow::Result<i64> {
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
    pub fn encode(&self) -> anyhow::Result<String> {
        use base64::Engine;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }
    pub fn decode(value: &str) -> anyhow::Result<Self> {
        use base64::Engine;
        anyhow::ensure!(value.len() <= 2048, "Display cursor exceeds its bound");
        Ok(serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value)?,
        )?)
    }
    pub fn generation(&self) -> i64 {
        self.generation
    }
    pub fn high_water(&self) -> i64 {
        self.high_water
    }
}

impl RevisionCursor {
    pub fn generation(&self) -> i64 {
        self.generation
    }

    pub fn encode(&self) -> anyhow::Result<String> {
        use base64::Engine;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }

    pub fn decode(value: &str) -> anyhow::Result<Self> {
        use base64::Engine;
        anyhow::ensure!(value.len() <= 2048, "Display revision cursor exceeds its bound");
        Ok(serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value)?,
        )?)
    }
}
