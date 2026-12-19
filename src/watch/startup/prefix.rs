//! Only a cold desktop asks for a preview. Its first catalog can start
//! staging before the full walk finishes. No early page commits a catalog.
use super::*;
use crate::cli::WATCH_TERMINAL_RANK as RANK;
use crate::state::{watch_source::UNCLAIMED_TERMINAL, WATCH_SAVED_SOURCE};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

// Match the desktop loading cursor. Rechecking an ever-growing prefix
// would be quadratic, so also cap the number of internal pages attempted.
const READS: usize = 4;
const ROWS: usize = 2048;
const BYTES: usize = 6 << 20;
const CURSOR: i64 = 1;

// Extend only a full, contiguous prefix. The loading cursor retains its
// original limits. Subsequent pages can already populate SQLite while the
// listing thread builds the rest. No second queue or extra row bodies.
const STAGE_ROWS: usize = 131_072;
const STAGE_BYTES: usize = 384 << 20;
const STAGE_FRAMES_PER_PAGE: usize = 4;

// Keep the duplicate filter's key payload within 2 MiB. A collision
// stops early delivery. Confirmation always uses all 32 bytes.
type Fingerprint = [u8; 16];

fn fingerprint(digest: &Digest32) -> Fingerprint {
    digest[..16].try_into().unwrap()
}

enum Proof {
    Frame(Digest32),
    Saved(Digest32),
}

// Each pair has fixed width. The frame boundaries and pair order are
// preserved. Only saved rows with immutable wire bytes use this proof.
#[derive(Default)]
struct SavedProof(Sha256);

impl SavedProof {
    fn push(&mut self, key: Digest32, body: &Packed, reader: &mut catalog::Reader) {
        self.0.update(key);
        self.0.update(body.wire_digest(reader));
    }

    fn finish(self) -> Digest32 {
        self.0.finalize().into()
    }
}

struct Tail {
    witnesses: usize,
    through: usize,
}

pub(crate) struct Prefix {
    saved: catalog::Builder,
    writer: Writer,
    tail: Option<Tail>,
    reads: usize,
    bytes: usize,
    seen: BTreeSet<Fingerprint>,
    // End offset and fingerprint of each successfully queued frame.
    frames: Vec<(usize, Proof)>,
}

impl Prefix {
    pub(in crate::watch) fn new(writer: Writer, enabled: bool) -> Self {
        Self {
            saved: catalog::Builder::default(),
            writer,
            tail: None,
            reads: if enabled { READS } else { 0 },
            bytes: 0,
            seen: BTreeSet::new(),
            frames: Vec::new(),
        }
    }

    pub(in crate::watch) fn pages(&self) -> u32 {
        self.frames.len() as u32
    }

    pub(in crate::watch) fn finish_saved(
        &mut self,
    ) -> anyhow::Result<BTreeMap<String, Option<Packed>>> {
        self.seen.clear();
        std::mem::take(&mut self.saved).finish()
    }

    pub(crate) fn preview(&self, body: String) {
        // Use the same FIFO as the prefix, so the preview cannot overtake it.
        let _ = self.writer.offer(Item {
            body,
            coalesce: None,
        });
    }

    pub(crate) fn check(
        &mut self,
        startup: &Startup,
        first: bool,
        walk: &WatchWalk,
        root: &Path,
    ) -> bool {
        if self.reads == 0
            || !startup.requested()
            || (!first && self.frames.is_empty())
            || self.writer.backlog() > DEFER_BYTES
        {
            self.reads = 0;
            return false;
        }
        let Ok(witnesses) = walk.verify_prefix(root, 0) else {
            self.reads = 0;
            return false;
        };
        self.reads -= 1;
        if self.reads == 0 {
            self.tail = Some(Tail {
                witnesses,
                through: 0,
            });
        }
        true
    }

    pub(crate) fn save(&mut self, row: &mut Value, wire: Box<RawValue>) -> anyhow::Result<()> {
        let marker = WATCH_SAVED_SOURCE;
        let Some(source) = row[marker].as_str().map(str::to_owned) else {
            return Ok(());
        };
        row.as_object_mut().unwrap().remove(marker);
        let body = Packed::pack(row, Some(wire));
        self.saved.push(source.clone(), body)?;
        row[marker] = Value::String(source);
        Ok(())
    }

