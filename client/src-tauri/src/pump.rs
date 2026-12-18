//! From the core's change sink to `next_batch`: one thread drains the sink
//! into the coalescer, and `next_batch` takes one window of changes, parking
//! up to [`PARK`] while nothing is. A mirror of the last-known rows, statuses,
//! and machine cards lets a reloaded webview start from the full catalog. The
//! organization never reaches the webview: [`Grouping`] turns it into each
//! row's project and the headers (zerus-5wmh.31). A [`Tap`] sees every change
//! as it arrives (the menu bar's desk).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::Value;
use zerus_client_core::swarm::edit::Intent;
use zerus_client_core::swarm::grouping::{ArchivedRow, GroupOut, Grouping, SyncView};
use zerus_client_core::swarm::layout::Layout;
use zerus_client_core::views::FleetEntry;
use zerus_client_core::{
    Batch, Change, Coalescer, ComputerId, ComputerStatus, MachineMeta, ViewRow,
};

mod service;
mod terminations;
pub(crate) use terminations::{Termination, MAX_TERMINATIONS};

/// The longest `next_batch` waits for a change before it returns an empty batch.
pub const PARK: Duration = Duration::from_millis(250);

/// Receives every change before the coalescer folds it (the desk thread).
pub type Tap = Box<dyn Fn(&Change) + Send>;

/// A fixed-budget cursor, never a cloned fleet or an unbounded candidate queue.
#[derive(Default)]
pub struct ApprovalCursor {
    computer: String,
    row: usize,
}

#[derive(Default)]
struct Inner {
    coalescer: Coalescer,
    // At most one bounded display sample per bootstrapping source. These
    // rows bypass the action mirror, desk, grouping and notification indexes.
    previews: BTreeMap<String, BTreeMap<String, ViewRow>>,
    loading: BTreeSet<String>,
    /// Ordering hints only. These never enter the mirror or identify a target.
    viewport: Vec<zerus_client_core::git::RowInterest>,
    startup: Vec<zerus_client_core::git::RowInterest>,
    demand: Option<Arc<CatalogDemand>>,
    replay: VecDeque<String>,
    /// A change arrived since the last take.
    dirty: bool,
    mirror: Mirror,
    grouping: Grouping,
    tap: Option<Tap>,
    terminations: terminations::Terminations,
    service: Option<service::Cached>,
    service_changed: bool,
    local_catalog_delayed: bool,
    /// Once the local subscription greets, keep its state apart from the source walk.
    local_service_status: Option<ComputerStatus>,
}

/// Shared by the drain thread and the commands.
#[derive(Clone, Default)]
pub struct Pump(
    Arc<(Mutex<Inner>, Condvar)>,
    /// Takes about to wait, so a test can order a change after the park.
    #[cfg(test)]
    Arc<std::sync::atomic::AtomicUsize>,
);

/// Action callbacks must not keep the catalog (and its tap/desk) alive.
#[derive(Clone)]
pub(crate) struct WeakPump(
    Weak<(Mutex<Inner>, Condvar)>,
    #[cfg(test)] Weak<std::sync::atomic::AtomicUsize>,
);

impl WeakPump {
    pub(crate) fn upgrade(&self) -> Option<Pump> {
        Some(Pump(
            self.0.upgrade()?,
            #[cfg(test)]
            self.1.upgrade()?,
        ))
    }
}

pub(crate) struct GitScope {
    pub source: Option<(String, u64, u64)>,
    pub path: String,
}

#[derive(Debug, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogDemand {
    pub window: zerus_client_core::desktop::service::CatalogWindow,
    pub machines: Vec<String>,
    pub projects: Vec<String>,
    pub limit: usize,
}

impl CatalogDemand {
    fn valid(&self) -> bool {
        (1..=2048).contains(&self.limit)
            && self.window.valid()
            && self.window.names.is_empty()
            && [&self.machines, &self.projects].into_iter().all(|ids| {
                ids.len() <= 64
                    && ids
                        .iter()
                        .all(|id| id.len() <= 255 && !id.chars().any(char::is_control))
            })
    }
}

impl Pump {
    pub(crate) fn set_demand(&self, demand: Option<CatalogDemand>) {
        self.lock().demand = demand.filter(CatalogDemand::valid).map(Arc::new);
    }

    pub(crate) fn demand(&self) -> Option<Arc<CatalogDemand>> {
        self.lock().demand.clone()
    }

    pub(crate) fn window_for(
        &self,
        demand: &CatalogDemand,
        computer: &str,
        offset: usize,
    ) -> Option<zerus_client_core::desktop::service::CatalogWindow> {
        let inner = self.lock();
        let machine = if computer.is_empty() {
            inner
                .mirror
                .computers
                .get(computer)
                .and_then(|r| r.machine.as_ref())
                .and_then(|m| m.host.as_deref())
                .unwrap_or("this computer")
        } else {
            computer
        };
        if (!demand.machines.is_empty() && !demand.machines.iter().any(|m| m == machine))
            || demand
                .window
                .folder
                .as_ref()
                .is_some_and(|f| f.computer != computer)
        {
            return None;
        }
        let mut window = demand.window.clone();
        if machine
            .to_lowercase()
            .contains(&window.query.to_lowercase())
        {
            window.query.clear();
        }
        if !demand.projects.is_empty() {
            window.names = inner
                .grouping
                .window_names(&demand.projects, machine, offset);
            if window.names.is_empty() {
                return None;
            }
        }
        window.valid().then_some(window)
    }

    pub(crate) fn start_viewport(&self, rows: Vec<zerus_client_core::git::RowInterest>) {
        let rows: Vec<_> = rows.into_iter().take(48).filter(|r| r.valid()).collect();
        let mut inner = self.lock();
        inner.startup = rows.clone();
        inner.viewport = rows;
    }

    pub(crate) fn preferred_host(&self) -> Option<String> {
        self.lock().startup.first().map(|r| r.computer.clone())
    }

    pub(crate) fn set_viewport(&self, rows: Vec<zerus_client_core::git::RowInterest>) {
        if rows.len() <= 48 && rows.iter().all(|row| row.valid()) {
            self.lock().viewport = rows;
        }
    }

    pub(crate) fn preferred_keys(&self, computer: &str) -> Vec<String> {
        self.lock()
            .startup
            .iter()
            .filter(|row| row.computer == computer)
            .map(|row| row.key.clone())
            .collect()
    }

    pub fn approval_candidates(
        &self,
        cursor: &mut ApprovalCursor,
        limit: usize,
        eligible: impl Fn(&zerus_client_core::approvals::automatic::Candidate) -> bool,
    ) -> Vec<zerus_client_core::approvals::automatic::Candidate> {
        if limit == 0 {
            return Vec::new();
        }
        use std::ops::Bound::{Excluded, Unbounded};
        let inner = self.lock();
        let mut found: Vec<zerus_client_core::approvals::automatic::Candidate> = Vec::new();
        for _ in 0..512 {
            let Some((computer, rows)) = inner
                .mirror
                .computers
                .range(cursor.computer.clone()..)
                .next()
                .or_else(|| inner.mirror.computers.first_key_value())
            else {
                break;
            };
            if computer != &cursor.computer {
                cursor.computer = computer.clone();
                cursor.row = 0;
            }
            let machine = rows.machine.as_ref();
            if rows.status != Some(ComputerStatus::Live)
                || machine.is_none_or(|m| m.ok != Some(true) || m.machine_id.is_none())
                || cursor.row >= rows.order.len()
            {
                cursor.computer = inner
                    .mirror
                    .computers
                    .range::<String, _>((Excluded(computer), Unbounded))
                    .next()
                    .map_or_else(String::new, |(id, _)| id.clone());
                cursor.row = 0;
                continue;
            }
            let key = &rows.order[cursor.row];
            cursor.row += 1;
            let Some(row) = rows.rows.get(key) else {
                continue;
            };
            if let Some(mut target) =
                zerus_client_core::approvals::automatic::candidate(computer, row)
            {
                target.catalog_key = key.clone();
                target.machine_id = machine.unwrap().machine_id.clone().unwrap();
                if !found.iter().any(|old| old.key == target.key) && eligible(&target) {
                    found.push(target);
                    if found.len() >= limit.min(2) {
                        break;
                    }
                }
            }
        }
        found
    }

    pub fn approval_current(
        &self,
        target: &zerus_client_core::approvals::automatic::Candidate,
    ) -> bool {
        let inner = self.lock();
        inner
            .mirror
            .computers
            .get(&target.target.computer)
            .is_some_and(|rows| {
                rows.status == Some(ComputerStatus::Live)
                    && rows.machine.as_ref().is_some_and(|m| {
                        m.ok == Some(true) && m.machine_id.as_deref() == Some(&target.machine_id)
                    })
                    && rows.rows.get(&target.catalog_key).is_some_and(|row| {
                        zerus_client_core::approvals::automatic::same(target, row)
                    })
            })
    }
    pub fn poster(&self, computer: &str, key: &str, message: &str) -> Option<Arc<[u8]>> {
        self.lock()
            .coalescer
            .poster(&ComputerId::from(computer), key, message)
    }

