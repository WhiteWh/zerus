//! The selected session's account usage (`AccountUsageStore::bound`). The
//! screens worker owns the clock and runs these reads through the same
//! two-slot dispatch as profile usage; this module owns only their state.
use super::accounts::UsageSlot;
use super::usage::{usage, PlanKey, Usage};
use super::{text, FleetEntry};
use crate::ComputerId;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};

pub const REFRESH_INTERVAL: u64 = 5 * 60 * 1000;
const RETAINED: usize = 64;

/// A session-bound `account inspect --session NAME --refresh`, pinned to the
/// listed run when the reply carries one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SessionUsageRef {
    pub host: ComputerId,
    pub name: String,
    pub run_id: String,
    /// Optional per-conversation quota display override. It never sets agent credentials.
    #[serde(default)]
    pub plan_key: String,
}

#[derive(Default)]
pub struct SessionUsageState {
    current: Option<SessionUsageRef>,
    slots: BTreeMap<SessionUsageRef, UsageSlot>,
    queue: VecDeque<SessionUsageRef>,
    order: VecDeque<SessionUsageRef>,
}

impl SessionUsageState {
    pub fn current(&self) -> Option<&SessionUsageRef> {
        self.current.as_ref()
    }

    /// Selects the session whose usage is shown. Reads already running finish;
    /// only the current session starts later refreshes.
    pub fn follow(&mut self, target: Option<SessionUsageRef>) {
        self.current = target;
        if let Some(target) = self.current.clone() {
            self.order.retain(|key| key != &target);
            self.order.push_back(target);
        }
        while self.order.len() > RETAINED {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if self.current.as_ref() != Some(&old) {
                self.slots.remove(&old);
                self.queue.retain(|key| key != &old);
            }
        }
    }

    /// Discard cached OpenCode meters after a successful local key edit.
    /// A pending read retains its concurrency slot until its reply arrives,
    /// but no longer has a valid attempt to complete.
    pub fn plan_keys_changed(&mut self, host: &ComputerId) {
        let affected = |r: &SessionUsageRef| &r.host == host && r.name.starts_with("opencode/");
        for (r, slot) in &mut self.slots {
            if affected(r) {
                slot.data = None;
                slot.failed = false;
                slot.attempted = None;
                if self.queue.contains(r) {
                    slot.pending = false;
                }
            }
        }
        self.queue.retain(|r| !affected(r));
    }

    /// Queues the current session when due. `force` is Refresh usage; a read
    /// already in flight is shared, never duplicated.
    pub fn ensure(&mut self, now: u64, online: bool, force: bool) {
        let Some(target) = self.current.clone() else {
            return;
        };
        let slot = self.slots.entry(target.clone()).or_default();
        if slot.pending || !online {
            return;
        }
        if !force
            && slot
                .attempted
                .is_some_and(|at| now.saturating_sub(at) < REFRESH_INTERVAL)
        {
            return;
        }
        slot.attempted = Some(now);
        slot.pending = true;
        if !self.queue.contains(&target) {
            self.queue.push_back(target);
        }
    }

    /// Takes queued reads while a shared slot is free. Offline hosts leave no
    /// pending read behind.
    pub fn dispatch(
        &mut self,
        reachable: &impl Fn(&ComputerId) -> bool,
        slots: &mut super::accounts::AccountsState,
    ) -> Vec<SessionUsageRef> {
        let mut out = Vec::new();
        while let Some(target) = self.queue.front().cloned() {
            if !reachable(&target.host) {
                self.queue.pop_front();
                if let Some(slot) = self.slots.get_mut(&target) {
                    slot.pending = false;
                }
                continue;
            }
            if !slots.claim_usage_slot() {
                break;
            }
            self.queue.pop_front();
            out.push(target);
        }
        out
    }

    /// Files one reply. A mismatched or unavailable reply keeps the last good
    /// values and marks the refresh failed, as AccountUsageStore::finish does.
    /// Values of another Claude account, of another plan key or of no plan are
    /// not last good values: an unavailable reply replaces them as well.
    pub fn finish(
        &mut self,
        target: &SessionUsageRef,
        reply: Option<Value>,
        slots: &mut super::accounts::AccountsState,
    ) {
        slots.running = slots.running.saturating_sub(1);
        if !self.order.contains(target) {
            // Evicted while in flight.
            return;
        }
        let slot = self.slots.entry(target.clone()).or_default();
        let invalidated = slot.pending && slot.attempted.is_none();
        slot.pending = false;
        if invalidated {
            return;
        }
        let matches = reply.as_ref().is_some_and(|data| {
            data.is_object()
                && data.get("status").is_some()
                && (text(data, "run_id").is_empty() || text(data, "run_id") == target.run_id)
                && (target.plan_key.is_empty()
                    || !data["usage_binding"].is_object()
                    || data["plan_key"] == target.plan_key)
        });
        let failed = !matches
            || reply
                .as_ref()
                .is_some_and(|data| text(data, "status") == "unavailable");
        slot.failed = failed;
        if let Some(data) = reply.filter(|_| matches) {
            // The retained reply's windows may belong to an account or a plan
            // this session no longer uses: the reply that says so is kept
            // although it failed.
            let changed = slot.data.as_ref().is_some_and(|old| {
                super::usage::changed_claude_account(old, &data)
                    || super::usage::replaces_plan(old, &data)
            });
            if !failed || slot.data.is_none() || changed {
                slot.data = Some(data);
            }
        } else if slot.data.is_none() {
            slot.data = Some(json!({"status": "unavailable"}));
        }
    }

