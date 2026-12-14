//! Every positive readiness report is independently matched to a live
//! same-account process with the registered image and exact binding argument.
use super::*;
use plan::Plan;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Signal {
    Ready,
    Absent,
    Starting,
    WrongProject,
    ProbeFailed,
    Unverified,
}

fn basename_matches(image: &str, expected: &str) -> bool {
    Path::new(image)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            if cfg!(windows) {
                name.eq_ignore_ascii_case(expected)
            } else {
                name == expected
            }
        })
}

pub(super) fn has_binding(arguments: &[String], binding: &Path) -> bool {
    arguments.iter().map(Path::new).any(|argument| {
        argument.is_absolute()
            && (argument == binding
                || platform::canonical(argument).ok().as_deref() == Some(binding))
    })
}

fn image(pid: u32, plan: &Plan<'_>) -> Option<bool> {
    let process = platform::describe(pid)?;
    if !basename_matches(&process.executable, plan.process_name) {
        return Some(false);
    }
    Some(has_binding(
        process.argv.as_deref()?.get(1..)?,
        &plan.binding,
    ))
}

fn same_account(pid: u32, desktop: Option<u32>) -> bool {
    if platform::process_identity(pid).is_none() {
        return false;
    }
    #[cfg(windows)]
    if let Some(session) = desktop {
        return crate::host::token::process_session(pid).ok() == Some(session);
    }
    let _ = desktop;
    true
}

fn scan(plan: &Plan<'_>, desktop: Option<u32>, deadline: Instant) -> Signal {
    #[cfg(windows)]
    let candidates = platform::named_processes(plan.process_name)
        .ok()
        .filter(|pids| pids.len() <= 128);
    #[cfg(unix)]
    let candidates = platform::process_table()
        .ok()
        .filter(|rows| rows.len() <= 4096)
        .map(|rows| rows.into_keys().collect::<Vec<_>>());
    let Some(candidates) = candidates else {
        return Signal::Unverified;
    };
    let mut uncertain = false;
    for pid in candidates {
        if Instant::now() >= deadline {
            return Signal::Unverified;
        }
        match image(pid, plan) {
            Some(true) if same_account(pid, desktop) => return Signal::Starting,
            Some(true) => uncertain = true,
            // On Windows these PIDs already matched the configured basename.
            // A missing image/command line cannot establish absence.
            None if cfg!(windows) && platform::process_alive(pid) => uncertain = true,
            _ => {}
        }
    }
    if uncertain {
        Signal::Unverified
    } else {
        Signal::Absent
    }
}

pub(super) struct ReadyInstance {
    pub(super) pid: u32,
    pub(super) birth: String,
    pub(super) endpoint: Option<String>,
}

fn verify_ready(
    value: &Value,
    plan: &Plan<'_>,
    desktop: Option<u32>,
) -> Result<ReadyInstance, Signal> {
    let binding = value["binding"]
        .as_str()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or(Signal::ProbeFailed)?;
    if platform::canonical(binding).ok().as_deref() != Some(&plan.binding) {
        return Err(Signal::WrongProject);
    }
    let pid = value["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid != 0)
        .ok_or(Signal::ProbeFailed)?;
    let before = platform::process_identity(pid).ok_or(Signal::Unverified)?;
    let endpoint = value["endpoint"].as_str().filter(|url| url.len() <= 4096);
    if plan.profile.workspace_bound
        && !value["endpoint"].is_null()
        && !endpoint.is_some_and(|url| endpoint_owned_by(url, pid))
    {
        return Err(Signal::Unverified);
    }
    if image(pid, plan) != Some(true)
        || !same_account(pid, desktop)
        || platform::process_identity(pid).is_none_or(|after| after.birth != before.birth)
    {
        return Err(Signal::Unverified);
    }
    Ok(ReadyInstance {
        pid,
        birth: before.birth,
        endpoint: endpoint.map(str::to_owned),
    })
}

#[cfg(windows)]
fn endpoint_owned_by(url: &str, pid: u32) -> bool {
    if !providers::valid_http(url, &std::collections::BTreeMap::new()) {
        return false;
    }
    let Ok(uri) = url.parse::<http::Uri>() else {
        return false;
    };
    let Some(address) = uri.host().and_then(|host| {
        host.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>().ok()
    }) else {
        return false;
    };
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 });
    address.is_loopback() && port != 0 && super::listener::owns(address, port, pid)
}

#[cfg(not(windows))]
fn endpoint_owned_by(_url: &str, _pid: u32) -> bool {
    false
}

pub(super) fn live_instance(
    plan: &Plan<'_>,
    desktop: Option<u32>,
    deadline: Instant,
) -> Decision<ReadyInstance> {
    let value = plan.probe(deadline).ok_or(Refusal::ApplicationNotReady)?;
    match value["state"].as_str() {
        Some("ready") => verify_ready(&value, plan, desktop).map_err(|signal| {
            if signal == Signal::WrongProject {
                Refusal::WrongProject
            } else {
                Refusal::ApplicationNotReady
            }
        }),
        Some("wrong_project") => Err(Refusal::WrongProject),
        _ => Err(Refusal::ApplicationNotReady),
    }
}

pub(super) fn probe(plan: &Plan<'_>, desktop: Option<u32>, deadline: Instant) -> Signal {
    let Some(value) = plan.probe(deadline) else {
        return Signal::ProbeFailed;
    };
    match value["state"].as_str() {
        Some("ready") => {
            verify_ready(&value, plan, desktop).map_or_else(|signal| signal, |_| Signal::Ready)
        }
        Some("absent") => scan(plan, desktop, deadline),
        Some("wrong_project") => Signal::WrongProject,
        _ => Signal::ProbeFailed,
    }
}

pub(super) fn alive(record: &journal::Launch) -> bool {
    record
        .pid
        .and_then(platform::process_identity)
        .is_some_and(|live| record.birth.as_deref() == Some(live.birth.as_str()))
}
