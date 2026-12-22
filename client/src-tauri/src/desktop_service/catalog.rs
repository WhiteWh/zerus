//! Two independent walkers, with at most one cursor owner per computer.
use super::*;
mod demand;

pub(super) async fn catalog_loop(
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    configuration: String,
) -> Result<(), &'static str> {
    // Keep ownership of both futures through relay drain. Dropping a
    // sibling on error would lose its cursor and child custody.
    let worker = || async {
        let result = catalog_worker(&shared, &stop, &configuration).await;
        if result.is_err() {
            stop.store(true, Ordering::Release);
        }
        shared.changed.notify_one();
        result
    };
    let (a, b) = tokio::join!(worker(), worker());
    a.and(b)
}

impl Dirty {
    pub(super) fn take_next(
        &mut self,
        last: Option<&str>,
        preferred: Option<&str>,
    ) -> Option<(String, SourceVersion, Option<Revision>)> {
        let Dirty {
            sources,
            failures,
            pending,
            running,
            progress,
            ..
        } = self;
        failures.retain(|computer, _| sources.contains_key(computer));
        pending.retain(|computer| sources.contains_key(computer));
        let eligible = |id: &&String| !running.contains(*id);
        let first = preferred.and_then(|id| pending.get(id)).filter(eligible);
        let computer = first.or_else(|| last
            .and_then(|id| {
                pending
                    .range::<str, _>((std::ops::Bound::Excluded(id), std::ops::Bound::Unbounded))
                    .find(eligible)
            }))
            .or_else(|| pending.iter().find(eligible))?
            .clone();
        pending.remove(&computer);
        running.insert(computer.clone());
        let source = sources[&computer].clone();
        let since = progress.get(&computer).copied();
        Some((computer, source, since))
    }
}

struct WalkSlot<'a>(&'a Shared, &'a str);
impl Drop for WalkSlot<'_> {
    fn drop(&mut self) {
        let mut dirty = admission(&self.0.dirty);
        dirty.running.remove(self.1);
        if !dirty.pending.is_empty() {
            self.0.changed.notify_one();
        }
    }
}

async fn catalog_worker(
    shared: &Arc<Shared>,
    stop: &Arc<AtomicBool>,
    configuration: &str,
) -> Result<(), &'static str> {
    let mut last = None::<String>;
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        // Only bias admission once, before normal round-robin scheduling.
        // Never nest the pump and source locks.
        let preferred = if last.is_none() { shared.pump.preferred_host() } else { None };
        let work = admission(&shared.dirty).take_next(last.as_deref(), preferred.as_deref());
        if let Some((computer, source, since)) = work {
            let _slot = WalkSlot(shared, &computer);
            last = Some(computer.clone());
            // A single hint can make several computers ready.
            shared.changed.notify_one();
            let epoch = shared
                .snapshot
                .lock()
                .epoch
                .clone()
                .ok_or("service_unavailable")?;
            if shared.park_until_source_identity(&computer, &source) {
                row(
                    shared,
                    &computer,
                    &source,
                    &epoch,
                    stop,
                    Change::Computer {
                        computer: ComputerId::from(computer.as_str()),
                        status: ComputerStatus::Reconnecting { attempt: 0 },
                    },
                )
                .await?;
                continue;
            }
            let result = walk(
                shared,
                &computer,
                source.clone(),
                &epoch,
                since,
                stop.clone(),
                configuration,
            )
            .await;
            match result {
                Ok(()) => {
                    admission(&shared.dirty).failures.remove(&computer);
                }
                Err(_)
                    if admission(&shared.dirty)
                        .sources
                        .get(&computer)
                        .is_some_and(|current| current.serial == source.serial)
                        && !stop.load(Ordering::Acquire) =>
                {
                    // A one-use cursor's unknown outcome is never replayed.
                    // Try one fresh baseline. Persistent failure fences only
                    // this computer; its rows remain last known until Retry
                    // or an actual source scope change, never a global EOF.
                    let (current, count) = {
                        let mut dirty = admission(&shared.dirty);
                        // Retry/removal/hint can race the completed RPC.
                        if !dirty
                            .sources
                            .get(&computer)
                            .is_some_and(|current| current.serial == source.serial)
                        {
                            continue;
                        }
                        let count = dirty
                            .failures
                            .get(&computer)
                            .filter(|(serial, _)| *serial == source.serial)
                            .map_or(1, |(_, count)| count + 1);
                        let current = dirty.restart(&computer)?.ok_or("catalog_invalidated")?;
                        if count > 1 {
                            dirty.pending.remove(&computer);
                            dirty.halted.insert(computer.clone());
                        }
                        dirty
                            .failures
                            .insert(computer.clone(), (current.serial, count));
                        (current, count)
                    };
                    row(
                        shared,
                        &computer,
                        &current,
                        &epoch,
                        stop,
                        Change::Computer {
                            computer: ComputerId::from(computer.as_str()),
                            status: ComputerStatus::Reconnecting {
                                attempt: count.into(),
                            },
                        },
                    )
                    .await?;
                }
                Err(_) => (),
            }
        } else {
            shared.changed.notified().await;
        }
    }
}

