//! Recent Activity is a window of messages, independent of the size of tool results.
//! Only locations and fingerprints are cached. Even on a cache hit, read from
//! the original descriptor and apply the same visibility rules as the live tail.
use super::*;
use crate::platform::FileIdentity;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::time::Instant;

const PAGE: u64 = 8 * 1024 * 1024;
const CACHE_BYTES: u64 = 128 * 1024;
// A single native message can have several representations. Bound candidates
// before deduplication, independently for body hydration and visible replies.
const CANDIDATES: usize = 300;
const RAW_BYTES: u64 = 4 * 1024 * 1024;
const MAX_GAPS: usize = 8;

#[derive(Serialize, Deserialize)]
struct Hit {
    end: u64,
    len: u32,
    body: bool,
    digest: String,
}

#[derive(Serialize, Deserialize)]
struct Index {
    source: String,
    generation: uuid::Uuid,
    modified: (i64, i64),
    size: u64,
    edge: String,
    // Each gap owns line endings in (start, end], not arbitrary line fragments.
    gaps: Vec<Range<u64>>,
    hits: Vec<Hit>,
}

pub(super) struct Page {
    pub(super) messages: Vec<Value>,
    pub(super) window: Value,
}

pub(super) fn directory() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(existing_absolute_root().ok()?.join("activity-offsets-v1"))
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_at(file: &mut File, start: u64, len: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn edge(file: &mut File, end: u64) -> io::Result<String> {
    let len = end.min(4096);
    Ok(hash(&read_at(file, end - len, len as usize)?))
}

struct Source<'a> {
    agent: &'a str,
    id: &'a str,
    since: f64,
}

impl Source<'_> {
    fn messages(&self, bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
        line_messages(self.agent, self.id, bytes)
            .into_iter()
            .filter(|m| own(m, self.since))
    }
}

impl Index {
    fn valid(&self, file: &mut File, source: &str, size: u64, modified: (i64, i64)) -> bool {
        self.source == source
            && self.size <= size
            && (self.size < size || self.modified == modified)
            && self.gaps.len() <= MAX_GAPS
            && self
                .gaps
                .iter()
                .all(|gap| gap.start < gap.end && gap.end <= self.size)
            && self.gaps.windows(2).all(|pair| pair[0].end < pair[1].start)
            && self.hits.len() <= 2 * CANDIDATES
            && self.hits.iter().all(|h| {
                h.end <= self.size
                    && h.end >= u64::from(h.len)
                    && (1..=LINE_BYTES as u32).contains(&h.len)
            })
            && self.hits.windows(2).all(|pair| pair[0].end < pair[1].end)
            && edge(file, self.size).is_ok_and(|digest| digest == self.edge)
    }

    fn extend(&mut self, size: u64) {
        if self.size == size {
            return;
        }
        if let Some(last) = self.gaps.last_mut().filter(|g| g.end == self.size) {
            last.end = size;
        } else {
            self.gaps.push(self.size..size);
        }
        if self.gaps.len() > MAX_GAPS {
            // Many bursts without a chance to backfill. Revisit the oldest
            // interval without discarding its already verified messages.
            self.gaps[1].start = self.gaps[0].start;
            self.gaps.remove(0);
        }
        self.size = size;
    }

    fn compact(&mut self) {
        self.hits.sort_unstable_by_key(|hit| hit.end);
        self.hits.dedup_by_key(|hit| hit.end);
        self.hits.reverse();
        let mut counts = [0; 2];
        let mut bytes = [0; 2];
        self.hits.retain(|hit| {
            let i = usize::from(hit.body);
            counts[i] += 1;
            bytes[i] += u64::from(hit.len);
            counts[i] <= CANDIDATES && bytes[i] <= RAW_BYTES
        });
        self.hits.reverse();
    }

