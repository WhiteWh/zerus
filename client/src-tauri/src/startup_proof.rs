//! Bounded portable-update readiness. The updater nonce correlates one
//! launch; it cannot give a process catalog or frontend authority.
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(crate) const NONCE_ENV: &str = "ZERUS_WINDOWS_UPDATE_PROOF";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Native,
    Service,
}

struct Proof {
    nonce: String,
    source: Source,
    catalog: bool,
    projects: bool,
    published: bool,
}

static START: OnceLock<Instant> = OnceLock::new();
static PROOF: OnceLock<Mutex<Proof>> = OnceLock::new();
const BUDGET: Duration = Duration::from_secs(60);

pub(crate) fn requested() -> bool {
    nonce().is_some()
}

fn nonce() -> Option<String> {
    let text = std::env::var(NONCE_ENV).ok()?;
    (text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
        .then_some(text)
}

pub(crate) fn begin() {
    if requested() {
        START.get_or_init(Instant::now);
    }
}

pub(crate) fn arm(source: Source) {
    if let (Some(nonce), Some(_)) = (nonce(), START.get()) {
        let _ = PROOF.set(Mutex::new(Proof { nonce, source, catalog: false, projects: false, published: false }));
    }
}

impl Proof {
    fn check(&mut self, source: Option<Source>, emit: impl FnOnce(&str) -> bool) {
        match source {
            Some(source) if self.source == source => self.catalog = true,
            Some(_) => return,
            None => self.projects = true,
        }
        if self.catalog && self.projects && !self.published {
            self.published = emit(&self.nonce);
        }
    }
}

fn note(source: Option<Source>) {
    if START.get().is_none_or(|start| start.elapsed() >= BUDGET) {
        return;
    }
    if let Some(proof) = PROOF.get() {
        proof.lock().unwrap_or_else(std::sync::PoisonError::into_inner).check(source, |nonce| {
            crate::startup_log::qualified_catalog(nonce)
        });
    }
}

pub(crate) fn catalog(source: Source) {
    note(Some(source));
}

pub(crate) fn projects() {
    note(None);
}

pub(crate) fn quit_if_unqualified(app: tauri::AppHandle) {
    let Some(start) = START.get() else { return };
    if PROOF.get().is_none() {
        return;
    }
    let wait = BUDGET.saturating_sub(start.elapsed());
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(wait).await;
        let ready = PROOF.get().is_some_and(|proof| {
            proof.lock().unwrap_or_else(std::sync::PoisonError::into_inner).published
        });
        if !ready {
            crate::startup_log::record("failed", "owned_live_catalog_deadline", None);
            crate::exit_flush::quit_with_flush(&app, 1);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_selected_live_source_and_project_state_publish_readiness() {
        let mut proof = Proof { nonce:"a".repeat(32), source:Source::Native, catalog:false, projects:false, published:false };
        proof.check(Some(Source::Service), |_| panic!("wrong source"));
        proof.check(None, |_| panic!("no live catalog"));
        proof.check(Some(Source::Native), |nonce| { assert_eq!(nonce, "a".repeat(32)); false });
        assert!(!proof.published, "an unavailable log cannot qualify startup");
        proof.check(Some(Source::Native), |_| true);
        assert!(proof.published);
        proof.check(None, |_| panic!("one receipt for the original process"));
    }
}
