//! Confirm that a discovered loopback server belongs to the verified app.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    },
    Networking::WinSock::{AF_INET, AF_INET6},
};

const MAX_TABLE_BYTES: usize = 1024 * 1024;

fn listeners(family: u16) -> Option<(Vec<u32>, usize)> {
    // DWORD alignment is sufficient for both table headers and row types.
    let mut table = vec![0_u32; 8192 / size_of::<u32>()];
    for _ in 0..2 {
        let mut bytes = u32::try_from(table.len() * size_of::<u32>()).ok()?;
        // SAFETY: Windows receives a writable buffer with its exact byte length.
        let result = unsafe {
            GetExtendedTcpTable(
                table.as_mut_ptr().cast(),
                &mut bytes,
                0,
                u32::from(family),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        let bytes = usize::try_from(bytes).ok()?;
        match result {
            NO_ERROR if (size_of::<u32>()..=table.len() * size_of::<u32>()).contains(&bytes) => {
                return Some((table, bytes));
            }
            ERROR_INSUFFICIENT_BUFFER if bytes <= MAX_TABLE_BYTES => {
                table.resize(bytes.div_ceil(size_of::<u32>()), 0);
            }
            _ => return None,
        }
    }
    None
}

// T and offset must match the owner-PID table layout for the requested family.
unsafe fn check<T>(
    family: u16,
    offset: usize,
    pid: u32,
    matching: impl Fn(&T) -> Option<u32>,
) -> Option<bool> {
    let (table, bytes) = listeners(family)?;
    let count = usize::try_from(table[0]).ok()?;
    if count > bytes.checked_sub(offset)? / size_of::<T>() {
        return None;
    }
    // SAFETY: Windows initialized a correctly aligned table and the row count
    // fits its buffer. The caller supplies the corresponding integer row type.
    let rows = unsafe {
        std::slice::from_raw_parts(table.as_ptr().cast::<u8>().add(offset).cast::<T>(), count)
    };
    let mut owned = false;
    for owner in rows.iter().filter_map(matching) {
        if owner != pid {
            return None;
        }
        owned = true;
    }
    Some(owned)
}

pub(super) fn owns(address: IpAddr, port: u16, pid: u32) -> bool {
    // SAFETY: AF_INET6 returns MIB_TCP6TABLE_OWNER_PID for listener queries.
    let ipv6 = unsafe {
        check(
            AF_INET6,
            std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
            pid,
            |row: &MIB_TCP6ROW_OWNER_PID| {
                let local = Ipv6Addr::from(row.ucLocalAddr);
                let matches = match address {
                    IpAddr::V4(v4) => local.to_ipv4_mapped() == Some(v4),
                    IpAddr::V6(v6) => local == v6,
                };
                (u16::from_be(row.dwLocalPort as u16) == port
                    && (local.is_unspecified() || matches))
                    .then_some(row.dwOwningPid)
            },
        )
    };
    let IpAddr::V4(address) = address else {
        return ipv6 == Some(true);
    };
    // An overlapping IPv6 listener may be dual stack. Refuse any other owner.
    if ipv6.is_none() {
        return false;
    }
    // SAFETY: AF_INET returns MIB_TCPTABLE_OWNER_PID for listener queries.
    let ipv4 = unsafe {
        check(
            AF_INET,
            std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table),
            pid,
            |row: &MIB_TCPROW_OWNER_PID| {
                let local = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                (u16::from_be(row.dwLocalPort as u16) == port
                    && (local.is_unspecified() || local == address))
                    .then_some(row.dwOwningPid)
            },
        )
    };
    ipv4 == Some(true)
}