    /// The newest gap first. Include up to one line of left context only
    /// when the boundary splits a line. EOF without LF remains uncommitted.
    fn advance(&mut self, file: &mut File, source: &Source) -> io::Result<()> {
        let Some(gap) = self.gaps.last() else {
            return Ok(());
        };
        let hi = gap.end;
        let lo = gap.start.max(hi.saturating_sub(PAGE));
        let mut pos = lo;
        if lo != 0 && read_at(file, lo - 1, 1)?[0] != b'\n' {
            pos = lo.saturating_sub(LINE_BYTES as u64);
        }
        let split = pos > 0 && pos != lo && read_at(file, pos - 1, 1)?[0] != b'\n';
        file.seek(SeekFrom::Start(pos))?;
        let mut reader = BufReader::with_capacity(64 * 1024, file.take(hi - pos));
        if split {
            pos += reader.skip_until(b'\n')? as u64;
        }
        let mut line = Vec::new();
        while pos < hi {
            line.clear();
            let n = (&mut reader)
                .take(LINE_BYTES as u64)
                .read_until(b'\n', &mut line)?;
            pos += n as u64;
            if !line.ends_with(b"\n") {
                pos += reader.skip_until(b'\n')? as u64;
                if pos < hi && n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                continue;
            }
            if pos <= lo {
                continue;
            }
            if let Some(message) = source.messages(&line).next() {
                self.hits.push(Hit {
                    end: pos,
                    len: n as u32,
                    body: message["type"] == "UserMessageBody",
                    digest: hash(&line),
                });
                if self.hits.len() > 4 * CANDIDATES {
                    self.compact();
                }
            }
        }
        self.compact();
        if self.gaps.last().unwrap().start == lo {
            self.gaps.pop();
        } else {
            self.gaps.last_mut().unwrap().end = lo;
        }
        // Older gaps cannot improve a full, contiguous suffix.
        let mut counts = [0; 2];
        for hit in self.hits.iter().rev() {
            counts[usize::from(hit.body)] += 1;
            if counts.iter().all(|n| *n >= CANDIDATES) {
                self.gaps.retain(|g| g.end >= hit.end);
                break;
            }
        }
        Ok(())
    }

    fn project(&self, file: &mut File, source: &Source) -> Option<Vec<Value>> {
        let mut rows: Vec<Value> = Vec::new();
        let mut replies = std::collections::HashMap::<String, usize>::new();
        let mut budget = 2 * RAW_BYTES;
        for hit in &self.hits {
            let len = u64::from(hit.len);
            budget = budget.checked_sub(len)?;
            let start = hit.end - len;
            let prefix = usize::from(start > 0);
            let bytes = read_at(file, start.saturating_sub(1), len as usize + prefix).ok()?;
            let line = &bytes[prefix..];
            if (prefix != 0 && bytes[0] != b'\n')
                || !line.ends_with(b"\n")
                || hash(line) != hit.digest
            {
                return None;
            }
            for mut message in source.messages(line) {
                message["transcript_end"] = json!(hit.end);
                // Match Watch revisions even when another event separates
                // two versions. Prompt bodies have separate client identities.
                let id = string(&message, "message_id");
                let identified = message["type"] == "AgentMessage" && !id.is_empty();
                if identified {
                    if let Some(&slot) = replies.get(id) {
                        if rows[slot]["detail"] != message["detail"] {
                            rows[slot] = message;
                        }
                        continue;
                    }
                }
                if repeated(&rows, &message) {
                    continue;
                }
                if identified {
                    replies.insert(id.to_owned(), rows.len());
                }
                rows.push(message);
            }
        }
        Some(rows)
    }
}

fn cached(path: &Path) -> Option<Vec<u8>> {
    labels::read_file(path, CACHE_BYTES).ok().flatten()
}

// Do not hold a lock across transcript I/O or let a slow reader roll back a
// newer frontier. A missing or unwritable cache must not break inspection.
fn publish(path: &Path, previous: Option<&[u8]>, index: &Index) -> bool {
    let Ok(Some(_guard)) = storage::lock_until(&path.with_extension("lock"), Instant::now()) else {
        return false;
    };
    if cached(path).as_deref() != previous {
        return false;
    }
    let Ok(data) = serde_json::to_string(index) else {
        return false;
    };
    data.len() as u64 <= CACHE_BYTES && storage::atomic(path, &data).is_ok()
}

