//! An unlinked text vnode can make proc_pidpath fail with ENOENT. Keep the
//! kernel's last paths as positive membership evidence, including the path
//! that vanished. Never infer a replacement path from the command line.
use super::*;

// XNU bsd/sys/proc_info{,_private}.h and bsd/kern/proc_info.c:
// proc_pidregionpathinfo walks regions, proc_pidregionpathinfo2 walks only
// vnode-backed regions. Both return proc_regionwithpathinfo. libc binds
// vnode_info_path but not the leading proc_regioninfo.
const PROC_PIDREGIONPATHINFO: i32 = 8;
const PROC_PIDREGIONPATHINFO2: i32 = 22;
const EXEC: u32 = libc::VM_PROT_EXECUTE as u32;
const READ_EXEC: u32 = libc::VM_PROT_READ as u32 | EXEC;
const MAX_REGIONS: usize = 8192;
const MAX_IMAGES: usize = 512;

#[repr(C)]
struct Region {
    protection: u32,
    max_protection: u32,
    _inheritance: u32,
    _flags: u32,
    offset: u64,
    _accounting: [u32; 14],
    address: u64,
    size: u64,
    file: libc::vnode_info_path,
}
const _: [(); 1272] = [(); size_of::<Region>()];
const _: [(); 96] = [(); std::mem::offset_of!(Region, file)];

fn region(pid: u32, flavor: i32, address: u64) -> io::Result<Option<Region>> {
    let mut value = MaybeUninit::<Region>::uninit();
    clear_errno();
    let used = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            flavor,
            address,
            value.as_mut_ptr().cast(),
            size_of::<Region>() as i32,
        )
    };
    if used == size_of::<Region>() as i32 {
        return Ok(Some(unsafe { value.assume_init() }));
    }
    let error = errno();
    // EINVAL also occurs for a stale vnode in the vnode-only walk. Never
    // accept this terminator as evidence on its own.
    if used == 0 && address != 0 && error.raw_os_error() == Some(libc::EINVAL) {
        return Ok(None);
    }
    Err(failed(error))
}

#[derive(PartialEq, Eq)]
struct Mapping {
    address: u64,
    size: u64,
    offset: u64,
    protection: u32,
    max_protection: u32,
    object: objects::Object,
    links: u16,
    path: PathBuf,
}

fn walk(
    vnodes_only: bool,
    mut read: impl FnMut(u64) -> io::Result<Option<Region>>,
) -> io::Result<Vec<Mapping>> {
    let mut cursor = 0;
    let mut mappings = Vec::new();
    for index in 0..MAX_REGIONS {
        let Some(r) = read(cursor)? else {
            return if mappings.is_empty() {
                Err(limit())
            } else {
                Ok(mappings)
            };
        };
        if r.address < cursor || r.address == 0 || r.size == 0 {
            return Err(limit());
        }
        cursor = r.address.checked_add(r.size).ok_or_else(limit)?;
        let stat = &r.file.vip_vi.vi_stat;
        // A deleted library elsewhere in the process is insufficient. Require
        // a zero-link, executable regular file at the start of the map too.
        if index == 0
            && (r.offset != 0
                || r.protection != READ_EXEC
                || r.max_protection != r.protection
                || stat.vst_nlink != 0
                || stat.vst_mode & 0o111 == 0)
        {
            return Err(limit());
        }
        if r.protection & EXEC == 0 {
            continue;
        }
        let object = vnode_object(&r.file);
        // Anonymous executable memory has no path. Only the full region walk
        // may see this sentinel, and the vnode walk must independently agree.
        if index != 0
            && !vnodes_only
            && object.device == 0
            && object.inode == 0
            && r.file.vip_vi.vi_type == 0
            && stat.vst_mode == 0
            && unsafe { *r.file.vip_path.as_ptr().cast::<u8>() } == 0
        {
            continue;
        }
        if object.device == 0
            || object.inode == 0
            || r.file.vip_vi.vi_type != 1
            || stat.vst_mode & libc::S_IFMT != libc::S_IFREG
            || mappings.len() >= MAX_IMAGES
        {
            return Err(limit());
        }
        let path = vnode_path(&r.file)?;
        if path.as_os_str().len() >= size_of_val(&r.file.vip_path) - 1
            || path.file_name().is_none()
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(limit());
        }
        mappings.push(Mapping {
            address: r.address,
            size: r.size,
            offset: r.offset,
            protection: r.protection,
            max_protection: r.max_protection,
            object,
            links: stat.vst_nlink,
            path,
        });
    }
    Err(limit())
}

