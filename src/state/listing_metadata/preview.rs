//! An optional local loading placeholder. Never a source of roster membership,
//! activity, identity, counts or actions. No index, journals or workers needed.
use super::*;
use std::io::Read;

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
