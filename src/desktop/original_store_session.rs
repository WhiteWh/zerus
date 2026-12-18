/// The largest session record read.
const RECORD_BYTES: u64 = 1 << 20;
/// The largest label-index manifest read, as the CLI bounds it.
const MANIFEST_BYTES: u64 = 16 << 20;

fn string<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
}

/// Whether exactly one of `session`'s records is a terminal agent's, running
/// `run` and `conversation`, with no native binding. Those records are the
/// CLI's own record for the name and, where the ID layout exists (zerus-ucck
/// P3a), every session the label index proves for it.
pub(in crate::desktop) fn session_current(
    roots: &Roots,
    session: &str,
    run: &str,
    conversation: &str,
) -> bool {
    session_record(roots, session, run, conversation).is_some()
}

/// The one record of `session` that [`session_current`] proves: `None` unless
/// exactly one of its records names a terminal agent running `run` and
/// `conversation`, with no native binding, read from the held root.
pub(in crate::desktop) fn session_record(
    roots: &Roots,
    session: &str,
    run: &str,
    conversation: &str,
) -> Option<serde_json::Value> {
    let file = format!("{:x}.json", Sha256::digest(session.as_bytes()));
    // `hgs send` sends an OpenCode or DeepSeek name natively.
    for backend in ["opencode", "dsh"] {
        match roots.absent(&[backend, "bindings", &file]) {
            Ok(true) => (),
            _ => return None,
        }
    }
    // The CLI's record path: a routed record lives in `bindings`.
    let routed = match roots.absent(&["name_routes", &file]) {
        Ok(absent) => !absent,
        Err(_) => return None,
    };
    let path: &[&str] = if routed {
        &["bindings", &file]
    } else {
        &[&file]
    };
    let names_plan = |record: &serde_json::Value| {
        string(record, "name") == session
            && AGENTS.contains(&string(record, "agent"))
            && session
                .split('/')
                .next()
                .is_some_and(|agent| agent == string(record, "agent"))
            && string(record, "run_id") == run
            && string(record, "conversation_id") == conversation
    };
    // The label's own record, read whole: one that is there but cannot be
    // read refuses, as an unreadable candidate does.
    let legacy = match bytes_at(roots, path, RECORD_BYTES) {
        Ok(None) => None,
        Ok(Some(bytes)) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(record) => names_plan(&record).then_some(record),
            Err(_) => return None,
        },
        Err(_) => return None,
    };
    // With no `sessions/` there is no ID layout (zerus-ucck P3a): the label's
    // own record decides, as before.
    match roots.absent(&["sessions"]) {
        Ok(true) => return legacy,
        Ok(false) => {}
        Err(_) => return None,
    }
    // Otherwise the label index must prove the label's sessions in the ID
    // layout before any answer (#1437 review), through the CLI's own proof.
    // Each candidate is opened at its fixed `sessions/<id>.json`, never a
    // path from elsewhere; one that is there but cannot be read refuses. The
    // label's own record and the candidates count together: exactly one may
    // carry the run and conversation.
    let manifest = bytes_at(roots, &["labels", ".complete"], MANIFEST_BYTES)
        .ok()
        .flatten()?;
    let ids = crate::state::prove_label_index(session, &manifest, || {
        bytes_at(roots, &["labels", &file], RECORD_BYTES)
            .ok()
            .flatten()
    })?;
    let mut found: Vec<serde_json::Value> = legacy.into_iter().collect();
    for id in ids {
        match bytes_at(roots, &["sessions", &format!("{id}.json")], RECORD_BYTES) {
            // A stale entry: the session left the label.
            Ok(None) => {}
            Ok(Some(bytes)) => {
                let Ok(record) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                    return None;
                };
                // A listed candidate that is there must establish its own
                // identity, as every reader of the ID layout requires; one
                // that cannot refuses, never leaving the rest to decide.
                if !crate::state::is_id_layout_record(&record, &id) {
                    return None;
                }
                if names_plan(&record) {
                    found.push(record);
                }
            }
            Err(_) => return None,
        }
    }
    match <[serde_json::Value; 1]>::try_from(found) {
        Ok([record]) => Some(record),
        Err(_) => None,
    }
}

/// The bytes at `path` under the held root, bounded: `Ok(None)` only when it
/// verifiably does not exist; anything there that cannot be read is an error.
fn bytes_at(roots: &Roots, path: &[&str], limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match roots.open_file(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    (&file).take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}
