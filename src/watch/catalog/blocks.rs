//! Shared immutable storage for consecutive saved bodies. Build while
//! reading the index so an initial catalog never needs two full copies.
//! A point update can replace its own packed row without editing siblings.
use super::*;
use std::sync::Arc;

const BYTES: usize = 64 << 10;
const ROWS: usize = 32;

pub(super) struct Block {
    data: Box<[u8]>,
    length: usize,
}

pub(super) enum Wire {
    Plain(Box<RawValue>),
    Slice {
        block: Arc<Block>,
        start: usize,
        end: usize,
    },
}

#[derive(Default)]
pub(in crate::watch) struct Builder {
    by_source: BTreeMap<String, Option<Packed>>,
    pending: Vec<(String, Packed)>,
    plain: Vec<u8>,
}

impl Builder {
    pub(in crate::watch) fn push(
        &mut self,
        source: String,
        body: Option<Packed>,
    ) -> anyhow::Result<()> {
        if let Some(Packed {
            wire: Wire::Plain(row),
            ..
        }) = &body
        {
            let bytes = row.get().as_bytes();
            if bytes.len() <= BYTES {
                if self.plain.len() + bytes.len() > BYTES || self.pending.len() == ROWS {
                    self.flush()?;
                }
                self.plain.extend_from_slice(bytes);
                self.pending.push((source, body.unwrap()));
                return Ok(());
            }
        }
        self.insert(source, body)
    }

    fn insert(&mut self, source: String, body: Option<Packed>) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.by_source.insert(source, body).is_none(),
            "Repeated saved listing source"
        );
        Ok(())
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let length = self.plain.len();
        let compressed = (self.pending.len() >= 2 && length >= 4096)
            .then(|| lz4_flex::block::compress(&self.plain))
            .filter(|data| data.len() < length * 7 / 8)
            .map(|data| {
                Arc::new(Block {
                    data: data.into_boxed_slice(),
                    length,
                })
            });
        self.plain.clear();
        let mut start = 0;
        for (source, mut body) in self.pending.drain(..) {
            if let (Some(block), Wire::Plain(row)) = (&compressed, &body.wire) {
                let end = start + row.get().len();
                body.wire = Wire::Slice {
                    block: Arc::clone(block),
                    start,
                    end,
                };
                start = end;
            }
            anyhow::ensure!(
                self.by_source.insert(source, Some(body)).is_none(),
                "Repeated saved listing source"
            );
        }
        Ok(())
    }

    pub(in crate::watch) fn packed(&self, source: &str) -> Option<&Packed> {
        match self.by_source.get(source) {
            Some(packed) => packed.as_ref(),
            None => self
                .pending
                .iter()
                .find(|(s, _)| s == source)
                .map(|(_, p)| p),
        }
    }

    pub(in crate::watch) fn finish(mut self) -> anyhow::Result<BTreeMap<String, Option<Packed>>> {
        self.flush()?;
        Ok(self.by_source)
    }
}

/// One decoded block per sequential pass. This cache belongs to the
/// snapshot page or validation pass and cannot retain prior catalogs.
#[derive(Default)]
pub(in crate::watch) struct Reader {
    block: Option<Arc<Block>>,
    decoded: Vec<u8>,
}

impl Reader {
    pub(super) fn bytes<'a>(&'a mut self, wire: &'a Wire) -> &'a [u8] {
        match wire {
            Wire::Plain(row) => row.get().as_bytes(),
            Wire::Slice { block, start, end } => {
                if !self
                    .block
                    .as_ref()
                    .is_some_and(|last| Arc::ptr_eq(last, block))
                {
                    self.decoded.resize(block.length, 0);
                    let n = lz4_flex::block::decompress_into(&block.data, &mut self.decoded)
                        .expect("locally compressed immutable rows");
                    assert_eq!(n, block.length);
                    self.block = Some(Arc::clone(block));
                }
                &self.decoded[*start..*end]
            }
        }
    }

    pub(in crate::watch) fn item(
        &mut self,
        key: &str,
        row: &Value,
        packed: Option<&Packed>,
    ) -> serde_json::Result<Box<RawValue>> {
        let wire = match packed.map(|p| &p.wire) {
            None => None,
            Some(Wire::Plain(raw)) => Some(raw.as_ref()),
            Some(wire) => Some(serde_json::from_slice::<&RawValue>(self.bytes(wire))?),
        };
        wire_item(key, row, wire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original(i: usize, n: usize) -> Value {
        json!({
            "name":format!("codex/example/{i}"), "run_id":format!("r-{i}"),
            "state":"paused", "cwd_source":"saved", "goal_observed_at":i,
            "custom":{"number":u64::MAX,"fraction":0.12345678901234567,"label":"\\\"🚀".repeat(n)}
        })
    }

    #[test]
    fn exact_random_access_through_replacement_and_page_rollover() {
        let mut builder = Builder::default();
        let mut headers = Vec::new();
        for i in 0..100 {
            let mut row = original(i, 325);
            builder.push(i.to_string(), Packed::new(&mut row)).unwrap();
            assert!(builder.pending.len() <= ROWS && builder.plain.len() <= BYTES);
            headers.push(row);
        }
        let mut map = builder.finish().unwrap();
        let mut reader = Reader::default();
        for i in (0..100).map(|i| (i * 43) % 100) {
            let key = i.to_string();
            let saved = map[&key].as_ref().unwrap();
            let Wire::Slice { block, .. } = &saved.wire else {
                panic!("expected shared storage")
            };
            assert!(block.length <= BYTES);
            let expected = original(i, 325);
            assert_eq!(saved.expand(), expected);
            assert_eq!(saved.digest, row_digest(&expected));
            assert_eq!(
                reader.item(&key, &headers[i], Some(saved)).unwrap().get(),
                wire_item(&key, &expected, None).unwrap().get()
            );
        }
        // Replace a row and remove a sibling while the remaining rows are in use.
        map.insert("1".into(), Packed::new(&mut original(1000, 0)));
        map.remove("2");
        assert_eq!(map["1"].as_ref().unwrap().expand(), original(1000, 0));
        assert_eq!(map["0"].as_ref().unwrap().expand(), original(0, 325));
        assert_eq!(map["3"].as_ref().unwrap().expand(), original(3, 325));
    }

    #[test]
    fn large_or_single_rows_stay_plain_and_duplicates_across_a_flush_fail() {
        let mut b = Builder::default();
        b.push("a".into(), Packed::new(&mut original(0, BYTES)))
            .unwrap();
        b.push("b".into(), Packed::new(&mut original(1, 200)))
            .unwrap();
        let map = b.finish().unwrap();
        for item in map.values() {
            assert!(matches!(item.as_ref().unwrap().wire, Wire::Plain(_)));
        }
        let mut b = Builder::default();
        b.push("a".into(), Packed::new(&mut original(0, 100)))
            .unwrap();
        b.push("a".into(), None).unwrap();
        assert!(b.finish().is_err());
    }
}
