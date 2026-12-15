//! Historical Windows Server 2003 / XP `iphlpapi.dll` legacy `*FromStack` and
//! `IsLocalAddress` exports (17 Wine 12 `iphlpapi.spec` / `db/wine12_exports.tsv`
//! rows removed in Vista+ retail `iphlpapi.dll`):
//! - `AllocateAndGetArpEntTableFromStack`
//! - `FlushIpNetTableFromStack`
//! - `GetBestInterfaceFromStack`
//! - `GetBestRouteFromStack`
//! - `GetIcmpStatsFromStack`
//! - `GetIfEntryFromStack`
//! - `GetIfTableFromStack`
//! - `GetIpAddrTableFromStack`
//! - `GetIpForwardTableFromStack`
//! - `GetIpNetTableFromStack`
//! - `GetIpStatsFromStack`
//! - `GetTcpStatsFromStack`
//! - `GetTcpTableFromStack`
//! - `GetUdpStatsFromStack`
//! - `GetUdpTableFromStack`
//! - `IsLocalAddress`
//! - `NhpGetInterfaceIndexFromStack`
//!
//! # Historical Microsoft symbol server binary evidence
//! Verified read-only via PE headers, CodeView RSDS GUID/age matching, PDB
//! `S_PUB32` + `OMAP_FROM_SRC` symbol resolution, and `xcrun llvm-objdump -d`
//! against two historical Microsoft `iphlpapi.dll` + `iphlpapi.pdb` pairs from
//! MSDL (kept in separate scratch directories, never executed or copied):
//! - **Windows Server 2003 SP2** (`5.2.3790.3959`, `srv03_sp2_rtm.070216-1710`):
//!   - PE: `iphlpapi.dll`, MSDL key `45D70A6C1a000`, ImageBase `0x76cf0000`,
//!     SHA-256 `b06bd927f69fb96f0e75387999a66e4ddccbdf52c0bd4240f89b80275d067afb`.
//!   - PDB: `iphlpapi.pdb`, GUID `{0866A81A-177C-4689-96BF-120F8C3E1FCE}` age `2`,
//!     MSDL key `0866A81A177C468996BF120F8C3E1FCE2`,
//!     SHA-256 `4c6e0f38e9d5630376e6aa25473993548912b60b697e88d0ec9e2482625608cf`.
//! - **Windows XP SP3** (`5.1.2600.5512`, `xpsp.080413-0852`):
//!   - PE: `iphlpapi.dll`, MSDL key `4802A0D019000`, ImageBase `0x76d60000`,
//!     SHA-256 `4403503f24fb76ab55d347273319b98bc0955ab3e537fa5ada498b9aed76484a`.
//!   - PDB: `iphlpapi.pdb`, GUID `{9B09F073-003F-4CA4-8F99-80B3C091448F}` age `2`,
//!     MSDL key `9B09F073003F4CA48F9980B3C091448F2`,
//!     SHA-256 `6141dc2daa6f0b4990e554e6e996abca565894bf15d9e56d05f4bbd5f0067215`.
//!
//! # Verified ABI and behavioral contracts (2k3 RVA / XP RVA, identical `@N` in both)
//! - `_IsLocalAddress@4` (`0x00d40d` / `0x00c992`):
//!   `DWORD WINAPI IsLocalAddress(DWORD dwAddr)` (network byte order IPv4).
//!   Enumerates the IP address table; returns `ERROR_SUCCESS` (`0`) if `dwAddr`
//!   is `127.0.0.1` (`0x0100007f`) or matches any local `MIB_IPADDRROW.dwAddr`,
//!   else `ERROR_INVALID_ADDRESS` (`0x1e7` = `487`).
//! - `_AllocateAndGetArpEntTableFromStack@20` (`0x007db7` / `0x005c9c`):
//!   `DWORD WINAPI AllocateAndGetArpEntTableFromStack(PDWORD *ppArpEntTable,
//!    PDWORD pdwNumEntries, HANDLE hHeap, DWORD dwAllocFlags, DWORD dwReAllocFlags)`.
//!   Zeroes `*ppArpEntTable` and `*pdwNumEntries`, allocates an initial
//!   `16 * sizeof(DWORD)` (`0x40`) buffer via `HeapAlloc(hHeap, dwAllocFlags, 64)`,
//!   doubles via `HeapReAlloc(hHeap, dwReAllocFlags, ...)` when > 16 entries,
//!   frees and returns `ERROR_NOT_ENOUGH_MEMORY` (`8`) on allocation failure,
//!   and publishes the `AT_ARP` interface/entity `DWORD` array and count.
//! - `_FlushIpNetTableFromStack@4` (`0x00f01e` / `0x00e598`):
//!   `DWORD WINAPI FlushIpNetTableFromStack(DWORD dwIfIndex)`.
//!   Invoked by `FlushIpNetTable` (`0x00b088`); backed strictly by the guest-local
//!   ARP neighbour overlay (`FlushIpNetTable`) with zero host ARP mutation.
//! - `_GetBestInterfaceFromStack@8` (`0x00490f` / `0x00e8a0`):
//!   `DWORD WINAPI GetBestInterfaceFromStack(IPAddr dwDestAddr, PDWORD pdwBestIfIndex)`.
//!   Invoked by `GetBestInterface` (`0x0048a6`).
//! - `_GetBestRouteFromStack@12` (`0x00e697` / `0x00db87`):
//!   `DWORD WINAPI GetBestRouteFromStack(DWORD dwDestAddr, DWORD dwSourceAddr,
//!    PMIB_IPFORWARDROW pBestRoute)` (56 bytes = `0x38`).
//!   Invoked by `GetBestRoute` (`0x00b1d8`).
//! - `_GetIcmpStatsFromStack@4` (`0x00eca7` / `0x00e221`, 104 bytes = `0x68`),
//!   `_GetIpStatsFromStack@4` (`0x002d68` / `0x002734`, 92 bytes = `0x5c`),
//!   `_GetTcpStatsFromStack@4` (`0x00eebb` / `0x00e435`, 60 bytes = `0x3c`),
//!   `_GetUdpStatsFromStack@4` (`0x00edb1` / `0x00e32b`, 20 bytes = `0x14`):
//!   Single-pointer `PMIB_*` IPv4 stack statistics queries invoked by
//!   `Get{Icmp,Ip,Tcp,Udp}Statistics`.
//! - `_GetIfEntryFromStack@12` (`0x00312a` / `0x003b08`):
//!   `DWORD WINAPI GetIfEntryFromStack(PMIB_IFROW pIfRow, DWORD dwAdapterIndex,
//!    BOOL bForceUpdate)`. Uses explicit `dwAdapterIndex` (not `pIfRow->dwIndex`),
//!   returns `ERROR_INVALID_PARAMETER` (`87`) for NULL/unwritable `pIfRow` and
//!   `ERROR_INVALID_DATA` (`0xd` = `13`) when `dwAdapterIndex` is unknown.
//! - `_GetIfTableFromStack@16` (`0x0031be` / `0x00505d`):
//!   `DWORD WINAPI GetIfTableFromStack(PMIB_IFTABLE pIfTable, DWORD dwSize,
//!    BOOL bOrder, BOOL bForceUpdate)` (`dwSize` by value). Writes up to
//!   `(dwSize - 4) / 0x35c` rows, sorts written rows by `dwIndex` when `bOrder`
//!   is non-zero, writes `dwNumEntries`, and returns `ERROR_MORE_DATA` (`0xea` =
//!   `234`) when truncated or `ERROR_SUCCESS` (`0`) when complete.
//! - `_GetIpForwardTableFromStack@12` (`0x00651e` / `0x007131`):
//!   `DWORD WINAPI GetIpForwardTableFromStack(PMIB_IPFORWARDTABLE pTable,
//!    DWORD dwSize, BOOL bOrder)` (`dwSize` by value). Writes up to
//!   `(dwSize - 4) / 0x38` rows, sorts written rows by `(dest, proto, next_hop)`
//!   when `bOrder` is non-zero, writes `dwNumEntries`, and returns
//!   `ERROR_MORE_DATA` (`234`) on truncation or `ERROR_SUCCESS` (`0`).
//! - `_GetIpNetTableFromStack@16` (`0x00e9fc` / `0x00dee7`):
//!   `DWORD WINAPI GetIpNetTableFromStack(PMIB_IPNETTABLE pTable, DWORD dwSize,
//!    BOOL bOrder, BOOL bForceUpdate)` (`dwSize` by value). Returns
//!   `ERROR_SUCCESS` (`0`) with `dwNumEntries == 0` when empty (unlike public
//!   `GetIpNetTable`'s `ERROR_NO_DATA`); writes up to `(dwSize - 4) / 0x18`
//!   rows, sorts written rows by `(dwIndex, dwAddr)` when `bOrder` is non-zero,
//!   and returns `ERROR_MORE_DATA` (`234`) when truncated.
//! - `_GetIpAddrTableFromStack@12` (`0x004a4f` / `0x003a6e`, stride `0x18`),
//!   `_GetTcpTableFromStack@12` (`0x00e826` / `0x00dd16`, stride `0x14`),
//!   `_GetUdpTableFromStack@12` (`0x00e959` / `0x00de44`, stride `0x8`):
//!   `DWORD WINAPI Get*TableFromStack(PMIB_*TABLE pTable, DWORD dwSize,
//!    BOOL bOrder)` (`dwSize` by value). Whole-table `TCPQueryInformationEx`
//!   queries: return `ERROR_MORE_DATA` (`234`) without modifying `pTable` when
//!   `dwSize < 4 + count * stride`, else write `dwNumEntries` + rows (sorted
//!   when `bOrder` is non-zero) and return `ERROR_SUCCESS` (`0`).
//! - `_NhpGetInterfaceIndexFromStack@8` (`0x00e77a` / `0x00dc6a`):
//!   `DWORD WINAPI NhpGetInterfaceIndexFromStack(PCWSTR pwszName, PDWORD pdwIndex)`.
//!   Rejects `wcslen(pwszName) * 2 + 6 > 0x3fc` (> 507 WCHARs) with
//!   `ERROR_INVALID_PARAMETER` (`87`) without touching `*pdwIndex`; resolves
//!   `\DEVICE\TCPIP_{GUID}` (case-insensitive) against live local interfaces.
//!
//! # Safety and scope boundaries
//! - Strictly local guest IP Helper producers; never mutates host interfaces,
//!   routing tables, or ARP caches, and never opens network services.
//! - All guest pointers and lengths are checked via `inaccessible()` before
//!   accessing guest memory, and all reads/writes are unaligned-safe.

