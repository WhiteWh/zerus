//! Final source verification for a complete indexed Watch walk.
use super::*;

const PARALLEL_ROWS: usize = 8192;

impl SourceWitnesses {
    // Only the final Watch check can fan out. Canonical overlays share a
    // byte/file budget, and damaged rows need a single namespace witness.
    // Leave those walks, preview checks and small catalogs on the owner.
    pub(in crate::state::listing_metadata) fn verify_watch(
        &self,
        root: &Path,
        reader: &pages::Reader,
        until: Instant,
    ) -> anyhow::Result<()> {
        let workers = if self.rows.len() >= PARALLEL_ROWS
            && self
                .rows
                .iter()
                .all(|row| row.identity.is_none() && !row.damaged)
        {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get().saturating_sub(1).clamp(1, 3))
        } else {
            1
        };
        if workers == 1 {
            return self.verify(root, reader.source_checks(true), until, true);
        }
        self.verify_ranges(reader, until, workers)
    }

    fn verify_ranges(
        &self,
        reader: &pages::Reader,
        until: Instant,
        workers: usize,
    ) -> anyhow::Result<()> {
        let verify = |rows: &[SourceWitness], mut checks: pages::WatchChecks<'_>| {
            for row in rows {
                anyhow::ensure!(
                    Instant::now() < until,
                    source!("Public listing verification deadline exceeded")
                );
                if !checks.matches(&row.source, &row.stamp)? {
                    return Err(PublicationPending::Listing(source!(
                        "Public listing source changed before publication"
                    ))
                    .into());
                }
            }
            checks.finish()
        };
        std::thread::scope(|scope| {
            let mut chunks = self.rows.chunks(self.rows.len().div_ceil(workers));
            let first = chunks.next().unwrap();
            let mut handles = Vec::new();
            for rows in chunks {
                let checks = reader.watch_checks();
                match std::thread::Builder::new()
                    .name("catalog-verify".into())
                    .spawn_scoped(scope, move || verify(rows, checks))
                {
                    Ok(handle) => handles.push(handle),
                    Err(_) => verify(rows, reader.watch_checks())?,
                }
            }
            verify(first, reader.watch_checks())?;
            for handle in handles {
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("Catalog verifier stopped"))??;
            }
            Ok(())
        })
    }
}

#[cfg(all(test, unix))]
#[test]
fn a_large_walk_still_checks_the_route_of_a_single_damaged_row() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::platform::canonical(tmp.path()).unwrap();
    let dir = Directory::open(&root).unwrap();
    dir.ensure_child("listing-metadata")
        .unwrap()
        .replace_file("enabled", b"1\n")
        .unwrap();
    let reader = pages::Reader::open_watch(Store::open(&root).unwrap());
    let leaf = format!("{}.json", storage::label_key("codex/example/damaged"));
    let path = root.join(&leaf);
    std::fs::write(&path, b"{").unwrap();
    let stamp = store::version(&File::open(&path).unwrap()).unwrap();
    let mut witnesses = SourceWitnesses::default();
    // Repeat a single leaf to hit the scheduling threshold without
    // requiring thousands of files in the test fixture.
    for _ in 0..PARALLEL_ROWS {
        witnesses.push(&leaf, &stamp, None, BODY_BYTES).unwrap();
    }
    let until = Instant::now() + Duration::from_secs(10);
    witnesses.rows[0].damaged = true;
    witnesses.verify_watch(&root, &reader, until).unwrap();
    dir.ensure_child("name_routes")
        .unwrap()
        .replace_file(&leaf, b"{}")
        .unwrap();
    assert!(witnesses.verify_watch(&root, &reader, until).is_err());
}

#[cfg(all(test, unix))]
#[test]
fn watch_ranges_reopen_each_leaf_and_reject_changes_in_every_chunk() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::platform::canonical(tmp.path()).unwrap();
    Directory::open(&root)
        .unwrap()
        .ensure_child("listing-metadata")
        .unwrap()
        .replace_file("enabled", b"1\n")
        .unwrap();
    let store = Store::open(&root).unwrap();
    let mut witnesses = SourceWitnesses::default();
    for n in 0..11 {
        let leaf = format!("{}.json", storage::label_key(&format!("codex/example/{n}")));
        let path = root.join(&leaf);
        std::fs::write(&path, b"original").unwrap();
        let stamp = store::version(&File::open(&path).unwrap()).unwrap();
        witnesses.push(&leaf, &stamp, None, BODY_BYTES).unwrap();
    }
    let reader = pages::Reader::open_watch(store);
    let until = Instant::now() + Duration::from_secs(5);
    witnesses.verify_ranges(&reader, until, 3).unwrap();
    assert!(witnesses.verify_ranges(&reader, Instant::now(), 3).is_err());
    for i in [0, 3, 4, 7, 8, 10] {
        let path = root.join(&witnesses.rows[i].source);
        std::fs::rename(&path, root.join("retired")).unwrap();
        std::fs::write(&path, b"original").unwrap();
        let err = witnesses.verify_ranges(&reader, until, 3).unwrap_err();
        assert!(matches!(
            err.downcast_ref(),
            Some(PublicationPending::Listing(_))
        ));
        witnesses.rows[i].stamp = store::version(&File::open(&path).unwrap()).unwrap();
        witnesses.verify_ranges(&reader, until, 3).unwrap();
    }
    std::fs::remove_file(root.join(&witnesses.rows[10].source)).unwrap();
    assert!(witnesses.verify_ranges(&reader, until, 3).is_err());
}