// A baseline cursor freezes the insertion boundary. Later pages read
// current values, so the journal from the first page can contain older
// versions of a key that has already reached the display. Keep the page
// revision in the existing bounded membership table for this walk only.
#[derive(Default)]
struct Baseline {
    keys: BTreeMap<String, Option<Revision>>,
    bytes: usize,
}

impl Baseline {
    fn insert(&mut self, key: &str, page: Option<Revision>) -> Result<(), &'static str> {
        if self.keys.contains_key(key) {
            return Err("catalog_duplicate");
        }
        if self.bytes + key.len() > KEY_BYTES || self.keys.len() >= CATALOG_KEYS {
            return Err("catalog_capacity");
        }
        self.bytes += key.len();
        self.keys.insert(key.to_owned(), page);
        Ok(())
    }

    fn record_upsert(&mut self, key: &str, revision: Revision) -> Result<bool, &'static str> {
        if let Some(page) = self.keys.get(key) {
            return Ok(page.is_some_and(|head| revision <= head));
        }
        self.insert(key, None)?;
        Ok(false)
    }

    fn remove(&mut self, key: &str) {
        if self.keys.remove(key).is_some() {
            self.bytes -= key.len();
        }
    }
}

impl Shared {
    /// Park only this local baseline; hold neither a relay nor an RPC slot.
    /// Hello application takes the same hub/dirty lock order and wakes it.
    ///
    /// `dirty` is taken with a plain wait while the details hub is held
    /// (reviewed for zerus-hj2s). The hub-then-dirty order is what keeps the
    /// identity wakeup from being lost, and no std lock may be held across
    /// `block_in_place`. The wait lasts only while a view callback holds
    /// `dirty`, and only while the local identity is not ready yet.
    fn park_until_source_identity(&self, computer: &str, source: &SourceVersion) -> bool {
        if !computer.is_empty() || !self.snapshot.lock().details_available {
            return false;
        }
        let hub = self.details.lock().unwrap_or_else(PoisonError::into_inner);
        if hub.local_identity_ready(source.generation) {
            return false;
        }
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty
            .sources
            .get(computer)
            .is_some_and(|current| current.serial == source.serial)
        {
            dirty.pending.remove(computer);
            dirty.halted.insert(computer.into());
        }
        true
    }
    /// Called with the details hub held (the same order as
    /// `park_until_source_identity`), only after a source's hello; its plain
    /// wait for `dirty` was reviewed with that one for zerus-hj2s.
    pub(super) fn catalog_identity_ready(&self, computer: &str, generation: u64) {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty
            .sources
            .get(computer)
            .is_some_and(|source| source.generation == generation)
            && !dirty.progress.contains_key(computer)
        {
            dirty.halted.remove(computer);
            dirty.pending.insert(computer.into());
            self.changed.notify_one();
        }
    }
    fn page_source(
        &self,
        computer: &str,
        old: &SourceVersion,
        page: &CatalogPage,
    ) -> Option<SourceVersion> {
        let mut dirty = admission(&self.dirty);
        let current = dirty.sources.get(computer)?;
        if !old.matches(current) {
            return None;
        }
        if current.identity() != old.identity() && page.identity != current.identity() {
            // A hint bound the previously unknown projection while this first
            // page was in flight. Its older response must not replace that hint.
            return None;
        }
        if old.incarnation != page.identity.incarnation
            || old.generation != page.identity.generation
            || current
                .projection
                .as_ref()
                .is_some_and(|p| Some(p) != page.identity.projection.as_ref())
            || old.online != page.online
        {
            drop(dirty);
            let source = SourceVersion {
                incarnation: page.identity.incarnation,
                generation: page.identity.generation,
                projection: page.identity.projection.clone(),
                online: page.online,
                ..SourceVersion::default()
            };
            let _ = self.catalog_hint(computer, source, page.revision, true);
            return None;
        }
        // Initial status has source identities but no projection. Bind the
        // FIRST page before emitting any provisional row, under the hint lock.
        let mut source = current.clone();
        source.projection = page.identity.projection.clone();
        dirty.sources.insert(computer.into(), source.clone());
        if let Some(head) = page.revision {
            dirty
                .heads
                .entry(computer.into())
                .and_modify(|old| *old = (*old).max(head))
                .or_insert(head);
        }
        Some(source)
    }
    fn catalog_head(&self, computer: &str, source: &SourceVersion, head: Revision) {
        let mut dirty = admission(&self.dirty);
        if dirty.sources.get(computer) == Some(source) {
            dirty
                .heads
                .entry(computer.into())
                .and_modify(|old| *old = (*old).max(head))
                .or_insert(head);
        }
    }
}

