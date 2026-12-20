//! Passive observation of the existing owner's source. Same-user authentication
//! permits display ingestion only; no upstream, freshness or effect authority.
use super::{protocol, store::Store};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use zerus_desktop_catalog::{self as catalog, Applied, Source};
use zerus_watch_protocol::{self as watch, Body};

pub(super) fn capacity_error(error: &anyhow::Error) -> bool {
    error.is::<catalog::CapacityExceeded>()
        || matches!(error.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(code, _)) if code.code == rusqlite::ErrorCode::DiskFull)
}

mod io;
mod profile;
pub(super) use io::{client, proxy};
pub const ABI: &str = "desktop-source-feed-v1";
pub const LINE_BYTES: usize = watch::MAX_FRAME_BYTES + 2048;
pub const INGRESS_BYTES: usize = zerus_client_core::source::INGRESS_BYTES;
pub const INGRESS_ITEMS: usize = zerus_client_core::source::INGRESS_ITEMS;

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub enum Packet {
    Keepalive {},
    Watch {
        computer: String,
        generation: u64,
        frame: Box<watch::Frame>,
    },
    LegacyBegin {
        computer: String,
        generation: u64,
        metadata: Value,
        rows: usize,
        pages: usize,
    },
    LegacyPage {
        computer: String,
        generation: u64,
        index: usize,
        #[serde(deserialize_with = "page_items")]
        items: Vec<watch::CatalogItem>,
    },
    LegacyComplete {
        computer: String,
        generation: u64,
    },
    Offline {
        computer: String,
        generation: u64,
    },
    Remove {
        computer: String,
        generation: u64,
    },
}
fn page_items<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<Vec<watch::CatalogItem>, D::Error> {
    struct Items;
    impl<'de> serde::de::Visitor<'de> for Items {
        type Value = Vec<watch::CatalogItem>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most 128 catalog items")
        }
        fn visit_seq<S: serde::de::SeqAccess<'de>>(
            self,
            mut sequence: S,
        ) -> std::result::Result<Self::Value, S::Error> {
            let mut items = Vec::new();
            while let Some(item) = sequence.next_element()? {
                if items.len() == catalog::PAGE_ROWS {
                    return Err(serde::de::Error::custom("legacy feed page too large"));
                }
                items.push(item);
            }
            Ok(items)
        }
    }
    decoder.deserialize_seq(Items)
}
impl Packet {
    pub(super) fn catalog_page(&self) -> Option<u32> {
        let Self::Watch { frame, .. } = self else { return None };
        let Body::Snapshot(snapshot) = &frame.body else { return None };
        (snapshot.topic == watch::topic::CATALOG).then_some(snapshot.page)
    }

