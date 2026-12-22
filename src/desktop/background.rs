//! Service-owned upstream lifetime. The actor applies every original event.
use super::{
    attention, delivery, details,
    fanout::Queue,
    feed, fleet,
    notifications::{activation, service as notification_service},
    presence_worker,
    store::{maintenance, Location, Store},
};
use crate::{config::Config, platform};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const POLL_EVENTS: usize = 16;

pub(super) struct Runtime {
    input_acknowledgment: super::input_acknowledgment::Worker,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    teams: super::teams::Worker,
    fleet: fleet::Runtime,
    producer: Arc<feed::Producer>,
    presence: Option<presence_worker::Runtime>,
    delivery: delivery::Runtime,
    details: details::Adapter,
    maintenance: maintenance::Runtime,
    technical_review: crate::tasks::technical_review::Worker,
    cache: super::cache_maintenance::Runtime,
    attention: attention::Runtime,
    activations: activation::Router,
    drained: bool,
    stopping: bool,
    #[cfg(windows)]
    swarm: super::swarm_windows::Runtime,
    notifications: notification_service::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    creation: super::creation_clone::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    worktree: super::creation_worktree::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    launch: super::creation_launch::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    message: super::task_message::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    send: super::deferred_send::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    answer: super::deferred_answer::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    compact: super::compact_to_send::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    resume: super::session_resume::Runtime,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    task_start: super::task_start_reconcile::Runtime,
    /// The owner-approved question route (zerus-sa9qn.8).
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    route: super::question_route::Runtime,
    /// The CLI state root, where the person's latch mirror is written
    /// (zerus-sa9qn.50).
    state: std::path::PathBuf,
}

/// The actor can replace only an already admitted background runtime after its
/// actual original drain. A display-ready slot or client retry grants nothing.
/// The caller passes the runtime it holds; whether it drained, which includes
/// the Teams worker's own thread, is decided here and nowhere else.
pub(super) fn replacement_permitted(
    background_mode: bool,
    background: Option<&Runtime>,
    location: &Location,
    store: &Store,
) -> Result<bool> {
    Ok(background_mode
        && background.is_some_and(Runtime::drained)
        && super::revoke::background_permitted(location, store)?)
}

#[cfg(test)]
mod tests;