    pub fn strip_posters(&self, computer: &ComputerId, key: &str, value: &mut Value) {
        self.lock().coalescer.strip_posters(computer, key, value);
    }
    pub(crate) fn downgrade(&self) -> WeakPump {
        WeakPump(
            Arc::downgrade(&self.0),
            #[cfg(test)]
            Arc::downgrade(&self.1),
        )
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0 .0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues one change and wakes a parked `take`.
    pub fn push(&self, change: Change) {
        let mut inner = self.lock();
        inner.publish(change);
        self.wake(inner);
    }

    pub(crate) fn startup_preview(&self, host: &str, sample: Vec<(String, ViewRow)>) {
        let mut inner = self.lock();
        if sample.is_empty() {
            inner.loading.remove(host);
            if let Some(rows) = inner.previews.remove(host) {
                for (key, _) in rows {
                    inner.coalescer.push(Change::Remove {
                        computer: ComputerId::from(host),
                        key,
                        reason: None,
                    });
                }
                self.wake(inner);
            }
            return;
        }
        if inner.previews.contains_key(host)
            || inner.mirror.computers.get(host).is_none_or(|rows| {
                !rows.rows.is_empty() || !matches!(rows.status, Some(ComputerStatus::Reconnecting { .. }))
            })
        {
            return;
        }
        for (key, row) in &sample {
            inner.coalescer.push(Change::Upsert {
                computer: ComputerId::from(host),
                key: key.clone(),
                row: row.clone(),
            });
        }
        inner.previews.insert(host.into(), sample.into_iter().collect());
        self.wake(inner);
    }

    /// Contiguous Watch pages may extend the empty computer's sample.
    /// Keep a fleet-wide cap in addition to the service's per-walk budget.
    /// Only regular upserts enter the mirror or start native observations.
    pub(crate) fn loading_rows(&self, host: &str, rows: Vec<(String, ViewRow)>) {
        let mut inner = self.lock();
        if rows.is_empty() || inner.mirror.computers.get(host).is_none_or(|current| {
            !current.rows.is_empty()
                || !matches!(current.status, Some(ComputerStatus::Reconnecting { .. }))
        }) {
            return;
        }
        let total: usize = inner.previews.values().map(BTreeMap::len).sum();
        let mut remaining = 4096usize.saturating_sub(total);
        for (key, row) in rows {
            let sample = inner.previews.entry(host.into()).or_default();
            if !sample.contains_key(&key) {
                if remaining == 0 || sample.len() >= 2048 {
                    break;
                }
                remaining -= 1;
            }
            sample.insert(key.clone(), row.clone());
            inner.loading.insert(host.into());
            inner.coalescer.push(Change::Upsert {
                computer: ComputerId::from(host),
                key,
                row,
            });
        }
        self.wake(inner);
    }

    pub(crate) fn reset_loading(&self, host: &str) {
        let loading = self.lock().loading.contains(host);
        if loading {
            self.startup_preview(host, Vec::new());
        }
    }

    pub(crate) fn notification_scope(
        &self,
        computer: &str,
        scope: crate::desktop_service::NotificationScope,
    ) {
        let mut inner = self.lock();
        let rows = inner.mirror.computers.entry(computer.into()).or_default();
        if rows.notification_scope.as_ref() != Some(&scope) {
            rows.notification_rows.clear();
            rows.notification_scope = Some(scope);
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn notification_index_len(&self, computer: &str) -> usize {
        self.lock()
            .mirror
            .computers
            .get(computer)
            .map_or(0, |rows| {
                rows.notification_rows
                    .values()
                    .flat_map(|conversations| conversations.values())
                    .map(BTreeSet::len)
                    .sum()
            })
    }

    #[cfg(test)]
    pub(crate) fn question_index_len(&self, computer: &str) -> usize {
        self.lock()
            .mirror
            .computers
            .get(computer)
            .map_or(0, |rows| {
                rows.question_rows
                    .values()
                    .flat_map(HashMap::values)
                    .flat_map(HashMap::values)
                    .map(BTreeSet::len)
                    .sum()
            })
    }

    pub(crate) fn apply_notification_preferences(
        &self,
        receipt: &crate::desktop_service::NotificationReceipt,
        target: &zerus_client_core::actions::Target,
        preferences: &Value,
    ) {
        let mut inner = self.lock();
        let Some(rows) = inner.mirror.computers.get_mut(&target.computer) else {
            return;
        };
        if rows.status != Some(ComputerStatus::Live)
            || rows.notification_scope.as_ref() != Some(&receipt.scope)
        {
            return;
        }
        let Some(row) = rows
            .rows
            .get(&receipt.key)
            .filter(|row| row.notify.cmd == receipt.provider)
        else {
            return;
        };
        let mut row = row.clone();
        if !zerus_client_core::notification_preferences::apply(&mut row, target, preferences) {
            return;
        }
        let key = receipt.key.clone();
        let change = Change::Upsert {
            computer: ComputerId::from(target.computer.as_str()),
            key,
            row,
        };
        inner.publish(change);
        self.wake(inner);
    }

    pub(crate) fn notification_receipt(
        &self,
        scope: crate::desktop_service::NotificationScope,
        target: &zerus_client_core::actions::Target,
    ) -> Option<crate::desktop_service::NotificationReceipt> {
        let inner = self.lock();
        let rows = inner.mirror.computers.get(&target.computer)?;
        if rows.status != Some(ComputerStatus::Live)
            || rows.notification_scope.as_ref() != Some(&scope)
        {
            return None;
        }
        let (key, row) = rows.rows.iter().find(|(_, row)| {
            row.shared_notifications
                && !row.notify.cmd.is_empty()
                && row.state != "archived"
                && row.name == target.name
                && row.run_id.as_deref() == Some(&target.run_id)
                && row.conversation_id.as_deref() == Some(&target.conversation_id)
        })?;
        Some(crate::desktop_service::NotificationReceipt {
            scope,
            key: key.clone(),
            provider: row.notify.cmd.clone(),
        })
    }

    /// Marks the pump dirty and wakes a parked `take`.
    fn wake(&self, mut inner: MutexGuard<'_, Inner>) {
        inner.dirty = true;
        drop(inner);
        self.0 .1.notify_all();
    }
}

impl Inner {
    /// Read current values, never a frozen copy. A delta delivered between
    /// pulls therefore cannot be overwritten by an older replayed value.
    fn fill_window(&mut self, mut budget: usize) {
        while budget > 0 {
            let Some(host) = self.replay.pop_front() else {
                break;
            };
            let Some(rows) = self.mirror.computers.get_mut(&host) else {
                continue;
            };
            let computer = ComputerId(host.clone());
            // The very first page never waits for ordering. Afterwards
            // cluster bounded runs of indices to avoid invalidating every
            // project's list layout in every frame.
            if rows.cluster.is_empty()
                && rows.replay.start > 0
                && rows.replay.len() > 256
                && self.grouping.can_cluster()
            {
                rows.cluster.extend(
                    rows.replay
                        .by_ref()
                        .take(zerus_client_core::swarm::grouping::WINDOW_KEYS),
                );
                self.grouping
                    .cluster(rows.cluster.make_contiguous(), &self.viewport, |i| {
                        (computer.clone(), rows.order[*i].clone())
                    });
            }
            for _ in 0..budget.min(128) {
                let Some(index) = rows.cluster.pop_front().or_else(|| rows.replay.next()) else {
                    break;
                };
                let key = &rows.order[index];
                if rows.promoted.remove(key) {
                    continue;
                }
                self.grouping.replay_row(&computer, key);
                self.coalescer.push(Change::Upsert {
                    computer: computer.clone(),
                    key: key.clone(),
                    row: rows.rows[key].clone(),
                });
                budget -= 1;
            }
            if !rows.replay.is_empty() || !rows.cluster.is_empty() {
                self.replay.push_back(host);
            }
        }
    }

    fn set_local_service_status(&mut self, status: ComputerStatus) {
        self.local_service_status = Some(status);
        self.local_catalog_delayed = status == ComputerStatus::Live;
        self.service_changed = true;
        self.coalescer.push(Change::Computer {
            computer: ComputerId::local(),
            status,
        });
    }

    fn catalog_online(&self, computer: &str) -> bool {
        self.mirror
            .computers
            .get(computer)
            .and_then(|rows| rows.status)
            .is_none_or(|status| {
                !matches!(
                    status,
                    ComputerStatus::Reconnecting { .. } | ComputerStatus::Ended
                )
            })
    }

    /// Apply receipt retention and native's optional question keep before
    /// either the tray tap or the webview sees an incoming row. The indexes
    /// name only service-scoped rows in this mirror.
    fn publish(&mut self, mut change: Change) {
        if !self.previews.is_empty() {
            match &change {
                Change::Upsert { computer, key, .. } | Change::Remove { computer, key, .. } => {
                    if let Some(sample) = self.previews.get_mut(&computer.0) {
                        sample.remove(key);
                        if sample.is_empty() {
                            self.previews.remove(&computer.0);
                            self.loading.remove(&computer.0);
                        }
                    }
                }
                Change::Replace { computer, .. } => {
                    self.previews.remove(&computer.0);
                    self.loading.remove(&computer.0);
                }
                _ => {}
            }
        }
        match &mut change {
            Change::Computer { computer, status }
                if computer.is_local()
                    && *status != ComputerStatus::Live
                    && self.local_service_status == Some(ComputerStatus::Live) =>
            {
                self.service_changed |= !self.local_catalog_delayed;
                self.local_catalog_delayed = true;
            }
            Change::Upsert { computer, row, .. } => {
                if let Some(rows) = self.mirror.computers.get_mut(&computer.0) {
                    rows.keep_notifications(row);
                    rows.keep_questions(row);
                }
            }
            Change::Replace {
                computer,
                rows: incoming,
            } => {
                if let Some(rows) = self.mirror.computers.get_mut(&computer.0) {
                    for (_, row) in incoming {
                        rows.keep_notifications(row);
                        rows.keep_questions(row);
                    }
                }
            }
            _ => {}
        }
        if let Some(tap) = &self.tap {
            tap(&change);
        }
        self.mirror.observe(&change);
        self.grouping.observe(&change);
        self.coalescer.push(change);
    }
}

impl Pump {
    /// Wakes a parked `take` without a change: a hub's view changed.
    pub fn poke(&self) {
        self.lock().dirty = true;
        self.0 .1.notify_all();
    }

    /// Hands every later change to `tap` as well.
    pub fn tap(&self, tap: Tap) {
        self.lock().tap = Some(tap);
    }

    #[cfg(test)]
    pub fn take(&self, park: Duration) -> Batch {
        self.take_with_clock(park, std::time::Instant::now)
    }

    #[cfg(test)]
    fn take_with_clock(&self, park: Duration, now: impl FnOnce() -> std::time::Instant) -> Batch {
        self.take_window(park, 512, now)
    }

    pub fn take_window(
        &self,
        park: Duration,
        limit: usize,
        now: impl FnOnce() -> std::time::Instant,
    ) -> Batch {
        let inner = self.lock();
        #[cfg(test)]
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (mut inner, _) = self
            .0
             .1
            .wait_timeout_while(inner, park, |inner| !inner.dirty)
            .unwrap_or_else(PoisonError::into_inner);
        let pending = inner.coalescer.pending_rows();
        inner.fill_window(limit.clamp(128, 1024).saturating_sub(pending));
        let Inner {
            coalescer,
            viewport,
            grouping,
            ..
        } = &mut *inner;
        let (mut batch, more) = coalescer.take_window(limit, viewport, grouping);
        inner.dirty = more || !inner.replay.is_empty();
        // The organization stays in Rust; the webview gets each row's project
        // and the headers (zerus-5wmh.31), only when they changed.
        batch.organizations.clear();
        let (groups, grouping) = if more {
            inner.grouping.take_window(&batch.upserts)
        } else {
            inner.grouping.take()
        };
        batch.groups = groups;
        batch.grouping = grouping;
        // Keep the walk's status in the native mirror for consumers that
        // require a fresh catalog. Local transport drives the window status.
        if let Some(status) = inner.local_service_status {
            if let Some(local) = batch
                .computers
                .iter_mut()
                .find(|row| row.computer.is_local())
            {
                local.status = status.name().into();
                local.attempt = status.attempt();
            }
        }
        if std::mem::take(&mut inner.service_changed) {
            batch.desktop_service = inner.service.as_ref().map(|cached| {
                let mut snapshot = cached.replay(now());
                snapshot.local_catalog_delayed = snapshot.connected && inner.local_catalog_delayed;
                snapshot
            });
        }
        batch
    }

    fn replay_previews(inner: &mut Inner) {
        for (host, sample) in &inner.previews {
            for (key, row) in sample {
                inner.coalescer.push(Change::Upsert {
                    computer: ComputerId(host.clone()),
                    key: key.clone(),
                    row: row.clone(),
                });
            }
        }
    }

    /// Only a new, empty webview may consume a mirror as insertions.
    pub fn replay_window(&self) {
        let mut inner = self.lock();
        let discarded = (inner.coalescer.detach_rows(), inner.grouping.start_window());
        inner.service_changed = inner.service.is_some();
        for change in inner.mirror.changes(false) {
            inner.coalescer.push(change);
        }
        Self::replay_previews(&mut inner);
        if let Some(status) = inner.local_service_status {
            inner.coalescer.push(Change::Computer {
                computer: ComputerId::local(),
                status,
            });
        }
        let Inner {
            mirror,
            coalescer,
            grouping,
            viewport,
            replay,
            ..
        } = &mut *inner;
        replay.clear();
        for (host, rows) in &mut mirror.computers {
            rows.replay = 0..rows.order.len();
            rows.cluster.clear();
            rows.promoted.clear();
            if !rows.replay.is_empty() {
                replay.push_back(host.clone());
            }
        }
        for interest in viewport {
            let Some(rows) = mirror.computers.get_mut(&interest.computer) else {
                continue;
            };
            let Some(row) = rows.rows.get(&interest.key) else {
                continue;
            };
            if !rows.promoted.insert(interest.key.clone()) {
                continue;
            }
            let computer = ComputerId(interest.computer.clone());
            grouping.replay_row(&computer, &interest.key);
            coalescer.push(Change::Upsert {
                computer,
                key: interest.key.clone(),
                row: row.clone(),
            });
        }
        self.wake(inner);
        drop(discarded);
    }

    /// Full replacement for existing consumers.
    pub fn resend(&self) {
        let mut inner = self.lock();
        inner.grouping.resend();
        inner.service_changed = inner.service.is_some();
        inner.replay.clear();
        let changes = inner.mirror.changes(true);
        for change in changes {
            inner.coalescer.push(change);
        }
        Self::replay_previews(&mut inner);
        if let Some(status) = inner.local_service_status {
            inner.coalescer.push(Change::Computer {
                computer: ComputerId::local(),
                status,
            });
        }
        self.wake(inner);
    }

    pub fn service(&self, snapshot: zerus_client_core::desktop::service::Snapshot) {
        self.service_at(snapshot, std::time::Instant::now());
    }

    fn service_at(
        &self,
        snapshot: zerus_client_core::desktop::service::Snapshot,
        received: std::time::Instant,
    ) {
        let mut inner = self.lock();
        if inner
            .service
            .as_ref()
            .is_some_and(|cached| cached.matches(&snapshot))
        {
            return;
        }
        if !snapshot.connected && inner.local_service_status == Some(ComputerStatus::Live) {
            inner.set_local_service_status(ComputerStatus::Reconnecting { attempt: 0 });
        }
        inner.service = Some(service::Cached::receive(
            snapshot,
            inner.service.as_ref(),
            received,
        ));
        inner.service_changed = true;
        self.wake(inner);
    }

    /// Only the checked subscription hello can bring the local window online.
    pub fn local_service_ready(&self) {
        let mut inner = self.lock();
        inner.set_local_service_status(ComputerStatus::Live);
        self.wake(inner);
    }

    /// Only a complete walk clears a notice. A healthy restaging keeps its prior state.
    pub fn local_catalog_current(&self) {
        let mut inner = self.lock();
        if inner.local_catalog_delayed {
            inner.local_catalog_delayed = false;
            inner.service_changed = true;
            self.wake(inner);
        }
    }

    /// Membership only: do not clone another complete row snapshot while
    /// bounded service pages flow through the existing mirror and coalescer.
    pub fn service_catalog_finish(&self, computer: &ComputerId, seen: impl Fn(&str) -> bool) {
        // Every real upsert already superseded its preview. Remove any
        // remaining sample keys before the source becomes live.
        self.startup_preview(&computer.0, Vec::new());
        let missing: Vec<String> = self
            .lock()
            .mirror
            .computers
            .get(&computer.0)
            .map(|rows| rows.rows.keys().filter(|key| !seen(key)).cloned().collect())
            .unwrap_or_default();
        for key in missing {
            self.push(Change::Remove {
                computer: computer.clone(),
                key,
                reason: None,
            });
        }
    }

    #[cfg(all(test, unix))]
    pub fn drain_service(
        &self,
        changes: Receiver<crate::desktop_service::Data>,
        observe: impl Fn(&Change) + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        self.drain_service_with_after(
            changes,
            move |change| {
                observe(change);
                false
            },
            || {},
        )
    }

    /// Service deliveries validate their scope before observing a change.
    /// Wake consumers only after admission and the mirror update have finished.
    pub fn drain_service_with_after(
        &self,
        changes: Receiver<crate::desktop_service::Data>,
        before: impl Fn(&Change) -> bool + Send + 'static,
        after: impl Fn() + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        let pump = self.clone();
        std::thread::Builder::new()
            .name("zerus-service-view".into())
            .spawn(move || {
                for data in changes {
                    let interested = std::cell::Cell::new(false);
                    let observe = |change: &Change| {
                        interested.set(before(change) || interested.get());
                    };
                    match data {
                        crate::desktop_service::Data::Change(change) => {
                            observe(&change);
                            pump.push(*change);
                        }
                        crate::desktop_service::Data::Catalog(delivery) => {
                            delivery.apply(&pump, &observe)
                        }
                        crate::desktop_service::Data::Detail(delivery) => {
                            delivery.apply(&pump, &observe)
                        }
                    }
                    if interested.get() {
                        after();
                    }
                }
            })
            .expect("the service view thread starts")
    }

    /// The organization the list shows; `revision` changes whenever it does.
    pub fn present(
        &self,
        organization: &Value,
        membership: Arc<BTreeMap<String, String>>,
        revision: u64,
        sync: SyncView,
    ) {
        let mut inner = self.lock();
        inner.grouping.present(organization, membership, revision);
        inner.grouping.set_sync(sync);
        self.wake(inner);
    }

    pub fn set_sync(&self, sync: SyncView) {
        let mut inner = self.lock();
        inner.grouping.set_sync(sync);
        self.wake(inner);
    }

    /// An edit the user made, applied to the list at once.
    pub fn edited(&self, intent: &Intent) {
        let mut inner = self.lock();
        inner.grouping.edited(intent);
        self.wake(inner);
    }

    pub fn set_default_project(&self, project: &str) -> Result<(), String> {
        let mut inner = self.lock();
        inner.grouping.set_default_project(project)?;
        self.wake(inner);
        Ok(())
    }

    pub fn set_collapsed(&self, project: &str, collapsed: bool) {
        let mut inner = self.lock();
        inner.grouping.set_collapsed(project, collapsed);
        self.wake(inner);
    }

    pub fn members_of(&self, project: &str) -> Vec<(String, String)> {
        self.lock().grouping.members_of(project)
    }

    pub fn default_project(&self) -> String {
        self.lock().grouping.default_project().to_owned()
    }

    pub fn take_renames(&self) -> Vec<(String, String)> {
        self.lock().grouping.take_renames()
    }

    pub fn take_layout(&self) -> Option<Vec<u8>> {
        self.lock().grouping.take_layout()
    }

    pub fn load_layout(&self, bytes: &[u8]) -> Result<(), &'static str> {
        let layout = Layout::try_from_json(bytes)?;
        let mut inner = self.lock();
        inner.grouping.replace_layout(layout);
        self.wake(inner);
        Ok(())
    }

    /// Read projection only, bound to the current local watch hello. A cached,
    /// polled or offline card cannot establish ownership of device-local data.
    pub fn local_windows_node(&self) -> Option<String> {
        let inner = self.lock();
        let rows = inner.mirror.computers.get("")?;
        let machine = rows.machine.as_ref()?;
        (rows.status == Some(ComputerStatus::Live)
            && machine.platform.as_deref() == Some("windows")
            && machine.ok == Some(true)
            && machine.local_sessions != Some(false))
        .then(|| machine.machine_id.clone())
        .flatten()
    }

    pub fn local_windows_projects(&self, organization: &Value, node: &str) -> Option<Value> {
        let inner = self.lock();
        let rows = inner.mirror.computers.get("")?;
        let machine = rows.machine.as_ref()?;
        if rows.status != Some(ComputerStatus::Live)
            || machine.platform.as_deref() != Some("windows")
            || machine.ok != Some(true)
            || machine.local_sessions == Some(false)
            || machine.machine_id.as_deref() != Some(node)
        {
            return None;
        }
        inner
            .grouping
            .local_windows_projects(organization, node)
            .ok()
    }

    /// Recheck the live node under the same lock as the local layout edit.
    /// No session grouping or shared catalog is rewritten.
    pub fn edit_local_windows_folder(
        &self,
        catalog: &Value,
        node: &str,
        host: &str,
        project: &str,
        change: &zerus_client_core::swarm::folder_edit::Change,
    ) -> Result<(), String> {
        let mut inner = self.lock();
        let rows = inner
            .mirror
            .computers
            .get("")
            .ok_or("Waiting for this computer's identity.")?;
        let machine = rows
            .machine
            .as_ref()
            .ok_or("Waiting for this computer's identity.")?;
        if rows.status != Some(ComputerStatus::Live)
            || machine.platform.as_deref() != Some("windows")
            || machine.ok != Some(true)
            || machine.local_sessions == Some(false)
            || machine.host.as_deref() != Some(host)
            || machine.machine_id.as_deref() != Some(node)
        {
            return Err("The selected computer changed. Select it again.".into());
        }
        inner
            .grouping
            .edit_local_windows_folder(catalog, node, project, change)
    }

    pub fn take_runs(&self) -> Option<zerus_client_core::swarm::runs::Snapshot> {
        self.lock().grouping.take_runs()
    }

    /// Called by the organization worker, never the main thread. Decode
    /// before taking the pump lock; rows may already have arrived.
    pub fn load_runs(
        &self,
        bytes: &[u8],
    ) -> Result<(), zerus_client_core::swarm::runs::DecodeError> {
        let runs = zerus_client_core::swarm::runs::Runs::from_json(bytes)?;
        let mut inner = self.lock();
        inner.grouping.replace_runs(runs);
        self.wake(inner);
        Ok(())
    }

    pub fn acknowledge_rename(&self, from: &str, to: &str) {
        let mut inner = self.lock();
        inner.grouping.acknowledge_rename(from, to);
        self.wake(inner);
    }

    pub fn runs_seeded(&self) -> bool {
        self.lock().grouping.runs_seeded()
    }

    pub fn presentation_seeded(&self) -> Result<bool, &'static str> {
        self.lock().grouping.presentation_seeded()
    }

    pub fn windows_folders_import_layout(&self) -> Result<Option<Layout>, &'static str> {
        self.lock().grouping.windows_folders_import_layout()
    }