pub(super) fn paths(pid: u32, deadline: Instant) -> io::Result<Vec<PathBuf>> {
    let scan = |flavor| {
        walk(flavor == PROC_PIDREGIONPATHINFO2, |address| {
            if Instant::now() >= deadline {
                return Err(limit());
            }
            region(pid, flavor, address)
        })
    };
    let all = scan(PROC_PIDREGIONPATHINFO)?;
    let files = scan(PROC_PIDREGIONPATHINFO2)?;
    if !matches!(image(pid), Err(e) if e.raw_os_error() == Some(libc::ENOENT)) {
        return Err(limit());
    }
    confirmed(all, files)
}

fn confirmed(all: Vec<Mapping>, files: Vec<Mapping>) -> io::Result<Vec<PathBuf>> {
    if all.is_empty() || all != files {
        return Err(limit());
    }
    // The caller brackets both walks with native process birth/exec checks.
    // Count *every* executable mapping, not just a presumed main image.
    Ok(all.into_iter().map(|m| m.path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(address: u64) -> Region {
        let mut r: Region = unsafe { std::mem::zeroed() };
        r.address = address;
        r.size = 4096;
        r.protection = READ_EXEC;
        r.max_protection = READ_EXEC;
        r.file.vip_vi.vi_type = 1;
        r.file.vip_vi.vi_stat.vst_dev = 4;
        r.file.vip_vi.vi_stat.vst_ino = address;
        r.file.vip_vi.vi_stat.vst_mode = libc::S_IFREG | 0o755;
        let name = format!("/checkout/program-{address}");
        unsafe {
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                r.file.vip_path.as_mut_ptr().cast(),
                name.len(),
            );
        }
        r
    }

    fn sample(regions: Vec<Region>, files: bool) -> io::Result<Vec<Mapping>> {
        let mut iter = regions.into_iter();
        walk(files, |_| Ok(iter.next()))
    }

    #[test]
    fn only_a_complete_matching_pair_retains_all_executable_paths() {
        let pair = || vec![text(4096), text(8192)];
        let all = || sample(pair(), false).unwrap();
        let paths = confirmed(all(), sample(pair(), true).unwrap()).unwrap();
        assert_eq!(
            paths,
            [
                PathBuf::from("/checkout/program-4096"),
                PathBuf::from("/checkout/program-8192")
            ]
        );
        assert!(confirmed(all(), sample(vec![text(4096)], true).unwrap()).is_err());
        let mut changed = pair();
        changed[1].file.vip_vi.vi_stat.vst_ino += 1;
        assert!(confirmed(all(), sample(changed, true).unwrap()).is_err());
        let mut anonymous = text(8192);
        anonymous.file = unsafe { std::mem::zeroed() };
        assert!(sample(vec![text(4096), anonymous], true).is_err());
    }

    #[test]
    fn stale_linked_or_unresolved_mappings_cannot_prove_an_unlinked_image() {
        let mut linked = text(4096);
        linked.file.vip_vi.vi_stat.vst_nlink = 1;
        assert!(sample(vec![linked, text(8192)], false).is_err());
        let mut missing = text(8192);
        unsafe { *missing.file.vip_path.as_mut_ptr().cast::<u8>() = 0 };
        assert!(sample(vec![text(4096), missing], false).is_err());
        assert!(sample(vec![text(4096), text(4096)], false).is_err());
        assert!(sample(vec![text(u64::MAX)], false).is_err());
        assert!(sample(vec![], true).is_err());
        assert!(walk(true, |_| Err(io::Error::from_raw_os_error(libc::EPERM))).is_err());
        assert!(walk(true, |cursor| Ok(Some(text(cursor + 4096)))).is_err());
    }
}
