//! Linux Watch only. A single sample of topology, never proof of identity
//! or ownership. Fall back to the usual ps sample on any uncertainty.
use super::{fs, io, BTreeMap, Duration, Instant, ProcessRow, Read};

fn parse(pid: u32, stat: &[u8]) -> Option<ProcessRow> {
    // comm can include parentheses, newlines and non-UTF-8 bytes.
    let first = stat.iter().position(|&b| b == b'(')?;
    let last = stat.iter().rposition(|&b| b == b')')?;
    let id = std::str::from_utf8(&stat[..first])
        .ok()?
        .strip_suffix(' ')?;
    if last <= first || id.parse::<u32>().ok()? != pid {
        return None;
    }
    let rest = std::str::from_utf8(&stat[last + 1..])
        .ok()?
        .strip_prefix(' ')?;
    let mut fields = rest.split_ascii_whitespace();
    if fields.next()?.len() != 1 {
        return None;
    }
    let parent = fields.next()?.parse().ok()?;
    let group = Some(fields.next()?.parse().ok()?);
    fields.next()?; // Don't accept a partial group number.
    Some(ProcessRow { pid, parent, group })
}

pub(crate) fn watch_process_table() -> Option<BTreeMap<u32, ProcessRow>> {
    let until = Instant::now() + Duration::from_millis(50);
    let mut rows = BTreeMap::new();
    let mut stat = [0; 1024];
    for entry in fs::read_dir("/proc").ok()? {
        let entry = entry.ok()?;
        let Ok(pid) = entry.file_name().to_str()?.parse::<u32>() else {
            continue;
        };
        if rows.len() >= 16384 || Instant::now() >= until {
            return None;
        }
        let count = match fs::File::open(entry.path().join("stat"))
            .and_then(|mut f| f.read(&mut stat))
        {
            Ok(count) if count < stat.len() => count,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) =>
            {
                continue
            }
            _ => return None,
        };
        let row = parse(pid, stat[..count].strip_suffix(b"\n")?)?;
        rows.insert(pid, row);
    }
    rows.contains_key(&std::process::id()).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_uses_kernel_fields_after_the_complete_comm() {
        assert_eq!(
            parse(23, b"23 (x) R 1 4 (\n\xff) S 19 11 2"),
            Some(ProcessRow {
                pid: 23,
                parent: 19,
                group: Some(11)
            })
        );
        for malformed in [
            b"23 (x) S 19 1".as_slice(),
            b"23 (x S 19 11 2",
            b"23 (x) S ?? 11 2",
            b"24 (x) S 19 11 2",
        ] {
            assert!(parse(23, malformed).is_none());
        }
    }

    #[test]
    fn current_process_matches_the_system_table() {
        let own = std::process::id();
        let raw = fs::read("/proc/self/stat").unwrap();
        let expected = super::super::process_table().unwrap()[&own];
        assert_eq!(parse(own, &raw), Some(expected));
        if let Some(sample) = watch_process_table() {
            assert_eq!(sample[&own], expected);
        }
    }
}
