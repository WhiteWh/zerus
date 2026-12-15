//! Consent belongs to one waiting original, never to the session, draft or next
//! message. Only the open session can ask. A background probe just waits.
use super::*;
use crate::composer::send::Answer;
use zerus_client_core::cache::{self, ColdAction, ColdPrompt};
use zerus_client_core::send::{CompactSend, DraftMark, Step};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ColdQueue {
    pub token: u64,
    pub request_id: String,
    pub prompt: ColdPrompt,
}

pub(super) enum Offer {
    Automatic,
    Full,
    Compact(Box<CompactSend>),
    Compacted(String),
}

// The original queue reservation stays on disk throughout compaction.
// A restart never repeats either action. The editor remains independent.
pub(in crate::composer) struct QueueCompact {
    progress: CompactSend,
    route: u64,
    request: String,
}

impl Composers {
    fn idle_queue_head(&self, entry: &Entry, row: &ViewRow, details: &Value) -> bool {
        row.agent == "claude"
            && row.phase.as_deref() == Some("idle")
            && details["phase"] == "idle"
            && details["activity"] == "idle"
            && details["pending_questions_complete"] == true
            && details["pending_questions"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && details["input_queue"].is_null()
            && self.guarded_details(row, &entry.target, details, true)
    }

    pub(super) fn offer_ready(
        &self,
        entry: &Entry,
        row: &ViewRow,
        details: &Value,
        offer: &Offer,
    ) -> bool {
        match offer {
            Offer::Automatic => self.entry_ready(entry, row, details),
            Offer::Full | Offer::Compacted(_) => self.idle_queue_head(entry, row, details),
            Offer::Compact(_) => {
                self.idle_queue_head(entry, row, details)
                    && details["compact_context_supported"] == true
            }
        }
    }

    fn cold_binding(&self, hub: &Hub, ctx: &Context) -> Option<QueueBinding> {
        let c = hub.composers.get(&ctx.key)?;
        let head = c.outbox.first()?;
        let details = ctx.details.as_deref()?;
        if head.state != State::Waiting
            || c.uncertain
            || c.checkpoint.is_some()
            || ctx.ordinary_input_held(hub)
            || ctx.reason().is_some()
            || !cache::expired(details, self.now())
            || !self.idle_queue_head(head, &ctx.row, details)
        {
            return None;
        }
        self.queue_binding(hub, ctx)
    }

    pub(super) fn offer_cold_queue(&self, hub: &mut Hub, entry: &Entry, details: &Value) -> bool {
        if hub.open_key.as_ref() != Some(&entry.draft_key) || !cache::expired(details, self.now()) {
            return false;
        }
        let Some(ctx) = self.context(hub) else {
            return false;
        };
        if !self.idle_queue_head(entry, &ctx.row, details) {
            return false;
        }
        let Some(binding) = self.cold_binding(hub, &ctx) else {
            return false;
        };
        if hub
            .queue_prompt
            .as_ref()
            .is_some_and(|(_, old)| *old == binding)
        {
            return false;
        }
        hub.next_token += 1;
        hub.queue_prompt = Some((hub.next_token, binding));
        true
    }

    pub(in crate::composer) fn cold_queue(&self, hub: &Hub, ctx: &Context) -> Option<ColdQueue> {
        let (token, binding) = hub.queue_prompt.as_ref()?;
        if binding.key != ctx.key || &self.cold_binding(hub, ctx)? != binding {
            return None;
        }
        let details = ctx.details.as_deref()?;
        let mut prompt = cache::cold_prompt(
            details,
            self.compacting(hub, &ctx.key),
            hub.clearing.is_some(),
            self.now(),
        );
        prompt.title = zerus_client_core::source!("How should Zerus send the queued message?").into();
        let explanation = zerus_client_core::source!("Sending the first queued message with full history may cost more. Compaction also uses tokens and may omit details. Clear context keeps the message for review without sending.");
        prompt.text = format!("{}\n\n{explanation}", cache::warning(details, self.now()));
        Some(ColdQueue {
            token: *token,
            request_id: binding.queue.first()?.0.clone(),
            prompt,
        })
    }

    pub(in crate::composer) fn answer_queue(
        &self,
        hub: &mut Hub,
        token: u64,
        answer: Answer,
    ) -> SendReply {
        // Retire this token even on Escape. A manual reopen gets its own
        // token and still has to match the current queue and native context.
        if answer == Answer::Cancel {
            hub.next_token += 1;
            if let Some((id, _)) = hub.queue_prompt.as_mut() {
                *id = hub.next_token;
            }
            self.changed();
            return SendReply::Busy;
        }
        let Some(ctx) = self.context(hub) else {
            return SendReply::Busy;
        };
        let Some(ask) = self.cold_queue(hub, &ctx) else {
            return SendReply::Busy;
        };
        let Answer::Cold { action } = answer else {
            return SendReply::Busy;
        };
        if token != ask.token
            || !ask
                .prompt
                .choices
                .iter()
                .any(|c| c.action == action && c.enabled)
        {
            return SendReply::Busy;
        }
        hub.queue_prompt = None;
        let offer = match action {
            ColdAction::Clear => return SendReply::ClearContext { token },
            ColdAction::Send => Offer::Full,
            ColdAction::Compact => {
                let session = Self::rules_session(&ctx);
                let (mut progress, _) = CompactSend::begin(
                    &session,
                    &ctx.run(),
                    &ctx.conversation(),
                    DraftMark::default(),
                    None,
                    self.now(),
                );
                let details = ctx.details.as_deref();
                if !matches!(
                    progress.prepared(true, Some(&session), details, details, false),
                    Step::Run(Action::CompactContext)
                ) {
                    return SendReply::Busy;
                }
                Offer::Compact(Box::new(progress))
            }
        };
        let entry = hub.composers[&ctx.key].outbox[0].clone();
        let details = ctx.details.as_deref().expect("checked above").clone();
        self.reserve_head(hub, ctx.key.clone(), entry, details, offer);
        // This is a queue reservation, not a send of the editor's draft.
        if reserved(&hub.composers[&ctx.key]) {
            if let Some(view) = self.view_of(hub, &ctx.key) {
                return SendReply::Accepted {
                    view: Box::new(view),
                    waiting: false,
                };
            }
        }
        SendReply::Busy
    }

    pub(super) fn start_queue_compact(
        &self,
        key: String,
        entry: Entry,
        route: u64,
        mut progress: CompactSend,
    ) {
        let id = uuid::Uuid::new_v4().to_string();
        let result = catch_unwind(AssertUnwindSafe(|| {
            (self.0.deps.dispatch)(entry.target.clone(), Action::CompactContext, id.clone())
        }));
        let mut hub = self.lock();
        let accepted = matches!(&result, Ok(Ok(outcome @ Outcome::Done {receipt, ..}))
            if receipt["request_id"] == id && matches!(progress.compact_finished(outcome), Step::Idle));
        if !accepted || hub.outbox_route_revision != route || hub.closed {
            self.compact_failed(&mut hub, key, entry);
            return;
        }
        let Some(c) = hub.composers.get_mut(&key) else {
            return;
        };
        if !c.outbox.first().is_some_and(|head| {
            head.state == State::Reserved && head.request_id == entry.request_id
        }) {
            return;
        }
        c.queue_compact = Some(QueueCompact {
            progress,
            route,
            request: entry.request_id,
        });
        c.queue_check_at = self.now();
        drop(hub);
        self.outbox_changed();
    }

    pub(super) fn compact_failed(&self, hub: &mut Hub, key: String, entry: Entry) {
        let detail = "Compaction was not confirmed. The queued message was not sent.";
        if let Some(c) = hub.composers.get_mut(&key) {
            c.show_error(detail);
        }
        self.settle_head_locked(
            hub,
            key,
            entry,
            Some(Outcome::Failed {
                detail: detail.into(),
            }),
            State::Reserved,
        );
    }

    pub(super) fn continue_queue_compact(
        &self,
        mut hub: std::sync::MutexGuard<'_, Hub>,
        key: String,
        entry: Entry,
        details: Option<Value>,
    ) {
        let route = hub.outbox_route_revision;
        let Some(c) = hub.composers.get_mut(&key) else {
            return;
        };
        if c.outbox.first() != Some(&entry) {
            return;
        }
        let Some(mut pending) = c.queue_compact.take() else {
            return;
        };
        if route == pending.route && pending.request == entry.request_id {
            let now = self.now();
            let step = match details.as_ref() {
                Some(read) => pending
                    .progress
                    .inspected(read, &DraftMark::default(), false, now),
                None => pending.progress.tick(now),
            };
            match step {
                Step::Idle => {
                    c.queue_compact = Some(pending);
                    return;
                }
                Step::Send {
                    compaction_id: Some(id),
                    ..
                } => {
                    let details = details.expect("completed inspection");
                    drop(hub);
                    self.dispatch_head(key, entry, &details, route, Offer::Compacted(id));
                    return;
                }
                _ => {}
            }
        }
        self.compact_failed(&mut hub, key, entry);
    }
}
