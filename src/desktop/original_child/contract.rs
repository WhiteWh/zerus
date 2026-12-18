use std::sync::Arc;

/// Frozen stdin: the record's bytes, or an exact input file read only
/// through its kept handle.
pub(in crate::desktop) enum Stdin<'a> {
    Bytes(&'a [u8]),
    File(&'a std::fs::File, u64),
    #[cfg(target_os = "macos")]
    Framed(Vec<u8>, Box<Stdin<'a>>),
}
impl Stdin<'_> {
    pub(super) fn len(&self) -> usize {
        match self {
            #[cfg(target_os = "macos")]
            Self::Framed(header, body) => header.len() + body.len(),
            Self::Bytes(bytes) => bytes.len(),
            Self::File(_, bytes) => *bytes as usize,
        }
    }
    /// The bytes from `at` on that the next write offers; a file is read at
    /// that offset, never from a shared position.
    pub(super) fn from<'b>(&'b self, at: usize, buffer: &'b mut [u8]) -> std::io::Result<&'b [u8]> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Framed(header, body) => {
                if at < header.len() {
                    Ok(&header[at..])
                } else {
                    body.from(at - header.len(), buffer)
                }
            }
            Self::Bytes(bytes) => Ok(&bytes[at..]),
            Self::File(file, bytes) => {
                #[cfg(unix)]
                use std::os::unix::fs::FileExt;
                #[cfg(windows)]
                use std::os::windows::fs::FileExt;
                let left = (*bytes as usize).saturating_sub(at).min(buffer.len());
                #[cfg(windows)]
                let read = file.seek_read(&mut buffer[..left], at as u64)?;
                #[cfg(unix)]
                let read = file.read_at(&mut buffer[..left], at as u64)?;
                if read == 0 && left > 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                Ok(&buffer[..read])
            }
        }
    }
    /// The bounded frozen input for the Windows pipe worker, which can
    /// outlive the stack frame on timeout, or for a test executor.
    #[cfg(any(windows, test))]
    pub(in crate::desktop) fn to_vec(&self) -> std::io::Result<Vec<u8>> {
        let mut buffer = Vec::with_capacity(self.len());
        let mut chunk = vec![0; self.len().min(64 << 10)];
        while buffer.len() < self.len() {
            buffer.extend_from_slice(self.from(buffer.len(), &mut chunk)?);
        }
        Ok(buffer)
    }
}

/// The child's input.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(in crate::desktop) enum Input<'a> {
    /// Closed (`/dev/null`).
    #[cfg_attr(windows, allow(dead_code))]
    Closed,
    /// Exactly `stdin`; an exit before all of it was written is
    /// `Unknown(unwritten)`.
    Frozen {
        stdin: Stdin<'a>,
        unwritten: &'static str,
    },
}

/// The one output kept; the other is drained and discarded.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Clone, Copy)]
pub(in crate::desktop) enum Output {
    /// The first `n` bytes of stderr; more is discarded.
    StderrPrefix(usize),
    /// All of stdout up to `bytes`; more makes the result
    /// `Unknown(too_large)`.
    Stdout {
        bytes: usize,
        too_large: &'static str,
    },
}

/// One kind's reasons for an Unknown result.
#[derive(Clone, Copy)]
pub(in crate::desktop) struct Codes {
    /// The wait could not be observed (the child was then killed).
    pub unobserved: &'static str,
    /// An output pipe could not be read; its end is never assumed.
    pub unreadable: &'static str,
    /// A signal ended the child.
    pub signalled: &'static str,
    /// The deadline passed while the child ran (the child alone was killed).
    pub timed_out: &'static str,
    /// The child exited, but another process kept its output open past the
    /// deadline.
    pub retained: &'static str,
}

/// The guard a kind's still-open pipes keep until their real end, and the
/// name of the reader that keeps it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(in crate::desktop) struct Retain<'a> {
    pub guard: &'a Arc<dyn Send + Sync>,
    pub reader: &'static str,
}

/// One kind's child.
pub(in crate::desktop) struct Spec<'a> {
    /// Names the inherited custody descriptor.
    pub custody_env: &'static str,
    pub input: Input<'a>,
    pub output: Output,
    pub codes: Codes,
    /// `None` closes every original pipe on return.
    pub retain: Option<Retain<'a>>,
}

/// How the original child ended.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Ended {
    /// It exited with `code` within the deadline, both output pipes ended and
    /// its whole input was written; `output` is the kept output.
    Exited { code: i32, output: Vec<u8> },
    /// It never started: refused before any child existed (the own image, its
    /// custody, the kind's final check, or the spawn itself, which reports a
    /// fork or exec failure before any program code runs). Nothing ran.
    NotStarted,
    /// Its result is unknown, for the kind's named reason.
    Unknown(&'static str),
}
