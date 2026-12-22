//! Endpoint-encrypted relay transport. No v1 private endpoint is used here.
//! The native journal is unchanged; a separate permanent wire identity is
//! committed before native admission and ciphertext is committed before POST.
use crate::{
    execute::{Fatal, Outcome},
    http::Relay,
    journal::JournalError,
    native::{Call, Native},
    runtime::{self, Connector},
    workspace::{self, Profile},
};
use futures_util::future::{self, Either};
use futures_util::{stream, StreamExt};
use http::Method;
use serde_json::{json, Value};
use std::{
    cell::RefCell, collections::HashSet, future::Future, path::Path, rc::Rc, time::Duration,
};
use zerus_mobile_crypto::{
    self as crypto, EncryptedEnvelope, Header, Identity, OperationClass, PayloadKind, Role,
};
use zerus_relay::alerts;

mod chat_sync;
mod inventory;
mod publication;
mod snapshot_budget;
mod snapshot_sync;

const MAX_POLL: usize = 41 * 1024 * 1024;
const MAX_SMALL: usize = 2 * 1024 * 1024;
const GUARD_ABI: &str = "Encrypted workspace ABI: guarded-local-v1";
const CLAIM_AUTHORIZATION_WAIT: Duration = Duration::from_secs(60);
const AUTHORIZATION_RETRY: Duration = Duration::from_millis(100);

enum Failure {
    Retry,
    CachePressure,
    Fatal(JournalError),
}
impl Failure {
    fn request_retry_wait(&self, network_delay: &mut u64) -> Option<Duration> {
        match self {
            Self::CachePressure => {
                // Each bounded journal turn commits its safe frontier. Continue
                // that local work at the normal poll cadence, without treating
                // it as a failed network request or spinning without a yield.
                *network_delay = 1;
                Some(Duration::from_millis(250))
            }
            Self::Retry => {
                *network_delay = (*network_delay * 2).min(60);
                Some(Duration::from_secs(*network_delay))
            }
            Self::Fatal(_) => None,
        }
    }
}
impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Encrypted transport refused")
    }
}
type Result<T> = std::result::Result<T, Failure>;
fn checked<T>(value: crypto::Result<T>) -> Result<T> {
    value.map_err(|_| Failure::Retry)
}
fn journal<T>(value: crate::journal::Result<T>) -> Result<T> {
    value.map_err(|error| match error {
        JournalError::Refused(ref refusal) if refusal.message() == crate::error::RETAINED_LIMIT => {
            Failure::CachePressure
        }
        other => Failure::Fatal(other),
    })
}
fn encoded(value: &impl serde::Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| Failure::Retry)
}
async fn call(
    relay: &Relay,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
    cap: usize,
) -> Result<Value> {
    relay
        .call(method, path, body, cap)
        .await
        .map_err(|_| Failure::Retry)?
        .ok_or(Failure::Retry)
}

/// Legacy headers were committed only after authenticated/decrypted admission;
/// a2 rejects Read/non-READS before native dispatch. The gateway's full signed
/// Result echoes that accepted class. No fresh request signature is invented:
/// its full envelope is not stored. Unknown producer/key/history stays durable.
fn accepted_read_cache(
    profile: &Profile,
    id: &str,
    digest: &str,
    header: &str,
    result: &str,
) -> bool {
    if !crate::pyvalue::canonical_uuid(id) || crypto::decode_fixed::<32>(digest).is_err() {
        return false;
    }
    let Ok(request) = serde_json::from_str::<Header>(header) else {
        return false;
    };
    let Ok(envelope) = serde_json::from_str::<EncryptedEnvelope>(result) else {
        return false;
    };
    let response = &envelope.header;
    let me = &profile.identity.device;
    let Some(phone) = profile.membership.members.get(&request.sender_device_id) else {
        return false;
    };
    request.canonical_bytes().is_ok()
        && request.kind == PayloadKind::Request
        && response.kind == PayloadKind::Result
        && request.operation_class == OperationClass::Read
        && response.operation_class == OperationClass::Read
        && phone.role == Role::Phone
        && me.role == Role::Computer
        && profile.membership.members.get(&me.device_id) == Some(me)
        && request.workspace_id == profile.membership.workspace_id
        && response.workspace_id == request.workspace_id
        && request.request_id == id
        && response.request_id == id
        && request.recipient_device_id == me.device_id
        && request.recipient_key_generation == me.key_generation
        && request.gateway_id == me.device_id
        && response.gateway_id == request.gateway_id
        && response.sender_device_id == me.device_id
        && response.sender_key_generation == me.key_generation
        && response.recipient_device_id == phone.device_id
        && response.recipient_key_generation == phone.key_generation
        && request.sender_key_generation == phone.key_generation
        && response.route_id == request.route_id
        && profile.historical_heads.get(&request.membership_revision)
            == Some(&request.membership_head)
        && profile.historical_heads.get(&response.membership_revision)
            == Some(&response.membership_head)
        && envelope.verify_sender(me).is_ok()
}

struct Engine<'a, N: Native> {
    connector: &'a Rc<Connector<N>>,
    relay: &'a Relay,
    private_dir: &'a Path,
    profile: RefCell<Rc<Profile>>,
    machine: RefCell<Option<String>>,
    published: RefCell<HashSet<String>>,
    snapshot_acks: RefCell<publication::Acknowledgements>,
    snapshot_sync: RefCell<snapshot_sync::Snapshots>,
    inventory: RefCell<Option<inventory::Retained>>,
    authorization: tokio::sync::Mutex<()>,
    native_edits_slot: bool,
}
impl<N: Native + 'static> Engine<'_, N> {
    fn inventory_reader_until(
        &self,
        profile: &Profile,
        device: &crypto::DevicePublic,
        now: u64,
    ) -> Result<Option<u64>> {
        if device.role != Role::Phone {
            return Ok(None);
        }
        journal(self.connector.journal.inventory_reader_until(
            &profile.membership.workspace_id,
            &profile.identity.device,
            &device.device_id,
            device.key_generation,
            now,
        ))
    }

