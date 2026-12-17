//! Windows service setup is an explicit action in the installed app. Inspection
//! never stages an executable, writes a registry value or starts a service.
use super::*;
use serde::Deserialize;

const UNAVAILABLE: &str = "windows_setup_unconfirmed";
const TOAST: &str = "desktop-notification-registration-v1";
const TASK: &str = "registration";
const ALERTS: &str = "notification-registration";
type Checked<T> = Result<T, &'static str>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct View {
    configuration: String,
    task: bool,
    notifications: bool,
    running: bool,
    selected: bool,
    connected_source: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Install,
    Connect,
    Forget,
    Repair,
}

// Unverified registration is not equivalent to a missing task. Offer only
// ownership review until registration can be read independently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recovery {
    schema: u32,
    configuration: String,
    folders: Vec<String>,
    review: String,
}

impl Recovery {
    fn read(value: Value) -> Checked<Self> {
        let review: Self = serde_json::from_value(value).map_err(|_| UNAVAILABLE)?;
        if review.schema != 1
            || !zerus_client_core::desktop::digest(&review.configuration)
            || !zerus_client_core::desktop::digest(&review.review)
            || !(1..=3).contains(&review.folders.len())
            || review
                .folders
                .iter()
                .any(|path| path.is_empty() || path.chars().any(char::is_control))
        {
            return Err(UNAVAILABLE);
        }
        Ok(review)
    }

    fn verify(&self, receipt: &Value) -> Checked<()> {
        if receipt["schema"] != 1
            || receipt["configuration"] != self.configuration
            || receipt["repaired"] != self.review
        {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Panel {
    Registration(View),
    Recovery(Recovery),
}

impl Panel {
    fn configuration(&self) -> &str {
        match self {
            Self::Registration(view) => &view.configuration,
            Self::Recovery(recovery) => &recovery.configuration,
        }
    }

    fn permits(&self, action: Action) -> bool {
        match self {
            Self::Registration(view) => view.permits(action),
            Self::Recovery(_) => action == Action::Repair,
        }
    }
}

fn registration(value: &Value, component: &str, operation: &str) -> Checked<bool> {
    let registered = value["registered"].as_bool().ok_or(UNAVAILABLE)?;
    if value["schema"] != 1
        || value["operation"] != operation
        || !value["configuration"]
            .as_str()
            .is_some_and(zerus_client_core::desktop::digest)
        || !value["changed"].is_boolean()
        || (operation == "status" && value["changed"] != false)
        || (operation == "install"
            && (!registered || value["started"] != false || value["stopped"] != false))
    {
        return Err(UNAVAILABLE);
    }
    let task_mode = match value.get("selected_mode") {
        Some(Value::Null) => !registered,
        Some(Value::String(mode)) => {
            registered && matches!(mode.as_str(), "passive" | "background")
        }
        _ => false,
    };
    match component {
        TASK if task_mode
            && value["task_name"]
                .as_str()
                .is_some_and(|s| s.starts_with("hgs-desktop-S-1-")) =>
        {
            Ok(registered)
        }
        ALERTS
            if value["abi"] == TOAST
                && value["previous_image"].is_null()
                && value["started"] == false
                && value["stopped"] == false =>
        {
            Ok(registered)
        }
        _ => Err(UNAVAILABLE),
    }
}

// A source selection cannot grant a writer. Preserve the consumer for an
// already selected registration even if a pending transition needs review.
fn selected_task(status: &Value, choice: &str) -> bool {
    registration(status, TASK, "status") == Ok(true) && status["configuration"] == choice
}

fn task_status(task: &Value) -> Checked<bool> {
    let registered = registration(task, TASK, "status")?;
    if !task.get("pending_transition").is_some_and(Value::is_null)
        || !task.get("first_choice_lost").is_some_and(Value::is_null)
        || !task
            .get("running_mode")
            .is_some_and(|v| v.is_null() || matches!(v.as_str(), Some("passive" | "background")))
    {
        return Err(UNAVAILABLE);
    }
    Ok(registered)
}

impl View {
    fn read(
        task: &Value,
        alerts: &Value,
        preference: Option<&str>,
        connected_source: bool,
    ) -> Checked<Self> {
        let registered = task_status(task)?;
        let notifications = registration(alerts, ALERTS, "status")?;
        let configuration = task["configuration"].as_str().ok_or(UNAVAILABLE)?;
        if task["configuration"] != alerts["configuration"]
            || preference.is_some_and(|saved| saved != configuration)
        {
            return Err(UNAVAILABLE);
        }
        Ok(Self {
            task: registered,
            notifications,
            running: registered && !task["running_mode"].is_null(),
            configuration: configuration.into(),
            selected: preference.is_some(),
            connected_source,
        })
    }

    fn permits(&self, action: Action) -> bool {
        match action {
            Action::Install => !self.task || !self.notifications,
            Action::Connect => self.task && self.notifications && !self.selected,
            Action::Forget => self.selected,
            Action::Repair => false,
        }
    }
}

// Install the absent parts in dependency order. A lost response stops here,
// including when the first part already took effect. Only a new read and a
// new confirmation can admit another action.
fn install(view: &View, mut invoke: impl FnMut(&str, &str) -> Checked<Value>) -> Checked<()> {
    for (component, present) in [(TASK, view.task), (ALERTS, view.notifications)] {
        if present {
            continue;
        }
        let receipt = invoke(component, "install")?;
        if !registration(&receipt, component, "install")?
            || receipt["configuration"] != view.configuration
        {
            return Err(UNAVAILABLE);
        }
        let readback = invoke(component, "status")?;
        if readback["configuration"] != view.configuration
            || !registration(&readback, component, "status")?
            || (component == TASK
                && (!task_status(&readback)? || readback["task_name"] != receipt["task_name"]))
        {
            return Err(UNAVAILABLE);
        }
    }
    Ok(())
}

#[cfg(windows)]
mod native;
#[cfg(windows)]
pub(crate) use native::*;
#[cfg(test)]
mod tests;
