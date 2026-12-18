//! An optional encoding of a single Watch catalog snapshot body.
//! The queue and consumer both charge the ordinary, expanded frame.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use zerus_watch_protocol::{self as watch, Body, Frame};

const MIN_BYTES: usize = 8 << 10;
const MAX_BYTES: usize = watch::PAGE_BYTES;

/// Called by the Watch writer only for an opted-in connection. Match the
/// canonical body emitted by encode_catalog_snapshot, excluding all other
/// topics, deltas and oversized single rows.
pub fn encode(body: &str) -> Option<String> {
    if !(MIN_BYTES..=MAX_BYTES).contains(&body.len())
        || !body.starts_with(r#"{"t":"snapshot","topic":"catalog","items":["#)
    {
        return None;
    }
    let bytes = lz4_flex::block::compress(body.as_bytes());
    if bytes.len().div_ceil(3) * 4 + 80 > body.len() * 7 / 8 {
        return None;
    }
    Some(format!(
        r#"{{"t":"catalog_lz4","bytes":{},"data":"{}"}}"#,
        body.len(),
        STANDARD.encode(bytes)
    ))
}

// The exact envelope prefix is part of this encoding. Use the same cheap
// predicate at admission and decoding, before parsing any untrusted length.
pub(super) fn marked(line: &[u8]) -> bool {
    let Some(rest) = line.strip_prefix(br#"{"v":1,"seq":"#) else {
        return false;
    };
    let digits = rest
        .iter()
        .take(20)
        .take_while(|b| b.is_ascii_digit())
        .count();
    rest[digits..].starts_with(br#","t":"catalog_lz4","#)
}

pub(super) fn charge(line: &[u8]) -> usize {
    if marked(line) {
        line.len().max(MAX_BYTES + watch::ENVELOPE_BYTES)
    } else {
        line.len()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Block<'a> {
    v: u32,
    seq: u64,
    t: &'a str,
    bytes: usize,
    data: &'a str,
}

// Decode exactly one bounded body. The outer envelope owns sequence and
// version. A malformed block ends this source instead of skipping a page.
pub(super) fn decode(line: &str) -> Option<Frame> {
    if line.len() >= watch::MAX_FRAME_BYTES || !marked(line.as_bytes()) {
        return None;
    }
    let block: Block<'_> = serde_json::from_str(line).ok()?;
    if block.v != watch::VERSION
        || block.t != "catalog_lz4"
        || !(MIN_BYTES..=MAX_BYTES).contains(&block.bytes)
        || block.data.len() >= block.bytes
    {
        return None;
    }
    let compressed = STANDARD.decode(block.data).ok()?;
    let mut expanded = vec![0; block.bytes];
    if lz4_flex::block::decompress_into(&compressed, &mut expanded).ok()? != block.bytes {
        return None;
    }
    let body: Body = serde_json::from_slice(&expanded).ok()?;
    match &body {
        Body::Snapshot(s)
            if s.topic == watch::topic::CATALOG
                && s.key.is_none()
                && s.value.is_none()
                && s.items.is_some() => {}
        _ => return None,
    }
    Some(Frame {
        v: block.v,
        seq: block.seq,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page() -> String {
        let row = json!({"key":"run:test","row":{"name":"a/проект/1","extra":[null,true,42],
            "prompt":"quoted \"line\"\n🚀".repeat(1500)}});
        watch::encode_catalog_snapshot(&[row], 19, true, 454).unwrap()
    }

    #[test]
    fn exact_frame_and_expanded_charge() {
        let body = page();
        let compressed = encode(&body).unwrap();
        for seq in [1, 1234, u64::MAX] {
            let compact = watch::envelope(seq, &compressed).unwrap();
            let plain = watch::envelope(seq, &body).unwrap();
            assert!(compact.len() < plain.len());
            assert!(marked(compact.as_bytes()));
            assert!(!marked(plain.as_bytes()));
            assert_eq!(charge(plain.as_bytes()), plain.len());
            assert!(charge(compact.as_bytes()) >= plain.len());
            assert_eq!(decode(&compact).unwrap(), watch::decode(&plain).unwrap());
        }
    }

    #[test]
    fn bad_length_malformed_blocks_and_other_topics_are_refused() {
        let body = page();
        let wrap = |len, data: &str| {
            watch::envelope(
                2,
                &format!(r#"{{"t":"catalog_lz4","bytes":{len},"data":"{data}"}}"#),
            )
            .unwrap()
        };
        let data = STANDARD.encode(lz4_flex::block::compress(body.as_bytes()));
        for len in [0, body.len() - 1, body.len() + 1, MAX_BYTES + 1, usize::MAX] {
            assert!(decode(&wrap(len, &data)).is_none());
        }
        for bad in ["%%%", "", "AQID", &data[..data.len() - 4]] {
            assert!(decode(&wrap(body.len(), bad)).is_none());
        }
        for other in [
            body.replace("catalog", "activity"),
            body.replace("snapshot", "delta"),
        ] {
            assert!(encode(&other).is_none());
            let data = STANDARD.encode(lz4_flex::block::compress(other.as_bytes()));
            assert!(decode(&wrap(other.len(), &data)).is_none());
        }
        assert!(encode(&body.repeat(MAX_BYTES / body.len() + 1)).is_none());
        assert!(encode(&watch::encode_catalog_snapshot::<u8>(&[], 0, true, 1).unwrap()).is_none());
    }
}