    fn has_inventory_reader(&self, profile: &Profile) -> Result<bool> {
        let now = crate::now() as u64;
        for device in profile.membership.members.values() {
            if self.inventory_reader_until(profile, device, now)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn authorized_profile(
        &self,
    ) -> Result<(
        tokio::sync::MutexGuard<'_, ()>,
        crate::private_state::Store,
        Profile,
    )> {
        self.authorized_profile_before(None).await
    }
    async fn authorization_pause(&self, deadline: tokio::time::Instant) -> Result<()> {
        if self.connector.stopping.is_set() || tokio::time::Instant::now() >= deadline {
            return Err(Failure::Retry);
        }
        let wake = deadline.min(tokio::time::Instant::now() + AUTHORIZATION_RETRY);
        runtime::until_stopped(&self.connector.stopping, tokio::time::sleep_until(wake))
            .await
            .ok_or(Failure::Retry)?;
        if tokio::time::Instant::now() >= deadline {
            return Err(Failure::Retry);
        }
        Ok(())
    }
    async fn authorized_profile_before(
        &self,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<(
        tokio::sync::MutexGuard<'_, ()>,
        crate::private_state::Store,
        Profile,
    )> {
        // Serialize authorization/content release with locally accepted
        // revocations, including those made by a different management process.
        // The asynchronous gate also prevents this runtime's heartbeat from
        // refusing a request it has already claimed while holding the file lock.
        let (local, guard) = loop {
            let local = if let Some(deadline) = deadline {
                if self.connector.stopping.is_set() || tokio::time::Instant::now() >= deadline {
                    return Err(Failure::Retry);
                }
                runtime::until_stopped(
                    &self.connector.stopping,
                    tokio::time::timeout_at(deadline, self.authorization.lock()),
                )
                .await
                .ok_or(Failure::Retry)?
                .map_err(|_| Failure::Retry)?
            } else {
                self.authorization.lock().await
            };
            match crate::private_state::Store::lock(self.private_dir, false) {
                Ok(guard) => break (local, guard),
                Err(_) => {
                    drop(local);
                    if let Some(deadline) = deadline {
                        self.authorization_pause(deadline).await?;
                    } else {
                        return Err(Failure::Retry);
                    }
                }
            }
        };
        let profile = workspace::load_active(self.private_dir).map_err(|_| Failure::Retry)?;
        if deadline.is_some_and(|deadline| {
            self.connector.stopping.is_set() || tokio::time::Instant::now() >= deadline
        }) {
            return Err(Failure::Retry);
        }
        let pinned = self.profile.borrow();
        if profile.identity.device != pinned.identity.device
            || profile.server_url != pinned.server_url
            || profile.membership.workspace_id != pinned.membership.workspace_id
        {
            return Err(Failure::Retry);
        }
        Ok((local, guard, profile))
    }
    async fn refresh_claimed(&self, deadline: tokio::time::Instant) -> Result<Rc<Profile>> {
        loop {
            if self.connector.stopping.is_set() || tokio::time::Instant::now() >= deadline {
                return Err(Failure::Retry);
            }
            let refreshed = runtime::until_stopped(
                &self.connector.stopping,
                tokio::time::timeout_at(deadline, self.refresh()),
            )
            .await
            .ok_or(Failure::Retry)?
            .map_err(|_| Failure::Retry)?;
            match refreshed {
                Ok(profile) => return Ok(profile),
                Err(Failure::Fatal(error)) => return Err(Failure::Fatal(error)),
                Err(Failure::Retry | Failure::CachePressure) => {
                    self.authorization_pause(deadline).await?
                }
            }
        }
    }
    async fn refresh(&self) -> Result<Rc<Profile>> {
        let _local = self.authorization.lock().await;
        let next = match workspace::refresh_and_approve(self.private_dir, self.relay).await {
            Ok(profile) => profile,
            Err(_) => {
                // Only a locally verified signed tombstone ends this generation.
                // A relay authorization error may be transient or malicious.
                if workspace::is_verified_retired(self.private_dir).unwrap_or(false) {
                    self.connector.stopping.set();
                }
                return Err(Failure::Retry);
            }
        };
        let old = self.profile.borrow();
        if next.identity.device != old.identity.device
            || next.server_url != old.server_url
            || next.state_dir != old.state_dir
            || next.membership.workspace_id != old.membership.workspace_id
        {
            self.connector.stopping.set();
            return Err(Failure::Retry);
        }
        drop(old);
        let next = Rc::new(next);
        *self.profile.borrow_mut() = next.clone();
        Ok(next)
    }
    async fn local_identity(&self) -> Result<String> {
        let crate::native::Output::Text(help) = self
            .connector
            .native(Call::new(["--help"]).text())
            .await
            .map_err(|_| Failure::Retry)?
        else {
            return Err(Failure::Retry);
        };
        if !help.contains(GUARD_ABI) {
            return Err(Failure::Retry);
        }
        let current = crate::capabilities::Flags::from_help(&help);
        let mut flags = self.connector.flags.get();
        flags.guarded_snapshot = current.guarded_snapshot && current.archive;
        self.connector.flags.set(flags);
        // The new listing verifies the pinned UUID in the process that
        // produces it. No previously collected row is used to prove identity.
        if flags.guarded_snapshot && flags.archive {
            if let Some(machine) = self.machine.borrow().clone() {
                return Ok(machine);
            }
        }
        self.read_machine().await
    }

    async fn read_machine(&self) -> Result<String> {
        let identity = self
            .connector
            .native(Call::new(["mobile", "identity", "--json"]))
            .await
            .map_err(|_| Failure::Retry)?
            .json();
        let machine = identity["machine_id"]
            .as_str()
            .filter(|id| crate::pyvalue::canonical_uuid(id))
            .ok_or(Failure::Retry)?
            .to_owned();
        if self
            .machine
            .borrow()
            .as_ref()
            .is_some_and(|prior| prior != &machine)
        {
            self.connector.stopping.set();
            return Err(Failure::Retry);
        }
        *self.machine.borrow_mut() = Some(machine.clone());
        Ok(machine)
    }
    fn header(
        profile: &Profile,
        recipient: &crypto::DevicePublic,
        route: &str,
        id: String,
        kind: PayloadKind,
        operation_class: OperationClass,
        expires_at: u64,
    ) -> Header {
        Header {
            workspace_id: profile.membership.workspace_id.clone(),
            sender_device_id: profile.identity.device.device_id.clone(),
            recipient_device_id: recipient.device_id.clone(),
            sender_key_generation: profile.identity.device.key_generation,
            recipient_key_generation: recipient.key_generation,
            gateway_id: profile.identity.device.device_id.clone(),
            route_id: route.to_owned(),
            request_id: id,
            kind,
            operation_class,
            expires_at,
            membership_revision: profile.membership.revision,
            membership_head: profile.membership.head.clone(),
        }
    }
    async fn snapshot(
        &self,
        profile: &Profile,
        machine: &str,
        route: &str,
        name: &str,
        mut snapshot: Value,
        presence: Value,
    ) -> Result<()> {
        let local = route == profile.identity.device.device_id;
        let opted_in = local && self.has_inventory_reader(profile)?;
        let secret = checked(crypto::decode(&profile.identity.signing_private_key, 32))?;
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &secret);
        let mut signals = Vec::new();
        let mut tier_signals = Vec::new();
        let mut signals_overflow = false;
        if let Some(sessions) = snapshot["sessions"].as_array_mut() {
            for row in sessions {
                if alerts::archived(row) {
                    continue;
                }
                let scope = crypto::encode(
                    ring::hmac::sign(
                        &key,
                        &encoded(&json!([
                            profile.membership.workspace_id,
                            machine,
                            row["name"],
                            row["run_id"],
                            row["conversation_id"]
                        ]))?,
                    )
                    .as_ref(),
                );
                row["relay_scope_id"] = json!(scope);
                let mut has_signal = false;
                for (kind, candidate_kind) in [
                    ("input", "attention"),
                    ("error", "error"),
                    ("completed", "completed"),
                ] {
                    let candidate = alerts::Candidate {
                        session: String::new(),
                        kind: candidate_kind.into(),
                        run_id: row["run_id"].as_str().map(str::to_owned),
                        conversation_id: row["conversation_id"].as_str().map(str::to_owned),
                        attention_signature: row["attention_signature"].as_str().map(str::to_owned),
                        reply_id: if kind == "completed" {
                            row["reply_id"].as_str().map(str::to_owned)
                        } else {
                            None
                        },
                    };
                    let active = if kind == "completed" {
                        candidate.reply_id.is_some() && !candidate.resolved(Some(row))
                    } else {
                        alerts::native_need(row, kind) && !candidate.resolved(Some(row))
                    };
                    let change = crypto::encode(
                        ring::hmac::sign(
                            &key,
                            &encoded(&json!([
                                scope,
                                kind,
                                if kind == "completed" {
                                    &row["reply_id"]
                                } else {
                                    &row["attention_signature"]
                                }
                            ]))?,
                        )
                        .as_ref(),
                    );
                    if active {
                        has_signal = true;
                        if signals.len() == 1000 {
                            signals_overflow = true;
                        } else {
                            signals.push(json!({"scope_id":scope,"route_id":route,"kind":kind,"change_id":change,"active":true}));
                        }
                    }
                }
                if opted_in {
                    tier_signals.push(has_signal);
                }
            }
        }
        let via = if route == profile.identity.device.device_id {
            Value::Null
        } else {
            json!({"gateway_id":self.machine.borrow().as_deref().ok_or(Failure::Retry)?,"gateway_name":profile.computer_name})
        };
        crate::task_edit::advertise(
            &mut snapshot,
            local && self.native_edits_slot && self.connector.flags.get().task_admitted_edit,
        );
        let row = json!({"id":machine,"machine_id":machine,"name":name,"host":snapshot["host"],"online":true,"snapshot":snapshot,"via":via,"encrypted_transport":{"gateway_id":profile.identity.device.device_id,"route_id":route,"machine_id":machine}});
        let plain = encoded(&row)?;
        // The opt-in accounting control stops here, before storing or sending a snapshot.
        // Production builds contain neither this seam nor its input reader.
        #[cfg(all(test, unix))]
        if tests::capture_accounting_plaintext(&plain) {
            return Err(Failure::Retry);
        }
        let delivery = alerts::Delivery::from_snapshot(&row["snapshot"])
            .unwrap_or(alerts::Delivery::DEFAULT)
            .name();
        let mut snapshot = inventory::Snapshot::fit(row, plain, opted_in, &tier_signals)?;
        if local {
            *self.inventory.borrow_mut() = snapshot.retained.take();
        }
        let now = crate::now() as u64;
        let bucket = now / 300;
        let recipients: Vec<String> = profile
            .membership
            .members
            .values()
            .filter(|d| d.role == Role::Phone)
            .map(|d| d.device_id.clone())
            .collect();
        let mut delivered = false;
        for recipient_id in recipients {
            let (_local, _authorization, current) = self.authorized_profile().await?;
            let Some(recipient) = current
                .membership
                .members
                .get(&recipient_id)
                .filter(|d| d.role == Role::Phone)
            else {
                continue;
            };
            let opt_in_until = if opted_in {
                self.inventory_reader_until(&current, recipient, crate::now() as u64)?
            } else {
                None
            };
            let Some((plain, tiered)) = snapshot.for_reader(opt_in_until.is_some()) else {
                continue;
            };
            let mut expires_at = (bucket + 12) * 300;
            let slot = format!("{route}/{}", recipient.device_id);
            let sync = !tiered
                && self.snapshot_sync.borrow_mut().enabled(
                    &current.membership.head,
                    &recipient.device_id,
                    crate::now() as u64,
                );
            let change = zerus_relay::json::digest(encoded(&(
                sync,
                &snapshot.listing_digest,
                &current.membership.head,
                recipient,
                opted_in,
                opt_in_until,
                tiered,
            ))?);
            if self
                .snapshot_acks
                .borrow_mut()
                .current(&slot, &change, crate::now() as u64)
                && !self
                    .snapshot_sync
                    .borrow()
                    .full_due(&slot, crate::now() as u64)
            {
                delivered = true;
                continue;
            }
            let identity = checked(Identity::from_record(&current.identity))?;
            let frame = if sync {
                self.snapshot_sync
                    .borrow()
                    .frame(&slot, machine, plain, crate::now() as u64)?
            } else {
                None
            };
            let wire = frame
                .as_ref()
                .map_or(plain, |packet| packet.bytes.as_slice());
            let mut fingerprint_input = vec![
                json!(zerus_relay::json::digest(wire)),
                json!(current.membership.head),
                json!(recipient),
                json!(bucket),
            ];
            if tiered {
                expires_at = expires_at.min(opt_in_until.ok_or(Failure::Retry)?);
                fingerprint_input.push(json!(expires_at));
            }
            let fingerprint = zerus_relay::json::digest(encoded(&fingerprint_input)?);
            let envelope = if let Some(retained) = journal(
                self.connector
                    .journal
                    .encrypted_snapshot(&slot, &fingerprint),
            )? {
                retained
            } else {
                let header = Self::header(
                    &current,
                    recipient,
                    route,
                    uuid::Uuid::new_v4().to_string(),
                    PayloadKind::Snapshot,
                    OperationClass::Read,
                    expires_at,
                );
                let envelope = checked(crypto::seal(&identity, recipient, header, wire))?;
                let text = String::from_utf8(encoded(&envelope)?).map_err(|_| Failure::Retry)?;
                journal(self.connector.journal.encrypted_save_snapshot(
                    &slot,
                    &fingerprint,
                    &text,
                ))?;
                text
            };
            // Avoid an extra full ciphertext clone while framing the object.
            let mut body = encoded(&json!({"computer_id":machine}))?;
            body.pop();
            body.extend_from_slice(b",\"envelope\":");
            body.extend_from_slice(envelope.as_bytes());
            body.push(b'}');
            if body.len() > MAX_SMALL {
                return Err(Failure::Retry);
            }
            let response = call(
                self.relay,
                Method::POST,
                "/v2/node/snapshot",
                Some(body),
                MAX_SMALL,
            )
            .await?;
            if response["ok"] == true {
                self.snapshot_sync
                    .borrow_mut()
                    .confirmed(&slot, plain, frame.as_ref(), now);
                self.snapshot_acks
                    .borrow_mut()
                    .acknowledged(slot, change, now);
            }
            delivered = true;
        }
        if !delivered && snapshot.for_reader(false).is_none() {
            return Err(Failure::Retry);
        }
        self.published.borrow_mut().insert(route.to_owned());
        // A complete active set also withdraws vanished/archived scopes. Never
        // advertise a truncated set as complete or retain an unbounded cache.
        if signals_overflow {
            return Err(Failure::Retry);
        }
        call(self.relay,Method::POST,"/v2/node/signals",Some(encoded(&json!({"presence":presence,"delivery":delivery,"complete_route":route,"signals":signals}))?),MAX_SMALL).await?;
        Ok(())
    }
    async fn observe_local(&self, machine: &str) -> Result<Value> {
        let profile = self.profile.borrow().clone();
        let limit = self
            .has_inventory_reader(&profile)?
            .then_some(inventory::RETAINED_BYTES);
        Connector::<N>::encrypted_guarded(
            machine.to_owned(),
            self.connector.snapshot_with_output_limit(limit),
        )
        .await
        .map_err(|_| Failure::Retry)
    }
    async fn local_observation(&self) -> Result<(String, Value)> {
        let machine = self.local_identity().await?;
        let snapshot = match self.observe_local(&machine).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                // A failed guard must still detect a replacement machine and
                // stop this generation. Never retry the listing here.
                if self.connector.flags.get().guarded_snapshot {
                    self.read_machine().await?;
                }
                return Err(error);
            }
        };
        Ok((machine, snapshot))
    }