    pub fn seed_windows_folders(
        &self,
        seed: zerus_client_core::swarm::layout::WindowsFoldersSeed,
        context: &zerus_client_core::swarm::layout::WindowsFoldersContext<'_>,
    ) -> Result<bool, &'static str> {
        let mut inner = self.lock();
        let changed = inner.grouping.seed_windows_folders(seed, context)?;
        if changed {
            self.wake(inner);
        }
        Ok(changed)
    }

    /// Only the worker reads Qt; merge against the current Next values under
    /// the pump lock and let the existing layout writer checkpoint the result.
    pub fn seed_presentation(
        &self,
        seed: zerus_client_core::swarm::layout::PresentationSeed,
    ) -> Result<(), &'static str> {
        let mut inner = self.lock();
        inner.grouping.seed_presentation(seed)?;
        self.wake(inner);
        Ok(())
    }

    /// Qt was read and parsed on the seed worker; merge only its bounded
    /// run memory, without replacing layout changes made during that read.
    pub fn seed_runs(&self, groups: &serde_json::Map<String, Value>) {
        let mut inner = self.lock();
        inner.grouping.seed_runs(groups);
        self.wake(inner);
    }

    /// Read-only project membership for a bounded public-content reply. Search
    /// never admits new identities to the mutation/placement page cache.
    pub fn place_search_archives(
        &self,
        computer: &ComputerId,
        hits: &mut [zerus_client_core::content_search::Hit],
    ) -> Result<(), String> {
        if hits.len() > zerus_client_core::content_search::MAX_HITS {
            return Err("Invalid search response".into());
        }
        let inner = self.lock();
        let machine = computer
            .alias()
            .map(str::to_owned)
            .or_else(|| {
                inner
                    .mirror
                    .computers
                    .get(&computer.0)?
                    .machine
                    .as_ref()?
                    .host
                    .clone()
            })
            .unwrap_or_default();
        for hit in hits.iter_mut().filter(|hit| !hit.archive_id.is_empty()) {
            hit.group = inner.grouping.archive_project(&ArchivedRow {
                computer: computer.clone(),
                key: format!("archive:{}", hit.archive_id),
                machine: machine.clone(),
                archive_id: hit.archive_id.clone(),
                run_id: hit.run_id.clone(),
            });
        }
        Ok(())
    }

    /// One checked archive page, resolved against one organization snapshot.
    /// The local host comes from hello/meta even when its live list is empty;
    /// a peer always uses its configured alias (as live catalog rows do).
    pub fn place_archived(
        &self,
        computer: &ComputerId,
        request: u64,
        generation: u64,
        rows: &mut [ViewRow],
    ) -> Result<Vec<GroupOut>, &'static str> {
        if rows.len() > zerus_client_core::reads::ARCHIVE_PAGE_ROWS {
            return Err(zerus_client_core::reads::ARCHIVE_PAGE_INVALID);
        }
        let mut inner = self.lock();
        if !inner
            .mirror
            .computers
            .get(&computer.0)
            .is_some_and(|source| {
                source.status != Some(ComputerStatus::Ended)
                    && source.archive_generation == generation
            })
        {
            return Err("superseded");
        }
        let machine = computer
            .alias()
            .map(str::to_owned)
            .or_else(|| {
                inner
                    .mirror
                    .computers
                    .get(&computer.0)?
                    .machine
                    .as_ref()?
                    .host
                    .clone()
            })
            .filter(|machine| !machine.is_empty());
        if !rows.is_empty() && machine.is_none() {
            return Err(zerus_client_core::reads::ARCHIVE_IDENTITY_INVALID);
        }
        let machine = machine.unwrap_or_default();
        let identities: Vec<_> = rows
            .iter_mut()
            .map(|row| {
                let id = row
                    .archive_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .ok_or(zerus_client_core::reads::ARCHIVE_IDENTITY_INVALID)?;
                row.machine.clone_from(&machine);
                Ok(ArchivedRow {
                    computer: computer.clone(),
                    key: format!("archive:{id}"),
                    machine: machine.clone(),
                    archive_id: id.to_owned(),
                    run_id: row.run_id.clone().unwrap_or_default(),
                })
            })
            .collect::<Result<_, &'static str>>()?;
        let out = inner
            .grouping
            .retain_archive_page(computer, request, &identities)
            .ok_or("superseded")?;
        self.wake(inner);
        Ok(out)
    }

    /// Pin the source before archive I/O; an ended/restarted source invalidates it.
    pub fn archive_generation(&self, computer: &ComputerId) -> u64 {
        self.lock()
            .mirror
            .computers
            .get(&computer.0)
            .map_or(0, |rows| rows.archive_generation)
    }

    /// Reset loaded placement identities without conflating it with hiding Archive.
    pub fn reset_archive_pages(&self, through: u64) {
        let mut inner = self.lock();
        inner.grouping.reset_archive_pages(through);
        self.wake(inner);
    }

    /// A computer's machine card, once its listing named one.
    pub fn machine(&self, computer: &ComputerId) -> Option<MachineMeta> {
        self.lock()
            .mirror
            .computers
            .get(&computer.0)
            .and_then(|rows| rows.machine.clone())
    }

    /// One coherent current card observation; reconnecting cards remain data
    /// for presentation but cannot establish native action currentness.
    pub(crate) fn live_machine(&self, computer: &ComputerId) -> Option<MachineMeta> {
        let inner = self.lock();
        let rows = inner.mirror.computers.get(&computer.0)?;
        if rows.status != Some(ComputerStatus::Live) {
            return None;
        }
        rows.machine.clone()
    }

    /// The fleet as the screens see it: every computer whose status has not
    /// ended, this computer first (the mirror is keyed by the id's string,
    /// and "" sorts first), with its machine card's host, platform and the
    /// control-console fields. Without a card a computer keeps local sessions.
    pub fn fleet(&self) -> Vec<FleetEntry> {
        let inner = self.lock();
        inner
            .mirror
            .computers
            .iter()
            .filter_map(|(computer, rows)| {
                let status = rows.status?;
                if status == ComputerStatus::Ended {
                    return None;
                }
                let machine = rows.machine.as_ref();
                Some(FleetEntry {
                    computer: ComputerId(computer.clone()),
                    status: status.name().to_owned(),
                    attempt: status.attempt(),
                    local_sessions: machine.and_then(|m| m.local_sessions).unwrap_or(true),
                    local_host: machine.is_some_and(|m| m.local_host.is_some()),
                    host: machine.and_then(|m| m.host.clone()),
                    platform: machine.and_then(|m| m.platform.clone()),
                })
            })
            .collect()
    }

    /// Only compact native Git routing facts, never a clone of child/details data.
    pub(crate) fn git_scope(&self, computer: &str, key: &str) -> Option<GitScope> {
        let inner = self.lock();
        let row = inner.mirror.computers.get(computer)?.rows.get(key)?;
        Some(GitScope {
            source: row.catalog_source.clone(),
            path: zerus_client_core::git::path(row)?.to_owned(),
        })
    }

    /// The last-known row of `(computer, catalog key)`.
    pub fn row(&self, computer: &str, key: &str) -> Option<ViewRow> {
        self.lock()
            .mirror
            .computers
            .get(computer)?
            .rows
            .get(key)
            .cloned()
    }

    /// The listed durable session ID of the computer's row for `run`, its
    /// catalog key `run:<id>`, without copying the row (zerus-ucck P1c).
    pub fn run_session_id(&self, computer: &str, run: &str) -> Option<String> {
        if run.is_empty() {
            return None;
        }
        let inner = self.lock();
        let row = inner
            .mirror
            .computers
            .get(computer)?
            .rows
            .get(&zerus_watch_protocol::key_for(Some(run), ""))?;
        (row.run_id.as_deref() == Some(run))
            .then(|| row.session_id.clone())
            .flatten()
    }

    /// The computer's live row of that name (a session that started a new
    /// run has a new catalog key). A scan of one computer's rows, only when
    /// the key is gone.
    pub fn row_named(&self, computer: &str, name: &str) -> Option<ViewRow> {
        self.lock()
            .mirror
            .computers
            .get(computer)?
            .rows
            .values()
            .find(|row| row.name == name && row.state != "archived")
            .cloned()
    }

    /// A current live row for one launch, using the catalog's bounded
    /// per-computer index rather than scanning the fleet for every creation.
    pub fn row_for_launch(&self, computer: &str, launch: &str) -> Option<ViewRow> {
        let inner = self.lock();
        let rows = inner.mirror.computers.get(computer)?;
        rows.rows.get(rows.launches.get(launch)?).cloned()
    }

    /// Only a live watch source can replace creation's poll. Inspect at most
    /// the supplied launch IDs under one catalog lock; legacy listings keep
    /// polling even when they contain a nonempty ended-launch list.
    pub fn launch_bindings(
        &self,
        computer: &str,
        launches: &[String],
    ) -> Option<zerus_client_core::creation::BindingListing> {
        let inner = self.lock();
        let rows = inner.mirror.computers.get(computer)?;
        if rows.status != Some(ComputerStatus::Live) {
            return None;
        }
        let machine = rows.machine.as_ref()?;
        let ended_launches = machine.ended_launches.clone()?;
        let sessions = launches
            .iter()
            .filter_map(|launch| rows.rows.get(rows.launches.get(launch)?))
            .map(|row| zerus_client_core::creation::BindingSession {
                launch_id: row.launch_id.clone().unwrap_or_default(),
                cmd: row.notify.cmd.clone(),
                name: row.name.clone(),
                state: row.state.clone(),
            })
            .collect();
        Some(zerus_client_core::creation::BindingListing {
            online: machine.ok == Some(true),
            sessions,
            ended_launches,
        })
    }

    /// Whether the catalog source passes the native online check.
    pub fn online(&self, computer: &str) -> bool {
        self.lock().catalog_online(computer)
    }

    /// Composer connectivity. Its native run and delivery checks are separate.
    pub fn composer_online(&self, computer: &str) -> bool {
        let inner = self.lock();
        if computer.is_empty() {
            if let Some(status) = inner.local_service_status {
                return status == ComputerStatus::Live;
            }
        }
        inner.catalog_online(computer)
    }

    /// The local transport can already be live while the roster is staging.
    pub(crate) fn loading_local_catalog(&self) -> bool {
        let inner = self.lock();
        let local = inner.mirror.computers.get("");
        if local.is_some_and(|rows| !rows.rows.is_empty()) {
            return false;
        }
        match &inner.service {
            Some(service) => inner.local_catalog_delayed && service.fleet_ready(),
            None => local.is_some_and(|rows| rows.status == Some(ComputerStatus::Probing)),
        }
    }

    /// Whether the native catalog source is Live.
    pub fn live(&self, computer: &str) -> bool {
        self.lock()
            .mirror
            .computers
            .get(computer)
            .and_then(|rows| rows.status)
            == Some(ComputerStatus::Live)
    }

    /// Drains a change sink on its own thread until every sender is gone,
    /// running `observe` on each change just before it is queued.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Retained for observers that need only the pre-push callback"
        )
    )]
    pub fn drain_with(
        &self,
        changes: Receiver<Change>,
        observe: impl Fn(&Change) + Send + 'static,
    ) {
        let pump = self.clone();
        std::thread::Builder::new()
            .name("zerus-client-pump".into())
            .spawn(move || {
                for change in changes {
                    observe(&change);
                    pump.push(change);
                }
            })
            .expect("the pump thread starts");
    }
    /// Runs the existing observer before queuing, then signals an interested
    /// consumer after the mirror is current. Neither callback holds the pump
    /// lock, and the change is moved without copying its rows.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "Preserved unaccounted callback adapter")
    )]
    pub fn drain_with_after(
        &self,
        changes: Receiver<Change>,
        before: impl Fn(&Change) -> bool + Send + 'static,
        after: impl Fn() + Send + 'static,
    ) {
        self.drain_after(changes, before, after, None);
    }
    /// Retains the source group through EOF, queued changes and both actual
    /// observer callbacks. No queue, poller or row copy is added.
    pub fn drain_accounted(
        &self,
        changes: Receiver<Change>,
        before: impl Fn(&Change) -> bool + Send + 'static,
        after: impl Fn() + Send + 'static,
        resources: Arc<dyn Send + Sync>,
    ) {
        self.drain_after(changes, before, after, Some(resources));
    }
    fn drain_after(
        &self,
        changes: Receiver<Change>,
        before: impl Fn(&Change) -> bool + Send + 'static,
        after: impl Fn() + Send + 'static,
        resources: Option<Arc<dyn Send + Sync>>,
    ) {
        let pump = self.clone();
        std::thread::Builder::new()
            .name("zerus-client-pump".into())
            .spawn(move || {
                let _resources = resources;
                for change in changes {
                    let interested = before(&change);
                    pump.push(change);
                    if interested {
                        after();
                    }
                }
            })
            .expect("the pump thread starts");
    }
}