pub(super) fn page(
    record: &Value,
    file: &mut File,
    first: &[u8],
    since: f64,
    directory: Option<&Path>,
    backfill: Option<&str>,
) -> Result<Page> {
    let (agent, id, path) = transcript(record).ok_or("Missing transcript")?;
    let source = Source { agent, id, since };
    let (identity, meta) = FileIdentity::with_metadata(file).map_err(|e| e.to_string())?;
    let size = meta.len();
    let modified = (identity.modified, identity.modified_nanos);
    let key = hash(
        json!([
            agent,
            id,
            record["run_id"],
            record["agent_home"],
            path,
            record["fork_parent_id"],
            since
        ])
        .to_string()
        .as_bytes(),
    );
    let fingerprint = hash(
        format!(
            "{key}:{}:{}:{}",
            identity.device,
            identity.inode,
            hash(first)
        )
        .as_bytes(),
    );
    let cache = directory.map(|dir| dir.join(format!("{key}.json")));
    let previous = cache.as_deref().and_then(cached);
    let mut existing = previous
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Index>(bytes).ok())
        .filter(|index| index.valid(file, &fingerprint, size, modified));
    if let Some(expected) = backfill {
        if existing
            .as_ref()
            .is_none_or(|i| i.generation.to_string() != expected || i.gaps.is_empty())
        {
            return Err("Activity index changed".into());
        }
    }
    let (index, messages, changed) = loop {
        let warm = existing.is_some();
        let mut index = existing.take().unwrap_or_else(|| Index {
            source: fingerprint.clone(),
            generation: uuid::Uuid::new_v4(),
            modified,
            size: 0,
            edge: String::new(),
            gaps: vec![],
            hits: vec![],
        });
        let changed = !warm || size != index.size || !index.gaps.is_empty();
        if changed {
            index.extend(size);
            index.advance(file, &source).map_err(|e| e.to_string())?;
            index.edge = edge(file, size).map_err(|e| e.to_string())?;
            index.modified = modified;
        }
        if backfill.is_some() {
            break (index, vec![], changed);
        }
        if let Some(rows) = index.project(file, &source) {
            break (index, rows, changed);
        }
        if !warm {
            return Err("Transcript changed during inspection".into());
        }
        // An indexed line was rewritten despite an unchanged header and edge.
        // Discard the whole generation and read one fresh page.
    };
    let current = crate::platform::file_identity(&path).ok_or("Transcript disappeared")?;
    if (current.device, current.inode) != (identity.device, identity.inode)
        || (current != identity && file.metadata().map_err(|e| e.to_string())?.len() <= size)
    {
        return Err("Transcript replaced during inspection".into());
    }
    let saved = !changed
        || cache
            .as_deref()
            .is_some_and(|p| publish(p, previous.as_deref(), &index));
    if backfill.is_some() && !saved {
        return Err("Activity index unavailable".into());
    }
    let before = index.gaps.last().map(|g| g.end);
    let window = json!({
        "generation":index.generation,
        "partial":before.is_some(),
        "unscanned_through":before,
        "pending":saved && before.is_some()
    });
    Ok(Page { messages, window })
}

