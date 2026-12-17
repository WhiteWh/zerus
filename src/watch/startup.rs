//! An optional, display-only head start. One bounded sample per connection.
//! Never repurpose the authoritative catalog cursor or delay writer progress.
use super::*;
use crate::state::WatchWalk;
use std::path::Path;

const REQUESTED: usize = 1;
const FINISHED: usize = 2;
const TRIED_COLD: usize = 4;

#[derive(Clone, Default)]
pub(crate) struct Startup(Arc<AtomicUsize>);

impl Startup {
    pub(super) fn subscribe(&self, enable: bool) {
        if enable {
            self.0.fetch_or(REQUESTED, Ordering::Relaxed);
        } else {
            self.0.fetch_and(!REQUESTED, Ordering::Relaxed);
        }
    }

    pub(super) fn requested(&self) -> bool {
        self.0.load(Ordering::Relaxed) & REQUESTED != 0
    }

    pub(crate) fn pending(&self) -> bool {
        self.0.load(Ordering::Relaxed) & (REQUESTED | FINISHED) == REQUESTED
    }

    pub(crate) fn sample(&self, root: &Path) -> Vec<Value> {
        // Never repeat optional disk work on every admission retry. The
        // certified first page remains available if this races enumeration.
        if !self.pending() || self.0.fetch_or(TRIED_COLD, Ordering::Relaxed) != REQUESTED {
            return vec![];
        }
        WatchWalk::startup_rows(root).unwrap_or_default()
    }

    pub(crate) fn publish(&self, rows: Vec<Value>, send: impl FnOnce(String)) {
        if !self.pending() || rows.is_empty() {
            return;
        }
        self.0.fetch_or(FINISHED, Ordering::Relaxed);
        let mut keys = BTreeSet::new();
        let mut items = Vec::new();
        let mut remaining = protocol::PREVIEW_BYTES;
        for row in rows {
            let Some(key) = protocol::preview_key(&row) else {
                continue;
            };
            if !keys.insert(key.clone()) {
                return;
            }
            let item = json!({"key":key,"row":row});
            let Ok(size) = serde_json::to_vec(&item) else {
                return;
            };
            let Some(left) = remaining.checked_sub(size.len() + 1) else {
                continue;
            };
            remaining = left;
            items.push(item);
            if items.len() == protocol::PREVIEW_ROWS {
                break;
            }
        }
        if items.is_empty() {
            return;
        }
        let snapshot = Body::Snapshot(protocol::Snapshot {
            topic: topic::CATALOG_PREVIEW.into(),
            key: None,
            items: Some(items),
            value: None,
            page: 0,
            last: true,
            cursor: 0,
        });
        if let Ok(body) = protocol::encode_body(&snapshot) {
            send(body);
        }
    }
}