    /// The selected session's current view; navigation to another run cannot
    /// reuse this snapshot.
    pub fn view(&self, online: bool) -> Usage {
        let Some(target) = self.current.as_ref() else {
            return Usage::default();
        };
        let slot = self.slots.get(target);
        let mut view = slot
            .and_then(|slot| slot.data.as_ref())
            .map(usage)
            .unwrap_or_else(|| Usage {
                status: if online { "loading" } else { "offline" }.into(),
                ..Usage::default()
            });
        if let Some(data) = slot
            .and_then(|s| s.data.as_ref())
            .filter(|data| data["provider"] == "opencode")
        {
            if let Some(keys) = data["plan_keys"].as_array().filter(|a| a.len() <= 16) {
                view.plan_keys = keys
                    .iter()
                    .filter_map(|key| {
                        let id = key["id"].as_str()?;
                        let label = key["label"].as_str()?;
                        (super::accounts::valid_key_id(id)
                            && crate::account_actions::setup::valid_label(label))
                        .then_some(PlanKey {
                            id: id.into(),
                            label: label.into(),
                            opencode: key["opencode"].as_bool()?,
                        })
                    })
                    .collect();
            }
        }
        view.refreshing = slot.is_some_and(|slot| slot.pending);
        view.refresh_error = slot.is_some_and(|slot| slot.failed);
        view.offline = !online;
        view
    }

    #[cfg(test)]
    fn pending(&self, target: &SessionUsageRef) -> bool {
        self.slots.get(target).is_some_and(|slot| slot.pending)
    }
}