/// The last-known rows (in arrival order), status and machine card of every
/// computer.
#[derive(Default)]
struct Mirror {
    /// Keyed by the computer id's string, so the core's id type needs no traits.
    computers: BTreeMap<String, Rows>,
}

type NotificationRows = HashMap<String, HashMap<String, BTreeSet<(Reverse<i64>, String)>>>;
/// Session name -> archive -> conversation -> keys, in native key order.
type QuestionRows = HashMap<String, HashMap<String, HashMap<String, BTreeSet<String>>>>;

#[derive(Default)]
struct Rows {
    archive_generation: u64,
    status: Option<ComputerStatus>,
    /// The latest restart schedule, replayed after the status; an `ended`
    /// status drops it.
    retry: zerus_client_core::Retry,
    /// The latest card data; an `ended` status drops it.
    machine: Option<MachineMeta>,
    order: Vec<String>,
    replay: std::ops::Range<usize>,
    cluster: VecDeque<usize>,
    promoted: BTreeSet<String>,
    rows: HashMap<String, ViewRow>,
    launches: HashMap<String, String>,
    notification_scope: Option<crate::desktop_service::NotificationScope>,
    /// Provider/conversation -> highest revision, then native key order.
    /// At most one key per current mirror row; no row or payload copies.
    notification_rows: NotificationRows,
    /// Service-scoped rows with a known optional question count, for the
    /// keep native mode applies per frame (zerus-tsdc). It follows the rows,
    /// not the scope: native keeps a count across a reconnect's snapshot.
    /// At most one key per current mirror row; no row or payload copies.
    question_rows: QuestionRows,
}

