//! Linux WebKit termination recovery. The native window and backend stay alive;
//! only the main page is reloaded, with a bounded automatic retry budget.
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{Manager, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const RETRY_LIMIT: usize = 3;
const RETRY_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Recovery {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    recent: VecDeque<Instant>,
    needs_prompt: bool,
    prompt_open: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Reload,
    Prompt,
    Wait,
}

impl Recovery {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn terminated(&self, now: Instant) -> Action {
        let mut state = self.state();
        while state
            .recent
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= RETRY_INTERVAL)
        {
            state.recent.pop_front();
        }
        if state.needs_prompt || state.recent.len() >= RETRY_LIMIT {
            state.needs_prompt = true;
            if state.prompt_open {
                return Action::Wait;
            }
            state.prompt_open = true;
            return Action::Prompt;
        }
        state.recent.push_back(now);
        Action::Reload
    }

    fn reload_failed(&self) {
        self.state().needs_prompt = true;
    }

    fn begin_prompt(&self) -> bool {
        let mut state = self.state();
        if !state.needs_prompt || state.prompt_open {
            return false;
        }
        state.prompt_open = true;
        true
    }

    fn finish_prompt(&self, reload: bool) {
        let mut state = self.state();
        state.prompt_open = false;
        if reload {
            state.recent.clear();
            state.needs_prompt = false;
        }
    }
}

pub(crate) fn attach(window: &WebviewWindow) -> tauri::Result<()> {
    let callback = window.clone();
    window.with_webview(move |platform| {
        use webkit2gtk::WebViewExt;
        platform.inner().connect_web_process_terminated(move |_, reason| {
            eprintln!("zerus-client: main WebKit web process terminated ({reason:?})");
            let recovery = callback.app_handle().state::<Recovery>();
            match recovery.terminated(Instant::now()) {
                Action::Reload => {
                    eprintln!("zerus-client: reloading main window after WebKit termination");
                    reload_or_offer(&callback);
                }
                Action::Prompt => offer(&callback),
                Action::Wait => {}
            }
        });
    })
}

pub(crate) fn offer_if_needed(window: &WebviewWindow) {
    if window.app_handle().state::<Recovery>().begin_prompt() {
        offer(window);
    }
}

fn reload_or_offer(window: &WebviewWindow) {
    if let Err(error) = window.reload() {
        eprintln!("zerus-client: could not reload the main window: {error}");
        let recovery = window.app_handle().state::<Recovery>();
        recovery.reload_failed();
        if recovery.begin_prompt() {
            offer(window);
        }
    }
}

fn offer(window: &WebviewWindow) {
    let callback = window.clone();
    window
        .app_handle()
        .dialog()
        .message("The Zerus window's WebKit renderer exited. Your saved drafts and agent sessions are still available. Reload the window to continue.")
        .title("Zerus window needs to reload")
        .parent(window)
        .kind(MessageDialogKind::Error)
        .buttons(MessageDialogButtons::OkCustom("Reload window".into()))
        .show(move |reload| {
            let recovery = callback.app_handle().state::<Recovery>();
            recovery.finish_prompt(reload);
            if reload {
                reload_or_offer(&callback);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_reload_is_bounded_and_one_prompt_coalesces_crashes() {
        let recovery = Recovery::default();
        let at = Instant::now();
        for index in 0..RETRY_LIMIT {
            assert_eq!(
                recovery.terminated(at + Duration::from_secs(index as u64)),
                Action::Reload
            );
        }
        assert_eq!(
            recovery.terminated(at + Duration::from_secs(3)),
            Action::Prompt
        );
        assert!(!recovery.begin_prompt());
        assert_eq!(
            recovery.terminated(at + Duration::from_secs(4)),
            Action::Wait
        );
    }

    #[test]
    fn a_quiet_minute_restores_the_automatic_budget() {
        let recovery = Recovery::default();
        let at = Instant::now();
        for _ in 0..RETRY_LIMIT {
            assert_eq!(recovery.terminated(at), Action::Reload);
        }
        assert_eq!(recovery.terminated(at + RETRY_INTERVAL), Action::Reload);
        assert!(!recovery.state().needs_prompt);
    }

    #[test]
    fn dismissal_keeps_the_offer_and_manual_reload_resets_it() {
        let recovery = Recovery::default();
        let at = Instant::now();
        for _ in 0..RETRY_LIMIT {
            assert_eq!(recovery.terminated(at), Action::Reload);
        }
        assert_eq!(recovery.terminated(at), Action::Prompt);
        recovery.finish_prompt(false);
        assert!(recovery.begin_prompt());
        recovery.finish_prompt(true);
        assert!(!recovery.begin_prompt());
        assert_eq!(recovery.terminated(at), Action::Reload);
    }
}