/// Online as AccountUsageStore sees the selected host.
pub fn online(fleet: &[FleetEntry], host: &ComputerId) -> bool {
    fleet
        .iter()
        .find(|entry| &entry.computer == host)
        .is_some_and(super::accounts::reachable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::accounts::AccountsState;

    #[test]
    fn a_changed_claude_identity_discards_the_prior_accounts_footer_values() {
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        let target = target("run-1");
        state.follow(Some(target.clone()));
        state.finish(&target, Some(json!({"provider":"claude","auth_status":"signed_in","status":"ok",
            "identity":{"email":"alpha@example.test"},"windows":[{"id":"five_hour","used_percent":20}]})), &mut slots);
        state.finish(
            &target,
            Some(
                json!({"provider":"claude","auth_status":"signed_in","status":"unavailable",
            "identity":{"email":"beta@example.test"},"windows":[]}),
            ),
            &mut slots,
        );
        let view = state.view(true);
        assert_eq!(view.identity.email, "beta@example.test");
        assert!(view.refresh_error && view.windows.is_empty());
    }

    fn target(run: &str) -> SessionUsageRef {
        SessionUsageRef {
            host: ComputerId::from("studio"),
            name: "claude/sample-project/review".into(),
            run_id: run.into(),
            plan_key: String::new(),
        }
    }

    #[test]
    fn editing_plan_keys_invalidates_queued_and_in_flight_opencode_meters() {
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        let mut target = target("one");
        target.name = "opencode/sample/review".into();
        state.follow(Some(target.clone()));
        state.ensure(1, true, false);
        state.plan_keys_changed(&target.host);
        assert!(state.dispatch(&|_| true, &mut slots).is_empty());
        state.ensure(2, true, false);
        assert_eq!(state.dispatch(&|_| true, &mut slots).len(), 1);
        state.plan_keys_changed(&target.host);
        state.finish(&target, Some(plan_reply()), &mut slots);
        assert!(state.view(true).windows.is_empty());
        assert_eq!(slots.running, 0);
        state.ensure(3, true, false);
        assert_eq!(state.dispatch(&|_| true, &mut slots).len(), 1);
    }

    #[test]
    fn changing_the_footer_key_does_not_inherit_a_late_default_reply() {
        let mut state = SessionUsageState::default();
        let mut slots = super::super::accounts::AccountsState::default();
        let default = target("one");
        let selected = SessionUsageRef {
            plan_key: "legacy".into(),
            ..default.clone()
        };
        for r in [&default, &selected] {
            state.follow(Some(r.clone()));
            state.ensure(0, true, false);
            assert_eq!(state.dispatch(&|_| true, &mut slots), vec![r.clone()]);
        }
        let reply = json!({"status":"ok","provider":"opencode","run_id":"one",
            "plan_keys":[{"id":"legacy","label":"Work","opencode":false}],
            "windows":[{"id":"five_hour","used_percent":10}],"usage_binding":zai()});
        state.finish(&default, Some(reply.clone()), &mut slots);
        assert!(state.view(true).windows.is_empty());
        state.finish(&selected, Some(reply.clone()), &mut slots);
        assert!(state.view(true).windows.is_empty());
        let mut reply = reply;
        reply["plan_key"] = json!("legacy");
        state.ensure(1, true, true);
        state.dispatch(&|_| true, &mut slots);
        state.finish(&selected, Some(reply), &mut slots);
        assert_eq!(state.view(true).plan_keys[0].label, "Work");
        assert_eq!(state.view(true).windows.len(), 1);
    }

    #[test]
    fn refreshes_are_bounded_shared_and_run_scoped() {
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        state.follow(Some(target("run-1")));
        state.ensure(10, true, false);
        state.ensure(11, true, true);
        let reads = state.dispatch(&|_| true, &mut slots);
        assert_eq!(reads, [target("run-1")]);
        assert_eq!(slots.running, 1);
        assert!(state.pending(&target("run-1")));
        state.finish(
            &target("run-1"),
            Some(json!({"status": "ok", "run_id": "run-2", "windows": []})),
            &mut slots,
        );
        assert_eq!(slots.running, 0, "completion returns the shared read slot");
        assert!(state.view(true).refresh_error);
        assert_eq!(state.view(true).status, "unavailable");
        state.ensure(12, true, false);
        state.finish(
            &target("run-1"),
            Some(json!({"status": "ok", "run_id": "run-1"})),
            &mut slots,
        );
        state.ensure(13, true, false);
        assert!(state.queue.is_empty(), "a failed read was not repeated");
        state.ensure(REFRESH_INTERVAL + 12, true, false);
        assert_eq!(state.queue.len(), 1, "the five-minute refresh is due");
        state.dispatch(&|_| true, &mut slots);
        state.follow(Some(target("run-2")));
        assert_eq!(state.view(true).status, "loading");
        assert!(state.view(true).windows.is_empty());
    }

    #[test]
    fn dispatch_shares_two_slots_and_skips_offline_hosts() {
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        for run in ["run-1", "run-2", "run-3"] {
            state.follow(Some(target(run)));
            state.ensure(1, true, false);
        }
        slots.running = 1;
        let first = state.dispatch(&|host| host.0 != "studio", &mut slots);
        assert!(first.is_empty());
        assert!(!state.pending(&target("run-3")));
        state.follow(Some(target("run-1")));
        state.ensure(2, true, true);
        let reads = state.dispatch(&|_| true, &mut slots);
        assert_eq!(reads, [target("run-1")]);
        assert_eq!(slots.running, 2);
        assert!(state.dispatch(&|_| true, &mut slots).is_empty());
    }

    #[test]
    fn failures_keep_last_good_values_and_cache_is_bounded() {
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        state.follow(Some(target("run-1")));
        state.ensure(1, true, false);
        state.finish(
            &target("run-1"),
            Some(json!({"status": "ok", "provider": "claude", "checked_at": 10})),
            &mut slots,
        );
        state.ensure(2, true, true);
        state.finish(&target("run-1"), None, &mut slots);
        let view = state.view(false);
        assert_eq!(view.checked_at, Some(10.0));
        assert!(view.refresh_error && view.offline && !view.refreshing);
        for index in 0..RETAINED + 2 {
            let run = format!("run-{index}");
            state.follow(Some(target(&run)));
        }
        assert!(state.order.len() <= RETAINED);
        assert!(state.slots.len() <= RETAINED);
        assert!(state.current().is_some());
    }

    fn zai() -> Value {
        json!({"source": "zai", "credential": "7777aaaa3333ffff"})
    }

    fn plan_reply() -> Value {
        json!({"status": "ok", "provider": "claude", "usage_binding": zai(),
            "windows": [{"id": "five_hour", "used_percent": 20}]})
    }

    #[test]
    fn another_plan_or_no_plan_replaces_the_retained_plan_even_when_unavailable() {
        // No binding, another key, and a source this version does not know.
        for reply in [
            json!({"status": "unavailable", "provider": "claude"}),
            json!({"status": "unavailable", "provider": "claude", "usage_binding": {"source": "zai", "credential": "ffffffffffffffff"}}),
            json!({"status": "unavailable", "provider": "claude", "usage_binding": {"source": "other-vendor", "credential": "7777aaaa3333ffff"}}),
        ] {
            let mut state = SessionUsageState::default();
            let mut slots = AccountsState::default();
            let target = target("run-1");
            state.follow(Some(target.clone()));
            state.finish(&target, Some(plan_reply()), &mut slots);
            state.finish(&target, Some(reply), &mut slots);
            let view = state.view(true);
            assert!(view.windows.is_empty() && view.refresh_error);
        }
    }

    #[test]
    fn the_same_plan_keeps_last_good_values_and_an_undetermined_binding_changes_nothing() {
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        let target = target("run-1");
        state.follow(Some(target.clone()));
        state.finish(&target, Some(plan_reply()), &mut slots);
        state.finish(
            &target,
            Some(json!({"status": "unavailable", "provider": "claude", "usage_binding": zai()})),
            &mut slots,
        );
        assert_eq!(state.view(true).windows.len(), 1);
        assert!(state.view(true).refresh_error);
        state.finish(
            &target,
            Some(json!({"status": "unavailable", "provider": "opencode", "usage_binding": null})),
            &mut slots,
        );
        assert_eq!(state.view(true).windows.len(), 1);
        assert!(state.view(true).refresh_error);
    }

    #[test]
    fn a_marker_of_a_source_this_version_does_not_know_keeps_last_good_values() {
        // Review Focus 5: the footer treats every marker object as a plan marker.
        let marker = json!({"source": "other", "credential": "ffffffffffffffff"});
        let retained = json!({"status": "ok", "provider": "claude", "usage_binding": marker,
            "windows": [{"id": "five_hour", "used_percent": 20}]});
        // The same marker on a failed refresh keeps the window.
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        let run = target("run-1");
        state.follow(Some(run.clone()));
        state.finish(&run, Some(retained.clone()), &mut slots);
        state.finish(
            &run,
            Some(json!({"status": "unavailable", "provider": "claude", "usage_binding": marker})),
            &mut slots,
        );
        let view = state.view(true);
        assert_eq!(view.windows.len(), 1);
        assert!(view.windows[0].used == 20.0);
        assert!(view.refresh_error);
        // Another marker, or none, replaces the retained values, as for a known source.
        for reply in [
            json!({"status": "unavailable", "provider": "claude"}),
            json!({"status": "unavailable", "provider": "claude",
                "usage_binding": {"source": "other", "credential": "0000000000000000"}}),
        ] {
            let mut state = SessionUsageState::default();
            let mut slots = AccountsState::default();
            let run = target("run-1");
            state.follow(Some(run.clone()));
            state.finish(&run, Some(retained.clone()), &mut slots);
            state.finish(&run, Some(reply), &mut slots);
            let view = state.view(true);
            assert!(view.windows.is_empty() && view.refresh_error);
        }
    }

    #[test]
    fn the_same_plan_keeps_its_windows_when_a_failed_refresh_came_without_a_seed() {
        let marker = zai();
        let mut state = SessionUsageState::default();
        let mut slots = AccountsState::default();
        let target = target("run-1");
        state.follow(Some(target.clone()));
        state.finish(
            &target,
            Some(
                json!({"status": "ok", "provider": "claude", "auth_status": "signed_in",
                "identity": {"email": "person@example.test", "plan": "GLM Coding Plan Max"},
                "usage_binding": marker, "windows": [{"id": "five_hour", "used_percent": 20}]}),
            ),
            &mut slots,
        );
        // Claude's own tier stands in for the plan name: the same marker on
        // both replies says it is the same plan, so the retained reply stays.
        let mut seedless = json!({"status": "unavailable", "provider": "claude",
            "auth_status": "signed_in",
            "identity": {"email": "person@example.test", "plan": "max"},
            "usage_binding": marker, "windows": []});
        state.finish(&target, Some(seedless.clone()), &mut slots);
        let view = state.view(true);
        assert_eq!(view.windows.len(), 1);
        assert!(view.refresh_error);
        assert_eq!(view.identity.plan, "GLM Coding Plan Max");
        // Control: the same reply for another e-mail is another account, and
        // its values replace the retained ones.
        seedless["identity"]["email"] = json!("other@example.test");
        state.finish(&target, Some(seedless), &mut slots);
        let view = state.view(true);
        assert!(view.windows.is_empty());
        assert_eq!(view.identity.email, "other@example.test");
        assert!(view.refresh_error);
    }
}