/// Advance only the selected generation, without inspecting the session or
/// opening ancestors. The watch worker checks cancellation between pages.
pub(in crate::state) fn backfill(record: &Value, generation: &str) -> Result<bool> {
    let (agent, id, path) = transcript(record).ok_or("Missing transcript")?;
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let first = first_line(&mut file, agent, id)?;
    let paginated = agent == "codex"
        && serde_json::from_slice(&first)
            .is_ok_and(|header| codex_fork_history::paginated(&header));
    let since = if paginated { 0.0 } else { own_since(record) };
    let result = page(
        record,
        &mut file,
        &first,
        since,
        directory().as_deref(),
        Some(generation),
    )?;
    Ok(result.window["pending"] == true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Write;

    struct Fixture {
        root: tempfile::TempDir,
        record: Value,
        path: PathBuf,
        header: String,
    }

    fn reply(id: &str, text: &str) -> String {
        json!({"type":"response_item","timestamp":1,"payload":{"id":id,"type":"message",
            "role":"assistant","phase":"commentary","content":[{"type":"output_text","text":text}]}})
            .to_string() + "\n"
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let id = uuid::Uuid::new_v4().to_string();
            let path = root.path().join(format!("rollout-{id}.jsonl"));
            let header = json!({"type":"session_meta","payload":{"id":id}}).to_string() + "\n";
            let record =
                json!({"agent":"codex","run_id":"run","conversation_id":id,"transcript":path});
            fs::write(&path, &header).unwrap();
            Self {
                root,
                record,
                path,
                header,
            }
        }

        fn append(&self, data: &str) {
            OpenOptions::new()
                .append(true)
                .open(&self.path)
                .unwrap()
                .write_all(data.as_bytes())
                .unwrap();
        }

        fn read(&self) -> Page {
            let mut file = File::open(&self.path).unwrap();
            let first =
                first_line(&mut file, "codex", string(&self.record, "conversation_id")).unwrap();
            page(
                &self.record,
                &mut file,
                &first,
                own_since(&self.record),
                Some(&self.root.path().join("offsets")),
                None,
            )
            .unwrap()
        }
    }

    #[test]
    fn a_revised_reply_keeps_one_identity_across_pages_and_versions() {
        let f = Fixture::new();
        f.append(&reply("a", "Draft"));
        assert_eq!(f.read().messages[0]["detail"], "Draft");
        f.append(&reply("a", "Revised"));
        f.append(&reply("b", "Revised"));
        let rows = f.read().messages;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["detail"], "Revised");
        assert_eq!(rows[1]["message_id"], "b");
    }

    #[test]
    fn large_bursts_leave_existing_hits_intact_and_cold_pages_recover_them() {
        let f = Fixture::new();
        f.append(&reply("first", "Public progress"));
        let initial = f.read();
        let hidden = json!({"type":"response_item","payload":{"type":"custom_tool_call_output",
            "output":"PRIVATE_IMAGE".repeat(1_500_000)}})
        .to_string();
        f.append(&hidden);
        assert_eq!(f.read().messages, initial.messages);
        f.append("\n");
        let later = reply("second", "Public progress");
        f.append(later.trim_end());
        assert_eq!(f.read().messages, initial.messages);
        f.append("\n");
        let warm = f.read();
        assert_eq!(warm.messages.len(), 2);
        assert_eq!(warm.window["generation"], initial.window["generation"]);
        for entry in fs::read_dir(f.root.path().join("offsets")).unwrap() {
            let data = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(data.len() < 2048);
            for secret in [
                "PRIVATE_IMAGE",
                "Public progress",
                "rollout-",
                "first",
                "second",
            ] {
                assert!(!data.contains(secret));
            }
        }
        let mut cold = f;
        cold.record["run_id"] = json!("other");
        let last = cold.read();
        assert_eq!(last.window["pending"], true);
        assert_ne!(last.window["generation"], warm.window["generation"]);
        assert_eq!(last.messages, warm.messages[1..]);
        assert_eq!(cold.read().window["partial"], true);
        let done = cold.read();
        assert_eq!(done.window["partial"], false);
        assert_eq!(done.messages, warm.messages);
        assert_eq!(cold.read().messages, warm.messages);
    }

    #[test]
    fn exact_boundary_and_split_line_belong_to_one_page_each() {
        let f = Fixture::new();
        let row = reply("a", "At boundary");
        f.append(&row);
        f.append(&"x".repeat(PAGE as usize - row.len() - 1));
        f.append("\n");
        assert_eq!(f.read().messages[0]["detail"], "At boundary");
        let mut split = f;
        split.record["run_id"] = json!("split");
        split.append("half");
        assert_eq!(split.read().messages.len(), 1);
        assert_eq!(split.read().messages.len(), 1);
    }

    #[test]
    fn rewrite_outside_the_edge_with_growth_replacement_and_truncation_invalidate_hits() {
        let f = Fixture::new();
        let pad = "x".repeat(5000) + "\n";
        f.append(&reply("a", "Old"));
        f.append(&pad);
        let old = f.read();
        fs::write(
            &f.path,
            f.header.clone() + &reply("b", "New") + &pad + "{}\n",
        )
        .unwrap();
        let rewritten = f.read();
        assert_ne!(old.window["generation"], rewritten.window["generation"]);
        assert_eq!(rewritten.messages[0]["detail"], "New");
        fs::rename(&f.path, f.root.path().join("previous")).unwrap();
        fs::write(
            &f.path,
            f.header.clone() + &reply("b", "New") + &pad + "{}\n",
        )
        .unwrap();
        let replaced = f.read();
        assert_ne!(
            rewritten.window["generation"],
            replaced.window["generation"]
        );
        fs::write(&f.path, &f.header).unwrap();
        let reset = f.read();
        assert_ne!(replaced.window["generation"], reset.window["generation"]);
        assert!(reset.messages.is_empty());
    }
}
