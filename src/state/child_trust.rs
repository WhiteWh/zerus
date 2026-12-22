//! Startup delegation is owned by one original detached launch. A saved
//! parent link, later adoption or pending question never starts this code.
use super::{
    launch_identity, native_identity, parent_link, questions, session_id, storage, string,
};
use crate::{approval_log, config::Config, desktop::teams::confirm};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use zerus_client_core::child_trust::{Folder, Mode, Policy};

pub(crate) mod proof;

// Codex 0.178 can show this empty composer for over a second before it
// asks for trust. Its final header or model footer has not appeared yet.
// This only extends observation within the launch deadline, never admission.
fn codex_loading(screen: &str) -> bool {
    let mut rows = screen.lines().map(str::trim).filter(|s| !s.is_empty());
    if !rows
        .next()
        .is_some_and(|s| s.starts_with(">_ OpenAI Codex (v"))
    {
        return false;
    }
    if rows.next() == Some("loading") {
        return true;
    }
    if rows.next_back() != Some("? for shortcuts") {
        return false;
    }
    let Some(border) = rows.next_back() else {
        return false;
    };
    border.starts_with("────") && !rows.any(|s| s.starts_with("permissions: "))
}

/// A copied .git file can point at somebody else's checkout. Require the
/// selected worktree and the main checkout to name one another. Only read
/// small regular files here so this proof can also run under the answer lock.
fn linked_to(folder: &str, root: &str) -> Option<()> {
    fn line(path: &Path) -> Option<String> {
        let bytes = super::labels::read_file(path, 16384).ok()??;
        let text = std::str::from_utf8(&bytes).ok()?.trim_end_matches('\n');
        (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_owned())
    }
    let folder = Path::new(folder);
    let dot_git = folder.join(".git");
    let pointer = line(&dot_git)?;
    let entry = folder.join(pointer.strip_prefix("gitdir: ")?).canonicalize().ok()?;
    if entry.parent()? != Path::new(root).join(".git/worktrees") {
        return None;
    }
    let back = entry.join(line(&entry.join("gitdir"))?).canonicalize().ok()?;
    (back == dot_git).then_some(())
}

pub(crate) struct Launch<'a> {
    pub config: &'a Config,
    pub agent: &'a str,
    pub account: &'a str,
    pub name: &'a str,
    pub folder: &'a str,
    pub allocation: &'a launch_identity::Allocation,
    pub id_layout: bool,
}

pub(crate) struct Startup<'a> {
    launch: Launch<'a>,
    parent: Value,
    policy: Policy,
    folder: Folder,
    home: PathBuf,
}

impl<'a> Launch<'a> {
    fn home(&self) -> Option<PathBuf> {
        let default = format!("native-{}", self.agent);
        let id = if self.account.is_empty() {
            &default
        } else {
            self.account
        };
        let (provider, home) = crate::accounts::hook_profile(self.config, id).ok()?;
        (provider == self.agent && home.is_absolute()).then_some(home)
    }

    pub(crate) fn prepare(self, parent: &str, args: &[String]) -> Option<Startup<'a>> {
        let parent: Value = serde_json::from_str(parent).ok()?;
        let policy = Policy::load(&self.config.state).ok()?;
        let folder = policy.bind(self.folder)?;
        if !proof::verified(self.config, self.agent, args, &parent) {
            return None;
        }
        let home = self.home()?;
        let startup = Startup {
            launch: self,
            parent,
            policy,
            folder,
            home,
        };
        if matches!(startup.policy.mode, Mode::Startup | Mode::All)
            && startup.launch.agent == "codex"
            && startup.current()
        {
            startup.hooks();
        }
        Some(startup)
    }
}