use super::{
    find_interface, parse_interface_guid, proxy655, query_host_ipv4_routes,
    try_enumerate_host_interfaces, wide_input, write_if_row, write_ipv4_route, FlushIpNetTable,
    GetBestInterface, GetBestRoute, GetIcmpStatistics, GetIpAddrTable, GetIpNetTable,
    GetIpStatistics, GetTcpStatistics, GetTcpTable, GetUdpStatistics, GetUdpTable, HostInterface,
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NO_DATA, ERROR_SUCCESS,
    MIB_IFROW_SIZE, MIB_IPADDRROW_SIZE, MIB_IPFORWARDROW_SIZE, MIB_IPNETROW_SIZE, MIB_IPSTATS_SIZE,
    MIB_TCPROW_SIZE, MIB_TCPSTATS_SIZE, MIB_UDPROW_SIZE, MIB_UDPSTATS_SIZE,
};
use crate::kernel32::memory::{inaccessible, HeapAlloc, HeapFree, HeapReAlloc};
use crate::types::err::{
    ERROR_INVALID_ADDRESS, ERROR_INVALID_DATA, ERROR_MORE_DATA, ERROR_NOT_ENOUGH_MEMORY,
};
use crate::types::{BOOL, FALSE, HANDLE};
use std::collections::BTreeSet;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};

// Server 2003 SP2 `0x76cfecff` (`mov dword ptr [ebp - 0x4], 0x68`): `sizeof(MIB_ICMP)`.
const MIB_ICMP_SIZE: usize = 0x68;
// Server 2003 SP2 `0x76cf7de4`/`0x76cf7de9`: initial `16 * sizeof(DWORD) = 0x40` bytes.
const ARP_ENT_INITIAL_CAP: usize = 16;
// Server 2003 SP2 `0x76cfe7a7..0x76cfe7ab`: `wcslen(name) * 2 + 6 <= 0x3fc` -> max 507 WCHARs.
const NHP_IF_NAME_MAX_CHARS: usize = 507;
const MAX_SNAPSHOT_RETRIES: usize = 4;

const _: () = assert!(MIB_IFROW_SIZE == 0x35c);
const _: () = assert!(MIB_IPADDRROW_SIZE == 0x18);
const _: () = assert!(MIB_IPFORWARDROW_SIZE == 0x38);
const _: () = assert!(MIB_IPNETROW_SIZE == 0x18);
const _: () = assert!(MIB_TCPROW_SIZE == 0x14);
const _: () = assert!(MIB_UDPROW_SIZE == 0x8);
const _: () = assert!(MIB_ICMP_SIZE == 0x68);
const _: () = assert!(MIB_IPSTATS_SIZE == 0x5c);
const _: () = assert!(MIB_TCPSTATS_SIZE == 0x3c);
const _: () = assert!(MIB_UDPSTATS_SIZE == 0x14);

fn check_writable(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, true).is_none()
}

