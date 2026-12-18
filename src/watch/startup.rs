//! An optional, display-only head start. One bounded sample per connection.
//! Never repurpose the authoritative catalog cursor or delay writer progress.
use super::*;
use crate::state::WatchWalk;
use std::path::Path;

const REQUESTED: usize = 1;
const FINISHED: usize = 2;
const TRIED_COLD: usize = 4;
const RETRY_COLD: usize = 8;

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
        self.sample_with(|| WatchWalk::startup_rows(root))
    }

    fn sample_with(
        &self,
        sample: impl FnOnce() -> anyhow::Result<Option<Vec<Value>>>,
    ) -> Vec<Value> {
        // Claim the attempt before touching disk. Only an unavailable queue
        // can rearm it, once, for the next ordinary admission timeout.
        let Ok(prior) = self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |flags| {
                (flags & !RETRY_COLD == REQUESTED).then_some(flags | TRIED_COLD)
            })
        else {
            return vec![];
        };
        match sample() {
            Ok(Some(rows)) => rows,
            Ok(None) if prior & RETRY_COLD == 0 => {
                self.0.fetch_or(RETRY_COLD, Ordering::Relaxed);
                self.0.fetch_and(!TRIED_COLD, Ordering::Relaxed);
                vec![]
            }
            _ => vec![],
        }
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

#[test]
fn cold_preview_retries_only_an_unavailable_queue_once() {
    let startup = Startup::default();
    assert!(startup.sample_with(|| panic!("unsubscribed")).is_empty());
    startup.subscribe(true);
    assert!(startup.sample_with(|| Ok(None)).is_empty());
    assert_eq!(
        startup.sample_with(|| Ok(Some(vec![json!(1)]))),
        vec![json!(1)]
    );
    assert!(startup.sample_with(|| panic!("already sampled")).is_empty());

    for stop in [
        Ok(None),
        Ok(Some(vec![])),
        Err(anyhow::anyhow!("source changed")),
    ] {
        let startup = Startup::default();
        startup.subscribe(true);
        let unavailable = matches!(stop, Ok(None));
        assert!(startup.sample_with(|| stop).is_empty());
        if unavailable {
            assert!(startup.sample_with(|| Ok(None)).is_empty());
        }
        assert!(startup
            .sample_with(|| panic!("unexpected retry"))
            .is_empty());
    }
}
