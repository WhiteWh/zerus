//! A fresh Linux subprocess owns each fleet SSH invocation, including
//! descendants that leave its group. It has no other spawner or waiter.
use super::FLEET_CLEANUP_UNVERIFIED;
use crate::{
    cli::{Error, Result},
    platform,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    os::unix::process::ExitStatusExt,
    process::{Command, ExitStatus, Output},
    time::{Duration, Instant},
};

pub(super) const ENTRY: &str = "--fleet-ssh-child";
const TIMED_OUT: i32 = 124;

pub(super) fn output(command: &Command, deadline: Instant, limit: Option<u64>) -> Result<Output> {
    let until = monotonic_ns()?
        + deadline
            .saturating_duration_since(Instant::now())
            .as_nanos() as u64;
    let mut args = command.get_args();
    let first = args.next();
    let output = Command::new(crate::self_exec::current()?)
        .arg(ENTRY)
        .arg(until.to_string())
        .arg(limit.unwrap_or(usize::MAX as u64).to_string())
        .args(first.filter(|first| *first != "--ssh-bytes-client"))
        .args(args)
        .output()?;
    let mut stdout = output.stdout;
    if output.status.success() && stdout.len() >= 4 {
        let status = ExitStatus::from_raw(i32::from_le_bytes(stdout[..4].try_into().unwrap()));
        stdout.drain(..4);
        return Ok(Output {
            status,
            stdout,
            stderr: output.stderr,
        });
    }
    let detail = String::from_utf8_lossy(&output.stderr);
    match output.status.code() {
        Some(TIMED_OUT) => Err(Error::new(3, "Remote SSH request timed out")),
        Some(1) => Err(Error::new(1, detail.trim())),
        _ => Err(Error::new(
            FLEET_CLEANUP_UNVERIFIED,
            format!("SSH helper cleanup unverified: {}", detail.trim()),
        )),
    }
}

pub(super) fn run(args: Vec<OsString>) -> Result<()> {
    let number = |n: usize| {
        args.get(n)
            .and_then(|word| word.to_str())
            .and_then(|word| word.parse::<u64>().ok())
    };
    let (Some(until), Some(limit), [_, _, ssh_args @ ..]) = (number(0), number(1), args.as_slice())
    else {
        return Err(Error::new(1, "Invalid fleet SSH helper arguments"));
    };
    let remaining = Duration::from_nanos(until.saturating_sub(monotonic_ns()?));
    if ssh_args.len() < 2 || remaining > Duration::from_secs(2) {
        return Err(Error::new(1, "Invalid fleet SSH helper request"));
    }
    let deadline = Instant::now() + remaining;
    let remote = ssh_args
        .last()
        .and_then(|word| word.to_str())
        .ok_or_else(|| Error::new(1, "Invalid fleet SSH command"))?;
    let mut command = crate::ssh_bytes::command(remote)?;
    command.args(ssh_args);
    // Refuse before spawn if the native view needed to settle adopted children
    // is absent or this is no longer a fresh owner.
    let children = "/proc/thread-self/children";
    if !std::fs::read_to_string(children)?.trim().is_empty() {
        return Err(Error::new(1, "Fleet SSH helper already has children"));
    }
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    // The SSH subprocess gets separate pipes. Only this helper owns the
    // caller's pipes, so a descendant cannot delay the caller's EOF.
    let result = platform::run_bounded(
        &mut command,
        [usize::try_from(limit).unwrap_or(usize::MAX); 2],
        deadline,
        &|| false,
    );
    reap_owned(children, Instant::now() + Duration::from_millis(150))
        .map_err(|error| Error::new(FLEET_CLEANUP_UNVERIFIED, error.to_string()))?;
    let (status, out, err) = result.map_err(|error| match error {
        platform::RunError::Stopped => Error::new(TIMED_OUT, "Remote SSH request timed out"),
        error => Error::new(1, format!("{error:?}")),
    })?;
    let mut stdout = io::stdout().lock();
    stdout.write_all(&status.into_raw().to_le_bytes())?;
    stdout.write_all(&out)?;
    io::stderr().write_all(&err)?;
    Ok(())
}

fn monotonic_ns() -> io::Result<u64> {
    let mut clock: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut clock) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(clock.tv_sec as u64 * 1_000_000_000 + clock.tv_nsec as u64)
}

fn reap_owned(children: &str, until: Instant) -> io::Result<()> {
    while Instant::now() < until {
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
            reaped if reaped > 0 => continue,
            -1 => match io::Error::last_os_error() {
                error if error.raw_os_error() == Some(libc::ECHILD) => return Ok(()),
                error if error.kind() == io::ErrorKind::Interrupted => continue,
                error => return Err(error),
            },
            _ => {}
        }
        for pid in std::fs::read_to_string(children)?.split_whitespace() {
            let pid = pid.parse::<libc::pid_t>().map_err(io::Error::other)?;
            if pid <= 0 {
                return Err(io::Error::other("Invalid adopted SSH child"));
            }
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let options = libc::WEXITED | libc::WNOWAIT | libc::WNOHANG;
            if unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options) } == 0 {
                // waitid proved this is our direct child without reaping it.
                // This dedicated waiter keeps the PID pinned until the next wait.
                if unsafe { info.si_pid() } == 0 && unsafe { libc::kill(pid, libc::SIGKILL) } != 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::ESRCH) {
                        return Err(error);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err(io::Error::other("SSH descendants did not settle"))
}