fn check_table_buffer(table: *mut u8, size: u32) -> Result<usize, u32> {
    if !check_writable(table, (size as usize).max(1)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if size < 4 {
        return Err(ERROR_MORE_DATA);
    }
    Ok(size as usize)
}

unsafe fn query_table_snapshot(
    order: BOOL,
    mut query: impl FnMut(*mut u8, *mut u32, BOOL) -> u32,
) -> Result<Vec<u8>, u32> {
    let mut needed = 0u32;
    let probe = query(null_mut(), &mut needed, order);
    if probe == ERROR_NO_DATA {
        return Ok(vec![0u8; 4]);
    }
    if probe != ERROR_INSUFFICIENT_BUFFER {
        return Err(probe);
    }
    for _ in 0..MAX_SNAPSHOT_RETRIES {
        let alloc = (needed as usize).max(4);
        if alloc > 64 * 1024 * 1024 {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut buf = vec![0u8; alloc];
        let mut sz = alloc as u32;
        match query(buf.as_mut_ptr(), &mut sz, order) {
            ERROR_SUCCESS => return Ok(buf),
            ERROR_NO_DATA => return Ok(vec![0u8; 4]),
            ERROR_INSUFFICIENT_BUFFER => needed = sz,
            other => return Err(other),
        }
    }
    Err(ERROR_MORE_DATA)
}

unsafe fn copy_whole_table_from_stack(
    table: *mut u8,
    size: u32,
    order: BOOL,
    row_size: usize,
    query: impl FnMut(*mut u8, *mut u32, BOOL) -> u32,
) -> u32 {
    let avail = match check_table_buffer(table, size) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let snap = match query_table_snapshot(order, query) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if snap.len() < 4 {
        return ERROR_MORE_DATA;
    }
    let count = u32::from_le_bytes([snap[0], snap[1], snap[2], snap[3]]) as usize;
    let Some(needed) = count.checked_mul(row_size).and_then(|n| n.checked_add(4)) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    if needed > snap.len() || avail < needed {
        return ERROR_MORE_DATA;
    }
    copy_nonoverlapping(snap.as_ptr(), table, needed);
    ERROR_SUCCESS
}

unsafe fn allocate_arp_ent_entries(
    table: *mut *mut u32,
    count: *mut u32,
    heap: HANDLE,
    alloc_flags: u32,
    realloc_flags: u32,
    entries: &[u32],
) -> u32 {
    if !check_writable(table.cast::<u8>(), size_of::<*mut u32>())
        || !check_writable(count.cast::<u8>(), size_of::<u32>())
        || ((table as usize) < (count as usize).saturating_add(4)
            && (count as usize) < (table as usize).saturating_add(size_of::<*mut u32>()))
        || heap.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }

    // Server 2003 SP2 `0x76cf7dca..0x76cf7dcc`: clear outputs before allocating.
    table.write_unaligned(null_mut());
    count.write_unaligned(0);

    let mut cap = ARP_ENT_INITIAL_CAP;
    let mut buf = HeapAlloc(heap, alloc_flags, cap * size_of::<u32>());
    if buf.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    while cap < entries.len() {
        let Some(next_cap) = cap.checked_mul(2) else {
            HeapFree(heap, 0, buf);
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next_bytes) = next_cap.checked_mul(size_of::<u32>()) else {
            HeapFree(heap, 0, buf);
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let next = HeapReAlloc(heap, realloc_flags, buf, next_bytes);
        if next.is_null() {
            HeapFree(heap, 0, buf);
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        buf = next;
        cap = next_cap;
    }

    for (i, &val) in entries.iter().enumerate() {
        buf.cast::<u32>().add(i).write_unaligned(val);
    }
    table.write_unaligned(buf.cast::<u32>());
    count.write_unaligned(entries.len() as u32);
    ERROR_SUCCESS
}

fn collect_arp_entity_indices_from(ifaces: &[HostInterface]) -> Vec<u32> {
    // Reconciled with wsock32!WsControl ENTITY_LIST_ID and proxy655::is_at_interface:
    // list eligible non-loopback IPv4 interfaces only (never loopback, even when
    // loopback has guest ARP entries), deduplicated by full LUID and index.
    let mut seen_luids = BTreeSet::new();
    let mut seen_indices = BTreeSet::new();
    let mut indices = Vec::new();
    for iface in ifaces {
        if proxy655::is_at_interface(iface)
            && seen_luids.insert(iface.luid())
            && seen_indices.insert(iface.index)
        {
            indices.push(iface.index);
        }
    }
    indices
}

fn collect_arp_entity_indices() -> Result<Vec<u32>, u32> {
    let ifaces = try_enumerate_host_interfaces()?;
    Ok(collect_arp_entity_indices_from(&ifaces))
}

unsafe fn write_partial_ip_net_table(
    table: *mut u8,
    avail: usize,
    order: BOOL,
    snap: &[u8],
) -> u32 {
    let total = if snap.len() >= 4 {
        let declared = u32::from_le_bytes([snap[0], snap[1], snap[2], snap[3]]) as usize;
        declared.min((snap.len() - 4) / MIB_IPNETROW_SIZE)
    } else {
        0
    };
    let max_rows = (avail - 4) / MIB_IPNETROW_SIZE;
    let written = total.min(max_rows);
    let truncated = total > max_rows;

    let mut rows: Vec<[u8; MIB_IPNETROW_SIZE]> = Vec::with_capacity(written);
    for i in 0..written {
        let off = 4 + i * MIB_IPNETROW_SIZE;
        let mut row = [0u8; MIB_IPNETROW_SIZE];
        row.copy_from_slice(&snap[off..off + MIB_IPNETROW_SIZE]);
        rows.push(row);
    }

    // Server 2003 SP2 `_CompareIpNetRow` (`0x76cfa4b1`): sort written rows by
    // `(dwIndex, dwAddr network bytes)` when `bOrder != FALSE`.
    if order != FALSE && rows.len() > 1 {
        rows.sort_by_key(|row| {
            let idx = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
            let addr = [row[16], row[17], row[18], row[19]];
            (idx, addr)
        });
    }

    table.cast::<u32>().write_unaligned(written as u32);
    for (i, row) in rows.iter().enumerate() {
        copy_nonoverlapping(
            row.as_ptr(),
            table.add(4 + i * MIB_IPNETROW_SIZE),
            MIB_IPNETROW_SIZE,
        );
    }

    if truncated {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn IsLocalAddress(addr: u32) -> u32 {
    let ifaces = match try_enumerate_host_interfaces() {
        Ok(ifaces) => ifaces,
        Err(e) => return e,
    };
    let target = addr.to_ne_bytes();
    // Server 2003 SP2 `0x76cfd432` (`cmp edi, 0x100007f`): 127.0.0.1 is always local.
    if target == [127, 0, 0, 1] {
        return ERROR_SUCCESS;
    }
    for iface in &ifaces {
        if iface.ipv4.iter().any(|ip| ip.addr == target) {
            return ERROR_SUCCESS;
        }
    }
    ERROR_INVALID_ADDRESS
}

pub unsafe extern "win64" fn AllocateAndGetArpEntTableFromStack(
    table: *mut *mut u32,
    count: *mut u32,
    heap: HANDLE,
    alloc_flags: u32,
    realloc_flags: u32,
) -> u32 {
    if !check_writable(table.cast::<u8>(), size_of::<*mut u32>())
        || !check_writable(count.cast::<u8>(), size_of::<u32>())
        || heap.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let entries = match collect_arp_entity_indices() {
        Ok(entries) => entries,
        Err(e) => return e,
    };
    allocate_arp_ent_entries(table, count, heap, alloc_flags, realloc_flags, &entries)
}

pub extern "win64" fn FlushIpNetTableFromStack(if_index: u32) -> u32 {
    FlushIpNetTable(if_index)
}

pub unsafe extern "win64" fn GetBestInterfaceFromStack(
    dest_addr: u32,
    best_if_index: *mut u32,
) -> u32 {
    if !check_writable(best_if_index.cast::<u8>(), size_of::<u32>()) {
        return ERROR_INVALID_PARAMETER;
    }
    GetBestInterface(dest_addr, best_if_index)
}

pub unsafe extern "win64" fn GetBestRouteFromStack(
    dest_addr: u32,
    source_addr: u32,
    best_route: *mut u8,
) -> u32 {
    if !check_writable(best_route, MIB_IPFORWARDROW_SIZE) {
        return ERROR_INVALID_PARAMETER;
    }
    GetBestRoute(dest_addr, source_addr, best_route)
}

pub unsafe extern "win64" fn GetIcmpStatsFromStack(stats: *mut u8) -> u32 {
    if !check_writable(stats, MIB_ICMP_SIZE) {
        return ERROR_INVALID_PARAMETER;
    }
    GetIcmpStatistics(stats)
}

pub unsafe extern "win64" fn GetIpStatsFromStack(stats: *mut u8) -> u32 {
    if !check_writable(stats, MIB_IPSTATS_SIZE) {
        return ERROR_INVALID_PARAMETER;
    }
    GetIpStatistics(stats)
}

pub unsafe extern "win64" fn GetTcpStatsFromStack(stats: *mut u8) -> u32 {
    if !check_writable(stats, MIB_TCPSTATS_SIZE) {
        return ERROR_INVALID_PARAMETER;
    }
    GetTcpStatistics(stats)
}

pub unsafe extern "win64" fn GetUdpStatsFromStack(stats: *mut u8) -> u32 {
    if !check_writable(stats, MIB_UDPSTATS_SIZE) {
        return ERROR_INVALID_PARAMETER;
    }
    GetUdpStatistics(stats)
}

pub unsafe extern "win64" fn GetIfEntryFromStack(
    row: *mut u8,
    adapter_index: u32,
    _force_update: BOOL,
) -> u32 {
    if !check_writable(row, MIB_IFROW_SIZE) {
        return ERROR_INVALID_PARAMETER;
    }
    // Server 2003 SP2 `0x76cf317d..0x76cf902e`: unknown adapter index returns
    // `ERROR_INVALID_DATA` (`0xd` = 13).
    let iface = match find_interface(|iface| iface.index == adapter_index, ERROR_INVALID_DATA) {
        Ok(iface) => iface,
        Err(e) => return e,
    };
    write_if_row(row, &iface);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetIfTableFromStack(
    table: *mut u8,
    size: u32,
    order: BOOL,
    _force_update: BOOL,
) -> u32 {
    let avail = match check_table_buffer(table, size) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut ifaces = match try_enumerate_host_interfaces() {
        Ok(ifaces) => ifaces,
        Err(e) => return e,
    };
    let max_rows = (avail - 4) / MIB_IFROW_SIZE;
    let written = ifaces.len().min(max_rows);
    let truncated = ifaces.len() > max_rows;
    let slice = &mut ifaces[..written];
    if order != FALSE {
        slice.sort_by_key(|iface| iface.index);
    }
    table.cast::<u32>().write_unaligned(written as u32);
    for (idx, iface) in slice.iter().enumerate() {
        write_if_row(table.add(4 + idx * MIB_IFROW_SIZE), iface);
    }
    if truncated {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn GetIpAddrTableFromStack(
    table: *mut u8,
    size: u32,
    order: BOOL,
) -> u32 {
    copy_whole_table_from_stack(table, size, order, MIB_IPADDRROW_SIZE, |b, s, o| {
        GetIpAddrTable(b, s, o)
    })
}

pub unsafe extern "win64" fn GetIpForwardTableFromStack(
    table: *mut u8,
    size: u32,
    order: BOOL,
) -> u32 {
    let avail = match check_table_buffer(table, size) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let ifaces = match try_enumerate_host_interfaces() {
        Ok(ifaces) => ifaces,
        Err(e) => return e,
    };
    let mut routes = match query_host_ipv4_routes(&ifaces) {
        Ok(routes) => routes,
        Err(e) => return e,
    };
    let max_rows = (avail - 4) / MIB_IPFORWARDROW_SIZE;
    let written = routes.len().min(max_rows);
    let truncated = routes.len() > max_rows;
    let slice = &mut routes[..written];
    if order != FALSE {
        slice.sort_by_key(|r| {
            (
                u32::from_be_bytes(r.dest),
                r.proto,
                u32::from_be_bytes(r.next_hop),
            )
        });
    }
    table.cast::<u32>().write_unaligned(written as u32);
    for (idx, route) in slice.iter().enumerate() {
        write_ipv4_route(table.add(4 + idx * MIB_IPFORWARDROW_SIZE), route);
    }
    if truncated {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn GetIpNetTableFromStack(
    table: *mut u8,
    size: u32,
    order: BOOL,
    _force_update: BOOL,
) -> u32 {
    let avail = match check_table_buffer(table, size) {
        Ok(n) => n,
        Err(e) => return e,
    };
    // Query unsorted first so partial-fill copies the stack prefix and then
    // sorts only the written rows when `order != FALSE`, matching 2k3 `0x76cfeb24`.
    let snap = match query_table_snapshot(FALSE, |b, s, o| GetIpNetTable(b, s, o)) {
        Ok(v) => v,
        Err(e) => return e,
    };
    write_partial_ip_net_table(table, avail, order, &snap)
}

pub unsafe extern "win64" fn GetTcpTableFromStack(
    table: *mut u8,
    size: u32,
    order: BOOL,
) -> u32 {
    copy_whole_table_from_stack(table, size, order, MIB_TCPROW_SIZE, |b, s, o| {
        GetTcpTable(b, s, o)
    })
}

pub unsafe extern "win64" fn GetUdpTableFromStack(
    table: *mut u8,
    size: u32,
    order: BOOL,
) -> u32 {
    copy_whole_table_from_stack(table, size, order, MIB_UDPROW_SIZE, |b, s, o| {
        GetUdpTable(b, s, o)
    })
}

pub unsafe extern "win64" fn NhpGetInterfaceIndexFromStack(
    name: *const u16,
    index: *mut u32,
) -> u32 {
    if name.is_null() || !check_writable(index.cast::<u8>(), size_of::<u32>()) {
        return ERROR_INVALID_PARAMETER;
    }
    // `wide_input` limit counts units including the required NUL terminator.
    let Some(text) = wide_input(name, NHP_IF_NAME_MAX_CHARS + 1) else {
        return ERROR_INVALID_PARAMETER;
    };
    let parsed_guid = text
        .split_once('_')
        .filter(|(dev, _)| dev.eq_ignore_ascii_case(r"\DEVICE\TCPIP"))
        .and_then(|(_, id)| parse_interface_guid(id));
    let Some(guid) = parsed_guid else {
        index.write_unaligned(0);
        return ERROR_INVALID_PARAMETER;
    };
    match find_interface(|iface| iface.guid() == guid, ERROR_INVALID_PARAMETER) {
        Ok(iface) => {
            index.write_unaligned(iface.index);
            ERROR_SUCCESS
        }
        Err(e) => {
            index.write_unaligned(0);
            e
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapCreate, HeapDestroy, HeapSize, VirtualAlloc, VirtualFree,
        VirtualProtect,
    };
    use crate::types::err::ERROR_ACCESS_DENIED;
    use crate::types::TRUE;

    const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
    const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x0000_0010;
    const MEM_COMMIT_RESERVE: u32 = 0x0000_3000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    #[test]
    fn is_local_address_matches_loopback_local_ips_and_rejects_remote() {
        unsafe {
            assert_eq!(
                IsLocalAddress(u32::from_ne_bytes([127, 0, 0, 1])),
                ERROR_SUCCESS
            );
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            for iface in &ifaces {
                for v4 in &iface.ipv4 {
                    assert_eq!(
                        IsLocalAddress(u32::from_ne_bytes(v4.addr)),
                        ERROR_SUCCESS
                    );
                }
            }
            // RFC 5737 TEST-NET-2 and unspecified/broadcast addresses are not local.
            assert_eq!(
                IsLocalAddress(u32::from_ne_bytes([198, 51, 100, 250])),
                ERROR_INVALID_ADDRESS
            );
            assert_eq!(IsLocalAddress(0), ERROR_INVALID_ADDRESS);
            assert_eq!(IsLocalAddress(u32::MAX), ERROR_INVALID_ADDRESS);
        }
    }

    #[test]
    fn allocate_arp_ent_entries_handles_initial_growth_unaligned_and_failures() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());

            // 1. Zero entries still allocates the initial 64-byte block and publishes 0.
            let mut raw_ptr = [0xa5u8; size_of::<*mut u32>() + 2];
            let mut raw_cnt = [0x5au8; size_of::<u32>() + 2];
            let slot_ptr = raw_ptr.as_mut_ptr().add(1).cast::<*mut u32>();
            let slot_cnt = raw_cnt.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                allocate_arp_ent_entries(slot_ptr, slot_cnt, heap, HEAP_ZERO_MEMORY, 0, &[]),
                ERROR_SUCCESS
            );
            assert_eq!((raw_ptr[0], raw_ptr[size_of::<*mut u32>() + 1]), (0xa5, 0xa5));
            assert_eq!((raw_cnt[0], raw_cnt[size_of::<u32>() + 1]), (0x5a, 0x5a));
            let buf0 = slot_ptr.read_unaligned();
            assert!(!buf0.is_null());
            assert_eq!(slot_cnt.read_unaligned(), 0);
            assert_eq!(HeapSize(heap, 0, buf0.cast()), 64);
            assert_eq!(HeapFree(heap, 0, buf0.cast()), TRUE);

            // 2. >16 entries triggers HeapReAlloc doubling (64 -> 128 bytes).
            let many: Vec<u32> = (100..120).collect();
            assert_eq!(
                allocate_arp_ent_entries(
                    slot_ptr,
                    slot_cnt,
                    heap,
                    HEAP_ZERO_MEMORY,
                    HEAP_ZERO_MEMORY,
                    &many,
                ),
                ERROR_SUCCESS
            );
            let buf_many = slot_ptr.read_unaligned();
            assert!(!buf_many.is_null());
            assert_eq!(slot_cnt.read_unaligned(), 20);
            assert_eq!(HeapSize(heap, 0, buf_many.cast()), 128);
            for (i, &expected) in many.iter().enumerate() {
                assert_eq!(buf_many.add(i).read_unaligned(), expected);
            }
            assert_eq!(HeapFree(heap, 0, buf_many.cast()), TRUE);

            // 3. ReAlloc failure with HEAP_REALLOC_IN_PLACE_ONLY frees initial block without leak.
            let fixed = HeapCreate(0, 4096, 4096);
            assert!(!fixed.is_null());
            let mut out_ptr = 0x1234usize as *mut u32;
            let mut out_cnt = 99u32;
            assert_eq!(
                allocate_arp_ent_entries(
                    &mut out_ptr,
                    &mut out_cnt,
                    fixed,
                    0,
                    HEAP_REALLOC_IN_PLACE_ONLY,
                    &many,
                ),
                ERROR_NOT_ENOUGH_MEMORY
            );
            assert!(out_ptr.is_null());
            assert_eq!(out_cnt, 0);
            let probe = HeapAlloc(fixed, 0, 60_000);
            assert!(!probe.is_null());
            assert_eq!(HeapFree(fixed, 0, probe), TRUE);
            assert_eq!(HeapDestroy(fixed), TRUE);

            // 4. Live export succeeds and returns valid DWORD array on private heap.
            let mut live_ptr = null_mut();
            let mut live_cnt = 0u32;
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(
                    &mut live_ptr,
                    &mut live_cnt,
                    heap,
                    HEAP_ZERO_MEMORY,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert!(!live_ptr.is_null());
            assert!(HeapSize(heap, 0, live_ptr.cast()) >= (live_cnt as usize * 4).max(64));
            assert_eq!(HeapFree(heap, 0, live_ptr.cast()), TRUE);

            // 5. Negative checks: NULL, unmapped, read-only outputs, NULL/invalid heap.
            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(null_mut(), &mut live_cnt, heap, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(&mut live_ptr, null_mut(), heap, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(page.cast(), &mut live_cnt, heap, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(&mut live_ptr, page.cast(), heap, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(&mut live_ptr, &mut live_cnt, null_mut(), 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(
                    &mut live_ptr,
                    &mut live_cnt,
                    0x1234usize as HANDLE,
                    0,
                    0,
                ),
                ERROR_NOT_ENOUGH_MEMORY
            );
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn get_if_entry_and_table_from_stack_support_unaligned_and_partial_fill() {
        unsafe {
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            assert!(!ifaces.is_empty());
            let target = &ifaces[0];

            // GetIfEntryFromStack uses explicit adapter_index, ignoring garbage in row->dwIndex.
            let mut raw_row = [0xeeu8; MIB_IFROW_SIZE + 2];
            let row = raw_row.as_mut_ptr().add(1);
            row.add(0x200).cast::<u32>().write_unaligned(0xdead_beef);
            assert_eq!(
                GetIfEntryFromStack(row, target.index, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!((raw_row[0], raw_row[MIB_IFROW_SIZE + 1]), (0xee, 0xee));
            assert_eq!(row.add(0x200).cast::<u32>().read_unaligned(), target.index);
            assert_eq!(row.add(0x204).cast::<u32>().read_unaligned(), target.if_type);

            assert_eq!(GetIfEntryFromStack(null_mut(), target.index, FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIfEntryFromStack(0x1000usize as *mut u8, target.index, FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIfEntryFromStack(row, 0, FALSE), ERROR_INVALID_DATA);
            assert_eq!(GetIfEntryFromStack(row, 0x00ff_ffff, TRUE), ERROR_INVALID_DATA);

            // GetIfTableFromStack full unaligned buffer (sorted).
            let full_len = 4 + ifaces.len() * MIB_IFROW_SIZE;
            let mut full_raw = vec![0x77u8; full_len + 2];
            let full_buf = full_raw.as_mut_ptr().add(1);
            assert_eq!(
                GetIfTableFromStack(full_buf, full_len as u32, TRUE, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!((full_raw[0], full_raw[full_len + 1]), (0x77, 0x77));
            let count = full_buf.cast::<u32>().read_unaligned() as usize;
            assert_eq!(count, ifaces.len());
            for i in 1..count {
                let prev = full_buf
                    .add(4 + (i - 1) * MIB_IFROW_SIZE + 0x200)
                    .cast::<u32>()
                    .read_unaligned();
                let cur = full_buf
                    .add(4 + i * MIB_IFROW_SIZE + 0x200)
                    .cast::<u32>()
                    .read_unaligned();
                assert!(cur >= prev);
            }

            // Header-only buffer (4 bytes) -> ERROR_MORE_DATA with dwNumEntries == 0.
            let mut tiny = [0x33u8; 6];
            assert_eq!(
                GetIfTableFromStack(tiny.as_mut_ptr().add(1), 4, TRUE, FALSE),
                ERROR_MORE_DATA
            );
            assert_eq!((tiny[0], tiny[5]), (0x33, 0x33));
            assert_eq!(tiny.as_ptr().add(1).cast::<u32>().read_unaligned(), 0);

            // Sub-header size (< 4) -> ERROR_MORE_DATA without modifying buffer.
            let mut sub = [0x99u8; 4];
            assert_eq!(GetIfTableFromStack(sub.as_mut_ptr(), 3, FALSE, FALSE), ERROR_MORE_DATA);
            assert_eq!(sub, [0x99; 4]);
            assert_eq!(GetIfTableFromStack(null_mut(), 64, FALSE, FALSE), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn ip_addr_forward_net_tcp_udp_tables_from_stack_honor_contracts() {
        unsafe {
            // 1. GetIpAddrTableFromStack: matches GetIpAddrTable, rejects short buffer with ERROR_MORE_DATA.
            let mut needed = 0u32;
            assert_eq!(
                GetIpAddrTable(null_mut(), &mut needed, TRUE),
                ERROR_INSUFFICIENT_BUFFER
            );
            let mut raw = vec![0x44u8; needed as usize + 2];
            assert_eq!(
                GetIpAddrTableFromStack(raw.as_mut_ptr().add(1), needed - 1, TRUE),
                ERROR_MORE_DATA
            );
            assert!(raw.iter().all(|&b| b == 0x44));
            assert_eq!(
                GetIpAddrTableFromStack(raw.as_mut_ptr().add(1), needed, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!((raw[0], raw[needed as usize + 1]), (0x44, 0x44));
            assert!(raw.as_ptr().add(1).cast::<u32>().read_unaligned() >= 1);

            // 2. GetIpForwardTableFromStack: full sorted buffer + partial 4-byte truncation.
            let mut fwd_needed = 0u32;
            assert_eq!(
                super::super::GetIpForwardTable(null_mut(), &mut fwd_needed, TRUE),
                ERROR_INSUFFICIENT_BUFFER
            );
            let mut fwd_raw = vec![0x66u8; fwd_needed as usize + 2];
            assert_eq!(
                GetIpForwardTableFromStack(fwd_raw.as_mut_ptr().add(1), fwd_needed, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!((fwd_raw[0], fwd_raw[fwd_needed as usize + 1]), (0x66, 0x66));
            let fwd_cnt = fwd_raw.as_ptr().add(1).cast::<u32>().read_unaligned();
            assert!(fwd_cnt >= 1);
            let mut fwd_tiny = [0x22u8; 6];
            assert_eq!(
                GetIpForwardTableFromStack(fwd_tiny.as_mut_ptr().add(1), 4, TRUE),
                ERROR_MORE_DATA
            );
            assert_eq!(fwd_tiny.as_ptr().add(1).cast::<u32>().read_unaligned(), 0);
            assert_eq!((fwd_tiny[0], fwd_tiny[5]), (0x22, 0x22));

            // 3. GetIpNetTableFromStack partial-fill & sorting helper test with 3 synthetic rows.
            let mut snap = vec![0u8; 4 + 3 * MIB_IPNETROW_SIZE];
            snap[0..4].copy_from_slice(&3u32.to_le_bytes());
            // Row 0: index 5, IP 10.0.0.2
            snap[4..8].copy_from_slice(&5u32.to_le_bytes());
            snap[4 + 16..4 + 20].copy_from_slice(&[10, 0, 0, 2]);
            // Row 1: index 2, IP 10.0.0.9
            snap[4 + 24..4 + 28].copy_from_slice(&2u32.to_le_bytes());
            snap[4 + 24 + 16..4 + 24 + 20].copy_from_slice(&[10, 0, 0, 9]);
            // Row 2: index 1, IP 10.0.0.1
            snap[4 + 48..4 + 52].copy_from_slice(&1u32.to_le_bytes());
            snap[4 + 48 + 16..4 + 48 + 20].copy_from_slice(&[10, 0, 0, 1]);

            let partial_len = 4 + 2 * MIB_IPNETROW_SIZE;
            let mut part = vec![0x88u8; partial_len + 2];
            assert_eq!(
                write_partial_ip_net_table(part.as_mut_ptr().add(1), partial_len, TRUE, &snap),
                ERROR_MORE_DATA
            );
            assert_eq!((part[0], part[partial_len + 1]), (0x88, 0x88));
            assert_eq!(part.as_ptr().add(1).cast::<u32>().read_unaligned(), 2);
            // Prefix [row0(idx 5), row1(idx 2)] sorted ascending -> idx 2 then idx 5.
            assert_eq!(part.as_ptr().add(5).cast::<u32>().read_unaligned(), 2);
            assert_eq!(part.as_ptr().add(5 + 24).cast::<u32>().read_unaligned(), 5);

            // Live GetIpNetTableFromStack succeeds even when neighbour table is empty.
            let mut net_probe = 0u32;
            let _ = GetIpNetTable(null_mut(), &mut net_probe, TRUE);
            let net_len = (net_probe as usize).max(4);
            let mut net_buf = vec![0xbbu8; net_len + 2];
            assert_eq!(
                GetIpNetTableFromStack(net_buf.as_mut_ptr().add(1), net_len as u32, TRUE, FALSE),
                ERROR_SUCCESS
            );
            assert_eq!((net_buf[0], net_buf[net_len + 1]), (0xbb, 0xbb));

            // 4. GetTcpTableFromStack & GetUdpTableFromStack: live queries + whole-table truncation helper.
            let mut tcp_needed = 0u32;
            let _ = GetTcpTable(null_mut(), &mut tcp_needed, TRUE);
            let tcp_len = (tcp_needed as usize).max(4);
            let mut tcp_buf = vec![0xccu8; tcp_len + 2];
            assert_eq!(
                GetTcpTableFromStack(tcp_buf.as_mut_ptr().add(1), tcp_len as u32, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!((tcp_buf[0], tcp_buf[tcp_len + 1]), (0xcc, 0xcc));

            let mut udp_needed = 0u32;
            let _ = GetUdpTable(null_mut(), &mut udp_needed, TRUE);
            let udp_len = (udp_needed as usize).max(4);
            let mut udp_buf = vec![0xddu8; udp_len + 2];
            assert_eq!(
                GetUdpTableFromStack(udp_buf.as_mut_ptr().add(1), udp_len as u32, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!((udp_buf[0], udp_buf[udp_len + 1]), (0xdd, 0xdd));

            // Synthetic whole-table truncation leaves destination bytes untouched.
            let mut whole_dst = [0x11u8; 16];
            let rc = copy_whole_table_from_stack(
                whole_dst.as_mut_ptr().add(1),
                12,
                FALSE,
                MIB_TCPROW_SIZE,
                |b, s, _| {
                    if b.is_null() || s.read_unaligned() < 24 {
                        s.write_unaligned(24);
                        return ERROR_INSUFFICIENT_BUFFER;
                    }
                    b.cast::<u32>().write_unaligned(1);
                    ERROR_SUCCESS
                },
            );
            assert_eq!(rc, ERROR_MORE_DATA);
            assert_eq!(whole_dst, [0x11; 16]);
        }
    }

    #[test]
    fn best_route_interface_stats_flush_and_nhp_index_match_contracts() {
        unsafe {
            let loopback_ip = u32::from_ne_bytes([127, 0, 0, 1]);

            // GetBestInterfaceFromStack
            let mut pub_idx = 0u32;
            assert_eq!(GetBestInterface(loopback_ip, &mut pub_idx), ERROR_SUCCESS);
            let mut raw_idx = [0xaau8; 6];
            let unaligned_idx = raw_idx.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                GetBestInterfaceFromStack(loopback_ip, unaligned_idx),
                ERROR_SUCCESS
            );
            assert_eq!(unaligned_idx.read_unaligned(), pub_idx);
            assert_eq!((raw_idx[0], raw_idx[5]), (0xaa, 0xaa));
            assert_eq!(GetBestInterfaceFromStack(loopback_ip, null_mut()), ERROR_INVALID_PARAMETER);

            // GetBestRouteFromStack
            let mut pub_route = [0u8; MIB_IPFORWARDROW_SIZE];
            assert_eq!(GetBestRoute(loopback_ip, 0, pub_route.as_mut_ptr()), ERROR_SUCCESS);
            let mut raw_route = [0x55u8; MIB_IPFORWARDROW_SIZE + 2];
            assert_eq!(
                GetBestRouteFromStack(loopback_ip, 0, raw_route.as_mut_ptr().add(1)),
                ERROR_SUCCESS
            );
            assert_eq!(&raw_route[1..1 + MIB_IPFORWARDROW_SIZE], &pub_route[..]);
            assert_eq!((raw_route[0], raw_route[MIB_IPFORWARDROW_SIZE + 1]), (0x55, 0x55));
            assert_eq!(GetBestRouteFromStack(loopback_ip, 0, null_mut()), ERROR_INVALID_PARAMETER);

            // Stats *FromStack (unaligned + read-only rejection)
            let mut icmp_raw = [0x21u8; MIB_ICMP_SIZE + 2];
            let mut ip_raw = [0x22u8; MIB_IPSTATS_SIZE + 2];
            let mut tcp_raw = [0x23u8; MIB_TCPSTATS_SIZE + 2];
            let mut udp_raw = [0x24u8; MIB_UDPSTATS_SIZE + 2];
            assert_eq!(GetIcmpStatsFromStack(icmp_raw.as_mut_ptr().add(1)), ERROR_SUCCESS);
            assert_eq!(GetIpStatsFromStack(ip_raw.as_mut_ptr().add(1)), ERROR_SUCCESS);
            assert_eq!(GetTcpStatsFromStack(tcp_raw.as_mut_ptr().add(1)), ERROR_SUCCESS);
            assert_eq!(GetUdpStatsFromStack(udp_raw.as_mut_ptr().add(1)), ERROR_SUCCESS);
            assert_eq!((icmp_raw[0], icmp_raw[MIB_ICMP_SIZE + 1]), (0x21, 0x21));
            assert_eq!((ip_raw[0], ip_raw[MIB_IPSTATS_SIZE + 1]), (0x22, 0x22));
            assert_eq!((tcp_raw[0], tcp_raw[MIB_TCPSTATS_SIZE + 1]), (0x23, 0x23));
            assert_eq!((udp_raw[0], udp_raw[MIB_UDPSTATS_SIZE + 1]), (0x24, 0x24));
            assert_eq!(GetIcmpStatsFromStack(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIpStatsFromStack(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetTcpStatsFromStack(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetUdpStatsFromStack(null_mut()), ERROR_INVALID_PARAMETER);

            // Read-only page rejected across stats, route, best-if, and NhpGetInterfaceIndexFromStack.
            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(GetIcmpStatsFromStack(page.cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIpStatsFromStack(page.cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetTcpStatsFromStack(page.cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetUdpStatsFromStack(page.cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetBestInterfaceFromStack(loopback_ip, page.cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetBestRouteFromStack(loopback_ip, 0, page.cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIfEntryFromStack(page.cast(), pub_idx, FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIfTableFromStack(page.cast(), 64, FALSE, FALSE), ERROR_INVALID_PARAMETER);

            // FlushIpNetTableFromStack (guest-local only)
            assert_eq!(FlushIpNetTableFromStack(0), ERROR_INVALID_PARAMETER);
            assert_eq!(FlushIpNetTableFromStack(0x00ff_ffff), ERROR_INVALID_PARAMETER);
            let flush_rc = FlushIpNetTableFromStack(pub_idx);
            assert!(flush_rc == ERROR_SUCCESS || flush_rc == ERROR_ACCESS_DENIED);

            // NhpGetInterfaceIndexFromStack
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            let first = &ifaces[0];
            let wide_name: Vec<u16> = first
                .device_name()
                .to_lowercase()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut raw_name = vec![0u8; wide_name.len() * 2 + 1];
            for (i, &u) in wide_name.iter().enumerate() {
                raw_name[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut idx_out_raw = [0x7eu8; 6];
            let idx_out = idx_out_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                NhpGetInterfaceIndexFromStack(raw_name.as_ptr().add(1).cast::<u16>(), idx_out),
                ERROR_SUCCESS
            );
            assert_eq!(idx_out.read_unaligned(), first.index);
            assert_eq!((idx_out_raw[0], idx_out_raw[5]), (0x7e, 0x7e));

            // Overlength (> 507 WCHARs) leaves *index untouched and returns ERROR_INVALID_PARAMETER.
            let mut too_long = vec![b'A' as u16; NHP_IF_NAME_MAX_CHARS + 1];
            too_long.push(0);
            let mut sentinel = 0xfeed_faceu32;
            assert_eq!(
                NhpGetInterfaceIndexFromStack(too_long.as_ptr(), &mut sentinel),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(sentinel, 0xfeed_face);

            // Malformed or unknown device name zeroes *index and returns ERROR_INVALID_PARAMETER.
            let unknown: Vec<u16> = r"\DEVICE\TCPIP_{00000000-0000-0000-0000-000000000000}"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            assert_eq!(
                NhpGetInterfaceIndexFromStack(unknown.as_ptr(), &mut sentinel),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(sentinel, 0);

            assert_eq!(
                NhpGetInterfaceIndexFromStack(null_mut(), &mut sentinel),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NhpGetInterfaceIndexFromStack(wide_name.as_ptr(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NhpGetInterfaceIndexFromStack(wide_name.as_ptr(), page.cast()),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
            assert!(!GetProcessHeap().is_null());
        }
    }

    #[test]
    fn arp_entity_table_reconciles_with_at_eligibility_and_tdi_entity_list() {
        use crate::misc::iphlpapi::{CreateIpNetEntry, DeleteIpNetEntry};
        use crate::misc::nsi::interfaces::HostIpv4;
        use crate::misc::nsi::{
            IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_SOFTWARE_LOOPBACK,
        };
        use crate::misc::wsock32::WsControl;

        let make_iface = |index: u32, if_type: u32, ipv4: Vec<([u8; 4], [u8; 4], u8)>| {
            HostInterface {
                index,
                if_type,
                flags: if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
                    (libc::IFF_UP | libc::IFF_LOOPBACK) as u32
                } else {
                    libc::IFF_UP as u32
                },
                ipv4: ipv4
                    .into_iter()
                    .map(|(addr, mask, prefix_len)| HostIpv4 {
                        addr,
                        mask,
                        prefix_len,
                    })
                    .collect(),
                ..Default::default()
            }
        };

        let synthetic = [
            make_iface(
                1,
                IF_TYPE_SOFTWARE_LOOPBACK,
                vec![([127, 0, 0, 1], [255, 0, 0, 0], 8)],
            ),
            make_iface(
                0,
                IF_TYPE_ETHERNET_CSMACD,
                vec![([10, 0, 0, 1], [255, 255, 255, 0], 24)],
            ),
            make_iface(4, IF_TYPE_ETHERNET_CSMACD, Vec::new()),
            make_iface(
                7,
                IF_TYPE_ETHERNET_CSMACD,
                vec![([10, 1, 2, 5], [255, 255, 255, 0], 24)],
            ),
            make_iface(
                7,
                IF_TYPE_IEEE80211,
                vec![([10, 1, 3, 5], [255, 255, 255, 0], 24)],
            ),
            make_iface(
                12,
                IF_TYPE_ETHERNET_CSMACD,
                vec![([192, 0, 2, 9], [255, 255, 255, 0], 24)],
            ),
        ];
        assert_ne!(synthetic[3].luid(), synthetic[4].luid());
        assert_eq!(collect_arp_entity_indices_from(&synthetic), vec![7, 12]);

        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());

            let mut ents_ptr = null_mut();
            let mut ents_cnt = 0u32;
            assert_eq!(
                AllocateAndGetArpEntTableFromStack(&mut ents_ptr, &mut ents_cnt, heap, 0, 0),
                ERROR_SUCCESS
            );
            assert!(!ents_ptr.is_null());
            let arp_ents: Vec<u32> = (0..ents_cnt as usize)
                .map(|i| ents_ptr.add(i).read_unaligned())
                .collect();
            assert_eq!(HeapFree(heap, 0, ents_ptr.cast()), TRUE);

            // Reconcile against WsControl ENTITY_LIST_ID, ENTITY_TYPE_ID, and AddrXlatInfo.
            let list_req = [0u32, 0, 0x100, 0x100, 0];
            let mut entities_buf = [0u32; 2048];
            let mut entities_len = (entities_buf.len() * 4) as u32;
            assert_eq!(
                WsControl(
                    6,
                    0,
                    list_req.as_ptr().cast(),
                    &20,
                    entities_buf.as_mut_ptr().cast(),
                    &mut entities_len,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(entities_len % 8, 0);
            let tdi_at_ents: Vec<u32> = entities_buf[..(entities_len as usize / 4)]
                .chunks_exact(2)
                .filter_map(|pair| (pair[0] == 0x280).then_some(pair[1]))
                .collect();
            assert_eq!(arp_ents, tdi_at_ents);

            for &inst in &arp_ents {
                let type_req = [0x280u32, inst, 0x100, 0x100, 1];
                let mut kind = 0u32;
                let mut kind_len = 4u32;
                assert_eq!(
                    WsControl(
                        6,
                        0,
                        type_req.as_ptr().cast(),
                        &20,
                        (&mut kind as *mut u32).cast(),
                        &mut kind_len,
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!((kind_len, kind), (4, 0x280));

                let info_req = [0x280u32, inst, 0x200, 0x100, 1];
                let mut info = [0u32; 2];
                let mut info_len = 8u32;
                assert_eq!(
                    WsControl(
                        6,
                        0,
                        info_req.as_ptr().cast(),
                        &20,
                        info.as_mut_ptr().cast(),
                        &mut info_len,
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!((info_len, info[1]), (8, inst));
            }

            // Loopback stays excluded even while it has a guest-local ARP entry.
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            if let Some(lo) = ifaces.iter().find(|i| i.is_loopback()) {
                assert!(!arp_ents.contains(&lo.index));
                let mut lo_row = [0u8; MIB_IPNETROW_SIZE];
                lo_row[0..4].copy_from_slice(&lo.index.to_le_bytes());
                lo_row[4..8].copy_from_slice(&6u32.to_le_bytes());
                lo_row[8..14].copy_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x75, 0xb1]);
                lo_row[16..20].copy_from_slice(&[198, 51, 100, 177]);
                lo_row[20..24].copy_from_slice(&4u32.to_le_bytes());

                struct LoCleanup(Option<[u8; MIB_IPNETROW_SIZE]>);
                impl Drop for LoCleanup {
                    fn drop(&mut self) {
                        if let Some(row) = self.0 {
                            let _admin = crate::advapi32::test_admin_token();
                            unsafe {
                                let _ = DeleteIpNetEntry(row.as_ptr());
                            }
                        }
                    }
                }

                let _admin = crate::advapi32::test_admin_token();
                let mut cleanup = LoCleanup(None);
                if CreateIpNetEntry(lo_row.as_ptr()) == ERROR_SUCCESS {
                    cleanup.0 = Some(lo_row);
                    let mut after_ptr = null_mut();
                    let mut after_cnt = 0u32;
                    assert_eq!(
                        AllocateAndGetArpEntTableFromStack(
                            &mut after_ptr,
                            &mut after_cnt,
                            heap,
                            0,
                            0,
                        ),
                        ERROR_SUCCESS
                    );
                    let after_ents: Vec<u32> = (0..after_cnt as usize)
                        .map(|i| after_ptr.add(i).read_unaligned())
                        .collect();
                    assert_eq!(HeapFree(heap, 0, after_ptr.cast()), TRUE);
                    assert!(!after_ents.contains(&lo.index));
                }
            }

            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }
}