    async fn local_heartbeat(&self) -> Result<String> {
        let profile = self.refresh().await?;
        let (machine, snapshot) = self.local_observation().await?;
        let presence = self.connector.state.borrow().presence.clone();
        // The relay binds and refreshes the local route on snapshot POST.
        // Never send a local-only manifest: omissions withdraw peer routes.
        self.snapshot(
            &profile,
            &machine,
            &profile.identity.device.device_id,
            &profile.computer_name,
            snapshot,
            presence,
        )
        .await?;
        Ok(machine)
    }
    async fn discover_peers(&self, machine: &str) {
        Connector::<N>::encrypted_guarded(machine.to_owned(), self.connector.discover()).await;
    }
    async fn publish_peer(
        &self,
        fleet: &crate::fleet::Fleet,
        route: crate::fleet::Route,
        uploads: &tokio::sync::Mutex<()>,
    ) -> Result<Option<String>> {
        let id = route.route_id.clone();
        let Some(context) = fleet.contexts.borrow().get(&id).cloned() else {
            return Ok(None);
        };
        let Ok(snapshot) = context.snapshot().await else {
            return Ok(None);
        };
        let presence = context.state.borrow().presence.clone();
        // Keep polling other native pipes while one upload awaits the relay.
        // Recheck the binding after both the observation and the upload queue.
        let _upload = uploads.lock().await;
        if fleet.routes.borrow().get(&id) != Some(&route) {
            return Ok(None);
        }
        let profile = self.profile.borrow().clone();
        self.snapshot(
            &profile,
            &route.machine_id,
            &id,
            &route.name,
            snapshot,
            presence,
        )
        .await?;
        Ok(Some(id))
    }
    async fn fleet_heartbeat(&self, machine: &str) -> Result<()> {
        self.discover_peers(machine).await;
        let gateway = self.profile.borrow().identity.device.device_id.clone();
        let mut manifest = vec![json!({"route_id":gateway,"computer_id":machine})];
        if let Some(fleet) = &self.connector.fleet {
            manifest.extend(
                fleet
                    .routes
                    .borrow()
                    .values()
                    .filter(|r| r.online)
                    .map(|r| json!({"route_id":r.route_id,"computer_id":r.machine_id})),
            );
        }
        call(
            self.relay,
            Method::POST,
            "/v2/node/routes",
            Some(encoded(&json!({"routes":manifest}))?),
            MAX_SMALL,
        )
        .await?;
        let mut current = HashSet::from([gateway]);
        if let Some(fleet) = &self.connector.fleet {
            let routes: Vec<_> = fleet
                .routes
                .borrow()
                .values()
                .filter(|r| r.online)
                .cloned()
                .collect();
            // Bound retained listings as well as native calls.
            let uploads = tokio::sync::Mutex::new(());
            let mut reads = stream::iter(routes)
                .map(|route| self.publish_peer(fleet, route, &uploads))
                .buffer_unordered(crate::fleet::PEER_SLOTS);
            while let Some(result) = reads.next().await {
                if let Some(id) = result? {
                    current.insert(id);
                }
            }
        }
        let old: Vec<_> = self
            .published
            .borrow()
            .difference(&current)
            .cloned()
            .collect();
        for route in old {
            call(
                self.relay,
                Method::DELETE,
                &format!("/v2/node/routes/{route}"),
                None,
                MAX_SMALL,
            )
            .await?;
            self.published.borrow_mut().remove(&route);
        }
        // A local update can have admitted a new phone during discovery.
        // Do not prune an in-flight local publication or use the old membership.
        let _guard = self.authorization.lock().await;
        let profile = self.profile.borrow().clone();
        let slots: HashSet<_> = current
            .iter()
            .flat_map(|r| {
                profile
                    .membership
                    .members
                    .values()
                    .filter(|d| d.role == Role::Phone)
                    .map(move |d| format!("{r}/{}", d.device_id))
            })
            .collect();
        journal(self.connector.journal.encrypted_drop_snapshots(&slots))?;
        self.snapshot_acks.borrow_mut().retain(&slots);
        self.snapshot_sync.borrow_mut().retain(&slots);
        Ok(())
    }
    fn heartbeat_result<T>(&self, result: Result<T>) -> Result<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(Failure::Fatal(e)) => Err(Failure::Fatal(e)),
            Err(Failure::Retry | Failure::CachePressure) => {
                self.snapshot_acks.take();
                runtime::log(
                    "WARNING",
                    "Encrypted workspace refresh is unavailable; private transport remains closed",
                );
                Ok(None)
            }
        }
    }
    async fn heartbeats(&self) -> Result<()> {
        let interval = Duration::from_secs_f64(self.connector.settings.interval);
        let (ready, mut ticks) = tokio::sync::watch::channel(None);
        let local = async {
            loop {
                let machine = self.heartbeat_result(self.local_heartbeat().await)?;
                ready.send_replace(machine);
                tokio::time::sleep(interval).await;
            }
        };
        let peers = async {
            while ticks.changed().await.is_ok() {
                let machine = ticks.borrow_and_update().clone();
                if let Some(machine) = machine {
                    self.heartbeat_result(self.fleet_heartbeat(&machine).await)?;
                    // Preserve the post-poll delay for SSH even when the next
                    // local update happens to land just after a slow batch.
                    if self
                        .connector
                        .fleet
                        .as_ref()
                        .is_some_and(|fleet| !fleet.routes.borrow().is_empty())
                    {
                        tokio::time::sleep(interval).await;
                    }
                    // Wait for a fresh successful local cycle. Slow peers
                    // never queue catch-up work or refresh a stale manifest.
                    ticks.mark_unchanged();
                }
            }
            Ok(())
        };
        // The outer stop guard drops both futures, including any pending
        // read-only native observations. No detached polling tasks survive.
        future::try_join(local, peers).await.map(|((), ())| ())
    }
    fn seal_receipt(
        &self,
        profile: &Profile,
        request: &Header,
        mut receipt: Value,
    ) -> Result<String> {
        let recipient = profile
            .membership
            .members
            .get(&request.sender_device_id)
            .filter(|d| d.role == Role::Phone && d.key_generation == request.sender_key_generation)
            .ok_or(Failure::Retry)?;
        receipt["request_id"] = json!(request.request_id);
        let mut header = Self::header(
            profile,
            recipient,
            &request.route_id,
            request.request_id.clone(),
            PayloadKind::Result,
            request.operation_class,
            crate::now() as u64 + 23 * 3600,
        );
        header.gateway_id = request.gateway_id.clone();
        let mut private = encoded(&receipt)?;
        if private.len() > 1024 * 1024 {
            private = encoded(
                &json!({"request_id":request.request_id,"state":"uncertain","result":null,"error":"Native work may have completed, but its result exceeds the encrypted relay limit; this request will not execute again"}),
            )?;
        }
        let envelope = checked(crypto::seal(
            &checked(Identity::from_record(&profile.identity))?,
            recipient,
            header,
            &private,
        ))?;
        let text = String::from_utf8(encoded(&envelope)?).map_err(|_| Failure::Retry)?;
        if text.len() > MAX_SMALL - 4096 {
            return Err(Failure::Retry);
        }
        journal(self.connector.journal.encrypted_reclaim_read_cache(
            crate::now(),
            text.len(),
            |id, digest, header, result| accepted_read_cache(profile, id, digest, header, result),
        ))?;
        journal(
            self.connector
                .journal
                .encrypted_result(&request.request_id, &text, crate::now()),
        )?;
        Ok(text)
    }
    async fn flush(&self, _profile: &Profile) -> Result<()> {
        journal(self.connector.journal.encrypted_maintenance(crate::now()))?;
        for (id, header, envelope) in journal(self.connector.journal.encrypted_pending())? {
            let (_local, _authorization, profile) = self.authorized_profile().await?;
            let header: Header = serde_json::from_str(&header).map_err(|_| Failure::Retry)?;
            if !profile
                .membership
                .members
                .contains_key(&header.sender_device_id)
            {
                journal(
                    self.connector
                        .journal
                        .encrypted_delivered(&id, crate::now()),
                )?;
                continue;
            }
            let envelope = if let Some(envelope) = envelope {
                envelope
            } else {
                let receipt = self.recovery_receipt(&_authorization, &header)?;
                self.seal_receipt(&profile, &header, receipt)?
            };
            let mut body = b"{\"envelope\":".to_vec();
            body.extend_from_slice(envelope.as_bytes());
            body.push(b'}');
            match self
                .relay
                .call(
                    Method::POST,
                    &format!("/v2/node/requests/{id}/result"),
                    Some(body),
                    MAX_SMALL,
                )
                .await
            {
                Ok(_) => {}
                Err(error) if matches!(error.status(), Some(404 | 409 | 410)) => {}
                Err(_) => return Err(Failure::Retry),
            }
            journal(
                self.connector
                    .journal
                    .encrypted_delivered(&id, crate::now()),
            )?;
        }
        Ok(())
    }
    fn recovery_receipt(
        &self,
        authorization: &crate::private_state::Store,
        header: &Header,
    ) -> Result<Value> {
        if let Some(digest) = journal(
            self.connector
                .journal
                .mobile_edit_digest(&header.request_id),
        )? {
            let machine = self.machine.borrow();
            return Ok(
                match machine.as_deref().and_then(|machine| {
                    crate::task_edit::recovered(authorization, header, &digest, machine).ok()
                }) {
                    Some(result) => crate::request::receipt("completed", result, None),
                    None => crate::request::receipt(
                        "uncertain",
                        Value::Null,
                        Some(crate::task_edit::NO_PROOF),
                    ),
                },
            );
        }
        Ok(journal(self.connector.journal.encrypted_native_receipt(&header.request_id))?.and_then(|text|serde_json::from_str(&text).ok())
            .unwrap_or_else(||crate::request::receipt("uncertain",Value::Null,Some("Connector stopped before recording this encrypted request; it will not execute again"))))
    }
    #[cfg(test)]
    async fn receive(&self, profile: &Profile, value: Value) -> Result<()> {
        self.receive_before(
            profile,
            value,
            tokio::time::Instant::now() + CLAIM_AUTHORIZATION_WAIT,
        )
        .await
    }
    async fn receive_before(
        &self,
        _profile: &Profile,
        value: Value,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        // Only authorization acquisition may wait/cancel. Once the permanent
        // identity is reserved, native execution must finish without replay.
        let (_local, _authorization, profile) =
            self.authorized_profile_before(Some(deadline)).await?;
        let envelope: EncryptedEnvelope =
            serde_json::from_value(value).map_err(|_| Failure::Retry)?;
        let h = &envelope.header;
        let me = &profile.identity.device;
        if h.kind != PayloadKind::Request
            || h.recipient_device_id != me.device_id
            || h.gateway_id != me.device_id
            || h.expires_at <= crate::now() as u64
            || !crate::pyvalue::canonical_uuid(&h.request_id)
        {
            return Err(Failure::Retry);
        }
        let head = profile
            .historical_heads
            .get(&h.membership_revision)
            .ok_or(Failure::Retry)?;
        let sender = checked(
            profile
                .membership
                .authorized_sender_at_known_head(&envelope, head),
        )?;
        if sender.role != Role::Phone {
            return Err(Failure::Retry);
        }
        let private = checked(crypto::open(
            &checked(Identity::from_record(&profile.identity))?,
            sender,
            h,
            &envelope,
        ))?;
        let mut body = crate::request::parse(&private, 64, 100_000).map_err(|_| Failure::Retry)?;
        let binding = &body["encrypted_transport"];
        let machine = binding["machine_id"]
            .as_str()
            .filter(|m| crate::pyvalue::canonical_uuid(m))
            .ok_or(Failure::Retry)?
            .to_owned();
        if body["request_id"] != h.request_id
            || body["computer_id"] != machine
            || binding["gateway_id"] != h.gateway_id
            || binding["route_id"] != h.route_id
            || body.get("gateway_route").is_some()
        {
            return Err(Failure::Retry);
        }
        // A transport preference, never a native argument. Earlier gateways
        // discard the entire binding and return a normal full inspection.
        let sync = h.operation_class == OperationClass::Read
            && body["operation"] == "inspect"
            && binding[snapshot_sync::FIELD] == true
            && h.membership_head == profile.membership.head;
        let chat = chat_sync::Preference::parse(&body, h.operation_class);
        let object = body.as_object_mut().ok_or(Failure::Retry)?;
        object.remove("encrypted_transport");
        object.insert("expires_at".into(), json!(h.expires_at));
        let local = h.route_id == me.device_id;
        if local {
            if self.machine.borrow().as_deref() != Some(machine.as_str()) {
                return Err(Failure::Retry);
            }
        } else {
            let fleet = self.connector.fleet.as_ref().ok_or(Failure::Retry)?;
            if !fleet
                .routes
                .borrow()
                .get(&h.route_id)
                .is_some_and(|r| r.online && r.machine_id == machine)
            {
                return Err(Failure::Retry);
            }
            object.insert("gateway_route".into(),json!({"schema":1,"route_id":h.route_id,"computer_id":machine,"machine_id":machine}));
        }
        let digest = checked(envelope.digest())?;
        let header = String::from_utf8(encoded(h)?).map_err(|_| Failure::Retry)?;
        if !journal(self.connector.journal.encrypted_reserve(
            &h.request_id,
            &digest,
            &header,
            crate::now(),
        ))? {
            return Ok(());
        }
        if sync {
            self.snapshot_sync.borrow_mut().enable(
                &profile.membership.head,
                &sender.device_id,
                crate::now() as u64,
            );
        }
        let operation = body["operation"].as_str().unwrap_or("");
        if operation == snapshot_sync::RECOVER {
            let now = crate::now() as u64;
            let source = {
                let mut sync = self.snapshot_sync.borrow_mut();
                let payload = &body["payload"];
                if h.operation_class == OperationClass::Read
                    && h.membership_head == profile.membership.head
                    && body["session"] == ""
                    && payload.as_object().is_some_and(|p| p.len() == 1)
                    && sync.enabled(&profile.membership.head, &sender.device_id, now)
                {
                    payload["base"].as_str().and_then(|expected| {
                        sync.recover(
                            &format!("{}/{}", h.route_id, sender.device_id),
                            &machine,
                            expected,
                            now,
                        )
                    })
                } else {
                    None
                }
            };
            let receipt = match source {
                Some(base) => crate::request::receipt("completed", base, None),
                None => crate::request::receipt(
                    "failed",
                    Value::Null,
                    Some("Snapshot base unavailable"),
                ),
            };
            self.seal_receipt(&profile, h, receipt)?;
            return Ok(());
        }
        if matches!(operation, inventory::READER | inventory::ROWS) {
            let now = crate::now() as u64;
            let receipt = if !local || h.operation_class != OperationClass::Read {
                inventory::refuse("Inventory requires an authenticated local read")
            } else {
                match inventory::Request::parse(operation, &body) {
                    Some(inventory::Request::Reader) => {
                        let identity = checked(Identity::from_record(&profile.identity))?;
                        let admission = crate::journal::InventoryOptIn::sign(
                            &profile.membership.workspace_id,
                            &identity,
                            &h.request_id,
                            &digest,
                        );
                        journal(self.connector.journal.inventory_record_reader(
                            &profile.membership.workspace_id,
                            &sender.device_id,
                            sender.key_generation,
                            now,
                            &admission,
                        ))?;
                        crate::request::receipt("completed", json!({"schema": 1}), None)
                    }
                    Some(inventory::Request::Rows { revision, after }) => {
                        if self
                            .inventory_reader_until(&profile, sender, now)?
                            .is_none()
                        {
                            inventory::refuse("Inventory reader opt-in is required")
                        } else if let Some(retained) = self.inventory.borrow().as_ref() {
                            retained.page(revision, after, &h.request_id)?
                        } else {
                            inventory::refuse(inventory::UNAVAILABLE)
                        }
                    }
                    None => inventory::invalid_request(),
                }
            };
            self.seal_receipt(&profile, h, receipt)?;
            return Ok(());
        }
        if h.operation_class == OperationClass::Control
            || (matches!(operation, "send_receipt" | "send_outcome_receipt")
                && h.operation_class != OperationClass::Read)
            || (h.operation_class == OperationClass::Read
                && !zerus_relay::protocol::READS.contains(&operation))
        {
            self.seal_receipt(
                &profile,
                h,
                crate::request::receipt(
                    "failed",
                    Value::Null,
                    Some("Encrypted request class does not match the native operation"),
                ),
            )?;
            return Ok(());
        }
        let qualified = operation == "task_exchange" && crate::task_edit::claims(&body["payload"]);
        if qualified
            && (!local
                || h.operation_class != OperationClass::Mutation
                || !self.native_edits_slot
                || !self.connector.flags.get().task_admitted_edit)
        {
            self.seal_receipt(&profile,h,crate::request::receipt("failed",Value::Null,Some("This task edit is unavailable on this route; keep the draft and use its computer")))?;
            return Ok(());
        }
        let outcome = if qualified {
            journal(
                self.connector
                    .journal
                    .mobile_edit_begin(&h.request_id, &digest),
            )?;
            // Keep the local async gate, transfer only file authorization.
            // Native re-acquires it and fresh-loads membership before any write.
            drop(_authorization);
            crate::task_edit::guarded(
                self.private_dir.to_owned(),
                machine.clone(),
                envelope.clone(),
                Connector::<N>::encrypted_guarded(machine, self.connector.execute(body)),
            )
            .await
        } else if local {
            Connector::<N>::encrypted_guarded(machine, self.connector.execute(body)).await
        } else {
            self.connector.execute(body).await
        };
        match outcome {
            Ok(Outcome::Rejected(error)) => {
                self.seal_receipt(
                    &profile,
                    h,
                    crate::request::receipt("failed", Value::Null, Some(&error)),
                )?;
            }
            Ok(Outcome::Finished(receipt)) => {
                let Some(preference) = chat else {
                    return Ok(());
                };
                // Native admission, bounding and the durable full receipt have
                // already settled. Crash recovery may always send that full copy.
                let receipt = tokio::task::spawn_blocking(move || preference.project(receipt))
                    .await
                    .map_err(|_| Failure::Retry)?;
                self.seal_receipt(&profile, h, receipt)?;
            }
            Ok(_) => {}
            Err(Fatal(error)) => return Err(Failure::Fatal(error)),
        }
        Ok(())
    }
    async fn requests(&self) -> Result<()> {
        if runtime::until_stopped(
            &self.connector.stopping,
            self.connector.snapshot_ready.wait(),
        )
        .await
        .is_none()
        {
            return Ok(());
        }
        let mut delay = 1;
        loop {
            let iteration = async {
                let profile = self.refresh().await?;
                self.flush(&profile).await?;
                let Some(batch) = runtime::until_stopped(
                    &self.connector.stopping,
                    call(
                        self.relay,
                        Method::GET,
                        "/v2/node/requests?wait=25",
                        None,
                        MAX_POLL,
                    ),
                )
                .await
                else {
                    return Ok(false);
                };
                let mut batch = batch?;
                let Value::Array(rows) = batch["requests"].take() else {
                    return Err(Failure::Retry);
                };
                if rows.len() > 1 {
                    return Err(Failure::Retry);
                }
                let received = !rows.is_empty();
                let deadline = tokio::time::Instant::now() + CLAIM_AUTHORIZATION_WAIT;
                let profile = self.refresh_claimed(deadline).await?;
                for row in rows {
                    if self.connector.stopping.is_set() {
                        return Ok(false);
                    }
                    self.receive_before(&profile, row, deadline).await?;
                }
                if self.connector.stopping.is_set() {
                    return Ok(false);
                }
                self.flush(&profile).await?;
                Ok(received)
            };
            let wait = match iteration.await {
                Ok(received) => {
                    delay = 1;
                    // A completed turn has already flushed its durable result.
                    // Yield to heartbeat/stop, then claim the next queued ID
                    // without adding a quarter second to every read. Empty
                    // polls retain their pacing; quota/error waits are separate.
                    if received {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(250)
                    }
                }
                Err(error) => {
                    let Some(wait) = error.request_retry_wait(&mut delay) else {
                        return Err(error);
                    };
                    runtime::log("WARNING","Encrypted request delivery is unavailable; stored identities are preserved");
                    wait
                }
            };
            if self.connector.stopping.is_set() {
                return Ok(());
            }
            if runtime::until_stopped(&self.connector.stopping, tokio::time::sleep(wait))
                .await
                .is_none()
            {
                return Ok(());
            }
        }
    }
}

