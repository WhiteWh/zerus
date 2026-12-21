//! An authenticated inspection opts one reader into compressed v2 snapshots.
//! Each patch copies from a complete frame, never from a previous patch.
use super::{crypto, encoded, Result};
use miniz_oxide::deflate::compress_to_vec_zlib;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use tokio::time::Instant;
use zerus_relay::json::digest;

pub(super) const RECOVER: &str = "snapshot_base_v1";
pub(super) const FIELD: &str = "snapshot_sync_v1";
const FULL_SECONDS: u64 = 30;
const READER_SECONDS: u64 = 900;
const MAX_BASES: usize = 16;
const BLOCK: usize = 128;

struct Age {
    wall: u64,
    instant: Instant,
}
impl Age {
    fn new(wall: u64) -> Self {
        Self {
            wall,
            instant: Instant::now(),
        }
    }
    fn within(&self, now: u64, seconds: u64) -> bool {
        self.instant.elapsed().as_secs() < seconds
            && now.checked_sub(self.wall).is_some_and(|age| age < seconds)
    }
}

struct Base {
    age: Age,
    bytes: Vec<u8>,
    hash: String,
}

#[derive(Default)]
pub(super) struct Snapshots {
    head: String,
    readers: HashMap<String, Age>,
    bases: HashMap<String, Base>,
}

pub(super) struct Frame {
    pub bytes: Vec<u8>,
    full: bool,
}

impl Snapshots {
    fn membership(&mut self, head: &str) {
        if head != self.head {
            self.head = head.into();
            self.readers.clear();
            self.bases.clear();
        }
    }

    pub fn enable(&mut self, head: &str, reader: &str, now: u64) {
        self.membership(head);
        self.readers.insert(reader.into(), Age::new(now));
    }

    pub fn enabled(&mut self, head: &str, reader: &str, now: u64) -> bool {
        self.membership(head);
        self.readers
            .get(reader)
            .is_some_and(|age| age.within(now, READER_SECONDS))
    }

    /// A phone that missed the full frame can recover only its own recent
    /// source bytes. Never issue an SSH request or execute a native command.
    pub fn recover(
        &self,
        slot: &str,
        machine: &str,
        expected: &str,
        now: u64,
    ) -> Option<serde_json::Value> {
        let base = self.bases.get(slot)?;
        if base.hash != expected || !base.age.within(now, FULL_SECONDS) {
            return None;
        }
        let packed = compress_to_vec_zlib(&base.bytes, 1);
        Some(
            json!({"machine_id":machine,"base":null,"hash":base.hash,"zlib":crypto::encode(&packed)}),
        )
    }

    pub fn retain(&mut self, slots: &HashSet<String>) {
        self.bases.retain(|slot, _| slots.contains(slot));
    }

    pub fn full_due(&self, slot: &str, now: u64) -> bool {
        self.bases
            .get(slot)
            .is_some_and(|base| !base.age.within(now, FULL_SECONDS))
    }

    pub fn frame(
        &self,
        slot: &str,
        machine: &str,
        plain: &[u8],
        now: u64,
    ) -> Result<Option<Frame>> {
        if plain.len() < 4096 {
            return Ok(None);
        }
        let hash = digest(plain);
        let full = compress_to_vec_zlib(plain, 1);
        let mut data = &full;
        let mut source = None;
        let compressed;
        if let Some(base) = self
            .bases
            .get(slot)
            .filter(|b| b.age.within(now, FULL_SECONDS))
        {
            if let Some(patch) = patch(&base.bytes, plain) {
                compressed = compress_to_vec_zlib(&patch, 1);
                if compressed.len() + 128 < full.len() {
                    data = &compressed;
                    source = Some(&base.hash);
                }
            }
        }
        let bytes = encoded(&json!({(FIELD):{
            "machine_id":machine, "base":source, "hash":hash, "zlib":crypto::encode(data)
        }}))?;
        Ok((bytes.len() < plain.len()).then_some(Frame {
            bytes,
            full: source.is_none(),
        }))
    }

    pub fn confirmed(&mut self, slot: &str, plain: &[u8], frame: Option<&Frame>, now: u64) {
        match frame {
            None => {
                self.bases.remove(slot);
            }
            Some(frame)
                if frame.full
                    && (self.bases.len() < MAX_BASES || self.bases.contains_key(slot)) =>
            {
                self.bases.insert(
                    slot.into(),
                    Base {
                        age: Age::new(now),
                        hash: digest(plain),
                        bytes: plain.to_vec(),
                    },
                );
            }
            _ => {}
        }
    }
}