    pub(super) fn scope(&self) -> Option<(&str, u64)> {
        match self {
            Self::Keepalive {} => None,
            Self::Watch {
                computer,
                generation,
                ..
            }
            | Self::LegacyBegin {
                computer,
                generation,
                ..
            }
            | Self::LegacyPage {
                computer,
                generation,
                ..
            }
            | Self::LegacyComplete {
                computer,
                generation,
            }
            | Self::Offline {
                computer,
                generation,
            }
            | Self::Remove {
                computer,
                generation,
            } => Some((computer, *generation)),
        }
    }
}
pub struct Producer {
    pub incarnation: u64,
    alive: AtomicBool,
}
impl Producer {
    pub fn close(&self) {
        self.alive.store(false, Ordering::Release);
    }
    fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
}
pub struct Opened {
    pub producer: Option<Arc<Producer>>,
    pub reply: Value,
}
impl Drop for Opened {
    fn drop(&mut self) {
        // A disconnected admission waiter cannot leave a producer lease behind.
        if let Some(producer) = &self.producer {
            producer.close();
        }
    }
}
pub struct Data {
    pub producer: Arc<Producer>,
    pub packet: Box<Packet>,
    pub reply: mpsc::SyncSender<Value>,
    pub _permit: Permit,
}
#[derive(Default)]
struct Usage {
    bytes: usize,
    items: usize,
    high_bytes: usize,
}
#[derive(Default)]
pub struct Ingress {
    usage: Mutex<Usage>,
    wake: Condvar,
}
pub struct Permit {
    ingress: Arc<Ingress>,
    bytes: usize,
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut usage = self.ingress.usage.lock().unwrap();
        usage.bytes -= self.bytes;
        usage.items -= 1;
        self.ingress.wake.notify_all();
    }
}
impl Ingress {
    pub fn reserve(
        self: &Arc<Self>,
        bytes: usize,
        producer: &Producer,
        stopped: &AtomicBool,
    ) -> Option<Permit> {
        let bytes = bytes.checked_add(1024)?;
        if bytes > INGRESS_BYTES {
            return None;
        }
        let mut usage = self.usage.lock().unwrap();
        loop {
            if stopped.load(Ordering::Acquire) || !producer.alive() {
                return None;
            }
            if usage.bytes <= INGRESS_BYTES - bytes && usage.items < INGRESS_ITEMS {
                usage.bytes += bytes;
                usage.items += 1;
                usage.high_bytes = usage.high_bytes.max(usage.bytes);
                return Some(Permit {
                    ingress: self.clone(),
                    bytes,
                });
            }
            usage = self
                .wake
                .wait_timeout(usage, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }
}
// Only a service-owned, freshly greeted source without a retained view
// can opt in. Keep one encoded sample, outside SQLite and the change log.
#[derive(Default)]
struct Startup {
    sample: Option<String>,
}

impl Startup {
    fn accept(&mut self, packet: &Packet) -> bool {
        let Packet::Watch { frame, .. } = packet else {
            return false;
        };
        let Body::Snapshot(s) = &frame.body else {
            return false;
        };
        if self.sample.is_some()
            || s.topic != watch::topic::CATALOG_PREVIEW
            || s.key.is_some()
            || s.value.is_some()
            || !s.last
            || s.page != 0
            || s.cursor != 0
        {
            return false;
        }
        let Some(items) = &s.items else { return false };
        let mut keys = BTreeSet::new();
        if items.is_empty()
            || items.len() > watch::PREVIEW_ROWS
            || !items.iter().all(|i| {
                i["key"].as_str().is_some_and(|key| {
                    keys.insert(key) && watch::preview_key(&i["row"]).as_deref() == Some(key)
                })
            })
        {
            return false;
        }
        self.sample = serde_json::to_string(items)
            .ok()
            .filter(|s| s.len() <= watch::PREVIEW_BYTES + 1);
        self.sample.is_some()
    }
}

struct Entry {
    startup: Option<Startup>,
    source: Source,
    complete: bool,
    valid: bool,
}
pub struct Broker {
    profile: Option<profile::Walk>,
    live_profile: Option<profile::Live>,
    epoch: String,
    next: u64,
    producer: Option<Arc<Producer>>,
    sources: BTreeMap<String, Entry>,
    expected: Option<BTreeSet<String>>,
    pub ingress: Arc<Ingress>,
    error: bool,
    retry_at: Instant,
}
impl Broker {
    pub fn new(epoch: &str) -> Self {
        Self {
            profile: profile::Walk::enabled(),
            live_profile: profile::Live::enabled(),
            epoch: epoch.into(),
            next: 0,
            producer: None,
            sources: BTreeMap::new(),
            expected: None,
            ingress: Arc::default(),
            error: false,
            retry_at: Instant::now(),
        }
    }
    pub fn open(&mut self, request: Option<&Value>) -> Result<Arc<Producer>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            abi: String,
            producer: String,
            mode: String,
        }
        let request: Request =
            serde_json::from_value(request.context("missing feed role")?.clone())
                .map_err(|_| anyhow::anyhow!("invalid feed role"))?;
        ensure!(
            request.abi == ABI && request.mode == "display_only",
            "incompatible feed role"
        );
        ensure!(
            uuid::Uuid::parse_str(&request.producer)
                .is_ok_and(|id| id.to_string() == request.producer),
            "invalid producer identity"
        );
        self.claim_internal()
    }
    /// Actor-owned producer, after lifecycle activation. No UI transport role
    /// or same-user feed connection confers this service ownership.
    pub(super) fn claim_internal(&mut self) -> Result<Arc<Producer>> {
        ensure!(
            self.producer.is_none(),
            "feed producer already owned or retiring"
        );
        self.next = self
            .next
            .checked_add(1)
            .filter(|n| *n <= i64::MAX as u64)
            .context("feed identities exhausted")?;
        let producer = Arc::new(Producer {
            incarnation: self.next,
            alive: AtomicBool::new(true),
        });
        self.producer = Some(producer.clone());
        Ok(producer)
    }
    pub fn status(&self) -> Value {
        let usage = self.ingress.usage.lock().unwrap();
        let active = self.producer.as_ref().is_some_and(|p| p.alive());
        json!({"abi":ABI,"display_only":true,"producer_connected":self.producer.as_ref().is_some_and(|p|p.alive()),
            "retiring":self.producer.as_ref().is_some_and(|p|!p.alive()),"error":self.error,
            "ingress_bytes":usage.bytes,"ingress_items":usage.items,"high_ingress_bytes":usage.high_bytes,
            "sources":self.sources.iter().map(|(computer,e)|json!({"computer":computer,"incarnation":e.source.incarnation,"generation":e.source.generation,"complete":e.complete && active,"authority":false})).collect::<Vec<_>>()})
    }
    pub(super) fn subscribe_startup(&mut self, packet: &Packet, change: &Value) -> Option<watch::Control> {
        let Packet::Watch { computer, frame, .. } = packet else {
            return None;
        };
        let Body::Hello(hello) = &frame.body else {
            return None;
        };
        if !change["projection"].is_null() || !hello.topics.iter().any(|t| t == watch::topic::CATALOG_PREVIEW) {
            return None;
        }
        self.sources.get_mut(computer)?.startup = Some(Startup::default());
        Some(watch::Control::Subscribe(watch::Subscription {
            topic: watch::topic::CATALOG_PREVIEW.into(),
            ..Default::default()
        }))
    }

