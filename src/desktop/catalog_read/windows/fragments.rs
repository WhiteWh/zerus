//! A bounded, negative-only filter over the temporary search terms.
//! Each group covers consecutive SQLite row IDs across all sources.
//! A set bit never establishes a match. Missing coverage always uses
//! the normal ranked cursor.
use super::*;
use rusqlite::functions::FunctionFlags;
use std::sync::{Arc, Mutex};

pub(super) const ROWS: i64 = 32;
const SLOTS: usize = 8192;
const WORDS: usize = 128;
const MAX_GROUPS: usize = 32;
const WIDTH: usize = 4;
const _: () = assert!(MAX_GROUPS * (ROWS as usize) < SCAN);

// Each pair selects two bits in a 1 KiB Bloom filter. Arithmetic and
// sampling operate on the exact UTF-8 bytes used by SQLite instr().
fn positions(bytes: &[u8]) -> [usize; 2] {
    let mut x = u32::from_le_bytes(bytes.try_into().unwrap());
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^= x >> 16;
    [x as usize % (WORDS * 64), (x >> 16) as usize % (WORDS * 64)]
}

struct Group {
    number: i64,
    bits: [u64; WORDS],
}

#[derive(Default)]
struct Ring {
    slots: Vec<Option<Box<Group>>>,
}

impl Ring {
    fn add(&mut self, id: i64, terms: &[u8]) {
        let number = id.div_euclid(ROWS);
        let slot = number.rem_euclid(SLOTS as i64) as usize;
        if slot >= self.slots.len() {
            self.slots.resize_with(slot + 1, || None);
        }
        let entry = &mut self.slots[slot];
        // Never reconstruct an evicted group from a partial update,
        // even if SQLite rolls back the insert which displaced it.
        if entry.as_ref().is_some_and(|g| g.number > number) {
            return;
        }
        if entry.as_ref().is_none_or(|g| g.number != number) {
            *entry = Some(Box::new(Group {
                number,
                bits: [0; WORDS],
            }));
        }
        let group = entry.as_mut().unwrap();
        for gram in terms.windows(WIDTH) {
            for bit in positions(gram) {
                group.bits[bit / 64] |= 1 << (bit % 64);
            }
        }
    }

    fn candidates(&self, first: i64, last: i64, query: &[u8]) -> Option<Vec<i64>> {
        let (lo, hi) = (first / ROWS, last / ROWS);
        if first < 1 || last < first || hi - lo >= SLOTS as i64 || query.len() < WIDTH {
            return None;
        }
        // Every sampled gram must occur. Include both ends even for
        // a long query with a common prefix.
        let end = query.len() - WIDTH;
        let probes: Vec<_> = (0..=7.min(end))
            .flat_map(|i| {
                let start = if end < 7 { i } else { i * end / 7 };
                positions(&query[start..start + WIDTH])
            })
            .collect();
        let mut starts = Vec::new();
        for number in lo..=hi {
            let group = self.slots.get(number as usize % SLOTS)?.as_ref()?;
            if group.number != number {
                return None;
            }
            if probes
                .iter()
                .all(|bit| group.bits[bit / 64] & (1 << (bit % 64)) != 0)
            {
                if starts.len() == MAX_GROUPS {
                    return None;
                }
                starts.push(number * ROWS);
            }
        }
        Some(starts)
    }
}

#[derive(Default)]
pub(in crate::desktop) struct Fragments(Arc<Mutex<Ring>>);

impl Fragments {
    pub(super) fn install(db: &Connection) -> Result<Self> {
        let index = Self::default();
        let writer = index.0.clone();
        // Record the exact string being inserted by the existing two
        // window triggers. Never unset bits on UPDATE, DELETE or ROLLBACK.
        // Obsolete observations can only cause extra checks of SQL rows.
        db.create_scalar_function(
            "desktop_record_terms",
            2,
            FunctionFlags::SQLITE_UTF8,
            move |ctx| {
                let terms: String = ctx.get(1)?;
                if let Ok(mut ring) = writer.lock() {
                    ring.add(ctx.get(0)?, terms.as_bytes());
                }
                Ok(terms)
            },
        )?;
        Ok(index)
    }