// Big-endian u32 offset and length. Offset 0xffffffff introduces literal
// bytes. Exact byte copies preserve JSON numbers, escapes and key order.
fn patch(base: &[u8], next: &[u8]) -> Option<Vec<u8>> {
    let chunks: HashMap<_, _> = base
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .enumerate()
        .map(|(i, bytes)| (bytes.as_slice(), i * BLOCK))
        .collect();
    let mut out = Vec::new();
    let mut literal = 0;
    let mut pos = 0;
    let write_literal = |out: &mut Vec<u8>, bytes: &[u8]| {
        if !bytes.is_empty() {
            out.extend(u32::MAX.to_be_bytes());
            out.extend((bytes.len() as u32).to_be_bytes());
            out.extend(bytes);
        }
    };
    while pos + BLOCK <= next.len() {
        let Some(&offset) = chunks.get(&next[pos..pos + BLOCK]) else {
            pos += 1;
            continue;
        };
        write_literal(&mut out, &next[literal..pos]);
        let extra = base[offset + BLOCK..]
            .iter()
            .zip(&next[pos + BLOCK..])
            .take_while(|(a, b)| a == b)
            .count();
        let size = BLOCK + extra;
        out.extend((offset as u32).to_be_bytes());
        out.extend((size as u32).to_be_bytes());
        pos += size;
        literal = pos;
    }
    write_literal(&mut out, &next[literal..]);
    (out.len() < next.len()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn document(change: &str) -> Vec<u8> {
        let sessions: Vec<_> = (0..100)
            .map(|i| {
                json!({
                    "name":format!("codex/example/{i}"),
                    "summary":if i == 30 {change} else {"unmodified"},
                    "run_id":format!("run-{i}"),
                })
            })
            .collect();
        encoded(&json!({"machine_id":"machine","id":"machine","snapshot":{"sessions":sessions},
            "encrypted_transport":{"gateway_id":"gateway","machine_id":"machine","route_id":"gateway"}})).unwrap()
    }

    fn unpack(frame: &Frame) -> Value {
        let packet: Value = serde_json::from_slice(&frame.bytes).unwrap();
        packet[FIELD].clone()
    }

    #[tokio::test(start_paused = true)]
    async fn snapshot_sync_keeps_a_single_acknowledged_source_and_expires_it() {
        let mut state = Snapshots::default();
        state.enable("generation", "phone", 100);
        assert!(state.enabled("generation", "phone", 101));
        assert!(!state.enabled("generation", "other", 101));
        let raw = document("initial");
        let slot = "gateway/phone";
        let full = state.frame(slot, "machine", &raw, 100).unwrap().unwrap();
        assert!(full.full);
        assert!(
            state
                .frame(slot, "machine", &document("first"), 101)
                .unwrap()
                .unwrap()
                .full
        );
        state.confirmed(slot, &raw, Some(&full), 100);
        let mut fixture = json!({"full":unpack(&full)});
        for (i, update) in ["first", "changed 🐈"].into_iter().enumerate() {
            let bytes = document(update);
            let frame = state.frame(slot, "machine", &bytes, 102).unwrap().unwrap();
            assert!(!frame.full);
            assert!(frame.bytes.len() < full.bytes.len());
            let packet = unpack(&frame);
            assert_eq!(packet["base"], digest(&raw));
            assert_eq!(packet["hash"], digest(&bytes));
            fixture[format!("delta{i}")] = packet;
            state.confirmed(slot, &bytes, Some(&frame), 102);
        }
        let shared: Value = serde_json::from_str(include_str!(
            "../../../../../mobile/android/app/src/test/resources/snapshot-sync-v1.json"
        ))
        .unwrap();
        for field in ["full", "delta0", "delta1"] {
            let inflate = |row: &Value| {
                miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(
                    &crypto::decode(row["zlib"].as_str().unwrap(), 1 << 20).unwrap(),
                    1 << 20,
                )
                .unwrap()
            };
            assert_eq!(fixture[field]["hash"], shared[field]["hash"]);
            assert_eq!(fixture[field]["base"], shared[field]["base"]);
            assert_eq!(inflate(&fixture[field]), inflate(&shared[field]));
        }
        assert_eq!(
            state.recover(slot, "machine", &digest(&raw), 110),
            Some(unpack(&full))
        );
        assert!(state
            .recover("gateway/other", "machine", &digest(&raw), 110)
            .is_none());
        assert!(state.recover(slot, "machine", "wrong", 110).is_none());
        assert!(state.full_due(slot, 130));
        assert!(
            state
                .frame(slot, "machine", &raw, 130)
                .unwrap()
                .unwrap()
                .full
        );
        assert!(
            state
                .frame(slot, "machine", &raw, 99)
                .unwrap()
                .unwrap()
                .full
        );
        tokio::time::advance(std::time::Duration::from_secs(30)).await;
        assert!(state.full_due(slot, 102));
        assert!(!state.enabled("generation", "phone", 1000));
        assert!(!state.enabled("next", "phone", 110));
        assert!(state.bases.is_empty());
    }

    #[test]
    fn snapshot_sync_bounds_anchors_and_falls_back_to_full() {
        let mut state = Snapshots::default();
        let data = document("body");
        assert!(state.frame("a", "machine", b"small", 0).unwrap().is_none());
        for i in 0..MAX_BASES + 2 {
            let frame = state
                .frame(&i.to_string(), "machine", &data, 0)
                .unwrap()
                .unwrap();
            state.confirmed(&i.to_string(), &data, Some(&frame), 0);
        }
        assert_eq!(state.bases.len(), MAX_BASES);
        state.retain(&HashSet::from(["2".into()]));
        assert_eq!(state.bases.len(), 1);
    }
}