    pub(super) fn startup(&self, computer: &str, preferred: &[String]) -> Option<Vec<Value>> {
        let entry = self.sources.get(computer)?;
        if !self.available(computer) || entry.complete {
            return None;
        }
        let mut items: Vec<Value> = serde_json::from_str(entry.startup.as_ref()?.sample.as_deref()?).ok()?;
        if !preferred.is_empty() {
            items.sort_by_key(|i| {
                preferred
                    .iter()
                    .position(|k| i["key"] == *k)
                    .unwrap_or(usize::MAX)
            });
        }
        Some(items)
    }

    pub fn coverage(&self, computer: &str) -> bool {
        !self.error
            && self.producer.as_ref().is_some_and(|p| p.alive())
            && self
                .sources
                .get(computer)
                .is_some_and(|entry| entry.complete && entry.valid)
    }
    pub fn available(&self, computer: &str) -> bool {
        !self.error
            && self.producer.as_ref().is_some_and(|p| p.alive())
            && self.sources.get(computer).is_some_and(|entry| entry.valid)
    }
    pub fn expected(&self) -> Option<&BTreeSet<String>> {
        self.expected.as_ref()
    }
    pub fn failed(&mut self, producer: &Producer) {
        producer.close();
        if self
            .producer
            .as_ref()
            .is_some_and(|p| p.incarnation == producer.incarnation)
        {
            self.error = true;
        }
    }