async fn deliver(
    shared: &Arc<Shared>,
    computer: &str,
    source: &SourceVersion,
    epoch: &str,
    stop: &Arc<AtomicBool>,
    value: CatalogValue,
) -> Result<(), &'static str> {
    emit_data(
        shared,
        Data::Catalog(CatalogDelivery {
            shared: Arc::downgrade(shared),
            computer: computer.into(),
            epoch: epoch.into(),
            source: source.clone(),
            stopped: stop.clone(),
            value,
        }),
        stop,
    )
    .await
}
async fn row(
    shared: &Arc<Shared>,
    computer: &str,
    source: &SourceVersion,
    epoch: &str,
    stop: &Arc<AtomicBool>,
    change: Change,
) -> Result<(), &'static str> {
    deliver(
        shared,
        computer,
        source,
        epoch,
        stop,
        CatalogValue::Row(Box::new(change)),
    )
    .await
}

/// One journal revision: the changes of one native watch delta frame (the
/// journal records one revision per frame), held until the revision ends,
/// even across change pages, so it is bounded by that frame. Its upserts go
/// first, so a view batch boundary never leaves selection on a removed run.
/// A service that journals the native removal reason supplies it, including
/// for a replacement paged into another frame (zerus-ic13). An older service
/// omits it; each such removal then learns which names this frame lists
/// again: the native watch's `replaced` (zerus-uutz). The walk's key
/// bookkeeping keeps the journal's order.
#[derive(Default)]
struct Frame {
    upserts: Vec<Change>,
    removals: Vec<(String, Option<String>)>,
    names: BTreeSet<String>,
}
/// The removal reasons `Change::Remove` keeps; another one is no reason.
const REASONS: [&str; 4] = [
    zerus_watch_protocol::reason::REPLACED,
    zerus_watch_protocol::reason::ARCHIVED,
    zerus_watch_protocol::reason::FORGOTTEN,
    zerus_watch_protocol::reason::ENDED,
];
impl Frame {
    async fn deliver(
        &mut self,
        shared: &Arc<Shared>,
        computer: &str,
        source: &SourceVersion,
        epoch: &str,
        stop: &Arc<AtomicBool>,
    ) -> Result<(), &'static str> {
        let listed = Arc::new(std::mem::take(&mut self.names));
        for change in std::mem::take(&mut self.upserts) {
            row(shared, computer, source, epoch, stop, change).await?;
        }
        for (key, reason) in std::mem::take(&mut self.removals) {
            let value = match reason {
                Some(reason) => CatalogValue::Row(Box::new(Change::Remove {
                    computer: ComputerId::from(computer),
                    key,
                    reason: Some(reason),
                })),
                None => CatalogValue::Removal {
                    key,
                    listed: listed.clone(),
                },
            };
            deliver(shared, computer, source, epoch, stop, value).await?;
        }
        Ok(())
    }
}