pub async fn run<N: Native + 'static>(
    connector: &Rc<Connector<N>>,
    relay: &Relay,
    private_dir: &Path,
    native_edits_slot: bool,
    signals: impl Future<Output = ()>,
) -> u8 {
    crate::startup::enter(crate::startup::Stage::EncryptedProfile);
    let Ok(profile) = workspace::load_active(private_dir)
        .inspect_err(|_| crate::startup::refused(crate::startup::Stage::EncryptedProfile))
    else {
        return 1;
    };
    crate::startup::enter(crate::startup::Stage::EncryptedJournal);
    if let Err(error) = connector.journal.encrypted_init(crate::now()) {
        crate::startup::journal(crate::startup::Stage::EncryptedJournal, &error);
        return 1;
    }
    let Ok(generation) = crate::workspace_lifecycle::publish(&profile.state_dir) else {
        return 1;
    };
    let state_dir = profile.state_dir.clone();
    let engine = Engine {
        connector,
        relay,
        private_dir,
        profile: RefCell::new(Rc::new(profile)),
        machine: RefCell::new(None),
        published: RefCell::default(),
        snapshot_acks: RefCell::default(),
        snapshot_sync: RefCell::default(),
        inventory: RefCell::default(),
        authorization: tokio::sync::Mutex::new(()),
        native_edits_slot,
    };
    // Box the large request/heartbeat/monitor futures so their state lives on
    // the heap; the Windows main thread reserves only 1 MiB of stack.
    let requests = Box::pin(async {
        let result = engine.requests().await;
        connector.stopping.set();
        result
    });
    let heartbeat = runtime::until_stopped(
        &connector.stopping,
        Box::pin(async {
            let result = engine.heartbeats().await;
            connector.stopping.set();
            result
        }),
    );
    let work = future::join(heartbeat, requests);
    let monitors = Box::pin(async {
        let signal = async {
            signals.await;
            connector.stopping.set();
        };
        let control =
            crate::workspace_lifecycle::monitor(&connector.stopping, &state_dir, &generation);
        let _ = future::select(std::pin::pin!(signal), std::pin::pin!(control)).await;
        connector.stopping.set();
    });
    let (heartbeat, requests) = match future::select(std::pin::pin!(work), monitors).await {
        Either::Left((result, _)) => result,
        // Stop closes admission and cancels polling. It must not drop a
        // native mutation or release its journal before its outcome settles.
        Either::Right(((), work)) => work.await,
    };
    match (heartbeat, requests) {
        (Some(Err(Failure::Fatal(_))), _) | (_, Err(Failure::Fatal(_))) => {
            runtime::log("ERROR", crate::JOURNAL_FAILURE);
            1
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        journal::Journal,
        native::{NativeError, NativeResult, Output},
        private_state::Store,
        runtime::Settings,
    };
    use crypto::{MembershipAction, MembershipState, MembershipStatement, SignedMembership};
    use std::collections::BTreeMap;
    const MACHINE: &str = "00000000-0000-4000-8000-000000000020";
    const REQUEST: &str = "00000000-0000-4000-8000-000000000021";
    // A gateway on Windows always runs as a Windows gateway, which checks the
    // target session with one more inspect before it dispatches a call.
    const DISPATCH_CALLS: usize = if cfg!(windows) { 2 } else { 1 };
    #[cfg(unix)]
    mod listing_control;
    #[cfg(unix)]
    mod payload_accounting;

    #[cfg(unix)]
    pub(super) fn capture_accounting_plaintext(plain: &[u8]) -> bool {
        payload_accounting::capture(plain)
    }

    #[derive(Default)]
    struct NativeFixture {
        guarded_snapshot: std::cell::Cell<bool>,
        listing: RefCell<Option<Value>>,
        calls: RefCell<Vec<Vec<String>>>,
        payloads: RefCell<Vec<Option<Value>>>,
        observation: RefCell<Option<Observation>>,
        peers: RefCell<Vec<Value>>,
        slow_peer: RefCell<String>,
        peer_started: runtime::Event,
        peer_release: runtime::Event,
        task_endpoint: RefCell<Option<zerus_mobile_task_edit::Endpoint>>,
        before_edit: RefCell<Option<Box<dyn FnOnce()>>>,
        edit_timeout: std::cell::Cell<bool>,
    }
    struct Observation {
        machine: String,
        change_after_listing: bool,
        inventory_reads: usize,
    }
    impl Native for NativeFixture {
        async fn call(&self, call: Call) -> NativeResult {
            self.calls.borrow_mut().push(call.argv.clone());
            self.payloads.borrow_mut().push(call.payload.clone());
            if call.argv == ["swarm", "mobile-peer", "--json"]
                || call.argv == ["swarm", "mobile-peer", "--json", "--ready"]
            {
                let body = call.payload.unwrap();
                let projects = json!({"schema":1,"initialized":true,"node_id":"peer","swarm_id":"fixture",
                    "organization":{"projects":[{"id":"project","name":"Project","folders":[],"sessions":[]}]}});
                let digests = json!({"schema":1,"projects":{"project":{"digest":"a".repeat(64)}}});
                return match body["argv"][0].as_str() {
                    Some("--help") => Ok(Output::Text("Mobile peer catalog ABI: mobile-peer-catalog-v1\nhgs task exchange|digests --json".into())),
                    Some("__mobile-catalog") => Ok(Output::Json(json!({"schema":1,"projects":projects,
                        "digests":digests,"accounts":{"profiles":[]}}))),
                    Some("task") => Ok(Output::Json(digests)),
                    Some("ls") => {
                        if body["via"] == self.slow_peer.borrow().as_str() {
                            self.peer_started.set();
                            self.peer_release.wait().await;
                        }
                        Ok(Output::Json(json!({"host":body["via"],"sessions":[]})))
                    }
                    Some("swarm") => Ok(Output::Json(projects)),
                    Some("account") => Ok(Output::Json(json!({"profiles":[]}))),
                    _ => Err(NativeError::Failed(crate::native::FAILED)),
                };
            }
            if call.argv
                == [
                    "--expect-machine",
                    MACHINE,
                    "inspect",
                    "codex/fixture/sync",
                    "--skip-processes",
                ]
            {
                return Ok(Output::Json(
                    json!({"name":"codex/fixture/sync","agent":"codex",
                    "run_id":"run","conversation_id":"conversation"}),
                ));
            }
            if call.argv == ["--expect-machine", MACHINE, "inspect", "codex/fixture/sync"] {
                return Ok(Output::Json(
                    json!({"name":"codex/fixture/sync","agent":"codex","run_id":"run","conversation_id":"conversation",
                    "events":[{"seq":1,"detail":"message"}],"processes":{"items":[{"command":"large"}]}}),
                ));
            }
            if call.argv == ["--expect-machine", MACHINE, "task", "mobile-edit", "--json"] {
                if let Some(before) = self.before_edit.borrow_mut().take() {
                    before();
                }
                if let Some(endpoint) = self.task_endpoint.borrow().as_ref() {
                    let envelope: EncryptedEnvelope =
                        serde_json::from_value(call.payload.expect("original envelope")).unwrap();
                    let result = endpoint
                        .execute(&envelope, crate::now() as u64)
                        .unwrap_or_else(|error| json!({"ok":false,"error":error.to_string()}));
                    if self.edit_timeout.get() {
                        return Err(NativeError::Failed(crate::native::TIMED_OUT));
                    }
                    return Ok(Output::Json(result));
                }
                if self.edit_timeout.get() {
                    return Err(NativeError::Failed(crate::native::TIMED_OUT));
                }
            }
            if call.argv
                == [
                    "__state",
                    "delivery",
                    "receipt",
                    "codex/fixture/main",
                    "--json",
                ]
            {
                let q = call.payload.as_ref().unwrap();
                if q["schema"] == 2 {
                    return Ok(Output::Json(
                        json!({"schema":2,"request_id":q["request_id"],"message_request_id":q["message_request_id"],
                        "name":"codex/fixture/main","machine_id":q["expected_machine_id"],"session_id":q["expected_session_id"],
                        "run_id":q["expected_run_id"],"conversation_id":q["expected_conversation_id"],"provider":q["provider"],
                        "agent_id":"","native_digest":q["native_digest"],"status":"not_offered","proof":"native_input_lock","reason":"terminal has a draft"}),
                    ));
                }
                return Ok(Output::Json(
                    json!({"schema":1,"request_id":q["request_id"],"message_request_id":q["message_request_id"],
                    "name":"codex/fixture/main","machine_id":q["expected_machine_id"],"session_id":q["expected_session_id"],
                    "run_id":q["expected_run_id"],"conversation_id":q["expected_conversation_id"],"provider":q["provider"],
                    "agent_id":q["agent_id"],"native_digest":q["native_digest"],"status":"submitted","proof":"original_receipt",
                    "submitted_at":1.0,"queued":false}),
                ));
            }
            if let Some(observation) = self.observation.borrow_mut().as_mut() {
                let argv = if call.argv.first().map(String::as_str) == Some("--expect-machine") {
                    if call.argv.get(1) != Some(&observation.machine) {
                        return Err(NativeError::Failed(crate::fleet::LOCAL_CHANGED));
                    }
                    &call.argv[2..]
                } else {
                    &call.argv[..]
                };
                return match argv
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .as_slice()
                {
                    ["--help"] if self.guarded_snapshot.get() => Ok(Output::Text(format!(
                        "{GUARD_ABI}\narchives --json\n{}\n",
                        crate::capabilities::GUARDED_SNAPSHOT
                    ))),
                    ["--help"] => Ok(Output::Text(format!(
                        "{GUARD_ABI}\nmobile-peers --json\nmobile-peer --json\n"
                    ))),
                    ["ls", "--json", "--local", "--no-archives", "--mobile-snapshot"] => {
                        Ok(Output::Json(self.listing.borrow().clone().unwrap()))
                    }
                    ["mobile", "identity", "--json"] => {
                        Ok(Output::Json(json!({"machine_id": observation.machine})))
                    }
                    ["ls", "--json", "--local"] => {
                        if observation.change_after_listing {
                            observation.machine = "00000000-0000-4000-8000-000000000099".into();
                        }
                        Ok(Output::Json(
                            self.listing
                                .borrow()
                                .clone()
                                .unwrap_or_else(|| json!({"sessions": []})),
                        ))
                    }
                    ["swarm", "get"] => Ok(Output::Json(json!({"schema": 1,
                        "initialized": false, "organization": {"projects": []}}))),
                    ["account", "ls"] => Ok(Output::Json(json!({"profiles": []}))),
                    ["swarm", "mobile-peers", "--json"] => {
                        observation.inventory_reads += 1;
                        Ok(Output::Json(json!({"schema": 1,
                            "local": {"machine_id": observation.machine}, "peers": *self.peers.borrow()})))
                    }
                    _ => Err(NativeError::Failed(crate::native::FAILED)),
                };
            }
            Ok(Output::Json(
                json!({"name":"codex/fixture/main","agent":"codex","private":"private native output"}),
            ))
        }
    }
    struct Fixture {
        connector: Rc<Connector<NativeFixture>>,
        phone: Identity,
        private_dir: std::path::PathBuf,
        relay: Relay,
        _temporary: tempfile::TempDir,
    }
    impl Fixture {
        fn new() -> Self {
            let temporary = tempfile::tempdir().unwrap();
            let private_dir = temporary.path().join("workspace-private");
            let computer = Identity::generate(
                "00000000-0000-4000-8000-000000000001".into(),
                Role::Computer,
            )
            .unwrap();
            let phone =
                Identity::generate("00000000-0000-4000-8000-000000000002".into(), Role::Phone)
                    .unwrap();
            let genesis = SignedMembership::sign(
                MembershipStatement {
                    workspace_id: "00000000-0000-4000-8000-000000000003".into(),
                    revision: 0,
                    previous_head: crypto::encode(&[0; 32]),
                    issuer_device_id: computer.public().device_id.clone(),
                    issuer_key_generation: 1,
                    action: MembershipAction::Add,
                    device: Some(computer.public().clone()),
                    revoked_device_id: None,
                },
                &computer,
            )
            .unwrap();
            let mut membership = MembershipState::from_genesis(&genesis).unwrap();
            let mut historical_heads = BTreeMap::from([(0, membership.head.clone())]);
            membership
                .apply_next(
                    &SignedMembership::sign(
                        MembershipStatement {
                            workspace_id: membership.workspace_id.clone(),
                            revision: 1,
                            previous_head: membership.head.clone(),
                            issuer_device_id: computer.public().device_id.clone(),
                            issuer_key_generation: 1,
                            action: MembershipAction::Add,
                            device: Some(phone.public().clone()),
                            revoked_device_id: None,
                        },
                        &computer,
                    )
                    .unwrap(),
                )
                .unwrap();
            historical_heads.insert(1, membership.head.clone());
            let profile = Profile {
                server_url: "http://127.0.0.1:1".into(),
                workspace_name: "Private workspace".into(),
                computer_name: "Private computer".into(),
                node_token: crypto::encode(&[1; 32]),
                identity: computer.to_record(),
                membership,
                historical_heads,
                state_dir: private_dir.join(format!("receipts-{}", computer.public().device_id)),
            };
            let store = Store::lock(&private_dir, true).unwrap();
            store
                .replace("active.json", "", &serde_json::to_vec(&profile).unwrap())
                .unwrap();
            drop(store);
            let relay = workspace::relay(&profile, true).unwrap();
            Self {
                connector: Self::open_connector(&profile),
                phone,
                private_dir,
                relay,
                _temporary: temporary,
            }
        }
        fn open_connector(profile: &Profile) -> Rc<Connector<NativeFixture>> {
            let journal =
                Journal::open(&profile.state_dir, "encrypted-test", crate::now()).unwrap();
            journal.encrypted_init(crate::now()).unwrap();
            let connector = Rc::new(Connector::new(
                NativeFixture::default(),
                journal,
                Settings {
                    interval: 1.0,
                    binding: "encrypted-test".into(),
                    default_timeout: 1.0,
                    clock_scale: 1.0,
                },
                Box::new(crate::now),
            ));
            connector
                .state
                .borrow_mut()
                .sessions
                .insert("codex/fixture/main".into());
            connector
        }
        #[cfg(not(windows))]
        fn bind_native_task(&self) -> (std::path::PathBuf, zerus_replica::TaskDoc) {
            use zerus_replica::{Actor, NewTask, ProjectStore, Stage, Target};
            let profile = workspace::load_active(&self.private_dir).unwrap();
            let root = self._temporary.path().join("replica");
            let task = {
                let store = ProjectStore::open(&root, "project-1").unwrap();
                let mut task = zerus_replica::TaskDoc::create(NewTask {
                    project: "project-1",
                    id: "T-native",
                    text: "Original requirement",
                    stage: Stage::Todo,
                    target: Target::Any,
                    author: Actor::Person,
                    rank: "V",
                    now: 1,
                })
                .unwrap();
                store.save(&mut task).unwrap();
                task
            };
            let config = self._temporary.path().join("connector.json");
            crate::workspace_cli::replace_config(
                &config,
                "",
                &json!({"server_url":profile.server_url,"state_dir":profile.state_dir,
            "encrypted_workspace":{"version":1,"state_dir":self.private_dir}}),
            )
            .unwrap();
            *self.connector.native.task_endpoint.borrow_mut() = Some(
                zerus_mobile_task_edit::Endpoint::configured(root.clone(), config, MACHINE.into())
                    .unwrap(),
            );
            (root, task)
        }
        fn engine(&self) -> Engine<'_, NativeFixture> {
            Engine {
                connector: &self.connector,
                relay: &self.relay,
                private_dir: &self.private_dir,
                profile: RefCell::new(Rc::new(workspace::load_active(&self.private_dir).unwrap())),
                machine: RefCell::new(Some(MACHINE.into())),
                published: RefCell::default(),
                snapshot_acks: RefCell::default(),
                snapshot_sync: RefCell::default(),
                inventory: RefCell::default(),
                authorization: tokio::sync::Mutex::new(()),
                native_edits_slot: true,
            }
        }
        fn request(
            &self,
            profile: &Profile,
            id: &str,
            route: &str,
            extra: &str,
        ) -> EncryptedEnvelope {
            let me = &profile.identity.device;
            let h = Header {
                workspace_id: profile.membership.workspace_id.clone(),
                sender_device_id: self.phone.public().device_id.clone(),
                recipient_device_id: me.device_id.clone(),
                sender_key_generation: 1,
                recipient_key_generation: 1,
                gateway_id: me.device_id.clone(),
                route_id: route.into(),
                request_id: id.into(),
                kind: PayloadKind::Request,
                operation_class: OperationClass::Read,
                expires_at: crate::now() as u64 + 300,
                membership_revision: profile.membership.revision,
                membership_head: profile.membership.head.clone(),
            };
            crypto::seal(&self.phone,me,h,&serde_json::to_vec(&json!({"request_id":id,"computer_id":MACHINE,"session":"codex/fixture/main","operation":"inspect","private_extra":extra,"encrypted_transport":{"gateway_id":me.device_id,"route_id":route,"machine_id":MACHINE}})).unwrap()).unwrap()
        }
        fn edit_request(&self, profile: &Profile) -> EncryptedEnvelope {
            use base64::Engine as _;
            let me = &profile.identity.device;
            let mut header = self
                .request(profile, REQUEST, &me.device_id, "fixture")
                .header;
            header.operation_class = OperationClass::Mutation;
            let body = json!({"request_id":REQUEST,"computer_id":MACHINE,"session":"","operation":"task_exchange",
                "payload":{"schema":1,"project":"project-1","inventory":{"project":{},"tasks":{}},"updates":[{
                    "task":"00000000-0000-4000-8000-000000000030","bytes":base64::engine::general_purpose::STANDARD.encode(b"ZERUSME1\0\0\0\0")}]},
                "encrypted_transport":{"gateway_id":me.device_id,"route_id":me.device_id,"machine_id":MACHINE}});
            crypto::seal(&self.phone, me, header, &serde_json::to_vec(&body).unwrap()).unwrap()
        }
    }

    #[tokio::test]
    async fn inventory_reader_is_a_local_authenticated_read() {
        let mut f = Fixture::new();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let me = &profile.identity.device;
        let header = f.request(&profile, REQUEST, &me.device_id, "").header;
        let body = json!({
            "request_id": REQUEST, "computer_id": MACHINE, "operation": "inventory_reader",
            "session": "", "payload": {"schema": 1, "request_id": REQUEST},
            "encrypted_transport": {
                "gateway_id": me.device_id, "route_id": me.device_id, "machine_id": MACHINE,
            },
        });
        let request = crypto::seal(&f.phone, me, header, &encoded(&body).unwrap()).unwrap();
        let wire = serde_json::to_value(request).unwrap();
        f.engine().receive(&profile, wire.clone()).await.unwrap();
        let pending = f.connector.journal.encrypted_pending().unwrap();
        let response: EncryptedEnvelope =
            serde_json::from_str(pending[0].2.as_deref().unwrap()).unwrap();
        let private = crypto::open(&f.phone, me, &response.header, &response).unwrap();
        let receipt: Value = serde_json::from_slice(&private).unwrap();
        assert_eq!(receipt["state"], "completed", "{receipt}");
        assert_eq!(response.header.operation_class, OperationClass::Read);
        assert!(f.connector.native.calls.borrow().is_empty());
        let path = profile.state_dir.join(crate::journal::JOURNAL);
        let workspace = crate::config::WorkspaceIdentity {
            workspace: profile.membership.workspace_id.clone(),
            gateway: me.clone(),
        };
        let check = || {
            crate::check::journal(
                &path,
                "encrypted-test",
                crate::fsguard::LockState::Held,
                Some(&workspace),
            )
        };
        let before = std::fs::read(&path).unwrap();
        let report = check();
        assert_eq!(report["ok"], true, "{report}");
        drop(f.connector);
        f.connector = Fixture::open_connector(&profile);
        f.engine().receive(&profile, wire).await.unwrap();
        assert_eq!(f.connector.journal.encrypted_pending().unwrap(), pending);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(f.connector.native.calls.borrow().is_empty());

        // The signed first admission survives reader and result retention.
        f.connector
            .journal
            .encrypted_delivered(REQUEST, crate::now())
            .unwrap();
        f.connector
            .journal
            .encrypted_maintenance(crate::now() + crate::journal::MUTATION_SECONDS + 1.0)
            .unwrap();
        assert_eq!(check()["ok"], true);
        let db = rusqlite::Connection::open(&path).unwrap();
        let retained: (i64, bool) = db
            .query_row(
                "SELECT (SELECT count(*) FROM encrypted_inventory_readers),
                    result IS NULL FROM encrypted_requests WHERE request_id=?",
                [REQUEST],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(retained, (0, true));
        db.execute(
            "UPDATE metadata SET value=json_set(value,'$.signature', '') WHERE key=?",
            [crate::journal::INVENTORY_OPT_IN],
        )
        .unwrap();
        let report = check();
        assert_eq!(report["ok"], false, "{report}");
        assert_eq!(report["unexpected_objects"], json!([]), "{report}");
        db.execute(
            "DELETE FROM metadata WHERE key=?",
            [crate::journal::INVENTORY_OPT_IN],
        )
        .unwrap();
        let report = check();
        assert_eq!(report["ok"], false, "{report}");
        assert_eq!(report["unexpected_objects"], json!([]), "{report}");
    }

    #[tokio::test]
    async fn a_dormant_encrypted_journal_replays_without_materializing_inventory() {
        let mut f = Fixture::new();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = f.request(&profile, REQUEST, &profile.identity.device.device_id, "");
        let wire = serde_json::to_value(&envelope).unwrap();
        f.engine().receive(&profile, wire.clone()).await.unwrap();
        let receipt = f
            .connector
            .journal
            .encrypted_native_receipt(REQUEST)
            .unwrap()
            .unwrap();
        let receipt: Value = serde_json::from_str(&receipt).unwrap();
        assert_eq!(receipt["state"], "completed");
        f.engine()
            .seal_receipt(&profile, &envelope.header, receipt)
            .unwrap();
        let pending = f.connector.journal.encrypted_pending().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].2.is_some());
        let path = profile.state_dir.join(crate::journal::JOURNAL);
        let before = std::fs::read(&path).unwrap();
        drop(f.connector);
        f.connector = Fixture::open_connector(&profile);
        f.engine().receive(&profile, wire).await.unwrap();
        assert_eq!(f.connector.journal.encrypted_pending().unwrap(), pending);
        assert!(f.connector.native.calls.borrow().is_empty());
        assert!(
            std::fs::read(&path).unwrap() == before,
            "replay changed the dormant journal"
        );
        let db = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let inventory_objects: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name LIKE '%encrypted_inventory%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let proof: i64 = db
            .query_row(
                "SELECT count(*) FROM metadata WHERE key=?",
                [crate::journal::INVENTORY_OPT_IN],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!((inventory_objects, proof), (0, 0));
    }

    #[tokio::test]
    async fn windows_gateway_refuses_task_edits_even_when_the_fixture_advertises_them() {
        let f = Fixture::new();
        let mut flags = f.connector.flags.get().windows_local();
        assert!(!flags.task_admitted_edit);
        // A claimed capability cannot widen the Windows gateway contract.
        flags.task_exchange = true;
        flags.task_admitted_edit = true;
        f.connector.flags.set(flags);
        f.connector.state.borrow_mut().snapshot_seen_at = Some(f.connector.clock());
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = serde_json::to_value(f.edit_request(&profile)).unwrap();
        engine.receive(&profile, envelope.clone()).await.unwrap();
        let original = f
            .connector
            .journal
            .encrypted_native_receipt(REQUEST)
            .unwrap()
            .unwrap();
        let receipt: Value = serde_json::from_str(&original).unwrap();
        assert_eq!(receipt["state"], "failed");
        assert_eq!(
            receipt["error"],
            "operation is unavailable on a Windows local gateway"
        );
        assert!(f.connector.native.calls.borrow().is_empty());
        assert!(!f._temporary.path().join("replica").exists());
        engine.receive(&profile, envelope).await.unwrap();
        assert_eq!(
            f.connector
                .journal
                .encrypted_native_receipt(REQUEST)
                .unwrap(),
            Some(original)
        );
        assert!(f.connector.native.calls.borrow().is_empty());
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_qualified_edit_keeps_unknown_without_native_proof_and_forwards_the_original_envelope(
    ) {
        let f = Fixture::new();
        let mut flags = f.connector.flags.get();
        flags.task_exchange = true;
        flags.task_admitted_edit = true;
        // WhiteWh fork: a Windows connector is always a Windows gateway, which
        // never takes task edits; this route is the ordinary gateway's.
        flags.windows_gateway = false;
        f.connector.flags.set(flags);
        f.connector.state.borrow_mut().snapshot_seen_at = Some(f.connector.clock());
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = f.edit_request(&profile);
        let original = serde_json::to_value(&envelope).unwrap();
        engine.receive(&profile, original.clone()).await.unwrap();
        let receipt: Value = serde_json::from_str(
            &f.connector
                .journal
                .encrypted_native_receipt(REQUEST)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            receipt["state"], "uncertain",
            "an unproven native stdout became a known result"
        );
        assert_eq!(
            *f.connector.native.calls.borrow(),
            [vec![
                "--expect-machine",
                MACHINE,
                "task",
                "mobile-edit",
                "--json"
            ]]
        );
        assert_eq!(*f.connector.native.payloads.borrow(), [Some(original)]);
        assert_eq!(
            f.connector.journal.mobile_edit_digest(REQUEST).unwrap(),
            Some(envelope.digest().unwrap())
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_timeout_without_native_proof_stays_unknown_and_is_not_replayed() {
        let f = Fixture::new();
        let mut flags = f.connector.flags.get();
        flags.task_exchange = true;
        flags.task_admitted_edit = true;
        // WhiteWh fork: a Windows connector is always a Windows gateway, which
        // never takes task edits; this route is the ordinary gateway's.
        flags.windows_gateway = false;
        f.connector.flags.set(flags);
        f.connector.native.edit_timeout.set(true);
        f.connector.state.borrow_mut().snapshot_seen_at = Some(f.connector.clock());
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = serde_json::to_value(f.edit_request(&profile)).unwrap();
        engine.receive(&profile, envelope.clone()).await.unwrap();
        engine.receive(&profile, envelope).await.unwrap();
        let receipt: Value = serde_json::from_str(
            &f.connector
                .journal
                .encrypted_native_receipt(REQUEST)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["state"], "uncertain");
        assert!(receipt["error"]
            .as_str()
            .unwrap()
            .contains("matching durable native result"));
        assert_eq!(f.connector.native.calls.borrow().len(), 1);
    }

    #[tokio::test]
    async fn missing_native_capability_wrong_class_or_a_foreign_configuration_never_starts_an_edit()
    {
        for guard in ["capability", "class", "configuration"] {
            let f = Fixture::new();
            let mut flags = f.connector.flags.get();
            flags.task_exchange = true;
            flags.task_admitted_edit = guard != "capability";
            f.connector.flags.set(flags);
            f.connector.state.borrow_mut().snapshot_seen_at = Some(f.connector.clock());
            let mut engine = f.engine();
            if guard == "configuration" {
                engine.native_edits_slot = false;
            }
            let profile = workspace::load_active(&f.private_dir).unwrap();
            let mut envelope = f.edit_request(&profile);
            if guard == "class" {
                let identity = crypto::Identity::from_record(&profile.identity).unwrap();
                let plain =
                    crypto::open(&identity, f.phone.public(), &envelope.header, &envelope).unwrap();
                let mut header = envelope.header;
                header.operation_class = OperationClass::Read;
                envelope =
                    crypto::seal(&f.phone, &profile.identity.device, header, &plain).unwrap();
            }
            engine
                .receive(&profile, serde_json::to_value(envelope).unwrap())
                .await
                .unwrap();
            assert!(
                f.connector.native.calls.borrow().is_empty(),
                "started without {guard}"
            );
            assert!(f
                .connector
                .journal
                .mobile_edit_digest(REQUEST)
                .unwrap()
                .is_none());
        }
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_revocation_in_the_file_guard_handoff_cannot_issue_a_native_permit() {
        use base64::Engine as _;
        use zerus_replica::mobile_edit::wire::{
            Command as EditCommand, Frame, Header as EditHeader,
        };
        let f = Fixture::new();
        let (root, task) = f.bind_native_task();
        let mut flags = f.connector.flags.get();
        flags.task_exchange = true;
        flags.task_admitted_edit = true;
        // WhiteWh fork: a Windows connector is always a Windows gateway, which
        // never takes task edits; this route is the ordinary gateway's.
        flags.windows_gateway = false;
        f.connector.flags.set(flags);
        f.connector.state.borrow_mut().snapshot_seen_at = Some(f.connector.clock());
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let mut request = f.edit_request(&profile);
        let identity = crypto::Identity::from_record(&profile.identity).unwrap();
        let mut body: Value = serde_json::from_slice(
            &crypto::open(&identity, f.phone.public(), &request.header, &request).unwrap(),
        )
        .unwrap();
        let frame = Frame {
            header: EditHeader {
                project: "project-1".into(),
                task: task.uuid().into(),
                command: EditCommand::Qualify {
                    phone_store: "00000000-0000-4000-8000-000000000032".into(),
                    edit_id: "00000000-0000-4000-8000-000000000031".into(),
                    seal: task.cutover_seal().unwrap().unwrap().identity(),
                    version: task.applied_version().unwrap(),
                },
            },
            body: vec![],
        };
        body["payload"]["updates"] = json!([{"task":task.uuid(),"bytes":base64::engine::general_purpose::STANDARD.encode(frame.encode().unwrap())}]);
        request = crypto::seal(
            &f.phone,
            &profile.identity.device,
            request.header,
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
        let directory = f.private_dir.clone();
        let phone = f.phone.public().device_id.clone();
        *f.connector.native.before_edit.borrow_mut() = Some(Box::new(move || {
            let guard = Store::lock(&directory, false)
                .expect("connector must have released only its file guard");
            let mut current = Profile::load_locked(&guard).unwrap();
            current.membership.members.remove(&phone);
            current.membership.revoked_device_ids.insert(phone);
            let revision = Store::revision(guard.read("active.json").unwrap().as_deref());
            guard
                .replace(
                    "active.json",
                    &revision,
                    &serde_json::to_vec(&current).unwrap(),
                )
                .unwrap();
        }));
        let engine = f.engine();
        let _result = engine
            .receive(&profile, serde_json::to_value(request).unwrap())
            .await;
        assert_eq!(f.connector.native.calls.borrow().len(), 1);
        let guard = Store::lock(&f.private_dir, false).unwrap();
        assert!(guard
            .read(&format!("mobile-request-{REQUEST}.json"))
            .unwrap()
            .is_none());
        let store = zerus_replica::ProjectStore::open(&root, "project-1").unwrap();
        assert_eq!(store.load(task.uuid()).unwrap().revision(), task.revision());
    }

    #[tokio::test]
    async fn qualified_restart_flush_ignores_an_unproven_failed_inner_receipt() {
        let f = Fixture::new();
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = f.edit_request(&profile);
        let digest = envelope.digest().unwrap();
        f.connector
            .journal
            .encrypted_reserve(
                REQUEST,
                &digest,
                &serde_json::to_string(&envelope.header).unwrap(),
                crate::now(),
            )
            .unwrap();
        f.connector
            .journal
            .mobile_edit_begin(REQUEST, &digest)
            .unwrap();
        f.connector
            .journal
            .claim(REQUEST, "task_exchange", Some("fixture-hash"), crate::now())
            .unwrap();
        f.connector
            .journal
            .finish(
                REQUEST,
                &crate::request::receipt("failed", Value::Null, Some("old read recovery")),
                crate::now(),
            )
            .unwrap();
        let (_, authorization, current) = engine.authorized_profile().await.unwrap();
        let receipt = engine
            .recovery_receipt(&authorization, &envelope.header)
            .unwrap();
        assert_eq!(receipt["state"], "uncertain");
        let sealed = engine
            .seal_receipt(&current, &envelope.header, receipt)
            .unwrap();
        let result: EncryptedEnvelope = serde_json::from_str(&sealed).unwrap();
        let plain =
            crypto::open(&f.phone, &profile.identity.device, &result.header, &result).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&plain).unwrap()["state"],
            "uncertain"
        );
        assert!(
            f.connector.native.calls.borrow().is_empty(),
            "flush replayed a native call"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn the_local_encrypted_route_qualifies_applies_and_replays_no_native_write() {
        use base64::Engine as _;
        use zerus_replica::{
            mobile_edit::wire::{Command, Frame, Header as EditHeader},
            ProjectStore,
        };
        let f = Fixture::new();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let (root, task) = f.bind_native_task();
        let mut flags = f.connector.flags.get();
        flags.task_exchange = true;
        flags.task_admitted_edit = true;
        // WhiteWh fork: a Windows connector is always a Windows gateway, which
        // never takes task edits; this route is the ordinary gateway's.
        flags.windows_gateway = false;
        f.connector.flags.set(flags);
        f.connector.state.borrow_mut().snapshot_seen_at = Some(f.connector.clock());
        let engine = f.engine();
        let edit = "00000000-0000-4000-8000-000000000031";
        let phone_store = "00000000-0000-4000-8000-000000000032";
        let make = |id: &str, frame: Frame| {
            let me = &profile.identity.device;
            let mut header = f.request(&profile, id, &me.device_id, "fixture").header;
            header.operation_class = OperationClass::Mutation;
            let body = json!({"request_id":id,"computer_id":MACHINE,"session":"","operation":"task_exchange",
                "payload":{"schema":1,"project":"project-1","inventory":{"project":{},"tasks":{}},"updates":[{"task":task.uuid(),"bytes":base64::engine::general_purpose::STANDARD.encode(frame.encode().unwrap())}]},
                "encrypted_transport":{"gateway_id":me.device_id,"route_id":me.device_id,"machine_id":MACHINE}});
            crypto::seal(&f.phone, me, header, &serde_json::to_vec(&body).unwrap()).unwrap()
        };
        let qualification = make(
            REQUEST,
            Frame {
                header: EditHeader {
                    project: "project-1".into(),
                    task: task.uuid().into(),
                    command: Command::Qualify {
                        phone_store: phone_store.into(),
                        edit_id: edit.into(),
                        seal: task.cutover_seal().unwrap().unwrap().identity(),
                        version: task.applied_version().unwrap(),
                    },
                },
                body: vec![],
            },
        );
        engine
            .receive(&profile, serde_json::to_value(&qualification).unwrap())
            .await
            .unwrap();
        let first: Value = serde_json::from_str(
            &f.connector
                .journal
                .encrypted_native_receipt(REQUEST)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(first["state"], "completed");
        assert_eq!(first["result"]["state"], "completed");
        let receipt: zerus_replica::mobile_edit::Receipt =
            serde_json::from_value(first["result"]["result"]["receipt"].clone()).unwrap();
        let body=serde_json::to_vec(&json!({"version":1,"project":"project-1","task":task.uuid(),"edit_id":edit,"receipt_nonce":receipt.nonce,
            "edits":[{"kind":"comment","text":"One real native comment","attachments":[]}]})).unwrap();
        let update = make(
            edit,
            Frame {
                header: EditHeader {
                    project: "project-1".into(),
                    task: task.uuid().into(),
                    command: Command::Apply {
                        phone_store: phone_store.into(),
                        edit_id: edit.into(),
                        receipt_nonce: receipt.nonce,
                    },
                },
                body,
            },
        );
        let value = serde_json::to_value(&update).unwrap();
        f.connector.native.edit_timeout.set(true);
        engine.receive(&profile, value.clone()).await.unwrap();
        engine.receive(&profile, value).await.unwrap();
        let answer: Value = serde_json::from_str(
            &f.connector
                .journal
                .encrypted_native_receipt(edit)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(answer["state"], "completed");
        assert_eq!(answer["result"]["state"], "completed");
        let store = ProjectStore::open(&root, "project-1").unwrap();
        let current = store.load(task.uuid()).unwrap();
        assert_eq!(
            current
                .view()
                .unwrap()
                .log
                .iter()
                .filter(|entry| entry.text == "One real native comment")
                .count(),
            1
        );
        assert_eq!(
            f.connector.native.calls.borrow().len(),
            2,
            "the captured original was executed again"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn protected_observation_guards_snapshot_and_direct_peer_discovery() {
        let f = Fixture::new();
        *f.connector.native.observation.borrow_mut() = Some(Observation {
            machine: MACHINE.into(),
            change_after_listing: false,
            inventory_reads: 0,
        });
        let engine = f.engine();
        engine.observe_local(MACHINE).await.unwrap();
        engine.discover_peers(MACHINE).await;
        let calls = f.connector.native.calls.borrow();
        assert!(calls.iter().all(|argv| {
            argv.starts_with(&["--expect-machine".to_owned(), MACHINE.to_owned()])
        }));
        assert_eq!(
            calls.last().unwrap(),
            &[
                "--expect-machine",
                MACHINE,
                "swarm",
                "mobile-peers",
                "--json"
            ]
        );
        assert_eq!(
            f.connector
                .fleet
                .as_ref()
                .unwrap()
                .local_id
                .borrow()
                .as_deref(),
            Some(MACHINE)
        );
        assert_eq!(
            f.connector
                .native
                .observation
                .borrow()
                .as_ref()
                .unwrap()
                .inventory_reads,
            1
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn discovery_refuses_a_machine_changed_after_the_guarded_listing() {
        let f = Fixture::new();
        *f.connector.native.observation.borrow_mut() = Some(Observation {
            machine: MACHINE.into(),
            change_after_listing: true,
            inventory_reads: 0,
        });
        let engine = f.engine();
        engine.observe_local(MACHINE).await.unwrap();
        engine.discover_peers(MACHINE).await;
        assert_eq!(
            f.connector.native.calls.borrow().last().unwrap(),
            &[
                "--expect-machine",
                MACHINE,
                "swarm",
                "mobile-peers",
                "--json"
            ]
        );
        assert_eq!(
            f.connector
                .native
                .observation
                .borrow()
                .as_ref()
                .unwrap()
                .inventory_reads,
            0
        );
        let fleet = f.connector.fleet.as_ref().unwrap();
        assert!(fleet.local_id.borrow().is_none());
        assert!(fleet.routes.borrow().is_empty());
        // A fresh identity probe verifies the change and stops this generation.
        assert!(engine.local_identity().await.is_err());
        assert!(f.connector.stopping.is_set());
    }
    #[tokio::test]
    async fn authenticated_native_dispatch_is_guarded_and_every_read_identity_is_permanent() {
        assert_authenticated_native_dispatch(cfg!(windows)).await;
    }
    #[tokio::test]
    async fn encrypted_terminal_negative_is_an_authenticated_original_only_read() {
        let f = Fixture::new();
        f.connector.flags.set(crate::capabilities::Flags::from_help(
            "native-send-outcome-v2\ndelivery-receipt-v1\nmobile-peer-send-outcome-v2\nsession-id-selector-v1\nmobile-peer-session-id-v1"));
        let vectors: Value =
            serde_json::from_str(include_str!("../../vectors/send_outcome/outcomes.json")).unwrap();
        let mut body = vectors["vectors"][0]["read"].clone();
        body["request_id"] = json!(REQUEST);
        body["computer_id"] = json!(MACHINE);
        body["session"] = json!("codex/fixture/main");
        body["payload"]["request_id"] = json!(REQUEST);
        let b = &mut body["payload"]["binding"];
        b["computer_id"] = json!(MACHINE);
        b["machine_id"] = json!(MACHINE);
        b["session"] = json!("codex/fixture/main");
        body["payload"]["binding_sha256"] =
            json!(zerus_relay::send_outcome::binding_digest(&body["payload"]["binding"]).unwrap());
        let original = body["payload"]["binding"]["message_request_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let old = crate::request::receipt("uncertain", Value::Null, Some("lost original result"));
        f.connector
            .journal
            .claim(
                &original,
                "send_outcome",
                Some("original-hash"),
                crate::now(),
            )
            .unwrap();
        f.connector
            .journal
            .finish(&original, &old, crate::now())
            .unwrap();
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let me = &profile.identity.device;
        let header = f.request(&profile, REQUEST, &me.device_id, "").header;
        body["encrypted_transport"] =
            json!({"gateway_id":me.device_id,"route_id":me.device_id,"machine_id":MACHINE});
        let envelope = crypto::seal(
            &f.phone,
            me,
            header.clone(),
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
        engine
            .receive(&profile, serde_json::to_value(envelope).unwrap())
            .await
            .unwrap();
        let stored = f
            .connector
            .journal
            .encrypted_native_receipt(REQUEST)
            .unwrap()
            .unwrap();
        let receipt: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(receipt["result"]["status"], "not_offered", "{receipt}");
        assert_eq!(f.connector.native.calls.borrow().len(), 1);
        assert_eq!(
            f.connector
                .journal
                .pending()
                .unwrap()
                .iter()
                .find(|(id, _)| id == &original)
                .unwrap()
                .1,
            crate::request::receipt_text(&old).unwrap()
        );
        let sealed = engine
            .seal_receipt(&profile, &header, receipt.clone())
            .unwrap();
        let sealed: EncryptedEnvelope = serde_json::from_str(&sealed).unwrap();
        assert_eq!(sealed.header.operation_class, OperationClass::Read);
        let opened = crypto::open(&f.phone, me, &sealed.header, &sealed).unwrap();
        let proof: Value = serde_json::from_slice(&opened).unwrap();
        assert_eq!(proof["result"], receipt["result"]);
        let bad_id = uuid::Uuid::new_v4().to_string();
        let mut bad_body = body.clone();
        bad_body["request_id"] = json!(bad_id);
        bad_body["payload"]["request_id"] = json!(bad_id);
        let mut wrong_class = header.clone();
        wrong_class.request_id = bad_id.clone();
        wrong_class.operation_class = OperationClass::Mutation;
        let envelope = crypto::seal(
            &f.phone,
            me,
            wrong_class,
            &serde_json::to_vec(&bad_body).unwrap(),
        )
        .unwrap();
        engine
            .receive(&profile, serde_json::to_value(envelope).unwrap())
            .await
            .unwrap();
        assert_eq!(f.connector.native.calls.borrow().len(), 1);
        assert!(f
            .connector
            .journal
            .encrypted_native_receipt(&bad_id)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn encrypted_send_receipt_is_an_authenticated_read_and_keeps_the_original_uncertain() {
        for windows in [false, true] {
            let f = Fixture::new();
            let mut flags = crate::capabilities::Flags::from_help(crate::send_receipt::HELP_MARKER);
            flags.windows_gateway = windows;
            f.connector.flags.set(flags);
            let mut intent: Value = serde_json::from_str::<Value>(include_str!(
                "../../vectors/send_receipt/intents.json"
            ))
            .unwrap()["vectors"][0]["intent"]
                .clone();
            intent["computer_id"] = json!(MACHINE);
            intent["machine_id"] = json!(MACHINE);
            intent["session"] = json!("codex/fixture/main");
            let original = intent["payload"]["request_id"].as_str().unwrap();
            let old =
                crate::request::receipt("uncertain", Value::Null, Some("lost original result"));
            f.connector
                .journal
                .claim(original, "send", Some("original-hash"), crate::now())
                .unwrap();
            f.connector
                .journal
                .finish(original, &old, crate::now())
                .unwrap();
            let before = f.connector.journal.pending().unwrap();
            f.connector
                .state
                .borrow_mut()
                .session_ids
                .insert("run".into(), intent["session_id"].as_str().unwrap().into());
            let engine = f.engine();
            let profile = workspace::load_active(&f.private_dir).unwrap();
            let me = &profile.identity.device;
            let header = f.request(&profile, REQUEST, &me.device_id, "").header;
            let body = json!({"request_id":REQUEST,"computer_id":MACHINE,"session":"codex/fixture/main","operation":"send_receipt",
                "payload":{"schema":1,"request_id":REQUEST,"intent_sha256":zerus_relay::send_receipt::intent_digest(&intent).unwrap(),"intent":intent},
                "encrypted_transport":{"gateway_id":me.device_id,"route_id":me.device_id,"machine_id":MACHINE}});
            let envelope = crypto::seal(
                &f.phone,
                me,
                header.clone(),
                &serde_json::to_vec(&body).unwrap(),
            )
            .unwrap();
            let value = serde_json::to_value(&envelope).unwrap();
            engine.receive(&profile, value.clone()).await.unwrap();
            engine.receive(&profile, value).await.unwrap();
            let stored = f
                .connector
                .journal
                .encrypted_native_receipt(REQUEST)
                .unwrap()
                .unwrap();
            let result: Value = serde_json::from_str(&stored).unwrap();
            assert_eq!(result["state"], "completed", "{result}");
            assert_eq!(result["result"]["status"], "submitted");
            assert_eq!(f.connector.native.calls.borrow().len(), 1);
            assert_eq!(
                f.connector
                    .journal
                    .pending()
                    .unwrap()
                    .iter()
                    .find(|(id, _)| id == original),
                before.iter().find(|(id, _)| id == original)
            );
            let sealed = engine.seal_receipt(&profile, &header, result).unwrap();
            let sealed: EncryptedEnvelope = serde_json::from_str(&sealed).unwrap();
            assert_eq!(sealed.header.operation_class, OperationClass::Read);
            let opened = crypto::open(&f.phone, me, &sealed.header, &sealed).unwrap();
            let proof: Value = serde_json::from_slice(&opened).unwrap();
            assert_eq!(proof["result"]["message_request_id"], original);
            let bad_id = uuid::Uuid::new_v4().to_string();
            let mut bad_body = body.clone();
            bad_body["request_id"] = json!(bad_id);
            bad_body["payload"]["request_id"] = json!(bad_id);
            let mut wrong_class = header.clone();
            wrong_class.request_id = bad_id.clone();
            wrong_class.operation_class = OperationClass::Mutation;
            let wrong_class = crypto::seal(
                &f.phone,
                me,
                wrong_class,
                &serde_json::to_vec(&bad_body).unwrap(),
            )
            .unwrap();
            engine
                .receive(&profile, serde_json::to_value(wrong_class).unwrap())
                .await
                .unwrap();
            assert_eq!(f.connector.native.calls.borrow().len(), 1);
            assert!(f
                .connector
                .journal
                .encrypted_native_receipt(&bad_id)
                .unwrap()
                .is_none());
        }
    }
    #[tokio::test]
    async fn chat_sync_is_only_a_wire_preference_and_replays_the_same_ciphertext() {
        assert_chat_sync_replay(false).await;
    }

    #[tokio::test]
    async fn windows_chat_sync_checks_the_provider_once_before_replaying_ciphertext() {
        assert_chat_sync_replay(true).await;
    }

    async fn assert_chat_sync_replay(windows_gateway: bool) {
        let f = Fixture::new();
        let mut flags = f.connector.flags.get();
        flags.windows_gateway = windows_gateway;
        f.connector.flags.set(flags);
        f.connector
            .state
            .borrow_mut()
            .sessions
            .insert("codex/fixture/sync".into());
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let me = &profile.identity.device;
        let header = f.request(&profile, REQUEST, &me.device_id, "").header;
        let body = json!({"request_id":REQUEST,"computer_id":MACHINE,"session":"codex/fixture/sync",
            "operation":"inspect","payload":{},"encrypted_transport":{
            "gateway_id":me.device_id,"route_id":me.device_id,"machine_id":MACHINE,
            "inspect_sync_v1":{"known":{},"processes":false}}});
        let envelope =
            crypto::seal(&f.phone, me, header, &serde_json::to_vec(&body).unwrap()).unwrap();
        let wire = serde_json::to_value(envelope).unwrap();
        engine.receive(&profile, wire.clone()).await.unwrap();
        let journal = &f.connector.journal;
        let native: Value =
            serde_json::from_str(&journal.encrypted_native_receipt(REQUEST).unwrap().unwrap())
                .unwrap();
        assert_eq!(native["state"], "completed", "{native}");
        assert_eq!(
            native["result"]["processes"]["items"][0]["command"],
            "large"
        );
        assert!(native.get("inspect_sync_v1").is_none());
        let pending = journal.encrypted_pending().unwrap();
        let result: EncryptedEnvelope =
            serde_json::from_str(pending[0].2.as_ref().unwrap()).unwrap();
        let bytes = crypto::open(&f.phone, me, &result.header, &result).unwrap();
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["request_id"], REQUEST);
        assert!(reply["inspect_sync_v1"]["revisions"]["events"].is_string());
        assert_eq!(reply["result"]["processes"]["mobile_deferred"], true);
        engine.receive(&profile, wire).await.unwrap();
        assert_eq!(journal.encrypted_pending().unwrap(), pending);
        let inspect = vec!["--expect-machine", MACHINE, "inspect", "codex/fixture/sync"];
        let mut expected = Vec::new();
        if windows_gateway {
            let mut probe = inspect.clone();
            probe.push("--skip-processes");
            expected.push(probe);
        }
        expected.push(inspect);
        assert_eq!(*f.connector.native.calls.borrow(), expected);
    }

    #[tokio::test]
    async fn windows_gateway_authenticated_dispatch_checks_provider_before_execution() {
        assert_authenticated_native_dispatch(true).await;
    }
    async fn assert_authenticated_native_dispatch(windows_gateway: bool) {
        let f = Fixture::new();
        let mut flags = f.connector.flags.get();
        flags.windows_gateway = windows_gateway;
        f.connector.flags.set(flags);
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let route = &profile.identity.device.device_id;
        let envelope = f.request(&profile, REQUEST, route, "private message");
        let value = serde_json::to_value(&envelope).unwrap();
        engine.receive(&profile, value.clone()).await.unwrap();
        engine.receive(&profile, value).await.unwrap();
        let native = f
            .connector
            .journal
            .encrypted_native_receipt(REQUEST)
            .unwrap()
            .unwrap();
        let receipt: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(receipt["state"], "completed");
        let mut expected = Vec::new();
        if windows_gateway {
            expected.push(vec![
                "--expect-machine",
                MACHINE,
                "inspect",
                "codex/fixture/main",
                "--skip-processes",
            ]);
        }
        expected.push(vec![
            "--expect-machine",
            MACHINE,
            "inspect",
            "codex/fixture/main",
        ]);
        assert_eq!(*f.connector.native.calls.borrow(), expected);
        let ciphertext = engine
            .seal_receipt(&profile, &envelope.header, receipt)
            .unwrap();
        assert!(!ciphertext.contains("private native output"));
        let result: EncryptedEnvelope = serde_json::from_str(&ciphertext).unwrap();
        let opened =
            crypto::open(&f.phone, &profile.identity.device, &result.header, &result).unwrap();
        let decoded: Value = serde_json::from_slice(&opened).unwrap();
        assert_eq!(decoded["result"]["private"], "private native output");
        assert_eq!(decoded["request_id"], REQUEST);
        let changed = f.request(&profile, REQUEST, route, "changed private message");
        assert!(engine
            .receive(&profile, serde_json::to_value(changed).unwrap())
            .await
            .is_err());
        assert_eq!(*f.connector.native.calls.borrow(), expected);
    }
    #[tokio::test(start_paused = true)]
    async fn queued_authenticated_reads_claim_again_after_flush_without_a_success_sleep() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::Instant;

        let mut f = Fixture::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut profile = workspace::load_active(&f.private_dir).unwrap();
        profile.server_url = format!("http://{}", listener.local_addr().unwrap());
        let store = Store::lock(&f.private_dir, false).unwrap();
        let old = store.read("active.json").unwrap().unwrap();
        store
            .replace(
                "active.json",
                &Store::revision(Some(&old)),
                &serde_json::to_vec(&profile).unwrap(),
            )
            .unwrap();
        drop(store);
        f.relay = workspace::relay(&profile, true).unwrap();
        let first = serde_json::to_value(f.request(
            &profile,
            REQUEST,
            &profile.identity.device.device_id,
            "",
        ))
        .unwrap();
        let second_id = "00000000-0000-4000-8000-000000000022";
        let second = serde_json::to_value(f.request(
            &profile,
            second_id,
            &profile.identity.device.device_id,
            "",
        ))
        .unwrap();
        let membership = json!({"changes":[],"membership_revision":profile.membership.revision,"membership_head":profile.membership.head,"next_after":null});
        let (finished, stop) = tokio::sync::oneshot::channel();
        // A blocking task inhibits Tokio's paused-clock auto-advance while the
        // real socket fixture is alive. A success sleep can never complete;
        // only the real-time fixture deadline bounds a stalled regression.
        let server = tokio::task::spawn_blocking(move || {
            // Real journal flushes and private file checks can take seconds
            // under disk contention. Only the paused clock measures pacing.
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut claims = 0;
            let mut results = 0;
            let mut events = Vec::new();
            while Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => panic!("fixture accept failed: {error}"),
                };
                // Accepted sockets may inherit the listener's nonblocking mode on BSD.
                // The bounded fixture reader below deliberately uses blocking reads.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                let body_start = loop {
                    let mut block = [0; 4096];
                    let n = stream.read(&mut block).unwrap();
                    assert!(n > 0 && bytes.len() + n < 2 * 1024 * 1024);
                    bytes.extend_from_slice(&block[..n]);
                    if let Some(i) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let header = String::from_utf8(bytes[..body_start].to_vec()).unwrap();
                let length = header
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                while bytes.len() < body_start + length {
                    let mut block = [0; 4096];
                    let n = stream.read(&mut block).unwrap();
                    assert!(n > 0 && bytes.len() + n < 2 * 1024 * 1024);
                    bytes.extend_from_slice(&block[..n]);
                }
                let path = header
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap();
                let response = if path.starts_with("/v2/node/membership?") {
                    membership.clone()
                } else if path == "/v2/node/requests?wait=25" {
                    claims += 1;
                    if events.last() == Some(&"result") {
                        // Exceed the former wall-clock assertion deliberately.
                        // Scheduler/socket latency must not look like a success sleep.
                        std::thread::sleep(Duration::from_millis(350));
                    }
                    events.push("claim");
                    match claims {
                        1 => json!({"requests":[first.clone()]}),
                        2 => json!({"requests":[second.clone()]}),
                        3 => json!({"requests":[first.clone()]}), // Same ID must never execute twice.
                        4 => json!({"requests":[]}),
                        _ => panic!("unexpected fixture claim"),
                    }
                } else {
                    assert!(path.starts_with("/v2/node/requests/") && path.ends_with("/result"));
                    results += 1;
                    events.push("result");
                    json!({})
                };
                let response = serde_json::to_vec(&response).unwrap();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", response.len()).unwrap();
                stream.write_all(&response).unwrap();
                if claims == 4 {
                    break;
                }
            }
            let observed_at = tokio::time::Instant::now();
            finished.send(()).unwrap();
            (claims, results, events, observed_at)
        });
        let clock = tokio::time::Instant::now();
        f.connector.snapshot_ready.set();
        let engine = f.engine();
        let stopping = async {
            stop.await.unwrap();
            f.connector.stopping.set();
        };
        let (result, ()) = future::join(engine.requests(), stopping).await;
        result.unwrap();
        let (claims, results, events, observed_at) = server.await.unwrap();
        // Two requests executed once each; a Windows gateway inspects first.
        assert_eq!(
            observed_at, clock,
            "claims after flushed results must complete without advancing Tokio time"
        );
        assert_eq!(
            (claims, results, f.connector.native.calls.borrow().len()),
            (4, 2, 2 * DISPATCH_CALLS)
        );
        assert_eq!(
            events,
            ["claim", "result", "claim", "result", "claim", "claim"],
            "each result must be flushed before the next claim; a duplicate must not execute"
        );
        assert!(f.connector.journal.encrypted_pending().unwrap().is_empty());
    }
    // Measure both authorization waits on the retry timer's clock. Wall
    // time spent validating the private store is unrelated to that budget.
    #[tokio::test(start_paused = true)]
    async fn own_process_authorization_contention_waits_without_losing_claimed_request() {
        let f = Fixture::new();
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = f.request(&profile, REQUEST, &profile.identity.device.device_id, "");
        let value = serde_json::to_value(envelope).unwrap();
        let authorization = engine.authorization.lock().await;
        let mut receiving = Box::pin(engine.receive(&profile, value.clone()));
        assert!(
            tokio::time::timeout(Duration::from_millis(25), receiving.as_mut())
                .await
                .is_err()
        );
        assert!(f.connector.native.calls.borrow().is_empty());
        assert!(f.connector.journal.encrypted_pending().unwrap().is_empty());
        drop(authorization);
        tokio::time::timeout(Duration::from_secs(1), receiving)
            .await
            .expect("The same claimed request must resume after the local gate opens")
            .unwrap();
        assert_eq!(f.connector.native.calls.borrow().len(), DISPATCH_CALLS);
        let receipt: Value = serde_json::from_str(
            &f.connector
                .journal
                .encrypted_native_receipt(REQUEST)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["state"], "completed");
        engine.receive(&profile, value).await.unwrap();
        assert_eq!(f.connector.native.calls.borrow().len(), DISPATCH_CALLS);
    }
    #[tokio::test(start_paused = true)]
    async fn external_management_lock_retains_one_receive_and_rechecks_current_authorization() {
        let f = Fixture::new();
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = f.request(&profile, REQUEST, &profile.identity.device.device_id, "");
        let value = serde_json::to_value(envelope).unwrap();
        let management = Store::lock(&f.private_dir, false).unwrap();
        let mut receiving = Box::pin(engine.receive(&profile, value.clone()));
        assert!(
            tokio::time::timeout(Duration::from_millis(25), receiving.as_mut())
                .await
                .is_err()
        );
        assert!(f.connector.native.calls.borrow().is_empty());
        assert!(f.connector.journal.encrypted_pending().unwrap().is_empty());
        assert!(
            engine.authorization.try_lock().is_ok(),
            "Retry pauses must release the local gate"
        );
        drop(management);
        tokio::time::timeout(Duration::from_secs(1), receiving)
            .await
            .expect("The retained request must resume after management unlocks")
            .unwrap();
        engine.receive(&profile, value).await.unwrap();
        assert_eq!(f.connector.native.calls.borrow().len(), DISPATCH_CALLS);

        let next_id = "00000000-0000-4000-8000-000000000022";
        let next = f.request(&profile, next_id, &profile.identity.device.device_id, "");
        let management = Store::lock(&f.private_dir, false).unwrap();
        let mut receiving = Box::pin(engine.receive(&profile, serde_json::to_value(next).unwrap()));
        assert!(
            tokio::time::timeout(Duration::from_millis(25), receiving.as_mut())
                .await
                .is_err()
        );
        let computer = Identity::from_record(&profile.identity).unwrap();
        let revoke = SignedMembership::sign(
            MembershipStatement {
                workspace_id: profile.membership.workspace_id.clone(),
                revision: profile.membership.revision + 1,
                previous_head: profile.membership.head.clone(),
                issuer_device_id: computer.public().device_id.clone(),
                issuer_key_generation: computer.public().key_generation,
                action: MembershipAction::Revoke,
                device: None,
                revoked_device_id: Some(f.phone.public().device_id.clone()),
            },
            &computer,
        )
        .unwrap();
        // Update the private record while the original receive future still
        // waits. It must load this state rather than its old in-memory roster.
        let mut removed = workspace::load_active(&f.private_dir).unwrap();
        removed.membership.apply_next(&revoke).unwrap();
        removed
            .historical_heads
            .insert(removed.membership.revision, removed.membership.head.clone());
        let revision = Store::revision(management.read("active.json").unwrap().as_deref());
        management
            .replace(
                "active.json",
                &revision,
                &serde_json::to_vec(&removed).unwrap(),
            )
            .unwrap();
        drop(management);
        assert!(tokio::time::timeout(Duration::from_secs(1), receiving)
            .await
            .expect("Revoked authorization must fail after management unlocks")
            .is_err());
        assert_eq!(f.connector.native.calls.borrow().len(), DISPATCH_CALLS);
        assert!(f
            .connector
            .journal
            .encrypted_native_receipt(next_id)
            .unwrap()
            .is_none());
    }
    #[tokio::test]
    async fn wrong_route_forgery_and_locally_accepted_revoke_never_reach_native() {
        let f = Fixture::new();
        let engine = f.engine();
        let mut profile = workspace::load_active(&f.private_dir).unwrap();
        let wrong = f.request(
            &profile,
            REQUEST,
            "00000000-0000-4000-8000-000000000099",
            "",
        );
        assert!(engine
            .receive(&profile, serde_json::to_value(wrong).unwrap())
            .await
            .is_err());
        let valid = f.request(&profile, REQUEST, &profile.identity.device.device_id, "");
        let mut forged = serde_json::to_value(&valid).unwrap();
        forged["signature"] = json!(crypto::encode(&[0; 64]));
        assert!(engine.receive(&profile, forged).await.is_err());
        let computer = Identity::from_record(&profile.identity).unwrap();
        let revoke = SignedMembership::sign(
            MembershipStatement {
                workspace_id: profile.membership.workspace_id.clone(),
                revision: 2,
                previous_head: profile.membership.head.clone(),
                issuer_device_id: computer.public().device_id.clone(),
                issuer_key_generation: 1,
                action: MembershipAction::Revoke,
                device: None,
                revoked_device_id: Some(f.phone.public().device_id.clone()),
            },
            &computer,
        )
        .unwrap();
        profile.membership.apply_next(&revoke).unwrap();
        profile
            .historical_heads
            .insert(2, profile.membership.head.clone());
        let store = Store::lock(&f.private_dir, false).unwrap();
        let revision = Store::revision(store.read("active.json").unwrap().as_deref());
        store
            .replace(
                "active.json",
                &revision,
                &serde_json::to_vec(&profile).unwrap(),
            )
            .unwrap();
        drop(store);
        // Engine still has its previous in-memory roster. Authorization must
        // consult the durable head under the same lock as local removal.
        assert!(engine
            .receive(&profile, serde_json::to_value(valid).unwrap())
            .await
            .is_err());
        assert!(f.connector.native.calls.borrow().is_empty());
    }
    #[tokio::test]
    async fn mismatched_service_class_is_receipted_once_without_native_execution() {
        let f = Fixture::new();
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let valid = f.request(&profile, REQUEST, &profile.identity.device.device_id, "");
        let mut body: Value = serde_json::from_slice(
            &crypto::open(
                &Identity::from_record(&profile.identity).unwrap(),
                f.phone.public(),
                &valid.header,
                &valid,
            )
            .unwrap(),
        )
        .unwrap();
        body["operation"] = json!("send");
        let mismatched = crypto::seal(
            &f.phone,
            &profile.identity.device,
            valid.header,
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
        let value = serde_json::to_value(mismatched).unwrap();
        engine.receive(&profile, value.clone()).await.unwrap();
        engine.receive(&profile, value).await.unwrap();
        let pending = f.connector.journal.encrypted_pending().unwrap();
        let result: EncryptedEnvelope =
            serde_json::from_str(pending[0].2.as_deref().unwrap()).unwrap();
        let plain =
            crypto::open(&f.phone, &profile.identity.device, &result.header, &result).unwrap();
        let receipt: Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(receipt["state"], "failed");
        assert!(f.connector.native.calls.borrow().is_empty());
    }
    #[test]
    fn oversized_native_result_has_a_bounded_uncertain_receipt_and_permanent_identity() {
        let f = Fixture::new();
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let request = f.request(&profile, REQUEST, &profile.identity.device.device_id, "");
        let digest = request.digest().unwrap();
        let header = serde_json::to_string(&request.header).unwrap();
        f.connector
            .journal
            .encrypted_reserve(REQUEST, &digest, &header, crate::now())
            .unwrap();
        let wire = engine
            .seal_receipt(
                &profile,
                &request.header,
                crate::request::receipt(
                    "completed",
                    json!({"private":"x".repeat(1024*1024)}),
                    None,
                ),
            )
            .unwrap();
        let result: EncryptedEnvelope = serde_json::from_str(&wire).unwrap();
        let plain =
            crypto::open(&f.phone, &profile.identity.device, &result.header, &result).unwrap();
        assert!(plain.len() < 1024);
        let receipt: Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(receipt["state"], "uncertain");
        assert_eq!(receipt["request_id"], REQUEST);
        assert!(receipt["result"].is_null());
        assert!(!f
            .connector
            .journal
            .encrypted_reserve(REQUEST, &digest, &header, crate::now())
            .unwrap());
        assert!(f.connector.native.calls.borrow().is_empty());
    }
    #[tokio::test]
    async fn refresh_stops_only_after_a_locally_verified_self_tombstone() {
        let f = Fixture::new();
        let engine = f.engine();
        assert!(engine.refresh().await.is_err());
        assert!(!f.connector.stopping.is_set());
        let mut profile = workspace::load_active(&f.private_dir).unwrap();
        let computer = Identity::from_record(&profile.identity).unwrap();
        let revoke = SignedMembership::sign(
            MembershipStatement {
                workspace_id: profile.membership.workspace_id.clone(),
                revision: 2,
                previous_head: profile.membership.head.clone(),
                issuer_device_id: computer.public().device_id.clone(),
                issuer_key_generation: 1,
                action: MembershipAction::Revoke,
                device: None,
                revoked_device_id: Some(computer.public().device_id.clone()),
            },
            &computer,
        )
        .unwrap();
        profile.membership.apply_next(&revoke).unwrap();
        profile
            .historical_heads
            .insert(2, profile.membership.head.clone());
        let store = Store::lock(&f.private_dir, false).unwrap();
        let revision = Store::revision(store.read("active.json").unwrap().as_deref());
        store
            .replace(
                "active.json",
                &revision,
                &serde_json::to_vec(&profile).unwrap(),
            )
            .unwrap();
        drop(store);
        assert!(engine.refresh().await.is_err());
        assert!(f.connector.stopping.is_set());
    }
    #[tokio::test]
    async fn crash_after_wire_reservation_produces_an_encrypted_uncertain_receipt_without_execution(
    ) {
        let f = Fixture::new();
        let engine = f.engine();
        let profile = workspace::load_active(&f.private_dir).unwrap();
        let envelope = f.request(&profile, REQUEST, &profile.identity.device.device_id, "");
        f.connector
            .journal
            .encrypted_reserve(
                REQUEST,
                &envelope.digest().unwrap(),
                &serde_json::to_string(&envelope.header).unwrap(),
                crate::now(),
            )
            .unwrap();
        assert!(engine.flush(&profile).await.is_err()); // Local port1 refuses POST.
        let pending = f.connector.journal.encrypted_pending().unwrap();
        let saved = pending[0].2.clone().unwrap();
        let result: EncryptedEnvelope = serde_json::from_str(&saved).unwrap();
        let plain =
            crypto::open(&f.phone, &profile.identity.device, &result.header, &result).unwrap();
        let receipt: Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(receipt["state"], "uncertain");
        assert!(engine.flush(&profile).await.is_err());
        assert_eq!(
            f.connector.journal.encrypted_pending().unwrap()[0]
                .2
                .as_ref(),
            Some(&saved)
        );
        assert!(f.connector.native.calls.borrow().is_empty());
    }
    include!("encrypted_read_pressure_tests.rs");
}
