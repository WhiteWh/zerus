//! Fixed-size local diagnostics for Shared listing gaps and publisher retries.
//! A Linux or macOS collector opts in by binding a datagram socket in the private
//! listing directory. Each observation gets one nonblocking send, with no
//! retry, stored log, or effect on the publication result.

use super::{gap_at, sqlite_busy, store, Duration, Path};

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) const SOCKET_PATH: &str = "listing-metadata/publisher-trace.sock";

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Prepare,
    Settle,
    Repair,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::Settle => "settle",
            Self::Repair => "repair",
        }
    }
}

pub(super) struct Gap {
    phase: Phase,
    cause: &'static str,
    nonce: Option<uuid::Uuid>,
}

impl Gap {
    pub(super) fn mark(
        root: &Path,
        index: store::Index,
        phase: Phase,
        error: Option<&anyhow::Error>,
    ) -> Self {
        Self {
            phase,
            cause: match error {
                Some(error) if error.is::<store::PublisherBusy>() => "retry_exhausted",
                Some(error) if sqlite_busy(error) => "lock_contention",
                _ => "other",
            },
            nonce: gap_at(root, index),
        }
    }

    pub(super) fn record(self, root: &Path, retry_wait: Option<Duration>) {
        send(
            root,
            "gap",
            self.phase.label(),
            self.cause,
            retry_wait,
            self.nonce,
        );
    }
}

pub(super) fn absorbed(root: &Path, wait: Duration, sqlite_retry: bool) {
    send(
        root,
        "retry_absorbed",
        "open",
        if sqlite_retry { "lock_contention" } else { "publisher_busy" },
        Some(wait),
        None,
    );
}

// v1 line: event, phase, cause, observed retry microseconds, confirmed gap nonce.
// "-" for a gap nonce means the marker replacement could not be confirmed.
fn send(
    root: &Path,
    event: &str,
    phase: &str,
    cause: &str,
    retry_wait: Option<Duration>,
    nonce: Option<uuid::Uuid>,
) {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::{
            io::Write,
            os::unix::{
                fs::{FileTypeExt, MetadataExt},
                net::UnixDatagram,
            },
        };
        let address = root.join(SOCKET_PATH);
        // SAFETY: geteuid reads process metadata and takes no pointers.
        let uid = unsafe { libc::geteuid() };
        if !std::fs::symlink_metadata(&address)
            .is_ok_and(|entry| entry.file_type().is_socket() && entry.uid() == uid)
        {
            return;
        }
        let mut bytes = [0; 128];
        let mut out = bytes.as_mut_slice();
        let wait_us = retry_wait.unwrap_or_default().as_micros();
        let encoded =
            write!(out, "1 {event} {phase} {cause} {wait_us} ").and_then(|()| match nonce {
                Some(nonce) => writeln!(out, "{nonce}"),
                None => writeln!(out, "-"),
            });
        if encoded.is_err() {
            return;
        }
        let len = 128 - out.len();
        let Ok(socket) = UnixDatagram::unbound() else {
            return;
        };
        if socket.set_nonblocking(true).is_ok() {
            let _ = socket.send_to(&bytes[..len], address);
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = (root, event, phase, cause, retry_wait, nonce);
}
