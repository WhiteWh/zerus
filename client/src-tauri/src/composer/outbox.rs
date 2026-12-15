//! Composer-owned queue. Enqueue writes the editable draft and its new position
//! in the queue together. Only a durably reserved head can reach native Send.
use super::send::{Context, SendReply, exact_input_details, first_input_details};
use super::{Composer, Composers, Hub, MAX_TEXT_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tauri::State as TauriState;
use tokio::sync::oneshot;
use zerus_client_core::attachments::{Attachment, AttachmentInfo, Draft};
use zerus_client_core::drafts::outbox::{self, Entry, State};
use zerus_client_core::send::{BlockFacts, block_reason};
use zerus_client_core::{Action, Outcome, Target, ViewRow};

mod cold;
pub use cold::ColdQueue;
pub(super) use cold::QueueCompact;
use cold::Offer;

const CHECK_INTERVAL: f64 = 3.0;
const AUTO_OFFER_SECONDS: f64 = 15.0 * 60.0;
const CONFIRM_UNAVAILABLE: &str = "Check the current session and the first waiting message before confirming.";

pub(super) struct Confirmation {
    request_id: String,
    target: Target,
    route_revision: u64,
    confirmed_at: f64,
    started: std::time::Instant,
}

fn recent(at: Option<f64>, now: f64) -> bool {
    at.and_then(outbox::enqueue_time).is_some_and(|at| {
        outbox::enqueue_time(now).is_some() && (0.0..AUTO_OFFER_SECONDS).contains(&(now - at))
    })
}

impl Composer {
    fn offer_in_time(&self, entry: &Entry, now: f64, route_revision: u64) -> bool {
        recent(entry.queued_at, now) || self.outbox_confirmation.as_ref().is_some_and(|approval| {
            approval.request_id == entry.request_id
                && approval.route_revision == route_revision
                && approval.target == entry.target
                && recent(Some(approval.confirmed_at), now)
                && approval.started.elapsed().as_secs_f64() < AUTO_OFFER_SECONDS
        })
    }

    pub(super) fn needs_confirmation(&self, entry: &Entry, now: f64, route_revision: u64) -> bool {
        entry.state == State::Waiting && !self.offer_in_time(entry, now, route_revision)
    }
}
const BUSY: &str = "The draft could not be queued. Its text is still in the editor.";
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const RESTORE_UNAVAILABLE: &str = "Restore requires native delivery checks on this platform. The original is still in the Zerus queue.";
pub(super) fn reserved(c: &Composer) -> bool {
    c.outbox
        .first()
        .is_some_and(|head| head.state == State::Reserved)
}

const CHANGED: &str = "The session changed. The queued message was kept in Zerus.";
const QUEUE_UNAVAILABLE: &str = zerus_client_core::source!(
    "This session cannot queue messages in Zerus. Wait for the agent to become ready."
);
const QUEUE_TARGET_CHANGED: &str =
    zerus_client_core::source!("The original session changed. The draft is still in the editor.");
pub(super) const STOPPED_QUEUE: &str = zerus_client_core::source!(
    "Session stopped. Remove the old messages from Queue before sending this draft."
);
const PREVIOUS_QUEUE: &str = zerus_client_core::source!(
    "Queue still has messages from an earlier run. Remove them before sending this draft."
);
const QUEUE_OLD_HOST: &str = zerus_client_core::source!(
    "Update hgs on this computer to queue messages. The draft stays in the editor."
);

/// Proof stays in memory and follows the reserved request to its child.
#[derive(Clone)]
pub(crate) struct OutboxAdmission {
    composers: Composers,
    revision: u64,
    original: Entry,
}

impl OutboxAdmission {
    pub(crate) fn spawn<T>(&self, child: impl FnOnce() -> T) -> Option<T> {
        // Observing a route change and starting the original child must have
        // a definite order. Release the hub as soon as the spawn returns,
        // leaving stdin, stdout and the wait to the ordinary runner.
        let hub = self.composers.lock();
        let started = (!hub.closed
            && hub.outbox_route_revision == self.revision
            && hub.composers.get(&self.original.draft_key).is_some_and(|c| {
                c.offer_in_time(&self.original, self.composers.now(), self.revision)
                    && c.outbox.first().is_some_and(|head| {
                        head.state == State::Reserved && head.request_id == self.original.request_id
                            && head.target == self.original.target
                    })
            })
            && self
                .composers
                .listed_outbox_row(&self.original)
                .is_some_and(|row| row.name == self.original.target.name))
            .then(child);
        drop(hub);
        started
    }
}

pub(super) enum ManualSend {
    Direct,
    Wait,
    TryNow,
    TryNativeQueue,
    Blocked(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryObservation {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Accepted,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    NoInput,
    Unresolved,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DeliveryCheck {
    request_id: String,
    generation: u64,
    selection_epoch: u64,
    route_revision: u64,
    queue_revision: u64,
    observation: DeliveryObservation,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct QueuePreview {
    excerpt: Option<String>,
    image_size: Option<zerus_client_core::attachments::image::Size>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EntryView {
    pub request_id: String,
    pub requires_confirmation: bool,
    pub run_id: String,
    pub conversation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued_at: Option<f64>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_text: Option<String>,
    pub preview: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub previews: Vec<QueuePreview>,
    pub state: State,
    pub target_changed: bool,
    pub can_check_terminal: bool,
    pub can_check_delivery: bool,
    pub delivery_in_composer: bool,
}

/// A bounded, read-only confirmation binding. It never authorizes an offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueBinding {
    pub handle: u64,
    pub key: String,
    pub target: Target,
    pub selection_epoch: u64,
    pub route_revision: u64,
    pub queue_revision: u64,
    pub queue: Vec<(String, State)>,
}

impl QueueBinding {
    fn snapshot(hub: &Hub, c: &Composer, target: Target) -> Self {
        Self {
            handle: c.handle,
            key: c.key.clone(),
            target,
            selection_epoch: hub.selection_epoch,
            route_revision: hub.outbox_route_revision,
            queue_revision: c.outbox_revision,
            queue: c.outbox.iter().map(|row| (row.request_id.clone(), row.state)).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClearedWaiting {
    pub handle: u64,
    pub key: String,
    pub request_id: String,
    pub selection_epoch: u64,
    pub route_revision: u64,
    pub queue_revision: u64,
    pub editor_revision: u64,
    pub clear: zerus_client_core::desktop::verified_send::Clear,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WaitingRemovalIntent {
    Discard {
        binding: QueueBinding,
    },
    Change {
        binding: QueueBinding,
        action: QueueAction,
    },
    SkipUnknown {
        binding: QueueBinding,
        #[serde(default)]
        restore: bool,
    },
    Cleared {
        binding: ClearedWaiting,
        restore: bool,
    },
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueueAction {
    Edit { text: String },
    Earlier,
    Later,
    Remove,
}

const QUEUE_CHANGED: &str = zerus_client_core::source!(
    "The queue changed. Review the current messages before trying again."
);

/// Apply to a private copy only. An explicit pre-input busy refusal can put an
/// already offered ID back into Waiting, so a text change always rotates it.
fn change_waiting(entries: &mut Vec<Entry>, index: usize, action: QueueAction) -> Result<(), String> {
    let entry = &entries[index];
    if !matches!(action, QueueAction::Remove) && entry.state != State::Waiting {
        return Err(QUEUE_CHANGED.into());
    }
    match action {
        QueueAction::Edit { text } => {
            if text == entry.text || (text.trim().is_empty() && entry.attachments.is_empty()) {
                return Err(QUEUE_CHANGED.into());
            }
            if text.len() > MAX_TEXT_BYTES {
                return Err("Message exceeds 64 KiB.".into());
            }
            if entry.target.name.starts_with("claude/") && zerus_client_core::send::is_terminal_command(&text) {
                return Err("Not sent. Run slash or shell commands in Terminal.".into());
            }
            let mut edited = entries.remove(index);
            if !outbox::capacity(entries, &text, &edited.attachments) {
                return Err(zerus_client_core::source!("The local message queue is full.").into());
            }
            edited.text = text;
            edited.request_id = uuid::Uuid::new_v4().to_string();
            entries.insert(index, edited);
        }
        QueueAction::Earlier | QueueAction::Later => {
            let other = if matches!(action, QueueAction::Earlier) {
                index.checked_sub(1)
            } else {
                Some(index + 1)
            };
            let Some(other) = other.filter(|i| entries.get(*i).is_some_and(|row| row.state == State::Waiting)) else {
                return Err(QUEUE_CHANGED.into());
            };
            entries.swap(index, other);
        }
        QueueAction::Remove => {
            entries.remove(index);
        }
    }
    Ok(())
}

/// Presentation evidence from a transport acknowledgement with no native
/// prompt binding. This view cannot be loaded as an entry or offer an input.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TerminalReceiptView {
    pub request_id: String,
    pub run_id: String,
    pub conversation_id: String,
    pub queued_at: Option<f64>,
    pub text: String,
    pub preview: String,
    pub attachments: Vec<AttachmentInfo>,
    pub delivery_in_composer: bool,
}

impl TerminalReceiptView {
    fn from_original(entry: &Entry, submitted_at: f64) -> Self {
        Self {
            request_id: entry.request_id.clone(),
            run_id: entry.target.run_id.clone(),
            conversation_id: entry.target.conversation_id.clone(),
            queued_at: entry.queued_at.or(Some(submitted_at)),
            delivery_in_composer: entry.delivery_in_composer,
            text: entry.text.trim().into(),
            preview: preview(entry),
            attachments: entry.attachments.iter().map(Attachment::info).collect(),
        }
    }
}

fn preview(entry: &Entry) -> String {
    let mut text = entry.text.trim().chars();
    let mut preview: String = text.by_ref().take(240).collect();
    if text.next().is_some() {
        preview.push('…');
    }
    preview
}

pub(super) fn view(
    composer: &Composer,
    key: &str,
    context: Option<&super::send::Context>,
    now: f64,
    route_revision: u64,
) -> Vec<EntryView> {
    composer.outbox
        .iter()
        .enumerate()
        .map(|(index, entry)| EntryView {
            request_id: entry.request_id.clone(),
            requires_confirmation: composer.needs_confirmation(entry, now, route_revision),
            run_id: entry.target.run_id.clone(),
            conversation_id: entry.target.conversation_id.clone(),
            queued_at: entry.queued_at,
            delivery_in_composer: entry.delivery_in_composer,
            text: entry.text.trim().into(),
            original_text: (entry.text.trim() != entry.text).then(|| entry.text.clone()),
            preview: preview(entry),
            attachments: entry.attachments.iter().map(Attachment::info).collect(),
            previews: entry.attachments.iter().map(|file| QueuePreview {
                excerpt: super::excerpt(file),
                image_size: zerus_client_core::attachments::image::dimensions(&file.bytes),
            }).collect(),
            state: entry.state,
            target_changed: entry.draft_key != key
                || context.is_some_and(|ctx| {
                    let active = target(ctx);
                    !active.run_id.is_empty()
                        && !active.conversation_id.is_empty()
                        && !in_context(entry, ctx)
                }),
            can_check_delivery: cfg!(any(target_os = "linux", target_os = "macos"))
                && index == 0
                && context.is_some_and(|ctx| {
                    !ctx.awaiting_outbox_details && ctx.details.as_deref().is_some_and(|details| {
                        claude_delivery_head(entry, key, &ctx.session, &ctx.row, ctx.online, details)
                    })
                }),
            can_check_terminal: entry.state == State::Unknown
                && !opencode_outbox(entry)
                && !dsh_outbox(entry)
                && entry.draft_key == key
                && context.is_some_and(|ctx| {
                    ctx.online
                        && ctx.row.state == "running"
                        && ctx.row.process_state == "running"
                        && ctx.details.as_deref().is_some_and(|d| d["terminal_supported"] != false)
                        && !ctx.session.archived()
                        && ctx.session.subagent.is_none()
                        && in_context(entry, ctx)
                }),
        })
        .collect()
}

fn target(ctx: &super::send::Context) -> Target {
    Target {
        computer: ctx.session.computer.clone(),
        name: ctx.session.name.clone(),
        run_id: ctx.run(),
        conversation_id: ctx.conversation(),
    }
}

// The durable draft key already owns this queue. A legacy entry without
// that ID keeps its exact-label guard.
fn owns_row(entry: &Entry, row: &ViewRow) -> bool {
    let target = &entry.target;
    let session = match entry.draft_key.split_once("\nid:") {
        Some((computer, id)) => {
            computer == target.computer
                && row.session_id.as_deref() == Some(id)
                && (row.name == target.name
                    || (zerus_client_core::creation::canonical_uuid(id)
                        && row
                            .name
                            .split_once('/')
                            .zip(target.name.split_once('/'))
                            .is_some_and(|((current, _), (original, _))| current == original)))
        }
        None => row.name == target.name,
    };
    session
        && row.run_id.as_deref() == Some(&target.run_id)
        && row.conversation_id.as_deref() == Some(&target.conversation_id)
}

fn in_context(entry: &Entry, ctx: &Context) -> bool {
    entry.target.computer == ctx.session.computer
        && entry.catalog_key == ctx.session.key
        && ctx.row.name == ctx.session.name
        && entry.target.run_id == ctx.run()
        && entry.target.conversation_id == ctx.conversation()
        && owns_row(entry, &ctx.row)
}

fn claude_delivery_head(
    entry: &Entry,
    key: &str,
    session: &super::SessionRef,
    row: &ViewRow,
    online: bool,
    details: &Value,
) -> bool {
    let original = &entry.target;
    entry.state == State::Unknown
        && original.computer.is_empty()
        && row.catalog_source.is_some()
        && online
        && !session.archived()
        && session.subagent.is_none()
        && row.parent.is_none()
        && row.agent == "claude"
        && original.name.starts_with("claude/")
        && row.name == session.name
        && row.state == "running"
        && row.process_state == "running"
        && zerus_client_core::creation::canonical_uuid(&entry.request_id)
        && entry.draft_key == key
        && entry.catalog_key == session.key
        && original.computer == session.computer
        && session.session_id.as_ref().is_none_or(|id| row.session_id.as_ref() == Some(id))
        && owns_row(entry, row)
        && exact_input_details(row, (&original.run_id, &original.conversation_id), details)
        && details["claude_outbox_supported"] == true
}

fn supported_agent(agent: &str) -> bool {
    matches!(agent, "codex" | "kimi" | "opencode" | "claude" | "dsh" | "deepseek" | "agy")
}

fn codex_work_phase(phase: Option<&str>) -> bool {
    matches!(phase, Some("working" | "tool" | "compacting"))
}

// The owning Windows host advertises terminal admission only for a single
// Codex task. A remote desktop must follow that proof, not its own platform.
fn codex_terminal_offer(details: &Value) -> bool {
    details["terminal_native_accept_supported"] == true
        && details["codex_manual_turn_send"] == true
        && details["codex_idle_outbox_supported"] == false
}

/// A Waiting entry came from the saved FIFO. An immediate ordinary send
/// owns a Reserved entry from the outset and keeps its existing transport.
fn idle_codex_queue(entry: &Entry, row: &ViewRow, details: &Value) -> bool {
    entry.state == State::Waiting && row.agent == "codex"
        && row.phase.as_deref() == Some("idle") && details["codex_idle_outbox_supported"] == true
}

fn dsh_agent(agent: &str) -> bool {
    matches!(agent, "dsh" | "deepseek")
}

fn opencode_outbox(entry: &Entry) -> bool {
    entry.target.name.starts_with("opencode/")
}

fn dsh_outbox(entry: &Entry) -> bool {
    entry.target.name.starts_with("dsh/")
}

fn terminal_native_agent(agent: &str) -> bool {
    matches!(agent, "claude" | "kimi")
}

fn terminal_native_supported(agent: &str, details: &Value) -> bool {
    terminal_native_agent(agent) && details["terminal_native_accept_supported"] == true
}

// Ready Kimi sessions retain the existing route even if their native history
// is too old or incomplete to establish the ordered working-turn floor.
fn terminal_native_route(agent: &str, details: &Value) -> bool {
    terminal_native_supported(agent, details) && (agent != "kimi" || details["activity"] == "busy")
}

/// The first pause between late transcript checks of one unknown Claude head,
/// doubled after each answer up to [`LATE_CONFIRM_LONGEST`] (as `late.rs`).
const LATE_CONFIRM_FIRST: f64 = 15.0;
const LATE_CONFIRM_LONGEST: f64 = 120.0;
/// A request not checked for this long leaves the schedule.
const LATE_CONFIRM_FORGET: f64 = 3600.0;

/// Each unknown head's next late check and its current pause, by request.
fn late_confirms() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, (f64, f64)>> {
    static DUE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, (f64, f64)>>> =
        std::sync::OnceLock::new();
    DUE.get_or_init(Default::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn late_confirm_answer(request_id: &str, now: f64, recorded: bool) {
    let mut due = late_confirms();
    if recorded {
        due.remove(request_id);
        return;
    }
    let delay = due.get(request_id).map_or(LATE_CONFIRM_FIRST, |(_, delay)| (delay * 2.0).min(LATE_CONFIRM_LONGEST));
    due.insert(request_id.to_owned(), (now + delay, delay));
}

fn receipt_action(entry: &Entry) -> Action {
    Action::SendWhenIdle { text: entry.text.clone(), attachments: entry.attachments.clone() }
}

pub(super) fn can_probe(entry: &Entry) -> bool {
    matches!(entry.state, State::Waiting | State::Unknown)
}

fn guarded_supported(agent: &str, details: &serde_json::Value) -> bool {
    details["guarded_idle_send"] == true
        && (agent != "claude" || details["claude_outbox_supported"] == true)
        && (!dsh_agent(agent) || details["dsh_outbox_supported"] == true)
}

fn provider_queue(agent: &str) -> bool {
    agent == "opencode" || dsh_agent(agent)
}

impl Context {
    pub(super) fn outbox_candidate(&self) -> bool {
        self.session.subagent.is_none()
            && !self.session.archived()
            && supported_agent(&self.row.agent)
    }

    fn exact_outbox_details(&self, details: &Value) -> bool {
        self.row.name == self.session.name
            && exact_input_details(
                &self.row,
                (
                    self.row.run_id.as_deref().unwrap_or_default(),
                    self.row.conversation_id.as_deref().unwrap_or_default(),
                ),
                details,
            )
    }
}

impl Composers {
    // The ticker may have parked while a durable reservation was being
    // written. Its successor must run even when no editor is selected.
    fn outbox_changed(&self) {
        self.0.opened.notify_all();
        self.changed();
    }

    pub(crate) fn set_outbox_dispatch(&self, dispatch: super::OutboxDispatch) {
        assert!(self.0.outbox_dispatch.set(dispatch).is_ok());
    }

    pub(crate) fn set_outbox_status(&self, status: super::OutboxStatus) {
        assert!(self.0.outbox_status.set(status).is_ok());
    }

    fn offer_guarded(
        &self,
        entry: &Entry,
        action: Action,
        revision: u64,
    ) -> Result<Option<Outcome>, String> {
        let admission = OutboxAdmission {
            composers: self.clone(),
            revision,
            original: entry.clone(),
        };
        let target = entry.target.clone();
        let request = entry.request_id.clone();
        if let Some(dispatch) = self.0.outbox_dispatch.get() {
            return dispatch(target, action, request, admission);
        }
        #[cfg(test)]
        return (self.0.deps.dispatch)(target, action, request).map(Some);
        #[cfg(not(test))]
        Err("Guarded Send is unavailable.".into())
    }

    pub(super) fn observe_outbox_details(&self, hub: &mut Hub, details: &Value) {
        if hub.followed.awaiting_outbox_details
            && self
                .context(hub)
                .is_some_and(|ctx| {
                    !ctx.outbox_candidate() || ctx.exact_outbox_details(details)
                        || (ctx.row.name == ctx.session.name && first_input_details(&ctx.row, details))
                })
        {
            hub.followed.awaiting_outbox_details = false;
        }
    }

    pub(super) fn manual_send(&self, hub: &Hub, ctx: &Context, c: &Composer) -> ManualSend {
        if self.cleared_waiting(hub).is_some() {
            return ManualSend::Blocked(zerus_client_core::source!(
                "Restore the queued message as a draft or remove it before sending."
            ).into());
        }
        if ctx.verified_fresh_send() && c.outbox.is_empty() {
            return ManualSend::Direct;
        }
        if !c.outbox.is_empty() && Self::can_offer_start(hub, ctx) {
            return ManualSend::Blocked(STOPPED_QUEUE.into());
        }
        if self.discard_binding(hub, ctx).is_some() {
            return ManualSend::Blocked(PREVIOUS_QUEUE.into());
        }
        // Recovery asks for consent before offering input. Retained Activity
        // from the stopped run can still describe an earlier native queue.
        if Self::can_offer_start(hub, ctx) || ctx.session.subagent.is_some() || ctx.session.archived() {
            return ManualSend::Direct;
        }
        let details = ctx.details.as_deref().unwrap_or(&serde_json::Value::Null);
        let busy = details["activity"] == "busy"
            || matches!(
                ctx.row.phase.as_deref(),
                Some("tool" | "working" | "compacting")
            )
            || details["input_queue"].is_object()
            || dsh_agent(&ctx.row.agent) && details["dsh_outbox_ready"] == false;
        let supported = ctx.outbox_candidate() && ctx.online && ctx.row.process_state == "running";
        // A later Activity frame or catalog update can replace the initial run.
        // Recheck the binding at Send as well as when accepting a fresh read.
        let stale_first = details["first_message_can_send"] == true
            && matches!(ctx.row.agent.as_str(), "codex" | "agy")
            && details["conversation_id"].as_str().unwrap_or_default().is_empty()
            && (ctx.session.name != ctx.row.name || !first_input_details(&ctx.row, details));
        if supported && (ctx.awaiting_outbox_details || stale_first) {
            return ManualSend::Blocked(
                ctx.reason()
                    .unwrap_or_else(|| "Checking the session…".into()),
            );
        }
        let waiting = !c.outbox.is_empty() || busy || (supported && ctx.ordinary_input_held(hub));
        let target = target(ctx);
        let exact = ctx.exact_outbox_details(details);
        // A person's Send to the current working Codex turn uses its normal
        // guarded composer and Enter. A saved FIFO head keeps its own route.
        if supported && exact && c.outbox.is_empty()
            && ctx.row.agent == "codex" && codex_work_phase(ctx.row.phase.as_deref())
            && details["codex_manual_turn_send"] == true
            && !ctx.ordinary_input_held(hub)
            && self.guarded_send_details(&ctx.row, &target, details)
        {
            if details["codex_ordered_manual_turn_send"] == true || codex_terminal_offer(details) {
                return ManualSend::TryNow;
            }
            return ManualSend::Direct;
        }
        let native_queue = exact && supported && self.native_queue_details(&ctx.row, &target, details);
        if waiting {
            if let Some(reason) = ctx.reason() {
                return ManualSend::Blocked(reason);
            }
            if !supported {
                return ManualSend::Blocked(QUEUE_UNAVAILABLE.into());
            }
            if !exact
                || c.outbox.first().is_some_and(|head| {
                    head.draft_key != ctx.key || !in_context(head, ctx)
                })
            {
                return ManualSend::Blocked(QUEUE_TARGET_CHANGED.into());
            }
            if !guarded_supported(&ctx.row.agent, details) {
                return ManualSend::Blocked(QUEUE_OLD_HOST.into());
            }
            if c.outbox.is_empty()
                && ((native_queue && !ctx.exact_earlier_input_hold(hub))
                    || (terminal_native_route(&ctx.row.agent, details) && !ctx.ordinary_input_held(hub)
                        && self.guarded_send_details(&ctx.row, &target, details)))
            {
                ManualSend::TryNativeQueue
            } else {
                ManualSend::Wait
            }
        } else if exact
            && supported
            && ctx.reason().is_none()
            && (native_queue || !dsh_agent(&ctx.row.agent) && self.guarded_send_details(&ctx.row, &target, details))
        {
            if native_queue { ManualSend::TryNativeQueue } else { ManualSend::TryNow }
        } else {
            ManualSend::Direct
        }
    }

    /// Choose from the currently selected session under the same lock that
    /// claims the editable draft. A ready attempt first saves a Reserved head.
    pub(super) fn offer_manual_send(
        &self,
        hub: &mut Hub,
        handle: u64,
        rev: u64,
        epoch: u64,
        text: &str,
    ) -> Result<Option<oneshot::Receiver<SendReply>>, SendReply> {
        let Some(ctx) = self.context(hub) else {
            return Ok(None);
        };
        let Some(c) = hub.composers.get(&ctx.key).filter(|c| c.handle == handle) else {
            return Err(SendReply::Busy);
        };
        let ready = match self.manual_send(hub, &ctx, c) {
            ManualSend::Direct => return Ok(None),
            ManualSend::Wait => None,
            ManualSend::TryNow | ManualSend::TryNativeQueue => ctx.details.clone(),
            ManualSend::Blocked(reason) => {
                return Err(SendReply::Notice {
                    text: reason,
                    error: true,
                });
            }
        };
        if hub.closed
            || !c.loaded
            || c.busy()
            || c.queue_writing
            || c.outbox_damaged
            || reserved(c)
            || c.uncertain
            || c.checkpoint.is_some()
            || c.storage_error.is_some()
            || c.rev != rev
            || c.text_epoch != epoch
            || c.draft.text != text
            || !c.has_content()
            || text.len() > MAX_TEXT_BYTES
            || !self.question_part(hub).1
            || (!c.draft.attachments.is_empty()
                && ctx
                    .details
                    .as_ref()
                    .is_some_and(|d| d["attachments_supported"] == false))
        {
            return Err(SendReply::Busy);
        }
        // Claude FIFO offers are ordinary terminal messages. Reject commands
        // before enqueue consumes the editor's exact draft.
        if ctx.row.agent == "claude" && zerus_client_core::send::is_terminal_command(text) {
            return Err(SendReply::Notice {
                text: zerus_client_core::source!(
                    "Not sent. Run slash or shell commands in Terminal."
                ).into(),
                error: true,
            });
        }
        if !outbox::capacity(&c.outbox, text, &c.draft.attachments) {
            return Err(SendReply::Notice {
                text: "The local message queue is full. The draft is still in the editor.".into(),
                error: true,
            });
        }
        let before = c.stored();
        let mut stored = before.clone();
        // Both busy and idle offers of this saved FIFO entry can use the
        // exact native queue. The ordered immediate route may use Terminal,
        // and its acknowledgement cannot change the original presentation.
        let native_codex_fifo = ready.is_none() && ctx.details.as_deref().is_some_and(|details| {
            details["codex_manual_turn_send"] == false
                && details["codex_busy_outbox_supported"] == true
                && details["codex_idle_outbox_supported"] == true
                && !zerus_client_core::cache::expired(details, self.now())
        });
        let delivery_in_composer = ctx.row.agent == "codex" && !native_codex_fifo;
        let entry = Entry {
            delivery_in_composer,
            target: target(&ctx),
            request_id: uuid::Uuid::new_v4().to_string(),
            queued_at: outbox::enqueue_time(self.now()),
            catalog_key: ctx.session.key,
            draft_key: ctx.key.clone(),
            text: text.to_owned(),
            attachments: c.draft.attachments.clone(),
            state: if ready.is_some() {
                State::Reserved
            } else {
                State::Waiting
            },
        };
        stored.outbox.push(entry.clone());
        stored.draft = Draft::default();
        stored.position = 0;
        stored.anchor = 0;
        let key = ctx.key;
        hub.composers
            .get_mut(&key)
            .expect("checked above")
            .queue_editing = true;
        let (done, accepted) = oneshot::channel();
        let route_revision = hub.outbox_route_revision;
        let me = self.clone();
        self.0.store.enqueue_outbox(&key, before, stored.clone(), {
            let key = key.clone();
            move |result| {
                let mut hub = me.lock();
                let c = hub
                    .composers
                    .get_mut(&key)
                    .expect("queue write keeps the draft");
                c.queue_editing = false;
                let view = match result {
                    Ok(()) => {
                        c.outbox = stored.outbox;
                        c.outbox_revision = c.outbox_revision.wrapping_add(1);
                        c.draft = stored.draft;
                        c.position = 0;
                        c.anchor = 0;
                        c.text_epoch += 1;
                        c.removed = None;
                        c.offer = None;
                        c.attachments_changed();
                        c.draft_cleared();
                        c.storage_error = None;
                        c.save_failed = false;
                        hub.prompts.retain(|_, prompt| prompt.key != key);
                        me.view_of(&hub, &key)
                            .map_or(SendReply::Busy, |view| SendReply::Accepted {
                                view: Box::new(view),
                                waiting: ready.is_none(),
                            })
                    }
                    Err(error) => SendReply::Notice {
                        text: error,
                        error: true,
                    },
                };
                let dispatch = matches!(view, SendReply::Accepted { .. }) && !hub.closed;
                drop(hub);
                me.outbox_changed();
                let _ = done.send(view);
                if let Some(details) = ready.filter(|_| dispatch) {
                    let work = me.clone();
                    (me.0.deps.spawn)(Box::new(move || {
                        work.dispatch_head(key, entry, &details, route_revision, Offer::Automatic);
                    }));
                }
            }
        });
        Ok(Some(accepted))
    }

    pub(crate) fn restore_saved_outboxes(&self) {
        self.lock().outbox_scanning = true;
        self.read_outbox_page(outbox::Scan::default());
    }

    fn read_outbox_page(&self, scan: outbox::Scan) {
        let me = self.clone();
        self.0.store.scan_outboxes(scan, move |next, key| {
            let mut hub = me.lock();
            hub.outbox_scanning = next.is_some();
            if hub.closed { return; }
            if let Some(key) = key.filter(|key| !hub.composers.contains_key(key)) {
                hub.order.push_back(key.clone());
                me.ensure(&mut hub, &key);
                // Give this queue a turn before paging more candidates into
                // the bounded composer cache. Selection stays with the person.
                hub.outbox_scan = next;
                me.0.opened.notify_all();
            } else if let Some(next) = next {
                drop(hub);
                me.read_outbox_page(next);
            }
        });
    }

    pub(super) fn outbox_waiting(&self, hub: &Hub) -> bool {
        let now = std::cell::LazyCell::new(|| self.now());
        hub.outbox_scan.is_some() || hub.outbox_rescan_at.is_some() || hub.composers.iter().any(|(key, c)| {
            c.outbox
                .first()
                .is_some_and(|head| (can_probe(head) || c.queue_compact.is_some()) && &head.draft_key == key
                    && !c.needs_confirmation(head, *now, hub.outbox_route_revision))
        })
    }

    pub(super) fn tick_outbox(&self, now: f64) {
        let mut hub = self.lock();
        if !hub.closed {
            if let Some(scan) = hub.outbox_scan.take() {
                self.read_outbox_page(scan);
            } else if !hub.outbox_scanning && hub.outbox_rescan_at.is_some_and(|at| at <= now) {
                hub.outbox_rescan_at = None;
                hub.outbox_scanning = true;
                self.read_outbox_page(outbox::Scan::default());
            }
        }
        if hub.closed || hub.outbox_probe {
            return;
        }
        let route_revision = hub.outbox_route_revision;
        let Some((key, c)) = hub
            .composers
            .iter_mut()
            .filter(|(key, c)| {
                c.queue_check_at <= now
                    && !c.busy()
                    && !c.uncertain
                    && !c.queue_writing
                    && c.storage_error.is_none()
                    && c.outbox
                        .first()
                        .is_some_and(|head| (can_probe(head) || c.queue_compact.is_some()) && &head.draft_key == *key
                            && !c.needs_confirmation(head, now, route_revision))
            })
            .min_by(|(_, a), (_, b)| a.queue_check_at.total_cmp(&b.queue_check_at))
        else {
            return;
        };
        c.queue_check_at = now + CHECK_INTERVAL;
        let key = key.clone();
        let entry = c.outbox[0].clone();
        let revision = c.outbox_revision;
        let compacting = c.queue_compact.is_some();
        hub.outbox_probe = true;
        drop(hub);
        let me = self.clone();
        (self.0.deps.spawn)(Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                if entry.state == State::Unknown {
                    me.check_outbox_receipt(&entry)
                } else {
                    me.check_outbox(&entry)
                }
            }));
            let mut hub = me.lock();
            hub.outbox_probe = false;
            if compacting {
                me.continue_queue_compact(hub, key, entry, result.ok().flatten());
                return;
            }
            if hub.outbox_route_revision != route_revision
                || hub.composers.get(&key).is_none_or(|c| c.outbox_revision != revision)
            {
                return;
            }
            if let Ok(Some(result)) = result {
                if entry.state == State::Unknown {
                    if me.outbox_row(&entry).is_some() {
                        let outcome = Outcome::Done { receipt: result, cleanup: None };
                        me.settle_head_locked(&mut hub, key, entry, Some(outcome), State::Unknown);
                    }
                } else {
                    if me.offer_cold_queue(&mut hub, &entry, &result) {
                        drop(hub);
                        me.changed();
                    } else {
                        me.reserve_head(&mut hub, key, entry, result, Offer::Automatic);
                    }
                }
            }
        }));
    }

    fn listed_outbox_row(&self, entry: &Entry) -> Option<ViewRow> {
        let t = &entry.target;
        let (row, online) = (self.0.deps.rows)(&t.computer, &entry.catalog_key, &t.name)?;
        (online
            && owns_row(entry, &row)
            && row.process_state == "running"
            && row.state == "running"
            && supported_agent(&row.agent))
        .then_some(row)
    }

    fn outbox_row(&self, entry: &Entry) -> Option<ViewRow> {
        let row = self.listed_outbox_row(entry)?;
        let target = &entry.target;
        (self.0.deps.facts)(&target.computer, &row.name, &target.run_id)
            .is_none()
            .then_some(row)
    }

    fn check_outbox(&self, entry: &Entry) -> Option<serde_json::Value> {
        let row = self.outbox_row(entry)?;
        // Inspect eligible working terminals even when the editor is closed.
        // Every new route still requires its owning host's exact capability.
        let phase = row.phase.as_deref();
        let eligible = phase == Some("idle")
            || (row.agent == "codex" && (phase == Some("interrupted") || codex_work_phase(phase)))
            || (provider_queue(&row.agent) && matches!(phase, Some("working" | "tool")))
            || (terminal_native_agent(&row.agent) && matches!(phase, Some("working" | "tool" | "compacting")));
        if !eligible {
            return None;
        }
        let target = Target {
            name: row.name.clone(),
            ..entry.target.clone()
        };
        let details = (self.0.deps.inspect)(&target, None, None).ok()?;
        if target.name != entry.target.name
            && details["session_id"].as_str() != row.session_id.as_deref()
        {
            return None;
        }
        Some(details)
    }

    fn check_outbox_receipt(&self, entry: &Entry) -> Option<serde_json::Value> {
        let row = self.outbox_row(entry)?;
        let status = self.0.outbox_status.get()?;
        // Each guarded provider route freezes the same stdin. This only reads the original receipt.
        let receipt = status(&entry.target, &receipt_action(entry), &entry.request_id);
        if receipt.is_some() || !self.late_confirm_due(entry, &row) {
            return receipt;
        }
        // WhiteWh fork: a Claude head left unknown because Claude recorded it
        // after hgs's settle window (a slow prompt hook under load holds the
        // queue entry back) is confirmed from the transcript, as an uncertain
        // draft is (`late.rs`): `hgs send NAME --confirm REQUEST`, which types
        // and sends nothing. A submitted receipt is then read as above.
        let confirmed = (self.0.deps.dispatch)(entry.target.clone(), Action::ConfirmSend, entry.request_id.clone());
        let recorded = matches!(confirmed, Ok(Outcome::Done { .. }));
        late_confirm_answer(&entry.request_id, self.now(), recorded);
        recorded.then(|| status(&entry.target, &receipt_action(entry), &entry.request_id)).flatten()
    }

    /// Whether this unknown Claude head's late transcript check is due: only
    /// on this computer, where no desktop service holds sends, at a growing
    /// pause per request (the scheduler itself probes every few seconds).
    fn late_confirm_due(&self, entry: &Entry, row: &ViewRow) -> bool {
        if entry.state != State::Unknown
            || row.agent != "claude"
            || !entry.target.computer.is_empty()
            || entry.target.run_id.is_empty()
            || entry.target.conversation_id.is_empty()
            || self.deferred().is_some()
        {
            return false;
        }
        let now = self.now();
        let mut due = late_confirms();
        due.retain(|_, (next, _)| *next + LATE_CONFIRM_FORGET > now);
        due.get(&entry.request_id).is_none_or(|(next, _)| now >= *next)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn delivery_head<'a>(&self, hub: &'a Hub, handle: u64, request_id: &str) -> Option<(&'a Entry, ViewRow)> {
        let key = hub.open_key.as_ref()?;
        let session = hub.open.as_ref()?;
        let composer = hub.composers.get(key)?;
        if hub.closed || composer.handle != handle || !composer.loaded || composer.renaming
            || composer.queue_editing || composer.queue_writing || composer.outbox_damaged
            || hub.followed.computer != session.computer || hub.followed.key != session.key
            || hub.followed.awaiting_outbox_details
        {
            return None;
        }
        let head = composer.outbox.first().filter(|head| head.request_id == request_id)?;
        let details = hub.followed.details.as_deref()?;
        // Unlike the scheduler's context, this path needs no write facts or
        // send readiness; it only reads catalog identity and followed details.
        let (row, online) = (self.0.deps.rows)(&session.computer, &session.key, &session.name)?;
        claude_delivery_head(head, key, session, &row, online, details).then_some((head, row))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn check_delivery(
        &self,
        handle: u64,
        request_id: &str,
        read_receipt: impl FnOnce(&Target, &Action, &str, &(String, u64, u64)) -> Option<Value>,
    ) -> DeliveryObservation {
        let (original, source, generation, selection, route, queue) = {
            let mut hub = self.lock();
            let Some((head, row)) = self.delivery_head(&hub, handle, request_id) else {
                return DeliveryObservation::Unresolved;
            };
            let Some(source) = row.catalog_source else { return DeliveryObservation::Unresolved };
            let original = head.clone();
            let (selection, route) = (hub.selection_epoch, hub.outbox_route_revision);
            // A previous result never admits Restore while a new Check runs.
            let c = hub.composers.get_mut(&original.draft_key).expect("the checked composer");
            c.delivery_check = None;
            c.delivery_generation = c.delivery_generation.wrapping_add(1);
            (original, source, c.delivery_generation, selection, route, c.outbox_revision)
        };
        // This is the validated point-read transport only, never the scheduler's
        // probe callback. It hashes the same guarded stdin, including files.
        let receipt = read_receipt(&original.target, &receipt_action(&original), &original.request_id, &source);
        let mut hub = self.lock();
        if hub.outbox_route_revision != route
            || hub.selection_epoch != selection
            || hub.composers.get(&original.draft_key).is_none_or(|c| {
                c.delivery_generation != generation || c.outbox_revision != queue
            })
            || !self.delivery_head(&hub, handle, request_id).is_some_and(|(head, row)| {
                head == &original && row.catalog_source.as_ref() == Some(&source)
            })
        {
            return DeliveryObservation::Unresolved;
        }
        let observation = if receipt.as_ref().is_some_and(|receipt| {
            zerus_client_core::actions::terminal_outbox_refusal(&original.target, receipt)
        }) {
            DeliveryObservation::NoInput
        } else if receipt.as_ref().is_some_and(|receipt| {
            receipt["proof"] == "native_claude_receipt" && receipt["status"] == "submitted"
        }) {
            DeliveryObservation::Accepted
        } else {
            DeliveryObservation::Unresolved
        };
        let key = original.draft_key.clone();
        let (selection_epoch, route_revision) = (hub.selection_epoch, hub.outbox_route_revision);
        let c = hub.composers.get_mut(&key).expect("the checked head keeps its composer");
        c.delivery_check = Some(DeliveryCheck {
            request_id: original.request_id.clone(),
            generation,
            selection_epoch,
            route_revision,
            queue_revision: c.outbox_revision,
            observation,
        });
        observation
    }

    fn entry_ready(&self, entry: &Entry, row: &ViewRow, details: &Value) -> bool {
        if row.agent == "codex" && !entry.delivery_in_composer
            && !(details["codex_busy_outbox_supported"] == true && !codex_terminal_offer(details)
                    && codex_work_phase(row.phase.as_deref())
                || idle_codex_queue(entry, row, details))
        {
            // A known native-queue article keeps its original transport.
            // If a peer stops advertising that route, keep this FIFO head.
            return false;
        }
        (self.native_queue_details(row, &entry.target, details)
            || self.guarded_send_details(row, &entry.target, details))
            && (!idle_codex_queue(entry, row, details)
                || (details["pending_questions_complete"] == true
                    && details["pending_questions"].as_array().is_some_and(Vec::is_empty)))
    }

    fn eligible_details(&self, row: &ViewRow, target: &Target, details: &Value, consent: bool) -> bool {
        guarded_supported(&row.agent, details)
            && exact_input_details(row, (&target.run_id, &target.conversation_id), details)
            && details["pending_questions_complete"] != false
            && details["pending_questions"].as_array().is_none_or(Vec::is_empty)
            && (consent || !zerus_client_core::cache::expired(details, self.now()))
            && block_reason(
                &BlockFacts {
                    online: true,
                    state: row.state.clone(),
                    cmd: super::send::cmd(row),
                    ..Default::default()
                },
                Some(details),
            )
            .is_none()
    }

    fn native_queue_details(&self, row: &ViewRow, target: &Target, details: &Value) -> bool {
        let provider_ready = if row.agent == "opencode" && target.name.starts_with("opencode/") {
            details["opencode_busy_outbox_supported"] == true
        } else if dsh_agent(&row.agent) && target.name.starts_with("dsh/") {
            details["dsh_busy_outbox_supported"] == true && details["dsh_busy_outbox_ready"] == true
        } else {
            return false;
        };
        provider_ready
            && matches!(row.phase.as_deref(), Some("idle" | "working" | "tool"))
            && matches!(details["phase"].as_str(), Some("idle" | "working" | "tool"))
            && matches!(details["activity"].as_str(), Some("idle" | "busy"))
            && details["pending_questions"].as_array().is_some_and(Vec::is_empty)
            && self.eligible_details(row, target, details, false)
    }

    fn guarded_send_details(&self, row: &ViewRow, target: &Target, details: &Value) -> bool {
        self.guarded_details(row, target, details, false)
    }

    fn guarded_details(&self, row: &ViewRow, target: &Target, details: &Value, consent: bool) -> bool {
        let phase = row.phase.as_deref();
        let idle = phase == Some("idle") && details["phase"] == "idle" && details["activity"] == "idle";
        let questions_clear = details["pending_questions_complete"] == true
            && details["pending_questions"].as_array().is_some_and(Vec::is_empty);
        let codex_phase = |phase| if codex_terminal_offer(details) {
            matches!(phase, Some("working" | "tool"))
        } else {
            codex_work_phase(phase)
        };
        let codex_queue = row.agent == "codex" && codex_phase(phase)
            && codex_phase(details["phase"].as_str()) && details["activity"] == "busy"
            && details["codex_busy_outbox_supported"] == true && questions_clear;
        let interrupted = row.agent == "codex" && phase == Some("interrupted")
            && details["phase"] == "interrupted" && details["activity"] == "unknown"
            && details["codex_interrupted_outbox_supported"] == true
            && details["interrupted_message_can_send"] == true
            && questions_clear;
        let native = terminal_native_supported(&row.agent, details);
        let working = native
            && matches!(phase, Some("idle" | "working" | "tool" | "compacting"))
            && matches!(details["phase"].as_str(), Some("idle" | "working" | "tool" | "compacting"))
            && matches!(details["activity"].as_str(), Some("idle" | "busy"));
        details["codex_clear_send_pending"] != true
            && (idle || interrupted || codex_queue || working)
            && self.eligible_details(row, target, details, consent)
            && (dsh_agent(&row.agent) || super::send::previous_message_pending(
                row,
                (&target.run_id, &target.conversation_id),
                details,
            ) == Some(false))
            // The new hosts check their native queue against the current
            // composer frame while admitting the offer.
            && (terminal_native_route(&row.agent, details) || details["input_queue"].is_null())
            && (!dsh_agent(&row.agent) || details["dsh_outbox_ready"] == true)
    }

    fn reserve_head(&self, hub: &mut Hub, key: String, entry: Entry, details: Value, offer: Offer) {
        let Some(row) = self.outbox_row(&entry) else {
            return;
        };
        if hub.closed || !self.offer_ready(&entry, &row, &details, &offer) {
            return;
        }
        let Some(c) = hub.composers.get_mut(&key) else {
            return;
        };
        if c.needs_confirmation(&entry, self.now(), hub.outbox_route_revision)
            || c.busy()
            || c.queue_writing
            || c.uncertain
            || c.outbox.first() != Some(&entry)
            || c.storage_error.is_some()
        {
            return;
        }
        // Save the label the native offer will actually use. If it becomes
        // Unknown, receipt checks must keep this label even after another rename.
        let mut offered = entry.clone();
        offered.target.name = row.name;
        c.queue_writing = true;
        c.outbox[0] = Entry {
            state: State::Reserved,
            ..offered.clone()
        };
        c.outbox_revision = c.outbox_revision.wrapping_add(1);
        let route_revision = hub.outbox_route_revision;
        let me = self.clone();
        self.0.store.save_outbox(&key, c.outbox.clone(), {
            let key = key.clone();
            move |saved| {
                let mut hub = me.lock();
                let Some(c) = hub.composers.get_mut(&key) else {
                    return;
                };
                c.queue_writing = false;
                if let Err(error) = saved {
                    c.outbox[0] = entry;
                    c.outbox_revision = c.outbox_revision.wrapping_add(1);
                    c.storage_error = Some(error);
                    drop(hub);
                    me.outbox_changed();
                    return;
                }
                if hub.closed {
                    return;
                }
                drop(hub);
                me.outbox_changed();
                let work = me.clone();
                (me.0.deps.spawn)(Box::new(move || {
                    work.dispatch_head(key, offered, &details, route_revision, offer);
                }));
            }
        });
    }

    fn dispatch_head(
        &self,
        key: String,
        entry: Entry,
        details: &serde_json::Value,
        route_revision: u64,
        offer: Offer,
    ) {
        // Once this reservation has answered, there is only one attempt.
        // With no matching receipt, the queue stops at the original message.
        let ready = {
            let hub = self.lock();
            !hub.closed
                && hub.composers.get(&key).is_some_and(|c| {
                    c.outbox.first().is_some_and(|head| {
                        head.state == State::Reserved
                            && head.request_id == entry.request_id
                            && head.target == entry.target
                    })
                })
        };
        if !ready {
            return;
        }
        let declined = |key, entry| {
            if matches!(offer, Offer::Compacted(_)) {
                self.compact_failed(&mut self.lock(), key, entry);
            } else {
                self.settle_head(key, entry, None);
            }
        };
        let permitted = {
            let hub = self.lock();
            hub.outbox_route_revision == route_revision && hub.composers.get(&key)
                .is_some_and(|c| c.offer_in_time(&entry, self.now(), route_revision))
        };
        if !permitted {
            declined(key, entry);
            return;
        }
        // Re-read after the durable reservation. A modal may have stayed open
        // while another input, question or session replaced the selected one.
        let fresh;
        let details = if matches!(offer, Offer::Full | Offer::Compact(_)) {
            fresh = self.check_outbox(&entry);
            let Some(details) = &fresh else {
                declined(key, entry);
                return;
            };
            details
        } else {
            details
        };
        let outcome = if let Some(row) = self.outbox_row(&entry) {
            if row.name != entry.target.name
                || !self.offer_ready(&entry, &row, details, &offer)
                || self.lock().outbox_route_revision != route_revision
            {
                declined(key, entry);
                return;
            }
            let action = if let Offer::Compact(progress) = offer {
                self.start_queue_compact(key, entry, route_revision, *progress);
                return;
            } else if let Offer::Compacted(id) = offer {
                Action::Send {
                    text: entry.text.clone(),
                    attachments: entry.attachments.clone(),
                    agent_id: None,
                    expected_compaction_id: Some(id),
                    queue_when_unconfirmed: false,
                }
            } else if row.agent == "codex" && codex_terminal_offer(details)
                && matches!(row.phase.as_deref(), Some("working" | "tool"))
            {
                Action::SendWhenNativeAccepts { text: entry.text.clone(), attachments: entry.attachments.clone() }
            } else if entry.state == State::Reserved && row.agent == "codex"
                && (row.phase.as_deref() == Some("idle") || codex_work_phase(row.phase.as_deref()))
                && details["codex_ordered_manual_turn_send"] == true
            {
                Action::SendToOrderedCodexTurn {
                    text: entry.text.clone(),
                    attachments: entry.attachments.clone(),
                }
            } else if (row.agent == "codex" && codex_work_phase(row.phase.as_deref()))
                || idle_codex_queue(&entry, &row, details)
            {
                Action::SendToCodexQueue {
                    text: entry.text.clone(),
                    attachments: entry.attachments.clone(),
                }
            } else if self.native_queue_details(&row, &entry.target, details) {
                Action::SendToNativeQueue {
                    text: entry.text.clone(),
                    attachments: entry.attachments.clone(),
                }
            } else if terminal_native_route(&row.agent, details) {
                Action::SendWhenNativeAccepts {
                    text: entry.text.clone(),
                    attachments: entry.attachments.clone(),
                }
            } else {
                receipt_action(&entry)
            };
            match catch_unwind(AssertUnwindSafe(|| {
                self.offer_guarded(&entry, action, route_revision)
            })) {
                Ok(Ok(outcome)) => outcome,
                _ => Some(Outcome::Uncertain {
                    detail: "The send receipt is unavailable.".into(),
                }),
            }
        } else {
            Some(Outcome::Failed {
                detail: CHANGED.into(),
            })
        };
        self.settle_head(key, entry, outcome);
    }

    // None means this process retained the reservation and made no native call.
    fn settle_head(&self, key: String, entry: Entry, outcome: Option<Outcome>) {
        self.settle_head_locked(&mut self.lock(), key, entry, outcome, State::Reserved);
    }

    fn settle_head_locked(
        &self,
        hub: &mut Hub,
        key: String,
        entry: Entry,
        outcome: Option<Outcome>,
        expected: State,
    ) {
        let Some(c) = hub.composers.get_mut(&key) else {
            return;
        };
        if c.outbox
            .first()
            .is_none_or(|head| {
                head.state != expected || head.request_id != entry.request_id
            })
            || c.queue_editing || c.queue_writing
        {
            return;
        }
        let receipt = match &outcome {
            Some(Outcome::Done { receipt, .. })
                if receipt["request_id"] == entry.request_id
                    && receipt["name"] == entry.target.name
                    && receipt["run_id"] == entry.target.run_id
                    && receipt["conversation_id"] == entry.target.conversation_id =>
            {
                Some(receipt)
            }
            _ => None,
        };
        let exact = receipt.is_some_and(|receipt| receipt["status"] == "submitted");
        let provider_queued = exact && receipt.is_some_and(|receipt| receipt["queued"] == true)
            && (opencode_outbox(&entry) || dsh_outbox(&entry));
        let terminal_refusal = receipt.is_some_and(|receipt|
            zerus_client_core::actions::terminal_outbox_refusal(&entry.target, receipt));
        if expected == State::Unknown && !exact && !terminal_refusal {
            return;
        }
        let terminal_only = exact
            && receipt.is_some_and(|receipt| receipt["transport"] == "terminal")
            && (entry.target.name.starts_with("codex/") && (entry.delivery_in_composer || entry.attachments.is_empty())
                || entry.target.name.starts_with("kimi/") && entry.attachments.is_empty()
                    && receipt.is_some_and(|receipt| receipt["kimi_outbox"] == true && receipt["kimi_activity_binding"] != true)
                || entry.target.name.starts_with("claude/") && receipt.is_some_and(|receipt| {
                    zerus_client_core::actions::claude_outbox_prompt(receipt).is_none()
                }));
        let codex_queued = exact && receipt.is_some_and(zerus_client_core::actions::codex_outbox_submitted);
        let native_accepted = exact && receipt.is_some_and(|receipt| {
            receipt["kimi_outbox"] == true || (receipt["claude_outbox"] == true && receipt["native"] == "queue")
        });
        let busy = outcome.is_none()
            || receipt.is_some_and(|receipt| {
                receipt["status"] == "waiting_for_idle"
                    && receipt["proof"] == if opencode_outbox(&entry) {
                        "native_opencode_queue"
                    } else if dsh_outbox(&entry) {
                        "native_dsh_idle_guard"
                    } else {
                        "native_input_lock"
                    }
            });
        let mut entries = c.outbox.clone();
        if exact {
            entries.remove(0);
        } else {
            entries[0].state = if busy {
                State::Waiting
            } else if terminal_refusal || matches!(outcome, Some(Outcome::Failed { .. })) {
                State::Failed
            } else {
                State::Unknown
            };
        }
        c.queue_writing = true;
        let me = self.clone();
        self.0.store.save_outbox(&key, entries.clone(), {
            let key = key.clone();
            move |saved| {
                let mut hub = me.lock();
                let c = hub
                    .composers
                    .get_mut(&key)
                    .expect("queue write keeps the draft");
                c.queue_writing = false;
                let next_ready = (codex_queued || provider_queued || native_accepted) && saved.is_ok()
                    && entries.first().is_some_and(|next| next.state == State::Waiting);
                if let Err(error) = saved {
                    if exact {
                        // The on-disk reservation is still held. A failed
                        // write never makes an offered request eligible again.
                        c.outbox[0].state = State::Unknown;
                        c.outbox_revision = c.outbox_revision.wrapping_add(1);
                    } else {
                        c.outbox = entries;
                        c.outbox_revision = c.outbox_revision.wrapping_add(1);
                    }
                    c.storage_error = Some(error);
                } else {
                    // Publish the pending-to-sent handoff together. A
                    // catalog update during the write keeps the head visible.
                    c.outbox = entries;
                    c.outbox_revision = c.outbox_revision.wrapping_add(1);
                    // Confirmed queue admission frees the next FIFO head immediately.
                    c.queue_check_at = if next_ready { me.now() } else { me.now() + CHECK_INTERVAL };
                    if terminal_only {
                        c.terminal_only_outbox.push_back((
                            entry.target.clone(),
                            TerminalReceiptView::from_original(&entry, me.now()),
                        ));
                        if c.terminal_only_outbox.len() > 64 {
                            c.terminal_only_outbox.pop_front();
                        }
                    } else if exact {
                        if let Some(outcome) = outcome.as_ref() {
                            hub.local.sent_from_outbox(&key, &entry, outcome, me.now());
                        }
                    }
                }
                drop(hub);
                me.outbox_changed();
                if next_ready {
                    // Use the same bounded, fair scheduler and a fresh inspection.
                    me.tick_outbox(me.now());
                }
            }
        });
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn composer_check_delivery(
    state: TauriState<'_, Composers>,
    app: TauriState<'_, crate::commands::AppState>,
    handle: u64,
    request_id: String,
) -> Result<DeliveryObservation, String> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let Some(service) = app.desktop_service() else {
            return Ok(DeliveryObservation::Unresolved);
        };
        let composers = state.inner().clone();
        Ok(tauri::async_runtime::spawn_blocking(move || {
            composers.check_delivery(handle, &request_id, move |target, action, id, source| {
                crate::desktop_service::termination_outcome::check_claude_delivery(
                    service, target, action, id, source,
                )
            })
        }).await.unwrap_or(DeliveryObservation::Unresolved))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, app, handle, request_id);
        Ok(DeliveryObservation::Unresolved)
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn composer_confirm_waiting(
    state: TauriState<'_, Composers>,
    handle: u64,
    request_id: String,
) -> Result<super::ComposerView, String> {
    state.confirm_waiting(handle, &request_id)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn composer_remove_waiting(
    state: TauriState<'_, Composers>,
    handle: u64,
    request_id: String,
    intent: Option<WaitingRemovalIntent>,
) -> Result<super::ComposerView, String> {
    let (tx, rx) = oneshot::channel();
    state.remove_waiting_intent(handle, &request_id, intent, tx);
    rx.await.map_err(|_| BUSY.to_owned())?
}

impl Composers {
    pub(super) fn cleared_waiting(&self, hub: &Hub) -> Option<ClearedWaiting> {
        let ctx = self.context(hub)?;
        let c = hub.composers.get(&ctx.key)?;
        let head = c.outbox.first()?;
        let clear = ctx.clear_proof()?;
        if hub.closed || !c.loaded || c.busy() || c.unsaved() || c.outbox_damaged
            || c.storage_error.is_some() || c.renaming || c.uncertain || c.checkpoint.is_some()
            || !ctx.online || ctx.awaiting_outbox_details || ctx.session.archived() || ctx.session.subagent.is_some()
            || head.state != State::Waiting || head.draft_key != ctx.key || head.catalog_key != ctx.session.key
            || head.draft_key.split_once("\nid:") != Some((ctx.session.computer.as_str(), clear.session_id.as_str()))
            || head.target.computer != ctx.session.computer || head.target.name != clear.name
            || head.target.run_id != clear.run_id || head.target.conversation_id != clear.predecessor
        {
            return None;
        }
        Some(ClearedWaiting {
            handle: c.handle, key: ctx.key, request_id: head.request_id.clone(),
            selection_epoch: hub.selection_epoch, route_revision: hub.outbox_route_revision,
            queue_revision: c.outbox_revision, editor_revision: c.saves, clear,
        })
    }

    fn confirm_waiting(&self, handle: u64, request_id: &str) -> Result<super::ComposerView, String> {
        let mut hub = self.lock();
        let now = self.now();
        let route_revision = hub.outbox_route_revision;
        let ctx = self.context(&hub).ok_or(CONFIRM_UNAVAILABLE)?;
        let c = Self::editable(&mut hub, handle).ok_or(CONFIRM_UNAVAILABLE)?;
        let head = c.outbox.first().ok_or(CONFIRM_UNAVAILABLE)?;
        if !ctx.online || !ctx.outbox_candidate() || ctx.awaiting_outbox_details
            || c.key != ctx.key || c.queue_writing || c.outbox_damaged
            || c.uncertain || c.storage_error.is_some() || head.draft_key != c.key
            || head.request_id != request_id || !in_context(head, &ctx)
            || !c.needs_confirmation(head, now, route_revision)
            || self.listed_outbox_row(head).is_none() || outbox::enqueue_time(now).is_none()
        {
            return Err(CONFIRM_UNAVAILABLE.into());
        }
        c.outbox_confirmation = Some(Confirmation {
            request_id: request_id.into(),
            target: head.target.clone(),
            confirmed_at: now,
            route_revision,
            started: std::time::Instant::now(),
        });
        c.queue_check_at = now;
        let view = self.view_of(&hub, &ctx.key).ok_or(CONFIRM_UNAVAILABLE)?;
        drop(hub);
        self.outbox_changed();
        Ok(view)
    }

    pub(super) fn skip_waiting_binding(&self, hub: &Hub) -> Option<QueueBinding> {
        let key = hub.open_key.as_ref()?;
        let c = hub.composers.get(key)?;
        let ctx = self.context(hub)?;
        let head = c.outbox.first()?;
        if hub.closed || !c.loaded || c.renaming || c.busy() || c.queue_writing || c.outbox_damaged
            || c.storage_error.is_some() || c.outbox.len() < 2 || head.state != State::Unknown
            || !ctx.online || ctx.awaiting_outbox_details || ctx.session.archived()
            || ctx.row.state != "running" || ctx.row.process_state != "running"
            || ctx.session.subagent.is_some() || head.draft_key != *key
            || head.catalog_key != ctx.session.key || head.target != target(&ctx)
            || head.target.run_id.is_empty() || head.target.conversation_id.is_empty()
            || ctx.row.name != head.target.name
            || ctx.row.run_id.as_deref() != Some(head.target.run_id.as_str())
            || ctx.row.conversation_id.as_deref() != Some(head.target.conversation_id.as_str())
        {
            return None;
        }
        Some(QueueBinding::snapshot(hub, c, head.target.clone()))
    }

    /// The local queue can outlive its terminal. Discarding one original
    /// cannot authorize an edit, a retry, or an offer to a different run.
    pub(super) fn discard_binding(&self, hub: &Hub, ctx: &Context) -> Option<QueueBinding> {
        let c = hub.composers.get(&ctx.key)?;
        let head = c.outbox.first()?;
        let row = &ctx.row;
        let run = row.run_id.as_deref()?;
        let conversation = row.conversation_id.as_deref()?;
        let stopped = matches!(row.state.as_str(), "stopped" | "paused")
            && matches!(row.process_state.as_str(), "" | "exited");
        let previous = run != head.target.run_id && row.state == "running";
        if (!stopped && !previous) || hub.closed || !c.loaded || c.busy() || c.queue_writing
            || reserved(c) || c.outbox_damaged || c.storage_error.is_some()
            || !ctx.outbox_candidate() || !ctx.online || ctx.facts.clearing || ctx.facts.terminating
            || ctx.facts.start_send_waiting || ctx.facts.updating || row.parent.is_some()
            || ctx.session.name != row.name || run.is_empty() || conversation.is_empty()
            || head.target.computer != ctx.session.computer
            || c.outbox.iter().any(|e| e.draft_key != ctx.key || e.target != head.target)
        {
            return None;
        }
        // A name alone cannot establish continuity after resume. The
        // selected durable session, catalog row and queue owner must agree.
        match ctx.key.split_once("\nid:") {
            Some((computer, id)) if computer == ctx.session.computer
                && zerus_client_core::creation::canonical_uuid(id)
                && ctx.session.session_id.as_deref() == Some(id)
                && row.session_id.as_deref() == Some(id)
                && row.name.split_once('/')?.0 == head.target.name.split_once('/')?.0 => {}
            None if stopped && c.outbox.iter().all(|e| in_context(e, ctx)) => {}
            _ => return None,
        }
        if run == head.target.run_id && conversation != head.target.conversation_id {
            return None; // A context clear has its own restore and removal proof.
        }
        Some(QueueBinding::snapshot(hub, c, Target {
            computer: ctx.session.computer.clone(),
            name: row.name.clone(),
            run_id: run.into(),
            conversation_id: conversation.into(),
        }))
    }

    /// Produced and checked under the dispatch lock. The snapshot binds the
    /// whole order, including any non-waiting barrier ahead of the selection.
    pub(super) fn queue_binding(&self, hub: &Hub, ctx: &Context) -> Option<QueueBinding> {
        let c = hub.composers.get(&ctx.key)?;
        if hub.closed || !c.loaded || c.outbox.is_empty() || c.busy() || c.queue_writing
            || reserved(c) || c.outbox_damaged || c.storage_error.is_some()
            || ctx.row.state != "running" || ctx.row.process_state != "running"
            || !ctx.outbox_candidate() || !ctx.online || ctx.awaiting_outbox_details
            || ctx.facts.inspect_error || ctx.facts.clearing || ctx.facts.terminating
            || !ctx.details.as_deref().is_some_and(|details| ctx.exact_outbox_details(details))
            || c.outbox.iter().any(|entry| entry.draft_key != ctx.key || !in_context(entry, ctx))
        {
            return None;
        }
        Some(QueueBinding::snapshot(hub, c, target(ctx)))
    }

    fn remove_waiting_intent(
        &self,
        handle: u64,
        request_id: &str,
        intent: Option<WaitingRemovalIntent>,
        done: oneshot::Sender<Result<super::ComposerView, String>>,
    ) {
        let mut hub = self.lock();
        let mut clear_head = None;
        let mut change = None;
        let restore = match intent {
            Some(WaitingRemovalIntent::Discard { binding }) => {
                let current = self.context(&hub).and_then(|ctx| self.discard_binding(&hub, &ctx));
                if binding.handle != handle || current.as_ref() != Some(&binding) {
                    let _ = done.send(Err(QUEUE_CHANGED.into()));
                    return;
                }
                false
            }
            Some(WaitingRemovalIntent::Change { binding, action }) => {
                let current = self.context(&hub).and_then(|ctx| self.queue_binding(&hub, &ctx));
                if binding.handle != handle || current.as_ref() != Some(&binding)
                    || self.cleared_waiting(&hub).is_some_and(|head| head.request_id == request_id)
                    || (binding.queue.len() > 1 && binding.queue.first().is_some_and(|(id, state)|
                        id == request_id && *state == State::Unknown))
                {
                    let _ = done.send(Err(QUEUE_CHANGED.into()));
                    return;
                }
                change = Some(action);
                false
            }
            Some(WaitingRemovalIntent::SkipUnknown { binding, restore }) => {
                // Check while holding the same lock that enters the durable removal.
                // A stale Skip is refused, never retried as a generic removal.
                if binding.handle != handle
                    || binding.queue.first().is_none_or(|(id, _)| id != request_id)
                    || self.skip_waiting_binding(&hub).as_ref() != Some(&binding)
                {
                    let _ = done.send(Err(BUSY.into()));
                    return;
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if restore {
                    let admitted = hub.composers.get(&binding.key).is_some_and(|c| {
                        if c.saving || c.save_failed {
                            return false;
                        }
                        c.delivery_check.as_ref().is_some_and(|check| {
                            check.request_id == request_id
                                && check.generation == c.delivery_generation
                                && check.selection_epoch == binding.selection_epoch
                                && check.route_revision == binding.route_revision
                                && check.queue_revision == binding.queue_revision
                                && matches!(check.observation, DeliveryObservation::Unresolved | DeliveryObservation::NoInput)
                        })
                    });
                    if !admitted {
                        let _ = done.send(Err(BUSY.into()));
                        return;
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                if restore {
                    let _ = done.send(Err(RESTORE_UNAVAILABLE.into()));
                    return;
                }
                restore
            }
            Some(WaitingRemovalIntent::Cleared { binding, restore }) => {
                if handle != binding.handle || request_id != binding.request_id
                    || self.cleared_waiting(&hub).as_ref() != Some(&binding)
                {
                    let _ = done.send(Err(BUSY.into()));
                    return;
                }
                clear_head = hub.composers.get(&binding.key).and_then(|c| c.outbox.first()).cloned();
                restore
            }
            None => {
                // No unbound fallback for a stale confirmation.
                let _ = done.send(Err(QUEUE_CHANGED.into()));
                return;
            }
        };
        let key = hub.open_key.clone();
        let Some(c) = Self::editable(&mut hub, handle)
            .filter(|c| key.as_ref() == Some(&c.key) && !reserved(c) && !c.queue_writing)
        else {
            let _ = done.send(Err(BUSY.into()));
            return;
        };
        let mut entries = c.outbox.clone();
        let Some(index) = entries.iter().position(|row| row.request_id == request_id) else {
            let _ = done.send(Err(BUSY.into()));
            return;
        };
        let original = restore.then(|| entries[index].clone());
        if let Some(action) = change {
            if let Err(error) = change_waiting(&mut entries, index, action) {
                let _ = done.send(Err(error));
                return;
            }
        } else {
            entries.remove(index);
        }
        let mut restored = None;
        if let Some(original) = original {
            let mut stored = c.stored();
            let original = Draft {
                text: original.text,
                attachments: original.attachments,
                next_attachment_number: 1,
            };
            if let Err(error) = stored.draft.append(&original) {
                let _ = done.send(Err(error));
                return;
            }
            let cursor = stored
                .draft
                .text
                .chars()
                .map(char::len_utf16)
                .sum::<usize>() as i64;
            stored.position = cursor;
            stored.anchor = cursor;
            stored.outbox = entries.clone();
            restored = Some(stored);
        }
        c.queue_editing = true;
        let key = c.key.clone();
        let me = self.clone();
        let writing = restored.clone();
        let remaining = entries.clone();
        let callback_key = key.clone();
        let callback = move |result| {
            let mut hub = me.lock();
            let c = hub
                .composers
                .get_mut(&callback_key)
                .expect("queue write keeps the draft");
            c.queue_editing = false;
            let reply = match result {
                Ok(()) => {
                    c.outbox = entries;
                    c.outbox_revision = c.outbox_revision.wrapping_add(1);
                    c.queue_check_at = me.now() + CHECK_INTERVAL;
                    if let Some(stored) = restored {
                        c.draft = stored.draft;
                        c.position = stored.position;
                        c.anchor = stored.anchor;
                        c.text_epoch += 1;
                        c.removed = None;
                        c.offer = None;
                        c.attachments_changed();
                    }
                    me.view_of(&hub, &callback_key).ok_or_else(|| BUSY.into())
                }
                Err(error) => Err(error),
            };
            drop(hub);
            me.outbox_changed();
            let _ = done.send(reply);
        };
        if let Some(head) = clear_head {
            self.0.store.resolve_cleared_waiting(&key, head, remaining, writing, callback);
        } else if let Some(stored) = writing {
            self.0.store.restore_outbox(&key, stored, callback);
        } else {
            self.0.store.save_outbox(&key, remaining, callback);
        }
    }
}

#[cfg(test)]
mod tests;
