//! Optional loading samples. Neither the standalone name placeholders nor
//! the indexed display rows establish catalog membership or action authority.
use super::*;
use std::io::Read;

impl WatchWalk {
    /// An unfinished initial census can suggest paths, never row contents.
    /// Verify the actual binding on both sides of projecting it. Do not
    /// expose membership, terminal observations, child relationships or
    /// actionable state from this sample.
    /// None means no paths were inspected and a later admission may try again.
    pub(crate) fn startup_rows(path: &Path) -> anyhow::Result<Option<Vec<Value>>> {
        const LIMIT: usize = 32;
        let until = Instant::now() + BUDGET;
        let (store, hints) = match startup_hints(path, LIMIT) {
            Ok(pair) => pair,
            Err(error) if publication_pending(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        if hints.is_empty() {
            return Ok(None);
        }
        let root = &store.root.path;
        let (mut bytes, mut files) = (0, 0);
        let mut inputs = Vec::new();
        let scope = storage::listing_scope::Scope::enter(until);
        for (key, stamp) in hints {
            key.validate()?;
            if key.0.starts_with("bindings/") || key.0.starts_with("dsh/") || key.0.starts_with("opencode/") {
                continue;
            }
            damage::legacy_route_absent(&store.root, &key)?;
            // Enumeration can run far ahead of decoding. Pin the private file
            // ourselves, and honor an existing observation if there is one.
            let (dir, filename) = store.source_parent(&key)?;
            let file = checked(dir.read_private(&filename))?;
            let observed = store::version(&file)?;
            anyhow::ensure!(stamp.is_none_or(|s| s == observed), "Startup hint changed");
            let stamp = observed;
            let record = listing::selected_record(
                root,
                &key.0,
                &json!({"native_stamp":stamp}),
                &mut bytes,
                &mut files,
                LIMIT,
                until,
            )?;
            if record.get("archive_id").is_some()
                || record["state"] == "archived"
                || record.get("layout_transition").is_some()
                || record["parent"].is_object()
            {
                continue;
            }
            let seed = Seed::decode(&key, &Seed::encode(&key, &record)?)?;
            if repair::saved_prompt_eligible(&key, &seed["record"]) {
                inputs.push((key, stamp, seed));
            }
        }
        scope.verify().map_err(anyhow::Error::msg)?;
        drop(scope);
        if inputs.is_empty() || Instant::now() >= until {
            return Ok(Some(Vec::new()));
        }
        // The ordinary finish step can start Git for every distinct cwd.
        // Leave workspace metadata and cross-session decoration to the
        // real listing. Apply the same public-field redaction here.
        let rows = listing::project_saved_rows(
            inputs.iter().map(|(_, _, seed)| &seed["record"]),
            until,
            |rows, _| public_listing::project(rows),
        )?;
        for (key, stamp, _) in inputs {
            anyhow::ensure!(Instant::now() < until, "Startup sample timed out");
            damage::legacy_route_absent(&store.root, &key)?;
            anyhow::ensure!(store.source_stamp(&key)? == Some(stamp), "Startup source changed");
        }
        store.verify()?;
        watch::check_disable_marker(root)?;
        anyhow::ensure!(!repair::rename_pending(root)?, "Startup rename in progress");
        Ok(Some(rows))
    }
}

type Hint = (Key, Option<String>);

fn startup_hints(path: &Path, limit: usize) -> anyhow::Result<(Store, Vec<Hint>)> {
    let store = Store::read_watch_index(path, None)?;
    let root = &store.root.path;
    let generation: Option<i64> = store
        .db
        .query_row(
            "SELECT scan.generation FROM scan JOIN meta ON meta.id=scan.id
         WHERE scan.id=1 AND meta.generation=0",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(generation) = generation else {
        return Ok((store, Vec::new()));
    };
    anyhow::ensure!(!repair::rename_pending(root)?, "Startup rename in progress");
    let mut statement = store.db.prepare(
        "SELECT substr(q.source,1,257),substr(s.stamp,1,1025) FROM queue q
         LEFT JOIN snapshots s ON s.generation=q.generation AND s.source=q.source
         WHERE q.generation=?1 ORDER BY q.source LIMIT ?2",
    )?;
    let hints = statement
        .query_map(params![generation, limit], |row| {
            Ok((Key(row.get(0)?), row.get::<_, Option<String>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    store.db.execute_batch("ROLLBACK")?;
    Ok((store, hints))
}

const NAMES: usize = 8;
const ENTRIES: usize = 128;
const FILES: usize = 16;
const RECORD_BYTES: u64 = 512 << 10;
const BUDGET: Duration = Duration::from_millis(150);

fn candidate(dir: &Directory, key: &Key) -> Option<String> {
    let file_name = Path::new(&key.0).file_name()?.to_str()?;
    let file = dir.read_private(file_name).ok()?;
    let before = store::version(&file).ok()?;
    let length = file.metadata().ok()?.len();
    if length > RECORD_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != length {
        return None;
    }
    let record: Value = serde_json::from_slice(&bytes).ok()?;
    let name = record["name"].as_str()?;
    if !key.matches(&record)
        || record["rename_shadow"] == true
        || record.get("layout_transition").is_some()
        || record.get("archive_id").is_some()
        || record["state"] == "archived"
        || name.len() > 256
        || name.chars().any(char::is_control)
        || store::version(&dir.read_private(file_name).ok()?).ok()? != before
    {
        return None;
    }
    Some(name.to_owned())
}

pub(in crate::state) fn names(path: &Path) -> anyhow::Result<Vec<String>> {
    let until = Instant::now() + BUDGET;
    let root = checked(Directory::open(&crate::platform::canonical(path)?))?;
    if repair::rename_pending(&root.path)? {
        return Ok(Vec::new());
    }
    let mut names = std::collections::BTreeSet::new();
    let mut remaining = ENTRIES;
    let mut files = 0;
    for folder in storage::BINDING_DIRS {
        if files == FILES || names.len() == NAMES || remaining == 0 || Instant::now() >= until {
            break;
        }
        let Ok(dir) = Directory::open(&root.path.join(folder)) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(&dir.path) else {
            continue;
        };
        for entry in entries.take(remaining) {
            remaining -= 1;
            if files == FILES || names.len() == NAMES || Instant::now() >= until {
                break;
            }
            let Ok(entry) = entry else { continue };
            let Some(key) = Key::at(&root.path, &entry.path()) else {
                continue;
            };
            files += 1;
            let Some(name) = candidate(&dir, &key) else {
                continue;
            };
            if matches!(folder, "" | "bindings") {
                let route = root.path.join("name_routes").join(entry.file_name());
                let routed = match std::fs::symlink_metadata(route) {
                    Ok(m) if m.is_file() => true,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    _ => continue,
                };
                if routed != (folder == "bindings") {
                    continue;
                }
            }
            names.insert(name);
        }
        checked(dir.verify())?;
    }
    checked(root.verify())?;
    if repair::rename_pending(&root.path)? {
        return Ok(Vec::new());
    }
    Ok(names.into_iter().collect())
}