    pub(crate) fn advance(
        &mut self,
        startup: &Startup,
        walk: &WatchWalk,
        root: &Path,
        sessions: &[Value],
    ) {
        let Some(mut tail) = self.tail.take() else {
            return;
        };
        let start = self.frames.last().map_or(0, |f| f.0);
        if !startup.requested() || !(ROWS..STAGE_ROWS).contains(&start) {
            return;
        }
        // The raw and public offsets must coincide before we can resume
        // from the saved bodies. Stop on any ambiguous position.
        if tail.through == 0 {
            if sessions.len() != ROWS {
                return;
            }
            tail.through = ROWS;
        }
        if tail.through < STAGE_ROWS && sessions.len() >= tail.through + ROWS {
            let Ok(end) = walk.verify_prefix(root, tail.witnesses) else {
                return;
            };
            tail.witnesses = end;
            tail.through = sessions.len().min(STAGE_ROWS);
        }
        if self.stage(&sessions[..tail.through]) {
            self.tail = Some(tail);
        }
    }

    // Retry a busy FIFO on the next listing page. The sent offset is the
    // only progress marker. The final snapshot resumes there if we stop.
    fn stage(&mut self, checked: &[Value]) -> bool {
        let mut reader = catalog::Reader::default();
        let mut index = self.frames.last().map_or(0, |f| f.0);
        for _ in 0..STAGE_FRAMES_PER_PAGE {
            if index == checked.len() || self.writer.backlog() > DEFER_BYTES {
                return true;
            }
            let mut items = Vec::new();
            let mut bytes = 0;
            let mut proof = SavedProof::default();
            for row in &checked[index..] {
                let Some(packed) = row[WATCH_SAVED_SOURCE]
                    .as_str()
                    .and_then(|s| self.saved.packed(s))
                else {
                    return false;
                };
                let key = catalog::key(row);
                let Ok(item) = reader.item(&key, row, Some(packed)) else {
                    return false;
                };
                let size = item.get().len() + 1;
                if bytes + size > PAGE_LIMIT {
                    break;
                }
                let key_hash = Sha256::digest(key.as_bytes()).into();
                if !self.seen.insert(fingerprint(&key_hash)) {
                    return false;
                }
                proof.push(key_hash, packed, &mut reader);
                bytes += size;
                items.push(item);
                index += 1;
            }
            if items.is_empty() || !self.send(&items, STAGE_BYTES, Some(proof)) {
                return false;
            }
        }
        true
    }

    pub(crate) fn page(
        &mut self,
        rows: &[Value],
        wires: &[Option<Box<RawValue>>],
        terminals: usize,
    ) {
        // A terminal claimed by a later binding sorts ahead of saved rows.
        // Never guess that an unclaimed terminal will keep its initial row.
        let mut order = Vec::new();
        if terminals > 0 && self.frames.is_empty() {
            for (i, row) in rows.iter().enumerate() {
                if row.get(RANK).is_some() && row[UNCLAIMED_TERMINAL] != true {
                    order.push(i);
                }
            }
            order.sort_by_key(|&i| rows[i][RANK].as_u64());
            let resolved = order
                .iter()
                .enumerate()
                .take_while(|(rank, i)| rows[**i][RANK].as_u64() == Some(*rank as u64))
                .count();
            if resolved != terminals || order.len() != terminals {
                // Earlier verified terminal ranks can still be displayed.
                // Keep every later rank and saved row for the full listing.
                order.truncate(resolved.min(terminals));
                self.reads = 0;
                self.emit(rows, wires, order);
                return;
            }
        }
        order.extend(rows.iter().enumerate().filter_map(|(i, row)| {
            (row.get(RANK).is_none()
                && !matches!(row["backend"].as_str(), Some("dsh" | "opencode")))
            .then_some(i)
        }));

        self.emit(rows, wires, order);
    }

    fn emit(&mut self, rows: &[Value], wires: &[Option<Box<RawValue>>], order: Vec<usize>) {
        let mut items = Vec::new();
        let mut bytes = 0;
        for i in order {
            let row = &rows[i];
            // Parent state needs the entire roster. Duplicate keys may be
            // reassigned by the final ordering pass.
            let key = catalog::key(row);
            if row["parent"].is_object()
                || row.get(UNCLAIMED_TERMINAL).is_some()
                || self.seen.len() == ROWS
                || !self
                    .seen
                    .insert(fingerprint(&Sha256::digest(key.as_bytes()).into()))
            {
                self.reads = 0;
                break;
            }
            let mut public;
            let wire = wires[i].as_deref();
            let row = if row.get(RANK).is_some() {
                if wire.is_some() {
                    self.reads = 0;
                    break;
                }
                public = row.clone();
                let fields = public.as_object_mut().unwrap();
                fields.remove(RANK);
                &public
            } else {
                row
            };
            if row.get(WATCH_SAVED_SOURCE).is_some() && wire.is_none() {
                self.reads = 0;
                break;
            }
            let Ok(item) = catalog::wire_item(&key, row, wire) else {
                self.reads = 0;
                break;
            };
            let size = item.get().len() + 1;
            if size > PAGE_LIMIT || self.bytes + bytes + size > BYTES {
                self.reads = 0;
                break;
            }
            if bytes + size > PAGE_LIMIT {
                if !self.send(&items, BYTES, None) {
                    self.reads = 0;
                    return;
                }
                items.clear();
                bytes = 0;
            }
            bytes += size;
            items.push(item);
        }
        if !items.is_empty() && !self.send(&items, BYTES, None) {
            self.reads = 0;
        }
    }

