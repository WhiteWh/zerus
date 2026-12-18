//! A display cut is certified outside the replaceable SQLite cache.
use super::*;
use serde::{Deserialize, Serialize};
use std::io::Read;

const DIRECTORY: &str = "listing-coverage-v1";
const MAX_BYTES: u64 = 1024;

pub(super) fn directory(root: &Directory, create: bool) -> anyhow::Result<Directory> {
    if create {
        checked(root.ensure_listing_metadata_child(DIRECTORY))
    } else {
        checked(root.child(DIRECTORY))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Cut {
    pub epoch: String,
    pub generation: i64,
    pub high_water: i64,
    pub database: (u64, u64),
}

impl Cut {
    pub(super) fn follows_within(&self, original: &Self, generations: i64) -> bool {
        self.epoch == original.epoch
            && self.database == original.database
            && self.generation >= original.generation
            && self.generation <= original.generation.saturating_add(generations)
            && self.high_water >= original.high_water
    }
}

#[derive(Deserialize, Serialize)]
struct Witness {
    #[serde(flatten)]
    cut: Cut,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canonical: Option<CanonicalWrites>,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct CanonicalWrites {
    database: (u64, u64),
    epoch: String,
    writes: i64,
    pub pending: bool,
}

#[derive(Default, Serialize)]
pub(super) struct CertificateObservation {
    generation: Option<i64>,
    revision: Option<i64>,
    age_ms: Option<u64>,
    writes_behind: Option<i64>,
    shared_pending: Option<bool>,
}

impl CertificateObservation {
    fn shared(&mut self, certified: &Option<CanonicalWrites>, current: &Option<CanonicalWrites>) {
        self.shared_pending = current.as_ref().map(|state| state.pending);
        self.writes_behind = certified.as_ref().zip(current.as_ref())
            .filter(|(old, new)| old.database == new.database && old.epoch == new.epoch)
            .and_then(|(old, new)| new.writes.checked_sub(old.writes))
            .filter(|behind| *behind >= 0);
    }
}

impl Store {
    fn witness_name(&self, cut: &Cut) -> anyhow::Result<&'static str> {
        Ok(match self.index {
            store::Index::Shared => "cut.json",
            store::Index::Certified => point::CERTIFICATES[point::certificate_slot(self, cut)?],
        })
    }

    /// Older binaries reserve canonical writes in the shared index before
    /// touching a binding. A certified companion must see those reservations
    /// even when its own change feed has yet to observe the binding.
    pub fn canonical_writes(&self) -> anyhow::Result<Option<CanonicalWrites>> {
        // A cold or contended shared index can settle within the listing retry.
        // Shared database faults cannot authorize companion recovery.
        self.read_canonical_writes().map_err(|error| match error.downcast::<PublicationPending>() {
            Ok(
                PublicationPending::Listing(reason)
                | PublicationPending::ListingDirectoryStamp(reason)
                | PublicationPending::Canonical(reason)
                | PublicationPending::Rebuilding(reason)
                | PublicationPending::SharedFence(reason),
            ) => PublicationPending::SharedFence(reason).into(),
            Err(error) if sqlite_busy(&error) => PublicationPending::SharedFence("database is locked").into(),
            Err(error) => anyhow::anyhow!("{SHARED_FENCE_UNAVAILABLE}: {error}"),
        })
    }

    fn read_canonical_writes(&self) -> anyhow::Result<Option<CanonicalWrites>> {
        if self.index == store::Index::Shared {
            return Ok(None);
        }
        let shared = Self::read(&self.root.path)?;
        let database = shared.object()?;
        let (epoch, writes, pending) = shared.db.query_row(
            "SELECT substr(epoch,1,37),writes,EXISTS(SELECT 1 FROM intents) FROM meta WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        shared.verify()?;
        Ok(Some(CanonicalWrites { database, epoch, writes, pending }))
    }

    pub fn active_cut(&self) -> anyhow::Result<Option<Cut>> {
        let database = self.object()?;
        Ok(self
            .db
            .query_row(
                "SELECT substr(m.epoch,1,37),m.generation,g.high_water FROM meta m
             JOIN generations g ON g.generation=m.generation AND g.complete=1 WHERE m.id=1",
                [],
                |row| {
                    Ok(Cut {
                        epoch: row.get(0)?,
                        generation: row.get(1)?,
                        high_water: row.get(2)?,
                        database,
                    })
                },
            )
            .optional()?)
    }

    fn read_witness(
        &self,
        cut: &Cut,
        profile: Option<&mut CertificateObservation>,
    ) -> anyhow::Result<Option<Witness>> {
        match std::fs::symlink_metadata(self.root.path.join(DIRECTORY)) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let directory = checked(self.root.child(DIRECTORY))?;
        let Some(file) = checked(directory.read_publication(self.witness_name(cut)?))? else {
            return Ok(None);
        };
        let age_ms = profile.as_ref().and_then(|_| {
            u64::try_from(file.metadata().ok()?.modified().ok()?.elapsed().ok()?.as_millis()).ok()
        });
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "Display coverage witness exceeds its bound"
        );
        let witnessed: Witness = serde_json::from_slice(&bytes)?;
        checked(directory.verify())?;
        // Repair uses this same witness before reusing the active cut.
        // Every source changed since the full publication must still be covered.
        point::verify_active_rows(self, cut)?;
        if let Some(profile) = profile.filter(|_| witnessed.cut == *cut) {
            profile.generation = Some(cut.generation);
            profile.revision = Some(cut.high_water);
            profile.age_ms = age_ms;
        }
        Ok(Some(witnessed))
    }

    fn witness(&self, cut: &Cut) -> Option<Witness> {
        let witness = self.read_witness(cut, None).ok()??;
        self.verify().ok()?;
        Some(witness)
    }

    /// Validate the advertised certificate in this SQLite view. The Shared
    /// fence must still match when admitting a new observation.
    pub(super) fn ready_certified_cut(
        &self,
        shared: Option<&CanonicalWrites>,
        watch_cut: Option<&Cut>,
        mut profile: Option<&mut CertificateObservation>,
    ) -> anyhow::Result<Option<Cut>> {
        let (epoch, generation, ready, revision): (String, i64, bool, i64) = self.db.query_row(
            "SELECT substr(epoch,1,37),generation,ready,revision FROM meta WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        if let Some(original) = watch_cut {
            anyhow::ensure!(epoch == original.epoch, "Watch listing store epoch changed");
            anyhow::ensure!(generation >= original.generation, "Watch listing generation moved backwards");
        }
        if !ready {
            return Ok(None);
        }
        let cut = self.active_cut()?.ok_or_else(|| {
            if watch_cut.is_some() {
                anyhow::anyhow!("The advertised Watch listing generation is missing or incomplete")
            } else {
                anyhow::anyhow!("The advertised listing generation is missing or incomplete")
            }
        })?;
        if let Some(original) = watch_cut {
            anyhow::ensure!(revision >= cut.high_water, "Watch listing revision moved backwards");
            anyhow::ensure!(cut.high_water >= original.high_water, "Watch listing cut moved backwards");
            if cut.generation == original.generation {
                anyhow::ensure!(cut == *original || point::published(self, &cut)?, "Watch listing generation cut changed");
            }
        } else {
            anyhow::ensure!(revision >= cut.high_water, "Listing revision moved backwards");
        }
        let Some(witness) = self.read_witness(&cut, profile.as_deref_mut())? else {
            return Ok(None);
        };
        self.verify()?;
        if witness.cut != cut || revision != cut.high_water
            || witness.canonical.as_ref().is_none_or(|state| state.pending)
            || shared.is_some_and(|shared| witness.canonical.as_ref() != Some(shared))
        {
            return Ok(None);
        }
        // The end check does not require the Shared fence to be current.
        // This extra read is diagnostic only and never influences the guard.
        if let Some(profile) = profile {
            profile.shared(&witness.canonical, &self.read_canonical_writes().ok().flatten());
        }
        Ok(Some(cut))
    }

    pub fn covers_watch(
        &self,
        cut: &Cut,
        mut profile: Option<&mut CertificateObservation>,
    ) -> anyhow::Result<bool> {
        let Some(witness) = self.read_witness(cut, profile.as_deref_mut())? else {
            // The certificate is published separately from the SQLite cut.
            return Ok(false);
        };
        if witness.cut != *cut || witness.canonical.as_ref().is_none_or(|state| state.pending) {
            return Ok(false);
        }
        let current = self.read_canonical_writes()?;
        if let Some(profile) = profile {
            profile.shared(&witness.canonical, &current);
        }
        Ok(current == witness.canonical)
    }

    pub fn matches_certificate(&self, cut: &Cut) -> bool {
        self.witness(cut).is_some_and(|witness| {
            witness.cut == *cut
                && witness.canonical.is_some() == (self.index == store::Index::Certified)
                && witness.canonical.as_ref().is_none_or(|state| !state.pending)
        })
    }

    pub fn covers(&self, cut: &Cut) -> bool {
        self.witness(cut).is_some_and(|witness| {
            witness.cut == *cut
                && witness.canonical.as_ref().is_none_or(|state| !state.pending)
                && self.canonical_writes().is_ok_and(|state| state == witness.canonical)
        })
    }

    /// Preserve SQLite contention on both Shared reads. Ordinary listings
    /// can recheck the same certified cut while a rename holds the writer.
    pub(super) fn covers_rename(
        &self,
        cut: &Cut,
        pinned: &Option<CanonicalWrites>,
    ) -> anyhow::Result<bool> {
        if self.index != store::Index::Certified || &self.read_canonical_writes()? != pinned {
            return Ok(false);
        }
        let covered = self.covers_watch(cut, None)?;
        self.verify()?;
        Ok(covered)
    }

    #[cfg(target_os = "linux")]
    pub fn point_fence(&self, cut: &Cut, single: Option<(&Key, &str)>) -> anyhow::Result<Option<CanonicalWrites>> {
        let Some(old) = self.witness(cut).filter(|w| w.cut == *cut).and_then(|w| w.canonical) else {
            return Ok(None);
        };
        let Some(current) = self.canonical_writes()? else {
            return Ok(None);
        };
        if current == old && !current.pending {
            return Ok(Some(current));
        }
        // One canonical write can only be attributed to a single key.
        let Some((key, stamp)) = single else { return Ok(None) };
        if old.pending || current.pending || old.database != current.database
            || old.epoch != current.epoch || old.writes.checked_add(1) != Some(current.writes)
        {
            return Ok(None);
        }
        let shared = Self::read(&self.root.path)?;
        let settled: bool = shared.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sources WHERE source=?1 AND stamp=?2 AND tombstone=0 AND issue IS NULL)",
            params![key.0, stamp],
            |row| row.get(0),
        )?;
        shared.verify()?;
        Ok((shared.object()? == current.database && settled).then_some(current))
    }

    pub fn coverage_directory(&self) -> anyhow::Result<Directory> {
        match std::fs::symlink_metadata(self.root.path.join(DIRECTORY)) {
            Ok(_) => directory(&self.root, false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                directory(&self.root, true)
            }
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(target_os = "linux")]
    pub fn discard_staged(&self, directory: &Directory) -> anyhow::Result<()> {
        if !point::available(self)? {
            return Ok(());
        }
        let Some(active) = self.active_cut()? else { return Ok(()) };
        let retained = point::committed_slots(self, &active)?;
        for (name, referenced) in point::CERTIFICATES.into_iter().zip(retained) {
            if referenced {
                continue;
            }
            let Some(mut file) = checked(directory.read_private_optional(name))? else { continue };
            let identity = crate::platform::FileIdentity::of(&file)?;
            let mut bytes = Vec::new();
            (&mut file).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
            let Ok(candidate) = serde_json::from_slice::<Witness>(&bytes) else { continue };
            if bytes.len() as u64 > MAX_BYTES || candidate.cut.database != active.database
                || candidate.cut.epoch != active.epoch
                || (candidate.cut.generation, candidate.cut.high_water) <= (active.generation, active.high_water)
            {
                continue;
            }
            self.verify()?;
            checked(directory.verify())?;
            anyhow::ensure!(checked(directory.private_file_metadata(name))?.is_some_and(|(current, _)| current == identity),
                "Staged display certificate changed");
            std::fs::remove_file(directory.path.join(name))?;
            crate::platform::sync_dir(&directory.path)?;
        }
        Ok(())
    }

    pub fn certify(
        &self,
        directory: &Directory,
        canonical: Option<CanonicalWrites>,
        previous: Option<&Cut>,
        overlay: Option<&Key>,
    ) -> anyhow::Result<Cut> {
        let cut = self
            .active_cut()?
            .ok_or_else(|| anyhow::anyhow!("Missing display coverage cut"))?;
        let name = if point::available(self)? {
            point::CERTIFICATES[point::retain(self, &cut, previous, overlay)?]
        } else {
            self.witness_name(&cut)?
        };
        let witness = Witness { cut, canonical };
        checked(directory.replace_file(name, &serde_json::to_vec(&witness)?))?;
        Ok(witness.cut)
    }
}