impl Rows {
    fn keep_notifications(&self, row: &mut ViewRow) {
        let Some((_, key)) = self
            .notification_rows
            .get(&row.notify.cmd)
            .and_then(|conversations| {
                conversations.get(row.conversation_id.as_deref().unwrap_or(""))
            })
            .and_then(|keys| keys.first())
        else {
            return;
        };
        if let Some(previous) = self.rows.get(key) {
            zerus_client_core::notification_preferences::keep(previous, row);
        }
    }

    /// Native `Before::keep_questions`: an incoming row whose question index
    /// is incomplete keeps the count and IDs of the first current row (in key
    /// order) of its session, archive and conversation with a known count.
    fn keep_questions(&self, row: &mut ViewRow) {
        use zerus_client_core::optional_questions::{archive, conversation, keep, unknown};
        if self.notification_scope.is_none() || !unknown(row) {
            return;
        }
        let Some(key) = self
            .question_rows
            .get(&row.name)
            .and_then(|archives| archives.get(archive(row)))
            .and_then(|conversations| conversations.get(conversation(row)))
            .and_then(BTreeSet::first)
        else {
            return;
        };
        if let Some(previous) = self.rows.get(key) {
            keep(previous, row);
        }
    }

    fn forget_questions(&mut self, key: &str, row: &ViewRow) {
        use zerus_client_core::optional_questions::{archive, conversation};
        let Some(archives) = self.question_rows.get_mut(&row.name) else {
            return;
        };
        if let Some(conversations) = archives.get_mut(archive(row)) {
            if let Some(keys) = conversations.get_mut(conversation(row)) {
                keys.remove(key);
                if keys.is_empty() {
                    conversations.remove(conversation(row));
                }
            }
            if conversations.is_empty() {
                archives.remove(archive(row));
            }
        }
        if archives.is_empty() {
            self.question_rows.remove(&row.name);
        }
    }

    fn forget_notifications(&mut self, key: &str, row: &ViewRow) {
        let Some(conversation) = row.conversation_id.as_deref() else {
            return;
        };
        if let Some(conversations) = self.notification_rows.get_mut(&row.notify.cmd) {
            if let Some(keys) = conversations.get_mut(conversation) {
                keys.remove(&(
                    Reverse(row.notification_revision.unwrap_or(-1)),
                    key.to_owned(),
                ));
                if keys.is_empty() {
                    conversations.remove(conversation);
                }
            }
            if conversations.is_empty() {
                self.notification_rows.remove(&row.notify.cmd);
            }
        }
    }

    fn forget_launch(&mut self, key: &str, row: &ViewRow) {
        if let Some(launch) = &row.launch_id {
            if self
                .launches
                .get(launch)
                .is_some_and(|indexed| indexed == key)
            {
                self.launches.remove(launch);
            }
        }
    }

    fn upsert(&mut self, key: &str, row: &ViewRow) {
        if let Some(previous) = self.rows.insert(key.to_owned(), row.clone()) {
            self.forget_launch(key, &previous);
            self.forget_notifications(key, &previous);
            self.forget_questions(key, &previous);
        } else {
            self.order.push(key.to_owned());
        }
        if self.notification_scope.is_some() && zerus_client_core::optional_questions::known(row) {
            use zerus_client_core::optional_questions::{archive, conversation};
            self.question_rows
                .entry(row.name.clone())
                .or_default()
                .entry(archive(row).to_owned())
                .or_default()
                .entry(conversation(row).to_owned())
                .or_default()
                .insert(key.to_owned());
        }
        if self.notification_scope.is_some() && row.notify.preferences.is_some() {
            if let Some(conversation) = row.conversation_id.as_deref().filter(|c| !c.is_empty()) {
                self.notification_rows
                    .entry(row.notify.cmd.clone())
                    .or_default()
                    .entry(conversation.into())
                    .or_default()
                    .insert((Reverse(row.notification_revision.unwrap_or(-1)), key.into()));
            }
        }
        if row.state != "archived" {
            if let Some(launch) = row.launch_id.as_ref().filter(|launch| !launch.is_empty()) {
                self.launches.insert(launch.clone(), key.into());
            }
        }
    }

    fn remove(&mut self, key: &str) {
        if let Some(row) = self.rows.remove(key) {
            self.forget_launch(key, &row);
            self.forget_notifications(key, &row);
            self.forget_questions(key, &row);
            self.promoted.remove(key);
            if let Some(at) = self.order.iter().position(|known| known == key) {
                self.order.remove(at);
                self.cluster.retain_mut(|i| {
                    if *i == at {
                        return false;
                    }
                    if *i > at {
                        *i -= 1;
                    }
                    true
                });
                if at < self.replay.start {
                    self.replay.start -= 1;
                }
                if at < self.replay.end {
                    self.replay.end -= 1;
                }
            }
        }
    }
}

impl Mirror {
    fn observe(&mut self, change: &Change) {
        match change {
            Change::Upsert { computer, key, row } => self
                .computers
                .entry(computer.0.clone())
                .or_default()
                .upsert(key, row),
            Change::Remove { computer, key, .. } => {
                if let Some(rows) = self.computers.get_mut(&computer.0) {
                    rows.remove(key);
                }
            }
            Change::Replace { computer, rows } => {
                let entry = self.computers.entry(computer.0.clone()).or_default();
                entry.order.clear();
                entry.replay = 0..0;
                entry.cluster.clear();
                entry.promoted.clear();
                entry.rows.clear();
                entry.launches.clear();
                entry.notification_rows.clear();
                entry.question_rows.clear();
                for (key, row) in rows {
                    entry.upsert(key, row);
                }
            }
            Change::Computer { computer, status } => {
                let entry = self.computers.entry(computer.0.clone()).or_default();
                entry.status = Some(*status);
                if *status == ComputerStatus::Ended {
                    entry.notification_scope = None;
                    entry.notification_rows.clear();
                    entry.archive_generation = entry.archive_generation.saturating_add(1);
                    entry.machine = None;
                    entry.retry = zerus_client_core::Retry::Idle;
                }
            }
            Change::Retry { computer, retry } => {
                self.computers.entry(computer.0.clone()).or_default().retry = *retry;
            }
            Change::Machine { computer, machine } => {
                self.computers
                    .entry(computer.0.clone())
                    .or_default()
                    .machine = Some(machine.clone())
            }
            Change::Organization { .. }
            | Change::Activity { .. }
            | Change::Processes { .. }
            | Change::Tasks { .. }
            | Change::Teams { .. }
            | Change::Git { .. } => {}
        }
    }

