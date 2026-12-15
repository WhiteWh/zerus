//! An explicit start of an unavailable, already registered Mac service.
//! The renderer never supplies a helper, definition, mode, or restart flag.
use super::*;

pub(super) struct Target {
    route: Arc<Route>,
    configuration: String,
    id: String,
}

impl State {
    pub(super) fn repair_target(&self) -> Option<&Target> {
        let target = self.repair.as_ref()?;
        let selection = self.selection.as_ref()?;
        (!self.view.pending
            && !self.view.running
            && !self.view.automatic_blocked
            && self.view.review.is_none()
            && self.intent.as_ref().is_none_or(|intent| intent.complete)
            && selection["configuration"] == target.configuration
            && selection["repair_id"] == target.id
            && selection["ipc_ready"] == false)
            .then_some(target)
    }
}

impl Controller {
    pub(super) fn record_repair(&self, status: &Value, route: Arc<Route>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.repair = None;
        let Some(id) = status["repair_id"]
            .as_str()
            .filter(|id| zerus_client_core::desktop::digest(id))
        else {
            return;
        };
        let Some(configuration) = status["configuration"].as_str() else {
            return;
        };
        if !route.windows
            && status["operation"] == "status"
            && status["label"] == "com.hgdev.hgs-desktop"
            && status["registered"] == true
            && status["pending_restart"] == false
            && status["ipc_ready"] == false
            && status["running_mode"].is_null()
            && status["transition"].is_null()
            && status["activation_pending"].is_null()
            && status["activation_automatic_blocked"] == false
        {
            state.repair = Some(Target {
                route,
                configuration: configuration.into(),
                id: id.into(),
            });
        }
    }

    pub(in crate::desktop_service) fn repair(self: &Arc<Self>) -> Result<(), &'static str> {
        let charge = self
            .gate
            .admit(Role::Fleet)
            .map_err(|_| "service_repair_busy")?;
        let target = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if self.stop.load(Ordering::Acquire) || state.repair_target().is_none() {
                return Err("service_repair_unavailable");
            }
            // Consume this observation once. No retry loop can issue this command.
            state.repair.take().ok_or("service_repair_unavailable")?
        };
        let args = vec![
            target.route.helper.to_string_lossy().into_owned(),
            target.route.cli.to_string_lossy().into_owned(),
            "--repair-unavailable".into(),
            target.id.clone(),
            "--json".into(),
        ];
        let (raw, _) = self.exchange_bytes(
            target.route,
            args,
            Arc::new(charge),
            Duration::from_secs(30),
            None,
        );
        let receipt = raw
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .ok_or("service_repair_unconfirmed")?;
        if receipt["schema"] != 1
            || receipt["operation"] != "repair"
            || receipt["repair_id"] != target.id
            || receipt["configuration"] != target.configuration
            || receipt["ok"] != true
            || receipt["ipc_ready"] != true
        {
            return Err("service_repair_unconfirmed");
        }
        Ok(())
    }
}