impl Runtime {
    pub fn start(
        config: &Config,
        epoch: &str,
        broker: &mut feed::Broker,
        owner: Arc<platform::FileLock>,
        wake: zerus_client_core::source::CatalogWake,
        #[cfg(any(target_os = "linux", target_os = "macos", windows))] fences: Arc<
            super::not_admitted::Fences,
        >,
    ) -> Result<Self> {
        let location = Location::new(config)?;
        let delivery = delivery::Runtime::start(config, epoch)?;
        let maintenance = maintenance::Runtime::start(config, epoch)?;
        let producer = broker.claim_internal()?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let creation = super::creation_clone::Runtime::new(config, epoch, owner.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let worktree = super::creation_worktree::Runtime::new(config, epoch, owner.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let launch = super::creation_launch::Runtime::new(config, epoch, owner.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let message = super::task_message::Runtime::new(config, epoch, owner.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let send =
            super::deferred_send::Runtime::new(config, epoch, owner.clone(), fences.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let answer =
            super::deferred_answer::Runtime::new(config, epoch, owner.clone(), fences.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let compact =
            super::compact_to_send::Runtime::new(config, epoch, owner.clone(), fences.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let resume =
            super::session_resume::Runtime::new(config, epoch, owner.clone(), fences.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let task_start = super::task_start_reconcile::Runtime::new(config, epoch, owner.clone())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let route = super::question_route::Runtime::new(config, epoch);
        match fleet::Runtime::start(config, epoch, wake) {
            Ok(fleet) => Ok(Self {
                input_acknowledgment: super::input_acknowledgment::Worker::default(),
                fleet,
                producer,
                presence: None,
                delivery,
                details: details::Adapter::new(epoch),
                maintenance,
                technical_review: crate::tasks::technical_review::Worker::new(config),
                cache: super::cache_maintenance::Runtime::new(&location, epoch, owner.clone()),
                attention: attention::Runtime::new(epoch),
                activations: activation::Router::new(&location.configuration, epoch),
                drained: false,
                stopping: false,
                #[cfg(windows)]
                swarm: super::swarm_windows::Runtime::new(config, owner.clone()),
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                teams: super::teams::Worker::new(config, epoch, owner.clone()),
                notifications: notification_service::Runtime::new(config, &location, epoch, owner),
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                creation,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                worktree,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                launch,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                message,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                send,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                answer,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                compact,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                resume,
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                task_start,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                route,
                state: config.state.clone(),
            }),
            Err(error) => {
                producer.close();
                Err(error)
            }
        }
    }

    pub fn start_presence(&mut self, location: &Location) -> Result<()> {
        self.presence = Some(presence_worker::Runtime::start(location)?);
        Ok(())
    }

    /// Each original permit is held through the transaction and observation
    /// point. At most sixteen packets are processed per actor turn.
    pub fn poll(
        &mut self,
        store: &mut Store,
        broker: &mut feed::Broker,
        seq: &mut u64,
        mut request_waiting: impl FnMut() -> bool,
    ) -> (Vec<Value>, bool) {
        self.input_acknowledgment.poll();
        if self.stopping {
            let _ = self.poll_drain(store);
            return (Vec::new(), false);
        }
        #[cfg(windows)]
        self.swarm.poll();
        self.technical_review.poll();
        let fleet = &self.fleet;
        self.details.tick(
            &mut |computer, generation, controls| fleet.controls(computer, generation, controls),
            seq,
        );
        let mut changes = Vec::new();
        let mut consumed = 0;
        let mut yielded = false;
        for _ in 0..POLL_EVENTS {
            let Some(event) = self.fleet.poll() else {
                break;
            };
            consumed += 1;
            match broker.apply_fleet(store, &self.producer, &event) {
                Ok(change) => {
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.creation.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    self.teams.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.worktree.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.launch.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.message.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.send.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.answer.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.compact.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.resume.observe(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    self.task_start.observe(&event);
                    // Independent of the notification setting: muting never
                    // stops routing.
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.route.observe(store, &event);
                    self.delivery.observe(store, &event);
                    self.maintenance.observe(store, &event);
                    if self.attention.enabled() {
                        self.attention.observe(store, &event);
                    }
                    let fleet = &self.fleet;
                    self.details.observe(
                        &event,
                        &mut |computer, generation, controls| {
                            fleet.controls(computer, generation, controls)
                        },
                        seq,
                    );
                    if let Some(change) = change {
                        if let Some(control) = broker.subscribe_startup(&event.packet, &change) {
                            if let feed::Packet::Watch {
                                computer, generation, ..
                            } = &event.packet
                            {
                                fleet.controls(computer, *generation, &[control]);
                            }
                        }
                        changes.push(change);
                    }
                }
                Err(error) => {
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.creation.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    self.teams.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.worktree.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.launch.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.message.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.send.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.answer.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.compact.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.resume.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    self.task_start.reject(&event);
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    self.route.reject(&event);
                    self.maintenance.reject(&event);
                    self.attention.reject_event(&event);
                    self.details.reject(&event, seq);
                    broker.invalidate(&self.producer, &event.packet);
                    self.fleet.reject(&event, super::feed::capacity_error(&error));
                }
            }
            // A full batch can spend hundreds of milliseconds indexing a
            // snapshot. Let a queued request run between committed pages,
            // keeping the normal batch size when the inbox is empty.
            if event.packet.catalog_page().is_some() && request_waiting() {
                yielded = true;
                break;
            }
        }
        self.delivery.poll(store);
        self.maintenance.poll(store);
        self.cache.poll(store);
        self.notifications
            .poll(store, &mut self.attention, &mut self.activations, seq);
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.creation.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.teams.poll();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.worktree.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.launch.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.message.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.send.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.route
            .poll(store, &mut self.send, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.answer.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.compact.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.resume.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.task_start.poll(store, self.notifications.handoff());
        // Disabled discovery must not accumulate permanent edge/baseline rows.
        // Enabling resets the baseline before later observations may post.
        if !self.notifications.ready() && self.attention.retiring() {
            self.attention.poll(store, None);
        }
        (
            changes,
            yielded || consumed == POLL_EVENTS || self.notifications.ready() && self.attention.work_pending(),
        )
    }

    pub fn delivery_request(&mut self, store: &mut Store, value: &Value) -> Value {
        self.delivery.request(store, value)
    }

    pub fn activation_wait(
        &mut self,
        authority: super::ui_authority::Validated,
        queue: Arc<Queue>,
    ) -> Result<()> {
        self.activations.wait(authority, queue)
    }

    pub fn creation_worktree_receipt(&mut self, store: &Store, request: &Value) -> Value {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        return self
            .worktree
            .receipt_control(store, request, self.notifications.handoff());
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        { let _ = (store, request); json!({"accepted":false,"code":"creation_receipt_unavailable"}) }
    }
    pub fn frontend_request(
        &mut self,
        store: &mut Store,
        authority: super::ui_authority::Validated,
    ) -> Value {
        if authority.operation() == "creation_clone" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self
                .creation
                .frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"creation_clone_unsupported"});
        }
        if authority.operation() == "creation_worktree" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self.worktree.frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"creation_worktree_unsupported"});
        }
        if authority.operation() == "creation_launch" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self
                .launch
                .frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"creation_launch_unsupported"});
        }
        if authority.operation() == "task_message" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self
                .message
                .frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"task_message_unsupported"});
        }
        // A review answers on its own streaming route.
        if authority.operation() == "task_message_input_release" {
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"task_message_input_release_unsupported"});
        }
        if authority.operation() == "deferred_send" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self
                .send
                .frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"deferred_send_unsupported"});
        }
        if authority.operation() == "deferred_answer" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self
                .answer
                .frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"deferred_answer_unsupported"});
        }
        if authority.operation() == "compact_to_send" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self
                .compact
                .frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"compact_to_send_unsupported"});
        }
        if authority.operation() == "session_resume" {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            return self
                .resume
                .frontend(store, authority, self.notifications.handoff());
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"session_resume_unsupported"});
        }
        // A recognized native request is still not executing-kind admission.
        if authority.operation() == "task_start_reconcile" {
            return json!({"request_id":authority.id(),"accepted":false,"durable":false,"code":"task_start_reconcile_unsupported"});
        }
        if authority.operation() == "automatic_approvals" {
            return self.delivery.frontend_request(store, authority);
        }
        if authority.operation() == "question_routes" {
            return super::question_route::frontend(&mut store.db, authority);
        }
        if authority.operation() == "question_route_child" {
            return super::question_route::latch_frontend(&mut store.db, &self.state, authority);
        }
        if authority.operation() == "cache_maintenance" {
            return self.cache.frontend_request(store, authority);
        }
        self.maintenance.frontend_request(store, authority)
    }
    /// A reference-form task message: preparation runs off the actor and the
    /// reply follows on `queue`.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn task_message_request(
        &mut self,
        store: &mut Store,
        authority: super::ui_authority::Validated,
        queue: Arc<Queue>,
        seq: u64,
    ) {
        self.message
            .frontend_reference(store, authority, self.notifications.handoff(), queue, seq)
    }
    /// The read-only listing of charged custody inputs; its page follows on
    /// `queue`.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn task_message_inputs(
        &mut self,
        store: &Store,
        request: &Value,
        queue: Arc<Queue>,
        seq: u64,
    ) {
        self.message.task_message_inputs(store, request, queue, seq)
    }
    /// One explicit release of a reviewed custody input; its reply follows
    /// on `queue`.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn task_message_input_release(
        &mut self,
        store: &mut Store,
        authority: super::ui_authority::Validated,
        queue: Arc<Queue>,
        seq: u64,
    ) {
        self.message.task_message_input_release(
            store,
            authority,
            self.notifications.handoff(),
            queue,
            seq,
        )
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn task_start_request(
        &mut self,
        store: &mut Store,
        authority: super::ui_authority::Validated,
        queue: Arc<Queue>,
        seq: u64,
    ) -> Result<()> {
        self.task_start
            .frontend(store, authority, self.notifications.handoff(), queue, seq)
    }

    pub fn details_open(&mut self, queue: &Arc<Queue>) -> Option<Value> {
        self.details.open(queue)
    }
    /// `fleet_reconnect` and `fleet_retry_delays_reload`; see [`fleet::request`].
    pub fn fleet_request(&mut self, request: &Value) -> Value {
        fleet::request(&mut self.fleet, request)
    }

    pub fn fleet_connections_revision(&self) -> u64 {
        self.fleet.connections_revision()
    }

    /// The bounded connection presentation of an early `fleet_connections` frame.
    pub fn fleet_connections(&self) -> Value {
        self.fleet.connections()
    }

    pub fn details_request(&mut self, store: &Store, request: &Value, seq: &mut u64) -> Value {
        let fleet = &self.fleet;
        self.details.request(
            store,
            request,
            &mut |computer, generation, controls| fleet.controls(computer, generation, controls),
            seq,
        )
    }

    /// Cached presentation only: no status IPC, SQL projection or writer action.
    pub(super) fn readiness(&self) -> [bool; 5] {
        [
            self.fleet.transport_ready(),
            self.presence
                .as_ref()
                .is_some_and(|p| p.status()["ready"] == true),
            self.delivery.reads_ready(),
            self.notifications.ready(),
            self.delivery.approvals_ready(),
        ]
    }

    pub fn decorate(&self, value: &mut Value) {
        #[cfg(windows)]
        {
            value["swarm_runtime"] = self.swarm.status();
            value["lifecycle"]["background"]["swarm"] = self.swarm.status();
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            value["creation_clone_runtime"] = self.creation.status();
            value["creation_launch_runtime"] = self.launch.status();
            value["task_message_runtime"] = self.message.status();
            value["lifecycle"]["background"]["operations"] =
                value["creation_clone_runtime"].clone();
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            value["task_start_reconcile_runtime"] = self.task_start.status();
            value["lifecycle"]["background"]["operations"]["task_start_reconcile"] =
                self.task_start.status();
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            value["creation_worktree_runtime"] = self.worktree.status();
            value["deferred_send_runtime"] = self.send.status();
            value["deferred_answer_runtime"] = self.answer.status();
            value["compact_to_send_runtime"] = self.compact.status();
            value["session_resume_runtime"] = self.resume.status();
            value["question_route_runtime"] = self.route.status();
        }
        value["detail_subscriptions"] = self.details.status();
        value["attention_discovery"] = self.attention.status();
        value["activation_transport"] = self.activations.status();
        value["notification_runtime"] = self.notifications.status();
        value["lifecycle"]["background"]["attention"] = json!({
            "ready":self.notifications.ready(),"drained":self.notifications.drained(),
            "code":if self.notifications.drained() {"drained"} else if self.notifications.ready() {"running"} else {"awaiting_native_handoff"},
            "status":value["notification_runtime"]});
        value["maintenance"] = self.maintenance.status();
        value["cache_maintenance"] = self.cache.status();
        value["lifecycle"]["background"]["cache_maintenance"] = self.cache.status();
        value["components"]["maintenance"] = if value["maintenance"]["ready"] == true {
            "running"
        } else {
            "unavailable"
        }
        .into();
        value["lifecycle"]["background"]["maintenance"] = value["maintenance"].clone();
        let status = self.fleet.status();
        let ready = status["transport_ready"] == true;
        let code = match status["state"].as_str() {
            Some("drained") => "drained",
            Some("stopping") => "draining",
            _ if ready => "running",
            _ => "starting_or_degraded",
        };
        let presence = self.presence.as_ref().map(presence_worker::Runtime::status);
        let delivery = self.delivery.status();
        self.delivery.decorate(value);
        value["components"]["reads"] = value["lifecycle"]["background"]["reads"]["code"].clone();
        value["components"]["approvals"] =
            value["lifecycle"]["background"]["approvals"]["code"].clone();
        value["lifecycle"]["background"]["delivery"] = delivery.clone();
        value["delivery_runtime"] = delivery.clone();
        #[cfg(windows)]
        let swarm_done = self.swarm.confirmed_drained();
        #[cfg(not(windows))]
        let swarm_done = true;
        value["ownership"] = if code == "drained"
            && swarm_done
            && delivery["drained"] == true
            && self.maintenance.drained()
            && self.cache.drained()
            && self.attention.drained()
            && presence.as_ref().is_none_or(|p| p["drained"] == true)
        {
            "revoked"
        } else if presence.is_some() {
            "background_service"
        } else {
            "background_readonly"
        }
        .into();
        value["upstreams"] = status["computers"].clone();
        value["background_runtime"] = status.clone();
        value["components"]["fleet"] = code.into();
        value["lifecycle"]["background"]["fleet"] = json!({"ready":ready,
            "code":code,"status":status});
        if let Some(presence) = presence {
            value["writers_enabled"] = presence["writer_active"].clone();
            value["components"]["presence"] = presence["code"].clone();
            value["lifecycle"]["background"]["presence"] = presence;
        }
    }

    pub fn handoff(&self) -> Option<Arc<super::store::HandoffLock>> {
        self.notifications.handoff()
    }
    pub fn notification_controls(
        &mut self,
        preferences: zerus_client_core::desktop::notification_control::Preferences,
        foreground_until: Option<Instant>,
    ) {
        self.notifications.set_preferences(preferences);
        self.attention.set_foreground_until(foreground_until);
    }
    pub fn publication_owner(
        &self,
        store: &Store,
    ) -> Result<Option<Arc<super::notifications::preparation::Owner>>> {
        if self.stopping || self.drained {
            return Ok(None);
        }
        self.notifications.publication_owner(store)
    }
    pub fn captured_writer_epoch(&self) -> Option<String> {
        self.notifications.writer_epoch().map(str::to_owned)
    }

    pub fn drained(&self) -> bool {
        self.drained
    }
    pub fn acknowledge_input(&mut self, authority: super::ui_authority::Validated, epoch: String, queue: Arc<Queue>, seq: u64) {
        if self.stopping || self.drained {
            let value = json!({"op":"input_acknowledge","request_id":authority.id(),"accepted":false,"durable":false,"status":"failed","code":"background_service_stopping"});
            if let Ok(bytes) = super::protocol::encode(&super::frame(&epoch, seq, "response", value)) {
                queue.offer(bytes.into());
            }
            queue.close();
            return;
        }
        self.input_acknowledgment.start(authority, epoch, queue, seq);
    }
    #[cfg(windows)]
    pub fn restart_swarm(&self) -> Value {
        if self.stopping || self.drained {
            json!({"schema":1,"accepted":false,"code":"background_service_stopping"})
        } else {
            self.swarm.restart()
        }
    }

    pub fn drain(&mut self, store: &mut Store, timeout: Duration) -> Result<()> {
        self.stopping = true;
        self.activations.stop();
        self.details.stop();
        self.producer.close();
        self.delivery.request_stop();
        self.maintenance.request_stop();
        // Retain the error until every component has received its stop. An
        // unavailable cache database must not leave other owners admitting work.
        let cache_stop = self.cache.request_stop(store);
        self.attention.set_policy(attention::Policy::default());
        self.notifications.request_stop();
        #[cfg(windows)]
        self.swarm.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.creation.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.worktree.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.teams.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.launch.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.message.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.send.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.answer.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.compact.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.resume.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.task_start.request_stop();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.route.request_stop();
        if let Some(presence) = &self.presence {
            presence.request_stop();
        }
        cache_stop?;
        let end = Instant::now() + timeout;
        loop {
            if self.poll_drain(store)? {
                return Ok(());
            }
            ensure!(
                Instant::now() < end,
                "desktop background shutdown is incomplete; owned workers have not drained"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
    /// Used both by the bounded takeover wait and subsequent actor turns. A
    /// slow replacement continues draining without another frontend request.
    fn poll_drain(&mut self, store: &mut Store) -> Result<bool> {
        let fleet_done = self.fleet.stop();
        self.delivery.poll(store);
        self.maintenance.poll(store);
        self.cache.poll(store);
        let mut seq = 0;
        self.notifications
            .poll(store, &mut self.attention, &mut self.activations, &mut seq);
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.creation.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.teams.poll();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.worktree.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.launch.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.message.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.send.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.route
            .poll(store, &mut self.send, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.answer.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.compact.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.resume.poll(store, self.notifications.handoff());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.task_start.poll(store, self.notifications.handoff());
        if self.notifications.drained() {
            self.attention.request_stop();
        }
        let presence_done = match self.presence.as_mut().map(presence_worker::Runtime::stop) {
            None | Some(Ok(true)) => true,
            Some(Ok(false)) => false,
            Some(Err(error)) => return Err(error),
        };
        let technical_review_done = self.technical_review.stop();
        self.drained = self.input_acknowledgment.poll()
            && technical_review_done
            && fleet_done
            && presence_done
            && self.delivery.drained()
            && self.maintenance.drained()
            && self.cache.drained()
            && self.attention.drained()
            && self.notifications.drained();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            self.drained = self.drained
                && self.creation.drained()
                && self.launch.drained()
                && self.message.drained()
                && self.worktree.drained()
                && self.send.drained()
                && self.answer.drained()
                && self.compact.drained()
                && self.resume.drained();
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.drained = self.drained
                && self.teams.drained()
                && self.task_start.drained();
        }
        #[cfg(windows)]
        {
            self.drained = self.swarm.drained() && self.drained;
        }
        Ok(self.drained)
    }
}
