//! A service may re-execute only its own running CLI. Unlike app pairing,
//! this needs no publisher identity. The kernel-selected CDHash must match
//! this exact running process, including for locally built Mach-O images.
use super::*;
use std::{fs, process::Child, sync::OnceLock};

pub struct SameImage {
    path: PathBuf,
    stamp: Stamp,
    signature: OnceLock<Signature>,
}

#[derive(PartialEq)]
struct Stamp(u64, u64, u64, i64, i64);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = fs::symlink_metadata(path).ok()?;
    m.is_file()
        .then(|| Stamp(m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec()))
}

impl SameImage {
    /// Capture the path from the OS only. Defer Security calls to the worker.
    pub fn own() -> Option<Self> {
        let path = std::env::current_exe().ok()?.canonicalize().ok()?;
        Some(Self {
            stamp: stamp(&path)?,
            path,
            signature: OnceLock::new(),
        })
    }

    pub fn executable(&self) -> &Path {
        &self.path
    }

    fn unchanged(&self) -> Result<(), Refusal> {
        (stamp(&self.path).as_ref() == Some(&self.stamp))
            .then_some(())
            .ok_or(Refusal::GenerationChanged)
    }

    fn identify(&self) -> Result<Signature, Refusal> {
        let running = self_code()?;
        live_valid(&running, std::ptr::null())?;
        let info = information(running.ptr())?;
        let unique = info_unique(&info)?;
        let executable = info_path(&info)?;
        if executable != self.path {
            return Err(Refusal::SelfChanged);
        }
        let requirement = format!(
            "cdhash H\"{}\"",
            unique
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let rule = super::super::requirement(&requirement).map_err(Refusal::Peer)?;
        live_valid(&running, rule.as_ptr())?;
        let code = static_code(&self.path, rule.as_ptr())?;
        if info_unique(&information(code.ptr())?)? != unique {
            return Err(Refusal::SelfChanged);
        }
        self.unchanged()?;
        Ok(Signature {
            identifier: info_text(&info, unsafe { kSecCodeInfoIdentifier })?,
            team: info_text(&info, unsafe { kSecCodeInfoTeamIdentifier }).unwrap_or_default(),
            executable,
            unique,
            requirement,
        })
    }

    /// The pre-spawn guard only rejects stale paths. A live child check
    /// below is always required before releasing the argument frame or data.
    pub fn current(&self) -> bool {
        if self.unchanged().is_err() {
            return false;
        }
        if self.signature.get().is_none() {
            let Ok(expected) = autoreleasepool(|_| self.identify()) else {
                return false;
            };
            let _ = self.signature.set(expected);
        }
        self.unchanged().is_ok()
    }

    /// No PID or requirement enters from the caller. The child is still
    /// blocked in main with the original input writer retained by its parent.
    pub fn observe(&self, child: &mut Child) -> Result<(), Refusal> {
        let Some(expected) = self.signature.get() else {
            drop(child.stdin.take());
            return Err(Refusal::SelfChanged);
        };
        original_child::observe(child, expected, || self.unchanged())
    }
}