    pub(super) fn ranges(
        &self,
        db: &Connection,
        generation: i64,
        after: i64,
        through: i64,
        query: &str,
    ) -> Result<Option<String>> {
        if query.len() < WIDTH {
            return Ok(None);
        }
        // Two point seeks on desktop_catalog_page. Do not infer the
        // covered interval from a row count, particularly after GC.
        let mut stmt = db.prepare_cached(
            "SELECT (SELECT min(id) FROM desktop_catalog_rows WHERE generation=?1 AND id>?2),
                    (SELECT max(id) FROM desktop_catalog_rows WHERE generation=?1 AND id<=?3)",
        )?;
        let (first, last): (Option<i64>, Option<i64>) = stmt
            .query_row(params![generation, after, through], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let (Some(first), Some(last)) = (first, last) else {
            return Ok(None);
        };
        let groups = self
            .0
            .lock()
            .ok()
            .and_then(|ring| ring.candidates(first, last, query.as_bytes()));
        Ok(groups.map(|groups| json!(groups).to_string()))
    }
}

// Drive each range from the rowid B-tree, never a scan in rank order.
// Recheck the real terms and sort only the bounded set of candidates.
pub(super) const SQL: &str =
    "SELECT w.priority,w.stamp,w.id,w.flags,1,w.account,w.cwd,w.checkout,w.key
       FROM json_each(?7) b CROSS JOIN desktop_window_rows w NOT INDEXED
      WHERE w.id BETWEEN b.value AND b.value+?8 AND w.generation=?1
        AND (w.priority,w.stamp,w.id)>(?2,?3,?4) AND instr(w.terms,?5)>0
      ORDER BY w.priority,w.stamp,w.id LIMIT ?6";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_query_seeks_each_rowid_range_without_scanning_the_table() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE desktop_catalog_rows(id INTEGER PRIMARY KEY, generation INTEGER, key TEXT, json TEXT);"
        ).unwrap();
        super::super::install(&db).unwrap();
        let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {SQL}")).unwrap();
        let plan: Vec<String> = stmt
            .query_map(
                params![1, -1, 0., 0, "test", SCAN, "[0,3200]", ROWS - 1],
                |r| r.get(3),
            )
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|s| s.contains("SEARCH w USING INTEGER PRIMARY KEY")
                    && s.contains("rowid>")
                    && s.contains("rowid<")),
            "{plan:?}"
        );
    }

    #[test]
    fn updates_and_evictions_cannot_hide_a_real_candidate() {
        let mut ring = Ring::default();
        let text = "example/élève\nгруппа\nABC🌿文字".as_bytes();
        ring.add(1, text);
        ring.add(1, b"replacement");
        ring.add(ROWS, b"unrelated");
        for start in 0..text.len() {
            for end in start + WIDTH..=text.len() {
                let hits = ring.candidates(1, ROWS, &text[start..end]).unwrap();
                assert!(hits.contains(&0));
            }
        }
        assert!(ring.candidates(1, ROWS, b"abc").is_none());
        assert!(ring.candidates(1, ROWS * 2, b"unknown").is_none());
        let next = ROWS * SLOTS as i64;
        ring.add(next, b"new epoch");
        ring.add(1, b"late edit");
        assert!(ring.candidates(1, ROWS, text).is_none());
        assert_eq!(ring.candidates(next, next, b"epoch"), Some(vec![next]));
        assert!(ring.candidates(1, next, b"epoch").is_none());
    }

    #[test]
    fn common_fragments_fall_back_before_exceeding_the_range_budget() {
        let mut ring = Ring::default();
        let last = MAX_GROUPS as i64 * ROWS;
        for i in 0..=MAX_GROUPS {
            ring.add(i as i64 * ROWS + 1, b"match");
        }
        assert!(ring.candidates(1, last + 1, b"match").is_none());
        assert_eq!(
            ring.candidates(1, last - 1, b"match").unwrap().len(),
            MAX_GROUPS
        );
    }
}
