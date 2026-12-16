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
use zerus_client_core::child_trust::{Mode, Policy};

pub(crate) mod proof;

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
        if !policy.permits(self.folder) || !proof::verified(self.config, self.agent, args, &parent)
        {
            return None;
        }
        let home = self.home()?;
        let startup = Startup {
            launch: self,
            parent,
            policy,
            home,
        };
        if startup.policy.mode == Mode::Startup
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
        Policy::load(&l.config.state).is_ok_and(|p| p == self.policy && p.permits(l.folder))
            && l.home().as_ref() == Some(&self.home)
    }

    fn audit(&self, question: &Value, hooks: bool, deliver: impl FnOnce(&Value) -> bool) {
        let l = &self.launch;
        let payload = json!({"host":l.config.host(),"session":l.name,"provider":l.agent,
            "scope":l.folder,"question":question});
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
        let Ok((hooks, write)) = confirm::child_hooks(&self.home, Path::new(l.folder)) else {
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
        let question = json!({"source":"child_hook_trust","question_id":format!("hooks:{run}:{}", &hash[..16]),
            "question_hash":hash,"run_id":run,"conversation_id":"","can_answer":false,
            "hooks":hooks,"questions":[{"id":"hooks_trust","header":"Hook trust",
            "question":"Trust installed Zerus hooks for this Codex account","body":l.folder,"options":[]}]});
        self.audit(&question, true, |_| write() == Ok(true));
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
            // One read per observation. Any different prompt, including a
            // manual hook review, ends startup delegation immediately.
            let Ok(Some(cards)) =
                super::kimi_tui_choice::observing(|| questions::current_until(&record, deadline))
            else {
                return;
            };
            let [q] = cards.as_slice() else {
                if !cards.is_empty() {
                    return;
                }
                // Codex can paint an empty composer before Folder access.
                // Allow two more observations for that transient frame. A
                // real composer can defer SessionStart until the first turn.
                if super::input::checked_terminal(&record, true).is_ok() {
                    ready_samples += 1;
                    if l.agent != "codex" || ready_samples >= 3 {
                        return;
                    }
                } else {
                    ready_samples = 0;
                }
                continue;
            };
            if Instant::now() >= deadline
                || confirm::child_folder(q, l.agent, l.folder, run).is_err()
            {
                return;
            }
            self.audit(q, false, |row| {
                let input = json!({"request_id":row["request_id"],"expected_run_id":run,
                    "expected_conversation_id":"","question_id":q["question_id"],
                    "expected_question_hash":q["question_hash"],"answers":row["answers"]});
                questions::submit(l.name, input.to_string().as_bytes(), |record, cards| {
                    if !self.matches(record)
                        || cards != std::slice::from_ref(q)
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
