use super::*;
use crate::state::codex_fork_history::{self, End, Source};

#[derive(Default, Deserialize, serde::Serialize)]
struct Progress {
    identity: String,
    offset: u64,
    rows: u64,
    skipping: bool,
    boundary: String,
}

fn boundary(source: &mut Source, offset: u64) -> Result<String> {
    let size = offset.min(256) as usize;
    let mut bytes = [0; 256];
    source
        .file
        .seek(SeekFrom::Start(offset - size as u64))
        .map_err(|_| codex_fork_history::NOTICE)?;
    source
        .file
        .read_exact(&mut bytes[..size])
        .map_err(|_| codex_fork_history::NOTICE)?;
    Ok(format!("{:x}", Sha256::digest(&bytes[..size])))
}

fn known_journal(db: &Connection, canonical: &str, row: &Value) -> Result<bool> {
    let at = at_of(row);
    if at <= 0.0 {
        return Ok(false);
    }
    let mut query = db
        .prepare_cached(
            "SELECT id,body FROM messages WHERE role='inherited'
        AND stream='inherited' AND at BETWEEN ?1 AND ?2 LIMIT 33",
        )
        .map_err(|e| e.to_string())?;
    let candidates = query
        .query_map(params![at - 3.0, at + 3.0], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    if candidates.len() > 32 {
        return Ok(false);
    }
    let mut matching = candidates.iter().filter(|(_, body)| {
        serde_json::from_str::<Value>(body)
            .ok()
            .is_some_and(|hook| codex_fork_history::matches_journal(row, &hook))
    });
    let Some((id, body)) = matching.next().filter(|_| matching.next().is_none()) else {
        return Ok(false);
    };
    let origin =
        original(row, "inherited_provider").ok_or("Missing inherited provider identity")?;
    let claim = format!("codex-inherited-claim:{id}");
    if get(db, &claim)?.is_some_and(|old| old != origin) {
        return Ok(false);
    }
    let mut expanded: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    if codex_fork_history::enrich_journal(&mut expanded, row) {
        add(db, canonical, expanded, "inherited")?;
    }
    db.execute(
        "INSERT OR IGNORE INTO aliases(original,id) VALUES(?,?)",
        params![origin, id],
    )
    .map_err(|e| e.to_string())?;
    set(db, &claim, &origin)?;
    Ok(true)
}

fn scan(
    db: &Connection,
    canonical: &str,
    source: &mut Source,
    budget: &mut usize,
) -> Result<(bool, bool, u64)> {
    let key = format!("fork-rollout:{}", source.thread);
    let mut progress = get(db, &key)?
        .and_then(|raw| serde_json::from_str::<Progress>(&raw).ok())
        .unwrap_or_default();
    if (!progress.identity.is_empty() && progress.identity != source.identity)
        || progress.offset > source.len
        || (progress.offset > 0
            && boundary(source, progress.offset).ok().as_deref() != Some(&progress.boundary))
    {
        // Previously verified rows remain readable. A changed native prefix
        // cannot extend that checkpoint or rotate the child's history epoch.
        return Ok((true, false, progress.offset));
    }
    let len = source.len;
    let done = |progress: &Progress, end| match end {
        End::Bytes(_) => progress.offset == len,
        End::Rows(rows) => progress.rows == rows,
    };
    if done(&progress, source.end) {
        return Ok((true, true, progress.offset));
    }
    if *budget == 0 {
        return Ok((false, true, progress.offset));
    }
    let start = progress.offset;
    if source.file.seek(SeekFrom::Start(start)).is_err() {
        return Ok((true, false, progress.offset));
    }
    let mut limited = (&mut source.file).take(source.len - start);
    let bytes = match source_chunk(&mut limited, *budget, !progress.skipping) {
        Ok(bytes) => bytes,
        Err(_) => return Ok((true, false, progress.offset)),
    };
    *budget = budget.saturating_sub(bytes.len());
    let mut available = true;
    for line in bytes.split_inclusive(|byte| *byte == b'\n').take(512) {
        if done(&progress, source.end) {
            break;
        }
        let offset = progress.offset;
        if !line.ends_with(b"\n") {
            if progress.skipping || line.len() == SOURCE_LINE_BYTES {
                progress.offset += line.len() as u64;
                progress.skipping = true;
            }
            break;
        }
        progress.offset += line.len() as u64;
        progress.rows += 1;
        if std::mem::take(&mut progress.skipping) {
            continue;
        }
        if let Ok(value) = serde_json::from_slice(line) {
            if let Some((mut row, _)) = search::provider_event("codex", &value) {
                source.mark(&mut row, offset);
                if !known_journal(db, canonical, &row)? {
                    add(db, canonical, row, "inherited_provider")?;
                }
            }
        }
    }
    if progress.offset > 0 {
        progress.identity.clone_from(&source.identity);
        match boundary(source, progress.offset) {
            Ok(boundary) => progress.boundary = boundary,
            Err(_) => available = false,
        }
        set(
            db,
            &key,
            &serde_json::to_string(&progress).map_err(|e| e.to_string())?,
        )?;
    }
    let done = done(&progress, source.end);
    let tail_unavailable = !done
        && (progress.offset == source.len
            || (start + bytes.len() as u64 == source.len
                && progress.offset == start
                && !bytes.ends_with(b"\n")));
    Ok((
        done || tail_unavailable || !available,
        available && !tail_unavailable,
        progress.offset,
    ))
}

pub(super) fn open(native: &Value) -> Result<codex_fork_history::Chain> {
    if native["agent"] != "codex" {
        return Ok(codex_fork_history::Chain::default());
    }
    let Some(path) = paths(native)?.pop() else {
        return Ok(codex_fork_history::Chain::default());
    };
    let Some(first) = File::open(&path).ok().and_then(|mut file| {
        provider_messages::first_line(&mut file, "codex", string(native, "conversation_id")).ok()
    }) else {
        return Ok(codex_fork_history::Chain::default());
    };
    Ok(codex_fork_history::chain(native, &path, &first))
}

pub(super) fn index(
    db: &Connection,
    parent: &Value,
    request: &Request,
    chain: codex_fork_history::Chain,
    status: &mut Value,
) -> Result<bool> {
    if !chain.unavailable && chain.sources.is_empty() {
        return Ok(true);
    }
    let canonical = key(parent, request);
    let (mut complete, mut unavailable) = (true, chain.unavailable);
    let mut budget = BUDGET;
    let mut indexed_bytes = 0u64;
    for mut source in chain.sources {
        let (done, available, offset) = scan(db, &canonical, &mut source, &mut budget)?;
        complete &= done;
        unavailable |= !available;
        indexed_bytes = indexed_bytes.saturating_add(offset);
    }
    // Both mobile connectors stop retrying if neither the page nor its
    // progress changes. The visible page can be full of newer own rows while
    // the bounded reader makes progress through the ancestor's prefix.
    status["inherited_provider_bytes"] = json!(indexed_bytes);
    status["inherited_provider"] = json!(if !complete {
        "indexing"
    } else if unavailable {
        "unavailable"
    } else {
        "complete"
    });
    if unavailable {
        status["notice"] = json!(codex_fork_history::NOTICE);
    }
    Ok(complete)
}