    /// Immediately suppress a failed internal observation, even if the batch
    /// ends before its queued Offline retirement can be applied. This only
    /// invalidates the same producer/generation, never a replacement source.
    pub(super) fn invalidate(&mut self, producer: &Producer, packet: &Packet) {
        let Some((computer, generation)) = packet.scope() else {
            return;
        };
        if let Some(entry) = self.sources.get_mut(computer) {
            if entry.source.incarnation == producer.incarnation
                && entry.source.generation == generation
            {
                entry.valid = false;
                entry.complete = false;
            }
        }
    }
    pub fn apply(
        &mut self,
        store: &mut Store,
        producer: &Producer,
        packet: &Packet,
    ) -> Result<Option<Value>> {
        let result = self.apply_inner(store, producer, packet);
        if result.is_err()
            && self
                .producer
                .as_ref()
                .is_some_and(|p| p.incarnation == producer.incarnation)
        {
            if let Some((computer, generation)) = packet.scope() {
                if let Some(entry) = self.sources.get_mut(computer) {
                    if generation >= entry.source.generation {
                        entry.valid = false;
                        entry.complete = false;
                    }
                }
            }
        }
        result
    }
    fn apply_inner(
        &mut self,
        store: &mut Store,
        producer: &Producer,
        packet: &Packet,
    ) -> Result<Option<Value>> {
        ensure!(
            self.producer
                .as_ref()
                .is_some_and(|p| p.incarnation == producer.incarnation && p.alive()),
            "stale feed producer"
        );
        let Some((computer, generation)) = packet.scope() else {
            return Ok(None);
        };
        ensure!(
            computer.len() <= 255 && generation > 0 && generation <= i64::MAX as u64,
            "invalid feed scope"
        );
        let old = self.sources.get(computer);
        let starting = matches!(packet, Packet::LegacyBegin { .. })
            || matches!(packet, Packet::Watch {frame,..} if matches!(frame.body, Body::Hello(_)));
        ensure!(
            old.is_some() || self.sources.len() < catalog::MAX_SOURCES as usize,
            "feed source capacity reached"
        );
        if let Some(old) = old {
            ensure!(generation >= old.source.generation, "stale feed generation");
            ensure!(
                !starting || generation > old.source.generation,
                "feed generation was already admitted"
            );
            ensure!(
                starting || generation == old.source.generation,
                "feed source begin required"
            );
        } else {
            ensure!(starting, "feed source begin required");
        }
        let source = Source {
            computer: computer.into(),
            service_epoch: self.epoch.clone(),
            incarnation: producer.incarnation,
            generation,
        };
        let expected = if computer.is_empty() {
            match packet {
                Packet::Watch { frame, .. } => match &frame.body {
                    Body::Snapshot(s) if s.topic == watch::topic::CATALOG_META => {
                        s.value.as_ref().map(expected_peers).transpose()?.flatten()
                    }
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        };
        let outcome = match packet {
            Packet::Watch { frame, .. } if starting => {
                catalog::connect(&mut store.db, &source, frame)?;
                Applied::Incomplete
            }
            Packet::Watch { frame, .. } => {
                let result = catalog::apply_measured(
                    &mut store.db,
                    &source,
                    frame,
                    |raw, row| store.row_cache.prepare(raw, row),
                    self.profile.as_mut().and_then(profile::Walk::times),
                );
                store.row_cache.clear_prepared();
                result?
            }
            Packet::LegacyBegin {
                metadata,
                rows,
                pages,
                ..
            } => {
                catalog::legacy::begin(&mut store.db, &source, metadata, *rows, *pages)?;
                Applied::Staging
            }
            Packet::LegacyPage { index, items, .. } => {
                catalog::legacy::page(&mut store.db, &source, *index, items)?
            }
            Packet::LegacyComplete { .. } => catalog::legacy::complete(&mut store.db, &source)?,
            Packet::Offline { .. } => {
                catalog::disconnect_many(&mut store.db, std::slice::from_ref(&source))?;
                Applied::Incomplete
            }
            Packet::Remove { .. } => {
                catalog::remove_source(&mut store.db, &source)?;
                self.sources.remove(computer);
                return Ok(Some(
                    json!({"computer":computer,"incarnation":producer.incarnation,
                    "generation":generation,"removed":true,"complete":false,"display_only":true,
                    "changes_abi":super::catalog_read::CHANGES_ABI,"reset_required":true}),
                ));
            }
            Packet::Keepalive {} => unreachable!(),
        };
        let complete = match outcome {
            Applied::Visible => true,
            Applied::Staging | Applied::Incomplete => false,
            Applied::Unchanged => old.is_some_and(|e| e.complete),
        };
        let mut startup = if !starting
            && !complete
            && old.is_some_and(|e| e.valid)
            && matches!(outcome, Applied::Unchanged | Applied::Staging)
        {
            self.sources.get_mut(computer).and_then(|e| e.startup.take())
        } else {
            None
        };
        let changed = outcome == Applied::Unchanged && startup.as_mut().is_some_and(|s| s.accept(packet));
        let staging = outcome == Applied::Staging && startup.is_some();
        self.sources.insert(
            computer.into(),
            Entry {
                startup,
                source,
                complete,
                valid: true,
            },
        );
        self.error = false;
        if let Some(expected) = expected {
            self.expected = Some(expected);
        }
        if computer.is_empty() && matches!(packet, Packet::LegacyComplete { .. }) {
            let metadata: String = store.db.query_row(
                "SELECT meta FROM desktop_catalog_sources WHERE computer=''",
                [],
                |r| r.get(0),
            )?;
            if let Some(expected) = expected_peers(&serde_json::from_str(&metadata)?)? {
                self.expected = Some(expected);
            }
        }
        let metadata = matches!(packet, Packet::Watch { frame, .. }
            if matches!(&frame.body, Body::Snapshot(s) if s.topic==watch::topic::CATALOG_META));
        // Wake a cold reader once, when actual catalog rows start arriving.
        // Subsequent staging hints would cancel the same in-flight cursor.
        let first = packet.catalog_page() == Some(0);
        if (staging && !first) || (outcome == Applied::Unchanged && !metadata && !changed) {
            return Ok(None);
        }
        let mark = catalog::changes::watermark(&store.db, computer)?;
        Ok(Some(
            json!({"computer":computer,"incarnation":producer.incarnation,"generation":generation,
            "complete":complete,"display_only":true,"changes_abi":super::catalog_read::CHANGES_ABI,
            "projection":mark.scope.projection,"revision":mark.revision.map(|r|r.to_string()),
            "online":mark.online,"last_known":!complete,"reset_required":!complete}),
        ))
    }
    /// Each retired source needs its own catalog invalidation, including the
    /// local computer (the empty name). A producer can own several sources.
    pub fn retire(&mut self, store: &mut Store) -> Result<Vec<Value>> {
        if self.producer.as_ref().is_none_or(|p| p.alive()) || Instant::now() < self.retry_at {
            return Ok(Vec::new());
        }
        let sources: Vec<_> = self.sources.values().map(|e| e.source.clone()).collect();
        if let Err(error) = catalog::disconnect_many(&mut store.db, &sources) {
            self.error = true;
            self.retry_at = Instant::now() + Duration::from_secs(10);
            return Err(error);
        }
        let changes = self
            .sources
            .keys()
            .map(|computer| {
                json!({"computer":computer,"display_only":true,"retired":true,
                    "reset_required":true,"changes_abi":super::catalog_read::CHANGES_ABI})
            })
            .collect();
        self.sources.clear();
        self.expected = None;
        self.producer = None;
        self.error = false;
        Ok(changes)
    }
    pub fn stop(&mut self, store: &mut Store) -> Result<()> {
        if let Some(producer) = &self.producer {
            producer.close();
        }
        self.retry_at = Instant::now();
        self.retire(store)?;
        Ok(())
    }
}

fn expected_peers(metadata: &Value) -> Result<Option<BTreeSet<String>>> {
    let Some(value) = metadata.get("peers") else {
        return Ok(None);
    };
    let peers = value.as_array().context("invalid expected peers")?;
    let mut expected = BTreeSet::from([String::new()]);
    for alias in peers {
        let alias = alias
            .as_str()
            .filter(|a| zerus_client_core::fleet::valid_alias(a))
            .context("invalid expected peer")?;
        expected.insert(alias.to_owned());
        ensure!(
            expected.len() <= catalog::MAX_SOURCES as usize,
            "expected source capacity reached"
        );
    }
    Ok(Some(expected))
}

#[cfg(test)]
mod tests;