    fn send(&mut self, items: &[Box<RawValue>], limit: usize, saved: Option<SavedProof>) -> bool {
        let Ok(body) = protocol::encode_catalog_snapshot(items, self.pages(), false, CURSOR) else {
            return false;
        };
        if self.bytes + body.len() > limit || self.writer.backlog() > DEFER_BYTES {
            return false;
        }
        let end = self.frames.last().map_or(0, |f| f.0) + items.len();
        let proof = match saved {
            Some(pairs) => Proof::Saved(pairs.finish()),
            None => Proof::Frame(Sha256::digest(body.as_bytes()).into()),
        };
        let bytes = body.len();
        if !self.writer.offer(Item {
            body,
            coalesce: None,
        }) {
            return false;
        }
        self.bytes += bytes;
        self.frames.push((end, proof));
        true
    }

    // Only after full verification, terminal ordering, parent decoration and
    // catch-up. Compare exact wire bytes including volatile fields, keys and
    // ordering. A mismatch restarts at page zero after a catalog gap.
    pub(in crate::watch) fn confirm(
        &self,
        rows: &[(String, Value)],
        packed: &[Option<Packed>],
    ) -> usize {
        let mut start = 0;
        let mut reader = catalog::Reader::default();
        for (page, &(end, ref proof)) in self.frames.iter().enumerate() {
            if end > rows.len() || end > packed.len() {
                return 0;
            }
            match proof {
                Proof::Saved(expected) => {
                    let mut pairs = SavedProof::default();
                    for i in start..end {
                        let Some(body) = &packed[i] else { return 0 };
                        pairs.push(
                            Sha256::digest(rows[i].0.as_bytes()).into(),
                            body,
                            &mut reader,
                        );
                    }
                    if pairs.finish() != *expected {
                        return 0;
                    }
                }
                Proof::Frame(expected) => {
                    let items = (start..end)
                        .map(|i| reader.item(&rows[i].0, &rows[i].1, packed[i].as_ref()))
                        .collect::<serde_json::Result<Vec<_>>>();
                    let Ok(items) = items else { return 0 };
                    let Ok(body) =
                        protocol::encode_catalog_snapshot(&items, page as u32, false, CURSOR)
                    else {
                        return 0;
                    };
                    if Digest32::from(Sha256::digest(body.as_bytes())) != *expected {
                        return 0;
                    }
                }
            }
            start = end;
        }
        start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(rows: &[Value], terminals: usize, expected: &[Value]) {
        let writer = Writer::spawn(std::io::sink(), protocol::QUEUE_BYTES, PROBE, || {});
        let mut prefix = Prefix::new(writer.clone(), true);
        let wires: Vec<_> = (0..rows.len()).map(|_| None).collect();
        prefix.page(rows, &wires, terminals);
        writer.halt();
        assert_eq!(prefix.pages(), u32::from(!expected.is_empty()));
        let mut final_rows: Vec<_> = expected
            .iter()
            .map(|r| (catalog::key(r), r.clone()))
            .collect();
        let packed: Vec<_> = expected.iter().map(|_| None).collect();
        assert_eq!(prefix.confirm(&final_rows, &packed), expected.len());
        if !final_rows.is_empty() {
            final_rows[0].1["goal_observed_at"] = json!(1);
            assert_eq!(prefix.confirm(&final_rows, &packed), 0);
        }
    }

    #[test]
    fn only_a_resolved_leading_range_can_precede_the_final_sort() {
        let saved = json!({"name":"saved","run_id":"saved"});
        let first = json!({"name":"first",RANK:0});
        let second = json!({"name":"second",RANK:1});
        let native = json!({"name":"native","backend":"dsh"});
        let unknown = json!({"name":"unknown",RANK:1,UNCLAIMED_TERMINAL:true});
        let public = json!({"name":"first"});
        check(
            &[native.clone(), second.clone(), saved.clone(), first.clone()],
            2,
            &[public.clone(), json!({"name":"second"}), saved.clone()],
        );
        check(&[unknown, saved.clone(), first], 2, &[public]);
        check(&[saved.clone(), second], 2, &[]);
        check(
            &[native, saved.clone(), saved.clone()],
            0,
            std::slice::from_ref(&saved),
        );
        check(&[json!({"name":"child","parent":{}}), saved], 0, &[]);
    }

    #[test]
    fn extended_staging_uses_saved_bodies_and_rejects_late_changes() {
        let writer = Writer::spawn(std::io::sink(), protocol::QUEUE_BYTES, PROBE, || {});
        let mut prefix = Prefix::new(writer.clone(), true);
        let mut rows = vec![json!({"name":"first"})];
        prefix.page(&rows, &[None], 0);
        let mut final_rows = vec![(catalog::key(&rows[0]), rows[0].clone())];
        for i in 1..=64 {
            let mut public = json!({
                "name":format!("codex/example/{i}"), "run_id":format!("run-{i}"),
                "cwd_source":"saved","state":"stopped","prompt":"z".repeat(4096)
            });
            if i == 35 {
                public["process_work"] = json!({"sampled_at": 1});
            }
            let mut row = public.clone();
            row[WATCH_SAVED_SOURCE] = json!(format!("source-{i}"));
            prefix
                .save(&mut row, serde_json::value::to_raw_value(&public).unwrap())
                .unwrap();
            assert!(row.get("prompt").is_none());
            rows.push(row);
            final_rows.push((catalog::key(&public), public));
        }
        assert!(prefix.stage(&rows));
        assert_eq!(prefix.pages(), 2);
        // Rechecking the same extent never sends the page twice.
        assert!(prefix.stage(&rows));
        assert_eq!(prefix.pages(), 2);
        rows.push(rows[1].clone());
        assert!(!prefix.stage(&rows));
        assert_eq!(prefix.pages(), 2);
        writer.halt();
        let mut saved = prefix.finish_saved().unwrap();
        assert!(prefix.seen.is_empty());
        let mut packed = vec![None];
        packed.extend((1..=64).map(|i| saved.remove(&format!("source-{i}")).unwrap()));
        assert_eq!(prefix.confirm(&final_rows, &packed), 65);
        assert_eq!(prefix.confirm(&final_rows[..64], &packed), 0);
        final_rows[1].0.push('!');
        assert_eq!(prefix.confirm(&final_rows, &packed), 0);
        final_rows[1].0.pop();
        final_rows.swap(2, 3);
        packed.swap(2, 3);
        assert_eq!(prefix.confirm(&final_rows, &packed), 0);
        final_rows.swap(2, 3);
        packed.swap(2, 3);
        let original = packed[35].take().unwrap();
        assert_eq!(prefix.confirm(&final_rows, &packed), 0);
        let mut later = original.expand();
        later["process_work"]["sampled_at"] = json!(2);
        packed[35] = Packed::new(&mut later);
        assert_eq!(original.digest, packed[35].as_ref().unwrap().digest);
        assert_eq!(prefix.confirm(&final_rows, &packed), 0);
        packed[35] = Some(original);
        assert_eq!(prefix.confirm(&final_rows, &packed), 65);
        final_rows[60].1["prompt"] = json!("changed before commit");
        packed[60] = Packed::new(&mut final_rows[60].1);
        assert_eq!(prefix.confirm(&final_rows, &packed), 0);
    }

    #[test]
    fn cumulative_budget_stops_before_enqueue_and_keeps_the_last_confirmable_page() {
        let writer = Writer::spawn(std::io::sink(), protocol::QUEUE_BYTES, PROBE, || {});
        let mut prefix = Prefix::new(writer.clone(), true);
        let first = json!({"name":"first"});
        prefix.page(std::slice::from_ref(&first), &[None], 0);
        let public = json!({"name":"second","state":"stopped","cwd_source":"saved"});
        let mut second = public.clone();
        second[WATCH_SAVED_SOURCE] = json!("source");
        prefix
            .save(
                &mut second,
                serde_json::value::to_raw_value(&public).unwrap(),
            )
            .unwrap();
        prefix.bytes = STAGE_BYTES - 1;
        assert!(!prefix.stage(&[first.clone(), second]));
        assert_eq!(prefix.pages(), 1);
        assert_eq!(prefix.bytes, STAGE_BYTES - 1);
        assert_eq!(prefix.confirm(&[(catalog::key(&first), first)], &[None]), 1);
        writer.halt();
    }

    #[test]
    fn a_stopped_writer_never_advances_the_prefix() {
        let writer = Writer::spawn(std::io::sink(), protocol::QUEUE_BYTES, PROBE, || {});
        let mut prefix = Prefix::new(writer.clone(), true);
        writer.halt();
        prefix.page(&[json!({"name":"saved"})], &[None], 0);
        assert_eq!(prefix.pages(), 0);
        assert_eq!(prefix.bytes, 0);
        assert_eq!(prefix.reads, 0);
    }
}
