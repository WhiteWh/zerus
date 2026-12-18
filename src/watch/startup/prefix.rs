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

pub(crate) struct Prefix {
    writer: Writer,
    reads: usize,
    bytes: usize,
    seen: BTreeSet<String>,
    // End offset and fingerprint of each successfully queued frame.
    frames: Vec<(usize, Digest32)>,
}

impl Prefix {
    pub(in crate::watch) fn new(writer: Writer, enabled: bool) -> Self {
        Self {
            writer,
            reads: if enabled { READS } else { 0 },
            bytes: 0,
            seen: BTreeSet::new(),
            frames: Vec::new(),
        }
    }

    pub(in crate::watch) fn pages(&self) -> u32 {
        self.frames.len() as u32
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
            || walk.verify_prefix(root).is_err()
        {
            self.reads = 0;
            return false;
        }
        self.reads -= 1;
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
                || !self.seen.insert(key.clone())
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
                if !self.send(&items) {
                    self.reads = 0;
                    return;
                }
                items.clear();
                bytes = 0;
            }
            bytes += size;
            items.push(item);
        }
        if !items.is_empty() && !self.send(&items) {
            self.reads = 0;
        }
    }

    fn send(&mut self, items: &[Box<RawValue>]) -> bool {
        let Ok(body) = protocol::encode_catalog_snapshot(items, self.pages(), false, CURSOR) else {
            return false;
        };
        if self.bytes + body.len() > BYTES || self.writer.backlog() > DEFER_BYTES {
            return false;
        }
        let end = self.frames.last().map_or(0, |f| f.0) + items.len();
        let proof = Sha256::digest(body.as_bytes()).into();
        self.bytes += body.len();
        if !self.writer.offer(Item {
            body,
            coalesce: None,
        }) {
            return false;
        }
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
        for (page, &(end, proof)) in self.frames.iter().enumerate() {
            if end > rows.len() {
                return 0;
            }
            let items = (start..end)
                .map(|i| reader.item(&rows[i].0, &rows[i].1, packed[i].as_ref()))
                .collect::<serde_json::Result<Vec<_>>>();
            let Ok(items) = items else { return 0 };
            let Ok(body) = protocol::encode_catalog_snapshot(&items, page as u32, false, CURSOR)
            else {
                return 0;
            };
            if Digest32::from(Sha256::digest(body.as_bytes())) != proof {
                return 0;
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
    fn a_stopped_writer_never_advances_the_prefix() {
        let writer = Writer::spawn(std::io::sink(), protocol::QUEUE_BYTES, PROBE, || {});
        let mut prefix = Prefix::new(writer.clone(), true);
        writer.halt();
        prefix.page(&[json!({"name":"saved"})], &[None], 0);
        assert_eq!(prefix.pages(), 0);
        assert_eq!(prefix.reads, 0);
    }
}
