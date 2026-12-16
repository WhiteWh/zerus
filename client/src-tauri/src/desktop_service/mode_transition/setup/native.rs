use super::*;
use crate::platform::windows::startup::{save_service_source, service_source};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

static BUNDLED: OnceLock<PathBuf> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);

pub(crate) fn uses_bundle() -> bool {
    BUNDLED.get().is_some()
}

// run_owned retains this reservation through both pipe EOFs, even if Settings
// is closed or a timed-out child has not yet been collected.
struct Reservation;
impl Drop for Reservation {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

struct Probe {
    owner: Arc<Controller>,
    route: Arc<Route>,
    reservation: Arc<Reservation>,
}
impl Probe {
    fn open() -> Checked<Self> {
        let path = BUNDLED.get().ok_or(UNAVAILABLE)?;
        BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "windows_setup_busy")?;
        let reservation = Arc::new(Reservation);
        let route = Arc::new(Route::select(path)?);
        Ok(Self {
            owner: Controller::new(),
            route,
            reservation,
        })
    }

    fn call(&self, component: &str, operation: &str) -> Checked<Value> {
        let args = ["desktop", component, operation, "--json"]
            .map(str::to_owned)
            .to_vec();
        let timeout = if operation == "install" { 60 } else { 20 };
        let raw = self
            .owner
            .call_bounded(
                self.route.clone(),
                args,
                self.reservation.clone(),
                Duration::from_secs(timeout),
            )
            .ok_or(UNAVAILABLE)?;
        serde_json::from_slice(&raw).map_err(|_| UNAVAILABLE)
    }

    fn read(&self) -> Checked<View> {
        let task = self.call(TASK, "status")?;
        let alerts = self.call(ALERTS, "status")?;
        let preference = service_source().map_err(|_| UNAVAILABLE)?;
        View::read(
            &task,
            &alerts,
            preference.as_deref(),
            crate::desktop_service::mode() && !crate::desktop_service::startup_recovery(),
        )
    }
}

// Capture the bundle before select_hgs switches to the stable CLI. Never use
// a PATH fallback or a custom selector to register a task from Settings.
pub(crate) fn prepare(eligible: bool, value: Option<&std::ffi::OsStr>) -> bool {
    if !eligible
        || ["HGS_EXECUTABLE", "ZERUS_CLIENT_HGS"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
    {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let path = exe.with_file_name("hgs.exe");
    if !path.is_file() {
        return false;
    }
    let _ = BUNDLED.set(path);
    if value.is_some() {
        return false;
    }
    let Ok(Some(choice)) = service_source() else {
        return false;
    };
    if !zerus_client_core::desktop::digest(&choice) {
        return false;
    }
    let Ok(probe) = Probe::open() else {
        return false;
    };
    let args = ["desktop", TASK, "status", "--json"]
        .map(str::to_owned)
        .to_vec();
    let Some(raw) = probe.owner.call_bounded(
        probe.route.clone(),
        args,
        probe.reservation.clone(),
        Duration::from_secs(3),
    ) else {
        return false;
    };
    let Ok(status) = serde_json::from_slice::<Value>(&raw) else {
        return false;
    };
    selected_task(&status, &choice)
}

#[tauri::command]
pub(crate) async fn windows_service_setup_status() -> Checked<Option<View>> {
    if crate::actions::blocked() || BUNDLED.get().is_none() {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(|| Probe::open()?.read().map(Some))
        .await
        .map_err(|_| UNAVAILABLE)?
}

#[tauri::command]
pub(crate) async fn windows_service_setup(
    app: tauri::AppHandle,
    display: View,
    action: Action,
) -> Checked<View> {
    if crate::actions::blocked() {
        return Err(UNAVAILABLE);
    }
    let window = crate::main_window(&app).ok_or(UNAVAILABLE)?;
    tauri::async_runtime::spawn_blocking(move || {
        let probe = Probe::open()?;
        let before = probe.read()?;
        if display != before || !before.permits(action) { return Err(UNAVAILABLE); }
        let text = |msg: zerus_client_core::text::Text| crate::native_text::render(&msg);
        let (title, body) = match action {
            Action::Install => (
                text(zerus_client_core::text!("Set up background service")),
                text(zerus_client_core::text!("Zerus will add missing registrations for this Windows account. A new task uses the bundled CLI and starts in passive mode at sign-in. Existing background access and running sessions stay unchanged.")),
            ),
            Action::Connect => (
                text(zerus_client_core::text!("Connect at startup")),
                text(zerus_client_core::text!("When Zerus opens, it will use the registered service for this configuration. Background work still requires separate permission.")),
            ),
            Action::Forget => (
                text(zerus_client_core::text!("Restore default startup")),
                text(zerus_client_core::text!("Zerus will forget this connection preference for future launches. Service registration, background access and notifications stay unchanged.")),
            ),
        };
        let confirmed = app.dialog().message(format!("{body}\n\n{}: {}",
            text(zerus_client_core::text!("Configuration")), before.configuration))
            .title(title.clone()).parent(&window).kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(title, text(zerus_client_core::text!("Cancel"))))
            .blocking_show();
        if !confirmed { return Ok(before); }
        if crate::actions::blocked() || probe.read()? != before { return Err(UNAVAILABLE); }
        match action {
            Action::Install => install(&before, |component, operation| probe.call(component, operation))?,
            Action::Connect | Action::Forget => {
                let configuration = (action == Action::Connect).then_some(before.configuration.as_str());
                save_service_source(configuration).map_err(|_| UNAVAILABLE)?;
            }
        }
        let after = probe.read()?;
        if after.configuration != before.configuration || after.permits(action) {
            return Err(UNAVAILABLE);
        }
        Ok(after)
    }).await.map_err(|_| UNAVAILABLE)?
}

#[cfg(test)]
pub(super) fn probe_fixture(executable: PathBuf) {
    // This test runs alone in its own process. It never writes HKCU, invokes
    // an install command or requires an interactive foreground desktop.
    BUNDLED.set(executable).unwrap();
    let probe = Probe::open().unwrap();
    assert!(Probe::open().is_err());
    let task = probe.call(TASK, "status").unwrap();
    let alerts = probe.call(ALERTS, "status").unwrap();
    let view = View::read(&task, &alerts, None, false).unwrap();
    assert!(!view.task && !view.notifications);
    drop(probe);
    assert!(Probe::open().is_ok());
}
