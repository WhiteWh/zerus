//! Darwin can return names and stamps in one bounded directory read. Use
//! the same fields as symlink_metadata and abandon the entire observation
//! if enumeration fails or a packed entry cannot be decoded.
use super::{binding, entry, mac_stamp, Scan};
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS
    | libc::ATTR_CMN_NAME
    | libc::ATTR_CMN_OBJTYPE
    | libc::ATTR_CMN_MODTIME
    | libc::ATTR_CMN_CHGTIME
    | libc::ATTR_CMN_FILEID;
const FILE: u32 = libc::ATTR_FILE_DATALENGTH;

#[repr(align(8))]
struct Buffer([u8; 65536]);

pub(super) fn folder(folder: &Path, keep: impl Fn(&str) -> bool, bindings: bool) -> Option<Scan> {
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(folder)
        .ok()?;
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: COMMON,
        volattr: 0,
        dirattr: 0,
        fileattr: FILE,
        forkattr: 0,
    };
    let mut scan = Scan::default();
    let mut buf = Buffer([0; 65536]);
    loop {
        // SAFETY: the directory and both buffers remain live for this
        // synchronous call. The byte count describes the full output buffer.
        let count = unsafe {
            libc::getattrlistbulk(
                dir.as_raw_fd(),
                (&raw mut attrs).cast(),
                buf.0.as_mut_ptr().cast(),
                buf.0.len(),
                0,
            )
        };
        if count == 0 {
            return Some(scan);
        }
        if count < 0 {
            return None;
        }
        let mut rest = &buf.0[..];
        for _ in 0..count {
            let length = word(rest, 0)? as usize;
            let (record, next) = rest.split_at_checked(length)?;
            rest = next;
            let (name, details) = unpack(record)?;
            if !keep(name) {
                continue;
            }
            let path = folder.join(name);
            let stamp = match details {
                Some((size, id, modified, changed)) => {
                    mac_stamp(&path, size, id, modified, changed)
                }
                // Directories and some volumes omit data fork length.
                None => entry(&path, &fs::symlink_metadata(&path).ok()?),
            };
            scan.insert(path, stamp, bindings && binding(name));
        }
    }
}

fn word(buf: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(buf.get(at..at + 4)?.try_into().ok()?))
}

type Details = (u64, u64, (i64, i64), (i64, i64));

// getattrlistbulk(2) packs fields on four-byte boundaries, even 64-bit
// values. Check returned bitmaps before relying on any field offset.
fn unpack(record: &[u8]) -> Option<(&str, Option<Details>)> {
    let common = word(record, 4)?;
    if common & libc::ATTR_CMN_NAME == 0 || common & !COMMON != 0 {
        return None;
    }
    // Length, attribute_set_t (five words), then the name attrreference.
    let start = 24usize.checked_add(word(record, 24)? as usize)?;
    if start < 32 {
        return None;
    }
    let end = start.checked_add(word(record, 28)? as usize)?;
    let name = std::str::from_utf8(record.get(start..end)?.strip_suffix(&[0])?).ok()?;
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
        return None;
    }
    if common != COMMON || word(record, 16)? != FILE || word(record, 32)? != 1 {
        return Some((name, None));
    }
    // Regular vnode (VREG), two timespecs, file ID, data fork length.
    if start < 84 {
        return None;
    }
    let long = |at| Some(i64::from_ne_bytes(record.get(at..at + 8)?.try_into().ok()?));
    let modified = (long(36)?, long(44)?);
    let changed = (long(52)?, long(60)?);
    Some((
        name,
        Some((long(76)? as u64, long(68)? as u64, modified, changed)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_matches_ordinary_across_pages_and_replacements() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = |i: usize| root.join(format!("{i:064x}.json"));
        for i in 0..1000 {
            fs::write(path(i), "before").unwrap();
        }
        fs::create_dir(root.join("folder")).unwrap();
        std::os::unix::fs::symlink(path(1), root.join("link")).unwrap();
        fs::write(root.join("é"), "other").unwrap();
        let compare = || {
            let mut scalar = Scan::default();
            scalar.ordinary_folder(root, |_| true, true);
            let bulk = folder(root, |_| true, true).unwrap();
            assert_eq!(scalar, bulk);
            bulk
        };
        let before = compare();
        fs::write(path(2), "second").unwrap();
        fs::rename(path(0), path(1001)).unwrap();
        let after = compare();
        let (mut changed, removed) = after.changed_bindings(&before);
        changed.sort();
        assert!(removed);
        assert_eq!(changed, [path(2), path(1001)]);
    }

    #[test]
    fn malformed_names_cannot_escape_the_record() {
        assert!(unpack(&[0; 31]).is_none());
        let mut bytes = [0; 40];
        bytes[4..8].copy_from_slice(&libc::ATTR_CMN_NAME.to_ne_bytes());
        bytes[24..28].copy_from_slice(&8u32.to_ne_bytes());
        bytes[28..32].copy_from_slice(&4u32.to_ne_bytes());
        bytes[32..35].copy_from_slice(b"../");
        assert!(unpack(&bytes).is_none());
        bytes[24..28].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert!(unpack(&bytes).is_none());
    }
}