fn project(
    shared: &Shared,
    computer: &str,
    source: &SourceVersion,
    value: &Value,
) -> zerus_client_core::ViewRow {
    shared
        .details
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .project_row(&ComputerId::from(computer), source.generation, value)
}

async fn walk(
    shared: &Arc<Shared>,
    computer: &str,
    mut source: SourceVersion,
    epoch: &str,
    since: Option<Revision>,
    stop: Arc<AtomicBool>,
    configuration: &str,
) -> Result<(), &'static str> {
    let mut cursor = None::<String>;
    let mut relay = catalog_relay::Relay::default();
    // Rebuilding the view of a source that stays online (a native resnapshot)
    // is no connection change: a Live computer keeps Live (zerus-bkbb).
    let refresh = source.online && shared.pump.live(computer);
    let result = async {
        if since.is_none() && !refresh {
            row(shared, computer, &source, epoch, &stop, Change::Computer { computer: ComputerId::from(computer), status: ComputerStatus::Reconnecting { attempt: 0 } }).await?;
        }
        let mut baseline = since.is_none().then(Baseline::default);
        let mut start = since;
        // A last-known baseline (its source still stages a snapshot) has no
        // change range yet: the service refuses one until that snapshot is
        // complete, and its completion hint starts the next baseline.
        let mut staging = false;
        if since.is_none() {
            let mut first = true;
            let mut loading = false;
            let mut loading_reads = 0;
            let mut hints = true;
            let mut windows = demand::Windows::default();
            loop {
                if stop.load(Ordering::Acquire) || !shared.current(computer, &source, epoch) { return Ok(()); }
                let id = uuid::Uuid::new_v4().to_string();
                let mut request = json!({"op":"catalog_page","request_id":id,"computer":computer,"cursor":cursor});
                if first && !refresh && source.online && source.projection.is_none() {
                    request["progressive"] = json!(true);
                }
                if hints {
                    let keys = shared.pump.preferred_keys(computer);
                    if !keys.is_empty() {
                        hints = false;
                        request["preferred"] = json!(keys);
                        if request.to_string().len() + 1 > zerus_watch_protocol::CONTROL_LINE_BYTES {
                            request.as_object_mut().unwrap().remove("preferred");
                        }
                    }
                }
                if !refresh { windows.prepare(&shared.pump, computer, &mut request); }
                let mut value = relay.request(shared, configuration, request.clone(), &stop).await?;
                // Older actors reject unknown fields before consuming the
                // cursor. Only that explicit refusal permits a plain read.
                if request.get("progressive").is_some() && value["accepted"] == false && value["code"] == "invalid_catalog_request" {
                    request.as_object_mut().unwrap().remove("progressive");
                    value = relay.request(shared, configuration, request.clone(), &stop).await?;
                }
                if request.get("preferred").is_some() && value["accepted"] == false && value["code"] == "invalid_catalog_request" {
                    request.as_object_mut().unwrap().remove("preferred");
                    value = relay.request(shared, configuration, request, &stop).await?;
                }
                let searched = value["window_more"].is_boolean();
                windows.observe(&value);
                let page = CatalogPage::checked(value, &id, epoch, computer)?;
                cursor = page.next_cursor.clone();
                if !shared.current(computer, &source, epoch) { return Ok(()); }
                if first {
                    loading = page.loading;
                    if loading && (refresh || source.projection.is_some()) {
                        return Err("unexpected_catalog_prefix");
                    }
                    let Some(bound) = shared.page_source(computer, &source, &page) else { return Ok(()); };
                    source = bound; start = page.start_revision; staging = page.last_known; first = false;
                } else if page.loading != loading || page.identity != source.identity() || page.online != source.online || page.start_revision != start {
                    return Err("catalog_scope_changed");
                }
                if loading {
                    // This is a separate, bounded display walk. Never finish
                    // membership, consume the publish hint or advance deltas.
                    loading_reads += 1;
                    if page.items.is_empty() {
                        // Only an empty sequential page can mean we caught
                        // up with the writer. Keep scanning a sparse query.
                        if !searched && cursor.is_some() {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    } else {
                        let rows = page.items.into_iter()
                            .map(|item| (item.key, project(shared, computer, &source, &item.row)))
                            .collect();
                        deliver(shared, computer, &source, epoch, &stop, CatalogValue::Loading(rows)).await?;
                    }
                    if cursor.is_none() || loading_reads >= 32 { return Ok(()); }
                    continue;
                }
                if let Some(head) = page.revision { shared.catalog_head(computer, &source, head); }
                if !refresh && page.identity.projection.is_none() {
                    let sample = page.preview.into_iter().map(|item| {
                        (item.key, project(shared, computer, &source, &item.row))
                    }).collect();
                    deliver(shared, computer, &source, epoch, &stop, CatalogValue::Preview(sample)).await?;
                }
                for item in page.items {
                    baseline.as_mut().expect("baseline owns membership").insert(&item.key, page.revision)?;
                    row(shared, computer, &source, epoch, &stop, Change::Upsert { computer: ComputerId::from(computer),
                        key: item.key, row: project(shared, computer, &source, &item.row) }).await?;
                }
                if cursor.is_none() { break; }
            }
        }
        let through = if let Some(start) = start.filter(|_| !staging) {
            let mut through = None;
            let mut previous: Option<service::ChangeItem> = None;
            let mut frame = Frame::default();
            loop {
                if stop.load(Ordering::Acquire) || !shared.current(computer, &source, epoch) { return Ok(()); }
                let id = uuid::Uuid::new_v4().to_string();
                let value = relay.request(shared, configuration, json!({"op":"catalog_changes","request_id":id,"epoch":epoch,"computer":computer,
                    "incarnation":source.incarnation,"generation":source.generation,"projection":source.projection,
                    "since_revision":start,"cursor":cursor}), &stop).await?;
                let page = ChangePage::checked(value, &id, epoch, computer)?;
                cursor = page.next_cursor.clone();
                if !shared.current(computer, &source, epoch) { return Ok(()); }
                if page.identity != source.identity() || page.since_revision != start || through.is_some_and(|high| high != page.through_revision) {
                    return Err("catalog_scope_changed");
                }
                through = Some(page.through_revision);
                shared.catalog_head(computer, &source, page.revision);
                for item in page.items {
                    if let Some(old) = &previous {
                        let order = (item.revision, &item.key).cmp(&(old.revision, &old.key));
                        if order.is_lt() || (order.is_eq() && old != &item) { return Err("catalog_changes_order"); }
                        if order.is_eq() { continue; }
                        if old.revision != item.revision { frame.deliver(shared, computer, &source, epoch, &stop).await?; }
                    }
                    if let Some(value) = &item.row {
                        let covered = match baseline.as_mut() {
                            Some(rows) => rows.record_upsert(&item.key, item.revision)?,
                            None => false,
                        };
                        let row = project(shared, computer, &source, value);
                        frame.names.insert(row.name.clone());
                        // Covered changes still participate in ordering and
                        // same-frame replacement detection on older services.
                        if !covered {
                            frame.upserts.push(Change::Upsert { computer: ComputerId::from(computer), key: item.key.clone(), row });
                        }
                    } else {
                        if let Some(rows) = baseline.as_mut() { rows.remove(&item.key); }
                        let reason = item.reason.clone().filter(|r| REASONS.contains(&r.as_str()));
                        frame.removals.push((item.key.clone(), reason));
                    }
                    previous = Some(item);
                }
                if cursor.is_none() { break; }
            }
            frame.deliver(shared, computer, &source, epoch, &stop).await?;
            through
        } else { None };
        relay.close().await?;
        let (done, joined) = oneshot::channel();
        let keys = baseline.map(|rows| rows.keys);
        deliver(shared, computer, &source, epoch, &stop, CatalogValue::Finish { through, keys, done }).await?;
        tokio::time::timeout(RPC_WAIT, joined).await.map_err(|_| "catalog_view_timeout")?.map_err(|_| "catalog_invalidated")?;
        #[cfg(windows)]
        if computer.is_empty() && source.online && through.is_some()
            && shared.current(computer, &source, epoch) {
            crate::startup_proof::catalog(crate::startup_proof::Source::Service);
        }
        Ok(())
    }.await;
    let drained = relay.close().await;
    if let Some(cursor) = cursor {
        let _ = request(shared, json!({"op":"catalog_close","request_id":uuid::Uuid::new_v4().to_string(),"computer":computer,"cursor":cursor}), Arc::new(AtomicBool::new(false))).await;
    }
    result.and(drained)
}