impl Startup<'_> {
    fn current(&self) -> bool {
        let l = &self.launch;
        Policy::load(&l.config.state).is_ok_and(|p| p == self.policy)
            && self.folder.matches()
            && l.home().as_ref() == Some(&self.home)
    }

    fn audit(
        &self,
        question: &Value,
        scope: &str,
        hooks: bool,
        deliver: impl FnOnce(&Value) -> bool,
    ) {
        let l = &self.launch;
        let payload = json!({"host":l.config.host(),"session":l.name,"provider":l.agent,
            "scope":scope,"question":question});
        let Ok(mut db) = approval_log::open(&l.config.state.join("approval-audit")) else {
            return;
        };
        let Ok(row) = approval_log::begin_child(&mut db, payload, hooks) else {
            return;
        };
        if row["fresh"] != true {
            return;
        }
        let status = if !self.current() {
            "cancelled"
        } else if deliver(&row) {
            "approved"
        } else {
            "unknown"
        };
        // A failed finish remains prepared, hence permanently non-replayable.
        let _ = approval_log::finish(
            &db,
            &json!({"id":row["id"],"request_id":row["request_id"],"status":status}),
        );
    }

    fn hooks(&self) {
        let l = &self.launch;
        // An arbitrary wrapper supplied with HGS_EXECUTABLE is not Zerus.
        let Some(executable) = crate::cli::executable_path().ok() else {
            return;
        };
        if !std::env::current_exe()
            .is_ok_and(|own| executable.canonicalize().ok().as_ref() == Some(&own))
        {
            return;
        }
        let all = self.policy.mode == Mode::All;
        let Ok((hooks, write)) = confirm::child_hooks(&self.home, Path::new(l.folder), all) else {
            return;
        };
        if hooks.as_array().is_none_or(|v| v.is_empty()) {
            return;
        }
        let run = l.allocation.run();
        let hash = format!(
            "{:x}",
            Sha256::digest(json!([l.allocation.session(), run, hooks]).to_string())
        );
        let prompt = if all {
            "Trust Codex account and project hooks for this launch"
        } else {
            "Trust installed Zerus hooks for this Codex account"
        };
        let question = json!({"source":"child_hook_trust","question_id":format!("hooks:{run}:{}", &hash[..16]),
            "question_hash":hash,"run_id":run,"conversation_id":"","can_answer":false,
            "hooks":hooks,"questions":[{"id":"hooks_trust","header":"Hook trust",
            "question":prompt,"body":l.folder,"options":[]}]});
        self.audit(&question, l.folder, true, |_| write() == Ok(true));
    }

    fn matches(&self, record: &Value) -> bool {
        let l = &self.launch;
        record["name"] == l.name
            && record["agent"] == l.agent
            && record["session_id"] == l.allocation.session()
            && record["run_id"] == l.allocation.run()
            && record["parent"] == self.parent
            && record["launch_dir"] == l.folder
            && string(record, "account_id") == l.account
            && super::recorded_agent_home(record) == self.home
            && record["startup_kind"] == "new"
            && native_identity(record, "conversation_id") == Some("")
            && string(record, "expected_id").is_empty()
            && record.get("session_end").is_none()
            && record.get("fork_parent_id").is_none()
            && string(record, "error").is_empty()
            && !super::pause_active(record)
    }

    /// Probe only this launch's file and native screen. No background worker,
    /// directory scan or retry of delivery. The ordinary answer adapter owns
    /// the final run, process, pane, hash and native availability checks.
    pub(crate) fn started(self) {
        let l = &self.launch;
        let run = l.allocation.run();
        let id = l.allocation.session();
        session_id::select_guarded_route(l.name, id, run, "", l.id_layout);
        let path = if l.id_layout {
            let Some(path) = storage::id_record_path(id) else {
                return;
            };
            path
        } else {
            storage::label_record_path(l.name)
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut ready_samples = 0;
        let mut claude_panel = None;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(140));
            if !path.exists() {
                continue;
            }
            let Ok(record) = storage::read_metadata_at(&path, l.name) else {
                return;
            };
            if !self.matches(&record) {
                return;
            }
            // started_record publishes the supervisor as its own child until
            // spawn_checked has recorded Claude's PID. The panel may already
            // be visible. Never bind its hash to that temporary process, or
            // restart an observation if the native identity later goes away.
            if l.agent == "claude" && record["pid"] == record["supervisor"]["pid"] {
                if claude_panel.is_some() {
                    return;
                }
                continue;
            }
            // One read per observation. Any different prompt, including a
            // manual hook review, ends startup delegation immediately.
            let Ok(Some((cards, loading))) = super::kimi_tui_choice::observing(|| {
                questions::current_until(&record, deadline).map(|result| {
                    result.map(|cards| {
                        let loading = cards.is_empty()
                            && l.agent == "codex"
                            && super::kimi_tui_choice::capture(&record)
                                .is_ok_and(|s| codex_loading(&s));
                        (cards, loading)
                    })
                })
            }) else {
                return;
            };
            let [q] = cards.as_slice() else {
                if !cards.is_empty() || claude_panel.is_some() {
                    return;
                }
                // Codex can paint an empty composer before Folder access.
                // Allow two more observations for that transient frame. A
                // real composer can defer SessionStart until the first turn.
                if !loading && super::input::checked_terminal(&record, true).is_ok() {
                    ready_samples += 1;
                    if l.agent != "codex" || ready_samples >= 3 {
                        return;
                    }
                } else {
                    ready_samples = 0;
                }
                continue;
            };
            let linked = |root: &str| {
                l.agent != "claude" || root == l.folder || linked_to(l.folder, root).is_some()
            };
            let scope = || {
                confirm::child_folder(q, l.agent, l.folder, run, self.policy.mode == Mode::All)
                    .ok()
                    .filter(|root| linked(root))
                    .and_then(|path| Folder::pick(Path::new(&path)))
            };
            let Some(grant) = scope() else { return };
            // Claude can ignore the very first arrow after painting trust.
            // Observe the same disclosure and directory through its input
            // guard before reserving. Never repeat a key or a delivery.
            if l.agent == "claude" {
                let (card, folder, first) = claude_panel
                    .get_or_insert_with(|| (q.clone(), grant.clone(), Instant::now()));
                if card != q || *folder != grant {
                    return;
                }
                if first.elapsed() < super::kimi_tui_choice::CLAUDE_CONFIRMATION_GUARD {
                    continue;
                }
            }
            if Instant::now() >= deadline {
                return;
            }
            self.audit(q, &grant.path, false, |row| {
                // Resolve Git before the answer adapter takes the state lock.
                if scope().as_ref() != Some(&grant) {
                    return false;
                }
                let input = json!({"request_id":row["request_id"],"expected_run_id":run,
                    "expected_conversation_id":"","question_id":q["question_id"],
                    "expected_question_hash":q["question_hash"],"answers":row["answers"]});
                questions::submit(l.name, input.to_string().as_bytes(), |record, cards| {
                    if !self.matches(record)
                        || cards != std::slice::from_ref(q)
                        || !grant.matches()
                        || !linked(&grant.path)
                        || !self.current()
                        || Instant::now() >= deadline
                    {
                        return Err("Child startup confirmation is no longer current".into());
                    }
                    Ok(())
                })
                .is_ok_and(|receipt| receipt["status"] == "answered")
            });
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_placeholder_does_not_end_observation_before_folder_access() {
        let header = ">_ OpenAI Codex (v0.178.0)";
        let composer = "────────────\n› Ask Codex to do anything\n────────────";
        let splash = format!("{header}\n   ~/project\n\n{composer}\n  ? for shortcuts");
        assert!(codex_loading(&splash));
        assert!(codex_loading(&format!("{header}\n  loading")));
        assert!(!codex_loading(
            &splash.replace("~/project", "~/project\n  permissions: default")
        ));
        assert!(!codex_loading(&splash.replace(
            "? for shortcuts",
            "GPT-6.1-Sol default · ~/project\n? for shortcuts"
        )));
        assert!(!codex_loading("Folder access\n/work/example"));
    }
}