    fn changes(&self, include_rows: bool) -> Vec<Change> {
        let mut out = Vec::new();
        for (computer, rows) in &self.computers {
            if let Some(status) = &rows.status {
                out.push(Change::Computer {
                    computer: ComputerId(computer.clone()),
                    status: *status,
                });
            }
            if rows.retry != zerus_client_core::Retry::Idle {
                out.push(Change::Retry {
                    computer: ComputerId(computer.clone()),
                    retry: rows.retry,
                });
            }
            if let Some(machine) = &rows.machine {
                out.push(Change::Machine {
                    computer: ComputerId(computer.clone()),
                    machine: machine.clone(),
                });
            }
            if !include_rows {
                continue;
            }
            let list = rows
                .order
                .iter()
                .filter_map(|key| rows.rows.get(key).map(|row| (key.clone(), row.clone())))
                .collect();
            out.push(Change::Replace {
                computer: ComputerId(computer.clone()),
                rows: list,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use zerus_client_core::OrganizationUpdate;

    fn row(name: &str) -> ViewRow {
        ViewRow {
            name: name.into(),
            ..ViewRow::default()
        }
    }

    fn upsert(key: &str, name: &str) -> Change {
        Change::Upsert {
            computer: ComputerId(String::new()),
            key: key.into(),
            row: row(name),
        }
    }

    fn waiting_service(
        incarnation: u64,
        serial: u64,
        remaining: u64,
    ) -> zerus_client_core::desktop::service::Snapshot {
        serde_json::from_value(serde_json::json!({
            "connected":true,"epoch":"fixture","generation":1,"background":{},"attention_counts":null,
            "automatic_approvals":false,"details_available":true,"code":"",
            "fleet_computers":[{"id":"studio","status":"reconnecting","attempt":2,"incarnation":incarnation,
                "retry":{"phase":"waiting","serial":serial,"attempt":2,"delay_ms":10000,"remaining_ms":remaining}}]
        })).unwrap()
    }

    #[test]
    fn preview_requires_a_loading_local_source_and_an_empty_mirror() {
        let pump = Pump::default();
        assert!(!pump.loading_local_catalog());
        pump.push(Change::Computer { computer: ComputerId::local(), status: ComputerStatus::Probing });
        assert!(pump.loading_local_catalog());
        pump.push(upsert("row", "codex/example/a"));
        assert!(!pump.loading_local_catalog());

        let service = Pump::default();
        service.local_service_ready();
        let mut snapshot = waiting_service(1, 1, 0);
        service.service(snapshot.clone());
        assert!(!service.loading_local_catalog());
        snapshot.background.entry("fleet".into()).or_default().ready = true;
        service.service(snapshot);
        assert!(service.loading_local_catalog());
        service.local_catalog_current();
        assert!(!service.loading_local_catalog());
    }

    fn service_remaining(pump: &Pump, at: Instant) -> u64 {
        pump.take_with_clock(Duration::ZERO, || at)
            .desktop_service
            .unwrap()
            .fleet_computers
            .unwrap()[0]
            .retry
            .as_ref()
            .unwrap()
            .remaining_ms
            .unwrap()
    }

    #[test]
    fn service_reconnect_replay_ages_after_a_webview_reload() {
        let pump = Pump::default();
        let arrived = Instant::now();
        pump.service_at(waiting_service(7, 3, 5000), arrived);
        assert_eq!(service_remaining(&pump, arrived), 5000);
        // The new webview has no previous performance.now() anchor. Its replay
        // must already exclude time spent in the native cache.
        pump.resend();
        assert_eq!(
            service_remaining(&pump, arrived + Duration::from_secs(3)),
            2000
        );
        pump.resend();
        assert_eq!(
            service_remaining(&pump, arrived + Duration::from_secs(8)),
            0
        );
    }

    #[test]
    fn service_reconnect_later_frames_only_shorten_the_same_wait() {
        let pump = Pump::default();
        let arrived = Instant::now();
        let first = waiting_service(7, 3, 5000);
        pump.service_at(first.clone(), arrived);
        assert_eq!(service_remaining(&pump, arrived), 5000);
        // Republishing an unrelated field cannot give the cached wait a new receipt time.
        let mut unrelated = first;
        unrelated.code = "unrelated_status".into();
        pump.service_at(unrelated, arrived + Duration::from_secs(2));
        assert_eq!(
            service_remaining(&pump, arrived + Duration::from_secs(3)),
            2000
        );
        let later = arrived + Duration::from_secs(3);
        pump.service_at(waiting_service(7, 3, 4000), later);
        assert_eq!(service_remaining(&pump, later), 2000);
        pump.service_at(waiting_service(7, 3, 500), later);
        assert_eq!(service_remaining(&pump, later), 500);
        let expired = later + Duration::from_millis(500);
        pump.resend();
        assert_eq!(service_remaining(&pump, expired), 0);
        // A new wait or supervisor gets its own receipt.
        pump.service_at(waiting_service(7, 4, 4000), expired);
        assert_eq!(service_remaining(&pump, expired), 4000);
        pump.service_at(waiting_service(8, 4, 6000), expired);
        assert_eq!(service_remaining(&pump, expired), 6000);
    }

    #[test]
    fn the_tap_sees_every_change() {
        let pump = Pump::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        pump.tap(Box::new(move |change: &Change| {
            let _ = sender.send(change.computer().clone());
        }));
        pump.push(Change::Computer {
            computer: ComputerId::from("mac"),
            status: ComputerStatus::Live,
        });
        assert_eq!(receiver.try_recv(), Ok(ComputerId::from("mac")));
    }

    #[test]
    fn accounted_consumer_retains_eof_and_queued_changes_through_both_callbacks() {
        use zerus_client_core::desktop::drain::{Gate, Observation, Role};
        let pump = Pump::default();
        let gate = Gate::new(1).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (entered, events) = std::sync::mpsc::channel();
        let after_entered = entered.clone();
        let (resume_before, before) = std::sync::mpsc::channel();
        let (resume_after, after) = std::sync::mpsc::channel();
        pump.drain_accounted(
            rx,
            move |_| {
                entered.send("before").unwrap();
                before.recv_timeout(Duration::from_secs(3)).unwrap();
                true
            },
            move || {
                after_entered.send("after").unwrap();
                after.recv_timeout(Duration::from_secs(3)).unwrap();
            },
            Arc::new(gate.admit(Role::Fleet).unwrap()),
        );
        let closed = gate.close();
        tx.send(upsert("run:a", "codex/example/a")).unwrap();
        tx.send(upsert("run:b", "codex/example/b")).unwrap();
        drop(tx);
        for key in ["run:a", "run:b"] {
            assert_eq!(
                events.recv_timeout(Duration::from_secs(3)).unwrap(),
                "before"
            );
            assert!(pump.row("", key).is_none());
            assert_eq!(closed.wait_until(Instant::now()), Observation::Pending);
            resume_before.send(()).unwrap();
            assert_eq!(
                events.recv_timeout(Duration::from_secs(3)).unwrap(),
                "after"
            );
            assert!(pump.row("", key).is_some());
            assert_eq!(closed.wait_until(Instant::now()), Observation::Pending);
            resume_after.send(()).unwrap();
        }
        assert_eq!(
            closed.wait_until(Instant::now() + Duration::from_secs(3)),
            Observation::Idle
        );
    }

    #[test]
    fn rows_are_looked_up_by_key_and_name() {
        let pump = Pump::default();
        pump.push(upsert("run:a", "claude/p/a"));
        pump.push(Change::Computer {
            computer: ComputerId(String::new()),
            status: ComputerStatus::Live,
        });
        pump.push(Change::Computer {
            computer: ComputerId("studio".into()),
            status: ComputerStatus::Reconnecting { attempt: 1 },
        });
        let _ = pump.take(PARK);
        assert_eq!(pump.row("", "run:a").unwrap().name, "claude/p/a");
        assert_eq!(pump.row_named("", "claude/p/a").unwrap().name, "claude/p/a");
        assert!(pump.online(""));
        assert!(!pump.online("studio"));
        assert!(
            pump.online("unknown"),
            "as the frontend reads it: only reconnecting or ended is offline"
        );
    }

    #[test]
    fn a_consumed_after_wake_reads_the_applied_mirror() {
        let pump = Pump::default();
        let reader = pump.clone();
        let (changes, input) = std::sync::mpsc::channel();
        let (wake, wakes) = std::sync::mpsc::sync_channel(1);
        let (consumed, consumes) = std::sync::mpsc::sync_channel(1);
        let (seen, snapshots) = std::sync::mpsc::channel();
        let consumer = std::thread::spawn(move || {
            while wakes.recv().is_ok() {
                seen.send(reader.row("", "run:a")).unwrap();
                consumed.send(()).unwrap();
            }
        });
        pump.drain_with_after(
            input,
            |change| matches!(change, Change::Upsert { .. } | Change::Remove { .. }),
            move || {
                wake.send(()).unwrap();
                // Only this test callback waits: force consumption before the
                // drain proceeds, so an early wake fails deterministically.
                consumes.recv_timeout(Duration::from_secs(2)).unwrap();
            },
        );
        changes
            .send(Change::Upsert {
                computer: ComputerId::local(),
                key: "run:a".into(),
                row: row("codex/p/a"),
            })
            .unwrap();
        changes
            .send(Change::Machine {
                computer: ComputerId::local(),
                machine: MachineMeta::default(),
            })
            .unwrap();
        changes
            .send(Change::Remove {
                computer: ComputerId::local(),
                key: "run:a".into(),
                reason: None,
            })
            .unwrap();
        let first = snapshots.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = snapshots.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(changes);
        consumer.join().unwrap();
        assert_eq!(first.unwrap().name, "codex/p/a");
        assert!(second.is_none(), "the remove is current too");
        assert!(
            snapshots.try_recv().is_err(),
            "uninterested changes do not wake"
        );
    }

    #[test]
    fn launch_lookup_tracks_upserts_replacements_removals_and_computers() {
        let pump = Pump::default();
        let mut launched = row("codex/p/tag");
        launched.launch_id = Some("old".into());
        let push = |computer: &str, key: &str, row: ViewRow| {
            pump.push(Change::Upsert {
                computer: ComputerId(computer.into()),
                key: key.into(),
                row,
            })
        };
        push("", "run:a", launched.clone());
        push("studio", "run:a", launched.clone());
        assert!(pump.row_for_launch("", "old").is_some());
        launched.launch_id = Some("new".into());
        push("", "run:a", launched.clone());
        assert!(pump.row_for_launch("", "old").is_none());
        assert!(pump.row_for_launch("studio", "old").is_some());
        assert!(pump.row_for_launch("", "new").is_some());
        launched.state = "archived".into();
        push("", "run:a", launched);
        assert!(pump.row_for_launch("", "new").is_none());
        pump.push(Change::Replace {
            computer: ComputerId("studio".into()),
            rows: Vec::new(),
        });
        assert!(pump.row_for_launch("studio", "old").is_none());
        assert!(
            pump.lock().mirror.computers["studio"].launches.is_empty(),
            "a replacement cannot retain historical launch keys"
        );
        let mut launched = row("codex/p/tag");
        launched.launch_id = Some("removed".into());
        push("", "run:b", launched);
        pump.push(Change::Remove {
            computer: ComputerId::local(),
            key: "run:b".into(),
            reason: None,
        });
        assert!(pump.row_for_launch("", "removed").is_none());
        assert!(
            pump.lock().mirror.computers[""].launches.is_empty(),
            "removed rows cannot grow an index of past launches"
        );
    }

    #[test]
    fn a_name_finds_only_a_live_row() {
        let pump = Pump::default();
        let mut archived = row("claude/p/a");
        archived.state = "archived".into();
        pump.push(Change::Upsert {
            computer: ComputerId(String::new()),
            key: "archive:a-1".into(),
            row: archived,
        });
        assert!(pump.row_named("", "claude/p/a").is_none());
        assert!(pump.row("", "run:gone").is_none() && pump.row("studio", "run:a").is_none());
        pump.push(Change::Computer {
            computer: ComputerId(String::new()),
            status: ComputerStatus::Ended,
        });
        assert!(!pump.online(""));
    }

    #[test]
    fn take_parks_while_nothing_is_pending() {
        let pump = Pump::default();
        let started = Instant::now();
        let batch = pump.take(Duration::from_millis(60));
        assert!(started.elapsed() >= Duration::from_millis(55));
        assert!(batch.upserts.is_empty() && batch.replaces.is_empty() && batch.activity.is_empty());
    }

    #[test]
    fn a_change_wakes_a_parked_take() {
        let pump = Pump::default();
        let (tx, rx) = std::sync::mpsc::channel();
        pump.drain_with(rx, |_| {});
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            tx.send(upsert("run:a", "claude/p/a")).unwrap();
        });
        let started = Instant::now();
        let batch = pump.take(Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(batch.upserts.len(), 1);
        sender.join().unwrap();
    }

    #[test]
    fn a_poke_wakes_a_parked_take() {
        let pump = Pump::default();
        let _ = pump.take(Duration::ZERO);
        let waker = pump.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            waker.poke();
        });
        let started = Instant::now();
        let batch = pump.take(Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(2) && batch.is_empty());
    }

    #[test]
    fn a_burst_becomes_one_batch_with_the_latest_row_per_key() {
        let pump = Pump::default();
        for n in 0..5000 {
            pump.push(upsert(&format!("run:{}", n % 50), &format!("claude/p/{n}")));
        }
        let batch = pump.take(PARK);
        assert_eq!(batch.upserts.len(), 50);
        assert!(batch.upserts.iter().all(|r| r
            .row
            .name
            .ends_with(&format!("{}", 4950 + r.key[4..].parse::<usize>().unwrap()))));
    }

    #[test]
    #[ignore = "large synthetic warm catalog benchmark"]
    fn measure_renderer_first_batch() {
        let pump = Pump::default();
        let mut start = 0;
        for count in [10_000, 100_000] {
            for i in start..count {
                pump.push(upsert(
                    &format!("r{i:06}"),
                    &format!("codex/project/session-{i}"),
                ));
                if i % 512 == 511 {
                    pump.take(Duration::ZERO);
                }
            }
            pump.take(Duration::ZERO);
            start = count;
            let key = format!("r{:06}", count - 1);
            pump.start_viewport(vec![zerus_client_core::git::RowInterest {
                computer: String::new(),
                key: key.clone(),
            }]);
            for pass in 0..3 {
                let begin = std::time::Instant::now();
                pump.replay_window();
                let first = pump.take_window(Duration::ZERO, 128, std::time::Instant::now);
                let elapsed = begin.elapsed();
                assert_eq!(first.upserts.len(), 128);
                assert!(first.upserts.iter().any(|r| r.key == key));
                eprintln!("mirror={count} pass={pass} warm first 128={elapsed:?}");
            }
            let begin = std::time::Instant::now();
            pump.resend();
            let full = pump.take(Duration::ZERO);
            let elapsed = begin.elapsed();
            assert_eq!(full.replaces[0].rows.len(), count);
            eprintln!("mirror={count} legacy full replacement={elapsed:?}");
        }
    }

    #[test]
    fn removal_rebases_pending_project_indices() {
        let mut rows = Rows::default();
        for key in ["a", "b", "c", "d", "e"] {
            rows.upsert(key, &row(key));
        }
        rows.replay = 4..5;
        rows.cluster.extend([3, 1, 2]);
        rows.remove("c");
        rows.remove("a");
        assert_eq!(rows.replay, 2..3);
        assert_eq!(
            rows.cluster
                .iter()
                .map(|&i| rows.order[i].as_str())
                .collect::<Vec<_>>(),
            ["d", "b"]
        );
        assert_eq!(rows.order[rows.replay.start], "e");
    }

    #[test]
    fn renderer_replay_interleaves_hosts_and_survives_mutations() {
        let pump = Pump::default();
        for i in 0..10_000 {
            pump.push(upsert(&format!("r{i:05}"), "old"));
        }
        let peer = ComputerId("peer".into());
        pump.push(Change::Upsert {
            computer: peer.clone(),
            key: "remote".into(),
            row: row("peer"),
        });
        pump.push(Change::Computer {
            computer: ComputerId::local(),
            status: ComputerStatus::Live,
        });
        pump.start_viewport(vec![zerus_client_core::git::RowInterest {
            computer: String::new(),
            key: "r09999".into(),
        }]);
        let begin = std::time::Instant::now();
        pump.replay_window();
        let first = pump.take(Duration::ZERO);
        eprintln!(
            "10k native replay to first batch with pending inserts: {:?}",
            begin.elapsed()
        );
        assert_eq!(first.upserts.len(), 512);
        assert!(first.replaces.is_empty());
        assert_eq!(first.computers.len(), 1);
        let mut keys: BTreeSet<_> = first.upserts.into_iter().map(|r| r.key).collect();
        for key in ["r09999", "remote", "r00000"] {
            assert!(keys.contains(key));
        }
        for key in ["r00001", "r08000"] {
            pump.push(Change::Remove {
                computer: ComputerId::local(),
                key: key.into(),
                reason: None,
            });
        }
        pump.push(upsert("r08001", "new"));
        pump.push(upsert("added", "added"));
        for _ in 0..25 {
            let batch = pump.take(Duration::ZERO);
            if batch.is_empty() {
                break;
            }
            assert!(batch.upserts.len() <= 512);
            for r in batch.removes {
                keys.remove(&r.key);
            }
            for r in batch.upserts {
                if r.key == "r08001" {
                    assert_eq!(r.row.name, "new");
                }
                assert!(keys.insert(r.key.clone()) || r.key == "r08001");
            }
        }
        assert_eq!(keys.len(), 10_000);
        assert!(!keys.contains("r00001") && !keys.contains("r08000"));
        pump.replay_window();
        pump.take(Duration::ZERO);
        pump.push(Change::Replace {
            computer: ComputerId::local(),
            rows: vec![("new".into(), row("new"))],
        });
        assert_eq!(pump.take(Duration::ZERO).replaces[0].rows.len(), 1);
        assert!(pump.take(Duration::ZERO).is_empty());
    }

    #[test]
    fn loading_pages_merge_with_the_sample_and_reset_only_unpublished_rows() {
        let pump = Pump::default();
        let host = ComputerId::local();
        pump.push(Change::Computer {
            computer: host.clone(),
            status: ComputerStatus::Reconnecting { attempt: 0 },
        });
        pump.startup_preview("", vec![("a".into(), row("a"))]);
        pump.reset_loading("");
        assert_eq!(pump.take(PARK).upserts.len(), 1);
        pump.loading_rows("", vec![("a".into(), row("a")), ("b".into(), row("b"))]);
        pump.loading_rows("", vec![("c".into(), row("c"))]);
        assert_eq!(pump.take(PARK).upserts.len(), 3);
        pump.replay_window();
        assert_eq!(pump.take(PARK).upserts.len(), 3);
        pump.push(Change::Upsert { computer: host, key: "b".into(), row: row("published") });
        pump.reset_loading("");
        let batch = pump.take(PARK);
        assert_eq!(batch.removes.len(), 2);
        assert!(!batch.removes.iter().any(|r| r.key == "b"));
        assert_eq!(pump.row("", "b").unwrap().name, "published");
        pump.loading_rows("", vec![("b".into(), row("old"))]);
        assert!(pump.take(Duration::ZERO).upserts.is_empty());
    }

    #[test]
    fn previews_are_display_only_and_never_undo_real_rows() {
        let pump = Pump::default();
        let host = ComputerId::local();
        pump.push(Change::Computer {
            computer: host.clone(),
            status: ComputerStatus::Reconnecting { attempt: 0 },
        });
        let sample = || vec![("run:a".into(), row("a")), ("run:b".into(), row("b"))];
        pump.startup_preview("", sample());
        assert_eq!(pump.take(PARK).upserts.len(), 2);
        assert!(pump.take(Duration::ZERO).upserts.is_empty());
        assert!(pump.row("", "run:a").is_none());
        assert!(!pump.live(""));
        pump.replay_window();
        assert_eq!(pump.take(PARK).upserts.len(), 2);
        pump.push(upsert("run:a", "renamed"));
        pump.startup_preview("", sample());
        pump.service_catalog_finish(&host, |key| key == "run:a");
        let done = pump.take(PARK);
        assert_eq!(done.removes.len(), 1);
        assert_eq!(done.removes[0].key, "run:b");
        assert_eq!(pump.row("", "run:a").unwrap().name, "renamed");
        pump.startup_preview("", sample());
        assert!(pump.take(Duration::ZERO).upserts.is_empty());
    }

    #[test]
    fn resend_queues_the_last_known_catalog() {
        let pump = Pump::default();
        pump.push(Change::Replace {
            computer: ComputerId(String::new()),
            rows: vec![("run:a".into(), row("a")), ("run:b".into(), row("b"))],
        });
        pump.push(Change::Remove {
            computer: ComputerId(String::new()),
            key: "run:a".into(),
            reason: Some("archived".into()),
        });
        pump.push(upsert("run:c", "c"));
        pump.push(Change::Computer {
            computer: ComputerId(String::new()),
            status: ComputerStatus::Live,
        });
        let _ = pump.take(PARK);

        pump.resend();
        let batch = pump.take(PARK);
        assert_eq!(batch.replaces.len(), 1);
        let keys: Vec<_> = batch.replaces[0]
            .rows
            .iter()
            .map(|r| r.key.as_str())
            .collect();
        assert_eq!(keys, ["run:b", "run:c"]);
        assert_eq!(batch.computers[0].status, "live");
    }

    #[test]
    fn the_fleet_lists_unended_computers_with_their_cards_this_computer_first() {
        let pump = Pump::default();
        for (computer, status) in [
            ("studio", ComputerStatus::Reconnecting { attempt: 2 }),
            ("", ComputerStatus::Live),
            ("old", ComputerStatus::Ended),
        ] {
            pump.push(Change::Computer {
                computer: ComputerId(computer.into()),
                status,
            });
        }
        let card = MachineMeta {
            host: Some("workstation".into()),
            platform: Some("windows".into()),
            local_sessions: Some(false),
            local_host: Some(zerus_client_core::machine::LocalHost::default()),
            ..MachineMeta::default()
        };
        pump.push(Change::Machine {
            computer: ComputerId(String::new()),
            machine: card,
        });
        let fleet = pump.fleet();
        let rows: Vec<(&str, &str, u32)> = fleet
            .iter()
            .map(|e| (e.computer.0.as_str(), e.status.as_str(), e.attempt))
            .collect();
        assert_eq!(rows, [("", "live", 0), ("studio", "reconnecting", 2)]);
        assert!(!fleet[0].local_sessions && fleet[0].local_host);
        assert_eq!(
            (fleet[0].host.as_deref(), fleet[0].platform.as_deref()),
            (Some("workstation"), Some("windows"))
        );
        assert!(
            fleet[1].local_sessions && fleet[1].host.is_none(),
            "no card yet: local sessions assumed"
        );
    }

    #[test]
    fn live_machine_returns_the_same_complete_identity_only_for_a_live_card() {
        let pump = Pump::default();
        let computer = ComputerId("selected".into());
        assert!(pump.live_machine(&computer).is_none());
        let card = MachineMeta {
            machine_id: Some("00000000-0000-4000-8000-000000000001".into()),
            host: Some("selected-host".into()),
            ok: Some(true),
            ..MachineMeta::default()
        };
        pump.push(Change::Machine {
            computer: computer.clone(),
            machine: card.clone(),
        });
        assert_eq!(pump.machine(&computer), Some(card.clone()));
        assert!(
            pump.live_machine(&computer).is_none(),
            "an unclassified cached card is not Live"
        );
        pump.push(Change::Computer {
            computer: computer.clone(),
            status: ComputerStatus::Live,
        });
        assert_eq!(pump.live_machine(&computer), Some(card));
    }

    #[test]
    fn live_machine_refuses_reconnecting_and_ended_even_with_a_retained_card() {
        let pump = Pump::default();
        let computer = ComputerId("selected".into());
        pump.push(Change::Computer {
            computer: computer.clone(),
            status: ComputerStatus::Live,
        });
        pump.push(machine("selected", 10.0));
        let held = pump.machine(&computer).unwrap();
        pump.push(Change::Computer {
            computer: computer.clone(),
            status: ComputerStatus::Reconnecting { attempt: 1 },
        });
        assert_eq!(
            pump.machine(&computer),
            Some(held),
            "presentation keeps last-known data"
        );
        assert!(pump.live_machine(&computer).is_none());
        pump.push(Change::Computer {
            computer: computer.clone(),
            status: ComputerStatus::Ended,
        });
        assert!(pump.live_machine(&computer).is_none());
    }

    fn machine(computer: &str, cpu: f64) -> Change {
        let mut meta = MachineMeta {
            host: Some(format!("{computer}-host")),
            ..MachineMeta::default()
        };
        meta.metrics.cpu_percent = Some(cpu);
        Change::Machine {
            computer: ComputerId(computer.into()),
            machine: meta,
        }
    }

    #[test]
    fn resend_replays_the_latest_machine_card_and_none_for_an_ended_computer() {
        let pump = Pump::default();
        for (computer, status) in [("", ComputerStatus::Live), ("studio", ComputerStatus::Live)] {
            pump.push(Change::Computer {
                computer: ComputerId(computer.into()),
                status,
            });
        }
        pump.push(machine("", 10.0));
        pump.push(machine("", 20.0));
        pump.push(machine("studio", 5.0));
        pump.push(Change::Replace {
            computer: ComputerId("studio".into()),
            rows: vec![],
        });
        pump.push(Change::Computer {
            computer: ComputerId("studio".into()),
            status: ComputerStatus::Ended,
        });
        let _ = pump.take(PARK);

        pump.resend();
        let batch = pump.take(PARK);
        assert_eq!(batch.machines.len(), 1, "an ended computer replays no card");
        assert_eq!(batch.machines[0].computer, ComputerId(String::new()));
        assert_eq!(batch.machines[0].machine.metrics.cpu_percent, Some(20.0));
        let statuses: Vec<_> = batch
            .computers
            .iter()
            .map(|c| (c.computer.0.as_str(), c.status.as_str()))
            .collect();
        assert_eq!(statuses, [("", "live"), ("studio", "ended")]);
        // The replayed changes put each card right after its status.
        let replayed = Mirror::changes(&pump.lock().mirror, true);
        let kinds: Vec<_> = replayed
            .iter()
            .map(|change| match change {
                Change::Computer { .. } => "computer",
                Change::Machine { .. } => "machine",
                Change::Replace { .. } => "replace",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            ["computer", "machine", "replace", "computer", "replace"]
        );
    }

    fn organization() -> Value {
        serde_json::json!({"default_project": "ungrouped", "projects": [
            {"id": "alpha", "name": "Alpha", "sessions": ["workstation\nclaude/p/a"]},
            {"id": "ungrouped", "name": "Inbox", "sessions": []}]})
    }

    fn local() -> ComputerId {
        ComputerId(String::new())
    }

    fn present(pump: &Pump, organization: &Value) {
        pump.present(
            organization,
            Arc::new(zerus_client_core::swarm::members(organization)),
            1,
            SyncView::default(),
        );
    }

    fn a_row() -> Change {
        Change::Replace {
            computer: local(),
            rows: vec![(
                "run:a".into(),
                ViewRow {
                    machine: "workstation".into(),
                    name: "claude/p/a".into(),
                    ..ViewRow::default()
                },
            )],
        }
    }

    #[test]
    fn the_batch_carries_each_rows_project_and_the_headers_never_the_organization() {
        let pump = Pump::default();
        pump.push(a_row());
        let organization = organization();
        pump.push(Change::Organization {
            computer: local(),
            update: OrganizationUpdate::State {
                value: Arc::new(serde_json::json!({"organization": organization.clone()})),
                digest: "d1".into(),
                membership: Arc::default(),
            },
        });
        present(&pump, &organization);
        let batch = pump.take(PARK);
        assert!(
            batch.organizations.is_empty(),
            "the organization stays in Rust"
        );
        assert_eq!(batch.groups.len(), 1);
        assert_eq!(batch.groups[0].group, "alpha");
        assert_eq!(batch.grouping.as_ref().unwrap().headers.len(), 2);
        let json = serde_json::to_string(&batch).unwrap();
        assert!(!json.contains("organizations") && !json.contains("\"sessions\""));
        pump.resend();
        let again = pump.take(PARK);
        assert_eq!(
            again.groups.len(),
            1,
            "a reloaded webview gets every row's project again"
        );
        assert!(again.grouping.is_some());
        assert!(again.organizations.is_empty());
    }

    /// Parks a `take` on another thread, runs `change` once it is waiting
    /// (the lock is held until then), and returns the batch it woke with.
    fn wake_with(pump: &Pump, change: impl FnOnce(&Pump)) -> Batch {
        let before = pump.1.load(std::sync::atomic::Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel();
        let parked = {
            let pump = pump.clone();
            std::thread::spawn(move || tx.send(pump.take(Duration::from_secs(30))).unwrap())
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while pump.1.load(std::sync::atomic::Ordering::SeqCst) == before {
            assert!(Instant::now() < deadline, "the take never parked");
            std::thread::yield_now();
        }
        change(pump);
        let batch = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the change woke the parked take");
        parked.join().unwrap();
        batch
    }

    #[test]
    fn a_collapse_wakes_a_parked_take() {
        let pump = Pump::default();
        pump.push(a_row());
        present(&pump, &organization());
        let _ = pump.take(PARK);
        let batch = wake_with(&pump, |pump| pump.set_collapsed("alpha", true));
        assert!(batch.grouping.unwrap().headers[0].collapsed);
    }

    #[test]
    fn presenting_an_organization_wakes_a_parked_take() {
        let pump = Pump::default();
        pump.push(a_row());
        let _ = pump.take(PARK);
        let batch = wake_with(&pump, |pump| present(pump, &organization()));
        assert_eq!(batch.groups[0].group, "alpha");
        assert!(batch.grouping.is_some());
    }

    #[test]
    fn a_loaded_layout_keeps_the_observed_rows() {
        let pump = Pump::default();
        pump.push(a_row());
        present(&pump, &organization());
        let _ = pump.take(PARK);
        pump.load_layout(br#"{"collapsed":["alpha"]}"#).unwrap();
        let batch = pump.take(PARK);
        assert!(batch.grouping.unwrap().headers[0].collapsed);
        pump.resend();
        let again = pump.take(PARK);
        assert_eq!(
            again.groups.len(),
            1,
            "the observed row survives the layout"
        );
        assert_eq!(again.groups[0].group, "alpha");
    }

    #[test]
    fn resend_replays_the_grouping_of_the_latest_organization_until_its_rows_are_replaced_empty() {
        let pump = Pump::default();
        pump.push(Change::Computer {
            computer: local(),
            status: ComputerStatus::Live,
        });
        pump.push(a_row());
        pump.push(Change::Organization {
            computer: local(),
            update: OrganizationUpdate::Failed {
                code: "organization_failed".into(),
                message: "damaged".into(),
            },
        });
        present(&pump, &organization());
        let _ = pump.take(PARK);
        pump.resend();
        let batch = pump.take(PARK);
        assert!(batch.organizations.is_empty());
        assert_eq!(batch.groups.len(), 1);
        assert!(batch.grouping.is_some());
        pump.push(Change::Organization {
            computer: local(),
            update: OrganizationUpdate::Ended,
        });
        pump.push(Change::Replace {
            computer: local(),
            rows: vec![],
        });
        pump.push(Change::Computer {
            computer: local(),
            status: ComputerStatus::Ended,
        });
        let _ = pump.take(PARK);
        pump.resend();
        let batch = pump.take(PARK);
        assert!(batch.organizations.is_empty());
        assert!(
            batch.groups.is_empty(),
            "no stale project for an ended computer's rows"
        );
    }

    /// A service-scoped row of `name` and `conversation` with a listed
    /// optional question count, or with an incomplete index (`None`).
    fn asked(name: &str, conversation: &str, count: Option<(i64, &[&str])>) -> ViewRow {
        let mut row = ViewRow {
            name: name.into(),
            conversation_id: Some(conversation.into()),
            ..ViewRow::default()
        };
        row.notify.optional_reported = true;
        row.notify.optional_count = count.map_or(-1, |(count, _)| count);
        row.notify.optional_ids = count.map_or_else(Vec::new, |(_, ids)| {
            ids.iter().map(|id| (*id).to_owned()).collect()
        });
        row.optional_question_count = count.map(|(count, _)| count);
        row
    }

    fn service_pump() -> (Pump, std::sync::mpsc::Receiver<Change>) {
        let pump = Pump::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        pump.tap(Box::new(move |change: &Change| {
            let _ = sender.send(change.clone());
        }));
        pump.notification_scope("", crate::desktop_service::NotificationScope::for_test(""));
        (pump, receiver)
    }

    fn put(pump: &Pump, key: &str, row: ViewRow) {
        pump.push(Change::Upsert {
            computer: ComputerId(String::new()),
            key: key.into(),
            row,
        });
    }

    fn questions(row: &ViewRow) -> (Option<i64>, i64, Vec<String>) {
        (
            row.optional_question_count,
            row.notify.optional_count,
            row.notify.optional_ids.clone(),
        )
    }

    #[test]
    fn service_rows_keep_the_last_known_optional_questions_like_native_mode() {
        // zerus-tsdc: a resume's successor run lists its question index as
        // incomplete; native mode keeps the paused run's count and IDs.
        let (pump, tap) = service_pump();
        put(
            &pump,
            "run:a",
            asked("codex/p/one", "c1", Some((2, &["q1", "q2"]))),
        );
        put(&pump, "run:b", asked("codex/p/one", "c1", None));
        let kept = questions(&pump.row("", "run:b").unwrap());
        assert_eq!(kept, (Some(2), 2, vec!["q1".to_owned(), "q2".to_owned()]));
        // The tray tap sees the kept row too, not only the webview.
        let tapped: Vec<_> = tap.try_iter().collect();
        assert!(
            matches!(tapped.last(), Some(Change::Upsert { key, row, .. })
            if key == "run:b" && questions(row) == kept)
        );
        pump.push(Change::Remove {
            computer: ComputerId(String::new()),
            key: "run:a".into(),
            reason: Some("replaced".into()),
        });
        // The zero count of a session without questions is kept as well,
        // from the same run's previous version.
        put(&pump, "run:z", asked("codex/p/zero", "c9", Some((0, &[]))));
        put(&pump, "run:z", asked("codex/p/zero", "c9", None));
        assert_eq!(
            questions(&pump.row("", "run:z").unwrap()),
            (Some(0), 0, vec![])
        );
        // Another conversation, session or archive starts unknown.
        put(&pump, "run:c", asked("codex/p/one", "c2", None));
        put(&pump, "run:d", asked("codex/p/two", "c1", None));
        let mut archived = asked("codex/p/one", "c1", None);
        archived.state = "archived".into();
        archived.archive_id = Some("a1".into());
        put(&pump, "archive:a1", archived);
        for key in ["run:c", "run:d", "archive:a1"] {
            assert_eq!(
                questions(&pump.row("", key).unwrap()),
                (None, -1, vec![]),
                "{key}"
            );
        }
        // A listed count is the host's answer, never replaced.
        put(
            &pump,
            "run:b",
            asked("codex/p/one", "c1", Some((1, &["q3"]))),
        );
        assert_eq!(
            questions(&pump.row("", "run:b").unwrap()),
            (Some(1), 1, vec!["q3".to_owned()])
        );
    }

    #[test]
    fn a_removed_predecessor_is_not_kept_and_native_mode_is_untouched() {
        // A paged Start fresh removes the old run before its successor lands:
        // native mode has no previous row then, and neither has the pump.
        let (pump, _tap) = service_pump();
        put(
            &pump,
            "run:a",
            asked("codex/p/one", "c1", Some((2, &["q1", "q2"]))),
        );
        pump.push(Change::Remove {
            computer: ComputerId(String::new()),
            key: "run:a".into(),
            reason: Some("replaced".into()),
        });
        put(&pump, "run:b", asked("codex/p/one", "c1", None));
        assert_eq!(
            questions(&pump.row("", "run:b").unwrap()),
            (None, -1, vec![])
        );
        // Without a service scope (native mode) CatalogState already kept
        // what native keeps; the pump changes nothing and indexes nothing.
        let native = Pump::default();
        put(
            &native,
            "run:a",
            asked("codex/p/one", "c1", Some((2, &["q1"]))),
        );
        put(&native, "run:b", asked("codex/p/one", "c1", None));
        assert_eq!(
            questions(&native.row("", "run:b").unwrap()),
            (None, -1, vec![])
        );
        assert_eq!(native.question_index_len(""), 0);
    }

    #[test]
    fn a_complete_service_snapshot_keeps_from_the_rows_it_replaces() {
        // A resnapshot (restart, resync) is native's replace_rows: its rows
        // keep from the rows before it, in key order.
        let (pump, _tap) = service_pump();
        put(
            &pump,
            "run:b",
            asked("codex/p/one", "c1", Some((3, &["q1", "q2", "q3"]))),
        );
        put(
            &pump,
            "run:c",
            asked("codex/p/one", "c1", Some((1, &["q4"]))),
        );
        pump.push(Change::Replace {
            computer: ComputerId(String::new()),
            rows: vec![("run:d".into(), asked("codex/p/one", "c1", None))],
        });
        assert_eq!(
            questions(&pump.row("", "run:d").unwrap()),
            (
                Some(3),
                3,
                vec!["q1".to_owned(), "q2".to_owned(), "q3".to_owned()]
            )
        );
        // The replaced rows leave the index; the kept row is known again.
        assert_eq!(pump.question_index_len(""), 1);
    }

    #[test]
    fn the_question_index_names_at_most_one_key_per_current_row() {
        let (pump, _tap) = service_pump();
        for round in 0..3 {
            for n in 0..20 {
                put(
                    &pump,
                    &format!("run:{n}"),
                    asked(&format!("codex/p/{n}"), "c1", Some((round, &[]))),
                );
            }
        }
        assert_eq!(pump.question_index_len(""), 20);
        // A row that moves to an unknown conversation leaves its old place
        // (an unknown row of the same conversation keeps its count and stays);
        // a removal leaves too.
        put(&pump, "run:0", asked("codex/p/0", "c2", None));
        put(&pump, "run:2", asked("codex/p/2", "c1", None));
        assert_eq!(questions(&pump.row("", "run:2").unwrap()).1, 2);
        pump.push(Change::Remove {
            computer: ComputerId(String::new()),
            key: "run:1".into(),
            reason: None,
        });
        assert_eq!(pump.question_index_len(""), 18);
        // A new service scope (reconnect) keeps the rows and their index.
        pump.notification_scope(
            "",
            crate::desktop_service::NotificationScope::for_test("other"),
        );
        assert_eq!(pump.question_index_len(""), 18);
    }
}
