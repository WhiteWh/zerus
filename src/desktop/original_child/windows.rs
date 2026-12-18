//! An original Windows CLI process starts suspended. Before it can act,
//! match the loaded image and give only that process a non-inheritable
//! duplicate of the service lock. No handle numbers travel in the environment.
use std::{
    io::{self, Read, Write},
    os::windows::{io::BorrowedHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
};
use zerus_client_core::{
    desktop::windows::image::{FileId, PinnedImage},
    run::custody::InheritedLock,
};

mod contract;
pub(in crate::desktop) use contract::{Codes, Ended, Input, Output, Retain, Spec, Stdin};

pub(super) struct Pin {
    path: PathBuf,
    id: FileId,
}

fn own() -> io::Result<PinnedImage> {
    // SAFETY: this pseudo-handle is valid for this process and never closed.
    let process = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
    PinnedImage::for_process(&process)
}
pub(super) fn service_image() -> Option<Arc<Pin>> {
    crate::self_exec::ensure().ok()?;
    let image = own().ok()?;
    Some(Arc::new(Pin {
        path: image.path().to_owned(),
        id: image.id(),
    }))
}
impl Pin {
    pub(super) fn executable(&self) -> &Path {
        &self.path
    }
    pub(super) fn current(&self) -> bool {
        own().is_ok_and(|image| image.id() == self.id && image.path() == self.path)
    }
}

pub(in crate::desktop) fn inherit_pinned(image: &Pin, command: &mut Command) -> io::Result<()> {
    if command.get_program() != image.path || !image.current() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub(in crate::desktop) fn adopt(
    var: &str,
    invalid: &str,
    _unavailable: &str,
) -> Result<(), String> {
    // Unlike a Unix fd the duplicated handle already has its final sharing
    // and inheritance flags. Refuse an unexpected Unix-style custody claim.
    if std::env::var_os(var).is_some() {
        return Err(invalid.to_owned());
    }
    Ok(())
}

fn drain(
    mut pipe: impl Read,
    limit: usize,
    too_large: Option<&'static str>,
    codes: Codes,
) -> Result<Vec<u8>, &'static str> {
    let mut buffer = [0; 8192];
    let mut bytes = Vec::new();
    let mut overflow = false;
    loop {
        let n = match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(codes.unreadable),
        };
        let keep = n.min(limit - bytes.len());
        bytes.extend_from_slice(&buffer[..keep]);
        overflow |= n > keep;
    }
    if let Some(reason) = too_large.filter(|_| overflow) {
        return Err(reason);
    }
    Ok(bytes)
}
/// Runs `program args` as `spec`'s original child under `custody`, to its end
/// or to `deadline`. `final_check` runs inside the spawn turn, last before the
/// spawn: its refusal means that no child ever existed.
/// The final check may return a guard, held through spawn and dropped as soon
/// as spawn returns, including failure. It is never held while the child runs.
pub(in crate::desktop) fn run<T>(
    program: &Path,
    args: &[String],
    spec: Spec<'_>,
    custody: &Arc<InheritedLock>,
    deadline: Instant,
    final_check: impl FnOnce(&mut Command) -> std::io::Result<T>,
) -> Ended {
    start(program, args, spec, Some(custody), deadline, final_check)
}

/// Runs a child that holds no custody, by the same rules: a read without
/// any effect of its own (the deferred answer's observation), which no
/// drain waits for. It inherits no lock and names none in `spec`'s variable.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(in crate::desktop) fn run_unheld(
    program: &Path,
    args: &[String],
    spec: Spec<'_>,
    deadline: Instant,
    final_check: impl FnOnce(&mut Command) -> std::io::Result<()>,
) -> Ended {
    start(program, args, spec, None, deadline, final_check)
}

fn start<T>(
    program: &Path,
    args: &[String],
    spec: Spec<'_>,
    custody: Option<&Arc<InheritedLock>>,
    deadline: Instant,
    final_check: impl FnOnce(&mut Command) -> std::io::Result<T>,
) -> Ended {
    let Spec {
        custody_env,
        input,
        output,
        codes,
        retain,
    } = spec;
    let (data, unwritten) = match input {
        Input::Closed => (Vec::new(), ""),
        Input::Frozen { stdin, unwritten } => match stdin.to_vec() {
            Ok(data) => (data, unwritten),
            Err(_) => return Ended::NotStarted,
        },
    };
    let mut command = Command::new(program);
    command
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .args(args)
        .env_remove(custody_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let Ok(pin) = own() else {
        return Ended::NotStarted;
    };
    if program != pin.path() || Instant::now() >= deadline {
        return Ended::NotStarted;
    }
    let mut child = {
        let Ok(_admission) = final_check(&mut command) else {
            return Ended::NotStarted;
        };
        if command.get_program() != program || Instant::now() >= deadline {
            return Ended::NotStarted;
        }
        let Ok(child) = command.spawn() else {
            return Ended::NotStarted;
        };
        child
    };
    let (tx, rx) = mpsc::channel();
    let worker = |action: Box<dyn FnOnce() -> Result<Vec<u8>, &'static str> + Send>| {
        let tx = tx.clone();
        let held = retain.as_ref().map(|r| r.guard.clone());
        let lock = custody.cloned();
        let name = retain.as_ref().map_or("original-io", |r| r.reader);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let result = action();
                if result == Err(codes.unreadable) {
                    // An unreadable output never proves that the writer closed.
                    std::mem::forget((held, lock));
                } else {
                    drop((held, lock));
                }
                let _ = tx.send(result);
            })
    };
    let start = (|| -> io::Result<()> {
        pin.matches_process(&child)?;
        if let Some(lock) = custody {
            lock.duplicate_into(&child)?
        }
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (out, large, err) = match output {
            Output::Stdout { bytes, too_large } => (bytes, Some(too_large), 0),
            Output::StderrPrefix(bytes) => (0, None, bytes),
        };
        worker(Box::new(move || drain(stdout, out, large, codes)))?;
        worker(Box::new(move || drain(stderr, err, None, codes)))?;
        worker(Box::new(move || {
            stdin.write_all(&data).map_err(|_| unwritten)?;
            Ok(Vec::new())
        }))?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        crate::platform::resume(child.id())
    })();
    drop(tx);
    if start.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Ended::NotStarted;
    }
    drop(pin);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            result => {
                let _ = child.kill();
                return Ended::Unknown(if result.is_err() {
                    codes.unobserved
                } else {
                    codes.timed_out
                });
            }
        }
    };
    let Some(code) = status.code() else {
        return Ended::Unknown(codes.signalled);
    };
    let mut output = Vec::new();
    for _ in 0..3 {
        let now = Instant::now();
        if now >= deadline {
            return Ended::Unknown(codes.retained);
        }
        match rx.recv_timeout(deadline - now) {
            Ok(Ok(bytes)) if !bytes.is_empty() => output = bytes,
            Ok(Ok(_)) => (),
            Ok(Err(reason)) => return Ended::Unknown(reason),
            Err(_) => return Ended::Unknown(codes.retained),
        }
    }
    Ended::Exited { code, output }
}

#[cfg(test)]
#[path="windows_tests.rs"]
mod tests;
