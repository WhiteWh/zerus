//! Candidate ancestry for a single Watch display sample. WorkSample still
//! verifies current identities and images. Control operations keep using ps.
use super::{BTreeMap, ProcessRow};

unsafe extern "C" {
    fn hgs_watch_processes(rows: *mut [i32; 3], capacity: usize) -> usize;
}

pub(crate) fn watch_process_table() -> Option<BTreeMap<u32, ProcessRow>> {
    let mut buffer = vec![[0i32; 3]; 16_384];
    // SAFETY: the C helper writes at most capacity triples and retains no pointer.
    let count = unsafe { hgs_watch_processes(buffer.as_mut_ptr(), buffer.len()) };
    decode(buffer.get(..count)?, std::process::id())
}

fn decode(snapshot: &[[i32; 3]], own: u32) -> Option<BTreeMap<u32, ProcessRow>> {
    let mut rows = BTreeMap::new();
    for &[pid, parent, group] in snapshot {
        if pid == 0 {
            // Darwin also returns the kernel task, absent from ps -axo.
            continue;
        }
        let pid = u32::try_from(pid).ok()?;
        let row = ProcessRow {
            pid,
            parent: u32::try_from(parent).ok()?,
            group: Some(u32::try_from(group).ok()?),
        };
        if rows.insert(pid, row).is_some() {
            return None;
        }
    }
    rows.contains_key(&own).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn incomplete_or_ambiguous_samples_require_the_fallback() {
        let owner = [10, 1, 10];
        assert!(decode(&[], 10).is_none());
        assert!(decode(&[owner], 11).is_none());
        assert!(decode(&[owner, [10, 2, 10]], 10).is_none());
        for invalid in [[-1, 1, 1], [11, -1, 1], [11, 10, -1]] {
            assert!(decode(&[owner, invalid], 10).is_none());
        }
        let mut tiny = [[-1; 3]; 1];
        // SAFETY: the single writable triple matches the supplied capacity.
        assert_eq!(unsafe { hgs_watch_processes(tiny.as_mut_ptr(), 1) }, 0);
        assert_eq!(tiny, [[-1; 3]]);
    }

    #[test]
    fn watch_matches_ps_for_owner_and_child() {
        let child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let sample = watch_process_table();
        let reference = super::super::process_table();
        // Closing the pipe releases cat even if either observation failed.
        assert!(child.wait_with_output().unwrap().status.success());
        let sample = sample.unwrap();
        let reference = reference.unwrap();
        let own = std::process::id();
        assert_eq!(sample[&own], reference[&own]);
        assert_eq!(sample[&pid], reference[&pid]);
        assert_eq!(sample[&pid].parent, own);
        assert!(!sample.contains_key(&0));
    }
}
