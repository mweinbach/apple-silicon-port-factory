//! Historical Windows Server 2003 SP2 / XP SP3 `iphlpapi.dll` legacy
//! `Set*ToStack` and `SetBlockRoutes` exports backed by guest-local IP Helper
//! mutation providers and interoperating readers:
//! - `SetIfEntryToStack`
//! - `SetIpForwardEntryToStack`
//! - `SetIpNetEntryToStack`
//! - `SetIpRouteEntryToStack`
//! - `SetIpStatsToStack`
//! - `SetTcpEntryToStack`
//! - `SetBlockRoutes`
//! - `SetIpMultihopRouteEntryToStack`
//!
//! # Historical Microsoft symbol server binary evidence
//! Verified read-only via PE headers, CodeView RSDS GUID/age matching, PDB
//! `S_PUB32` + `OMAP_FROM_SRC` symbol resolution, and `xcrun llvm-objdump -d`
//! against two historical Microsoft `iphlpapi.dll` + `iphlpapi.pdb` pairs from
//! MSDL (each downloaded into its own empty scratch directory, never executed
//! or copied):
//! - **Windows Server 2003 SP2** (`5.2.3790.3959`):
//!   - PE: `iphlpapi.dll`, MSDL key `45D70A6C1a000`, ImageBase `0x76cf0000`,
//!     SHA-256 `b06bd927f69fb96f0e75387999a66e4ddccbdf52c0bd4240f89b80275d067afb`.
//!   - PDB: `iphlpapi.pdb`, MSDL key `0866A81A177C468996BF120F8C3E1FCE2` (age `2`),
//!     SHA-256 `4c6e0f38e9d5630376e6aa25473993548912b60b697e88d0ec9e2482625608cf`.
//! - **Windows XP SP3** (`5.1.2600.5512`):
//!   - PE: `iphlpapi.dll`, MSDL key `4802A0D019000`, ImageBase `0x76d60000`,
//!     SHA-256 `4403503f24fb76ab55d347273319b98bc0955ab3e537fa5ada498b9aed76484a`.
//!   - PDB: `iphlpapi.pdb`, MSDL key `9B09F073003F4CA48F9980B3C091448F2` (age `2`),
//!     SHA-256 `6141dc2daa6f0b4990e554e6e996abca565894bf15d9e56d05f4bbd5f0067215`.
//!
//! # Verified ABI and behavioral contracts (2k3 RVA / XP RVA, identical `@N` in both)
//! - `_SetIfEntryToStack@8` (ord 140 `0x00f353` / ord 138 `0x00e918`):
//!   `DWORD WINAPI SetIfEntryToStack(const MIB_IFROW *pIfRow, BOOL bForceUpdate)`.
//!   Invoked by `InternalSetIfEntry`. Looks up the interface by `pIfRow->dwIndex`
//!   (`+0x200`, returning `ERROR_INVALID_DATA` (`0xd` = `13`) when unknown), then
//!   calls `_AccessIfEntryInStack@12(1, instance, pIfRow)` copying `0x18` DWORDs
//!   (`0x60` bytes) from `pIfRow + 0x200..0x260` (containing `dwAdminStatus` at
//!   `+0x21c`) to `TCPSetInformationEx`. Backed by guest-local `admin` status.
//! - `_SetIpRouteEntryToStack@4` (ord 146 `0x00f234` / ord 144 `0x00e7ae`):
//!   `DWORD WINAPI SetIpRouteEntryToStack(const IPRouteEntry *pRouteEntry)`.
//!   Copies `0xd` DWORDs (`0x34` = 52 bytes) into `TCP_REQUEST_SET_INFORMATION_EX`
//!   (`CL_NL_ENTITY` `0x301`, `IP_MIB_RTTABLE_ENTRY_ID` `0x101`).
//!   `ire_type == 2` deletes the route; `ire_type == 3 | 4` creates or updates
//!   (upserts) the guest-local route via `tables::apply_guest_route`.
//! - `_SetIpForwardEntryToStack@4` (ord 142 `0x00f614` / ord 140 `0x00eb5c`):
//!   `DWORD WINAPI SetIpForwardEntryToStack(const MIB_IPFORWARDROW *pRoute)`.
//!   Invoked by `InternalCreateIpForwardEntry`, `InternalSetIpForwardEntry`, and
//!   `InternalDeleteIpForwardEntry` (which sets `dwForwardType = 2`). Permutes
//!   the 56-byte `MIB_IPFORWARDROW` into the 52-byte `IPRouteEntry` layout (with
//!   `ire_context = 0`) and delegates to `SetIpRouteEntryToStack`.
//! - `_SetIpNetEntryToStack@8` (ord 145 `0x00ef2e` / ord 143 `0x00e4a8`):
//!   `DWORD WINAPI SetIpNetEntryToStack(const MIB_IPNETROW *pArpEntry, BOOL bForceUpdate)`.
//!   Invoked by `InternalCreateIpNetEntry`, `InternalSetIpNetEntry`, and
//!   `InternalDeleteIpNetEntry` (which sets `dwType = 2`). Copies `6` DWORDs
//!   (`0x18` = 24 bytes) to `AT_ENTITY` (`0x280`) `AT_MIB_ADDRXLAT_ENTRY_ID`
//!   (`0x101`). `dwType == 2` deletes; `dwType == 3 | 4` creates or updates
//!   (upserts) the guest-local neighbour via `tables::apply_guest_neighbour`.
//! - `_SetIpStatsToStack@4` (ord 148 `0x00eb5a` / ord 146 `0x00e0dc`):
//!   `DWORD WINAPI SetIpStatsToStack(const MIB_IPSTATS *pIpStats)`.
//!   Invoked by `InternalSetIpStats`. Copies `0x17` DWORDs (`0x5c` = 92 bytes) to
//!   `CL_NL_ENTITY` (`0x301`) `IP_MIB_STATS_ID` (`1`). Validates full 92-byte
//!   readability and delegates to guest-local `SetIpStatistics`.
//! - `_SetTcpEntryToStack@4` (ord 153 `0x00e8d1` / ord 151 `0x00ddc1`):
//!   `DWORD WINAPI SetTcpEntryToStack(const MIB_TCPROW *pTcpRow)`.
//!   Invoked by `InternalSetTcpEntry`. Copies `5` DWORDs (`0x14` = 20 bytes) to
//!   `CO_TL_ENTITY` (`0x400`) `TCP_MIB_ADDRTABLE_ENTRY_ID` (`0x101`). Delegates
//!   to guest-local `SetTcpEntry` (aborts guest-owned loopback flows only).
//!
//! - `SetBlockRoutes` (Win64 `iphlpapi.dll` RVA `0x12f40`, IOCTL `0x12805c`;
//!   `tcpip.sys` RVAs `0x56fd0`, `0x56ce0`):
//!   `DWORD WINAPI SetBlockRoutes(const void *block, u32 *out_len, i32 *statuses)`.
//!   Accepts `4 + N * 52` byte block (`1 <= N <= 1024`), validates `out_len` and
//!   `statuses` via checked `RecordInput` / `OutputBatch`, returns
//!   `ERROR_INSUFFICIENT_BUFFER` with `*out_len = 4 * N` on short output, stages
//!   all per-entry guest route mutations under `TABLES` lock before publishing
//!   `4 * N` `NTSTATUS` values, and emits normal NSI route notifications after unlock.
//! - `SetIpMultihopRouteEntryToStack` (Win64 `iphlpapi.dll` RVA `0x18550`,
//!   IOCTL `0x128074`; `tcpip.sys` RVAs `0x572e0`, `0x57180`, `0x56ce0`):
//!   `DWORD WINAPI SetIpMultihopRouteEntryToStack(const void *entry)`.
//!   Accepts 76-byte `IPMultihopRouteEntry` (`8 + 52 + 16`) for `count = 1..=2`
//!   and `8 + 52 + (count - 1) * 16` for bounded multihop (`count <= 64`) with
//!   `flags == 0` (rejects prefix flush flags / `count == 0` delete flush).
//!   Stages atomically under `TABLES` lock and emits restricted NSI route
//!   notifications (`flags = 6` suppresses subset `0x12007c`) after unlock.
//!
//! - `SetRouteWithRef` (AMD64 3790.2706 RVA 13090, IOCTL 128060)
//!   accepts one 52-byte entry and passes flags 5 to the same kernel worker.
//!
//! # Safety and scope boundaries
//! - Strictly guest-local mutations backed by `admin`, `tables`, and `estats`;
//!   never modifies host interfaces, kernel routing tables, host ARP caches, or
//!   external/non-guest TCP connections.
//! - All guest memory accesses are checked via `kernel32::guest::{RecordInput, OutputBatch}`
//!   or `mswsock::storage::{read, readable}` and performed with unaligned-safe reads.

use super::{
    admin, find_interface, tables, try_enumerate_host_interfaces, HostInterface, SetIpStatistics,
    SetTcpEntry, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, MIB_IFROW_SIZE,
    MIB_IPFORWARDROW_SIZE, MIB_IPNETROW_SIZE, MIB_IPROUTE_PROTO_NETMGMT, MIB_IPROUTE_TYPE_DIRECT,
    MIB_IPROUTE_TYPE_INDIRECT, MIB_IPSTATS_SIZE, MIB_TCPROW_SIZE,
};
use crate::kernel32::guest::{OutputBatch, RecordInput};
use crate::misc::mswsock::storage::{read, readable};
use crate::misc::nsi::routes::HostRoute;
use crate::ntdll::STATUS_INVALID_PARAMETER;
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_NOACCESS,
    ERROR_NOT_SUPPORTED,
};
use crate::types::BOOL;
use std::mem::size_of;

// Server 2003 SP2 `_AccessIfEntryInStack@12` (`0x76cf8ee3..0x76cf8f18`):
// copies `0x18` DWORDs (`0x60` bytes) starting at `pIfRow + 0x200` (`0x200..0x260`).
const IF_ENTRY_STACK_READ_BYTES: u32 = 0x260;
const MIB_IF_ADMIN_STATUS_UP: u32 = 1;
const MIB_IF_ADMIN_STATUS_DOWN: u32 = 2;

// Server 2003 SP2 `_SetIpRouteEntryToStack@4` (`0x76cff264..0x76cff290`):
// `0xd` DWORDs (`0x34` = 52 bytes) matching `IPRouteEntry`.
const IP_ROUTE_ENTRY_SIZE: usize = 0x34;
const MIB_IPROUTE_TYPE_INVALID: u32 = 2;

// `SetBlockRoutes` (`iphlpapi.dll` RVA `0x12f40`, `tcpip.sys` RVA `0x56fd0`):
// 4-byte count + `N` * 52-byte `IPRouteEntry` (minimum 56 bytes, guest cap 1024).
const BLOCK_ROUTES_MIN_SIZE: usize = 4 + IP_ROUTE_ENTRY_SIZE;
const MAX_BLOCK_ROUTES: usize = 1024;

// `SetIpMultihopRouteEntryToStack` (`iphlpapi.dll` RVA `0x18550`, `tcpip.sys` RVAs `0x572e0`, `0x57180`):
// 8-byte header (`imre_numnexthops`, `imre_flags`) + 52-byte `IPRouteEntry` +
// at least one 16-byte `IPRouteNextHopEntry` = 76 bytes (`0x4c`) minimum.
const MULTIHOP_HEADER_SIZE: usize = 8;
const MULTIHOP_NEXT_HOP_SIZE: usize = 0x10;
const MULTIHOP_MIN_SIZE: usize =
    MULTIHOP_HEADER_SIZE + IP_ROUTE_ENTRY_SIZE + MULTIHOP_NEXT_HOP_SIZE;
const MAX_MULTIHOP_NEXT_HOPS: usize = 64;
const IMRE_FLAG_FLUSH_PREFIX: u32 = 1;

// Server 2003 SP2 `_InternalDeleteIpNetEntry@4` (`0x76cfce76`): `dwType = 2` deletes.
const MIB_IPNET_TYPE_INVALID: u32 = 2;
const MIB_IPNET_TYPE_DYNAMIC: u32 = 3;
const MIB_IPNET_TYPE_STATIC: u32 = 4;

const _: () = assert!(MIB_IFROW_SIZE == 0x35c);
const _: () = assert!(IF_ENTRY_STACK_READ_BYTES as usize <= MIB_IFROW_SIZE);
const _: () = assert!(MIB_IPFORWARDROW_SIZE == 0x38);
const _: () = assert!(IP_ROUTE_ENTRY_SIZE == 0x34);
const _: () = assert!(BLOCK_ROUTES_MIN_SIZE == 0x38);
const _: () = assert!(MULTIHOP_MIN_SIZE == 0x4c);
const _: () = assert!(MIB_IPNETROW_SIZE == 0x18);
const _: () = assert!(MIB_IPSTATS_SIZE == 0x5c);
const _: () = assert!(MIB_TCPROW_SIZE == 0x14);

#[repr(C)]
#[derive(Clone, Copy)]
struct StackIpNetRow {
    index: u32,
    phys_addr_len: u32,
    phys_addr: [u8; 8],
    addr: [u8; 4],
    kind: u32,
}
const _: () = assert!(size_of::<StackIpNetRow>() == MIB_IPNETROW_SIZE);

fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn parse_route_entry_bytes(bytes: &[u8]) -> [u32; 13] {
    std::array::from_fn(|i| {
        let at = i * 4;
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    })
}

/// Validates and decodes a 13-DWORD `IPRouteEntry` (`ire_dest`, `ire_index`,
/// `ire_metric1..4`, `ire_nexthop`, `ire_type`, `ire_proto`, `ire_age`,
/// `ire_mask`, `ire_metric5`, `ire_context`) into a guest `HostRoute<4>` and
/// mutation `Operation`. Rejects unsupported destination loopback (`127/8`)
/// and multicast/reserved (`>= 224`) ranges per `tcpip.sys` `0x66d3f..0x66d62`.
fn decode_ip_route_entry(
    fields: [u32; 13],
    interfaces: Option<&[HostInterface]>,
) -> Result<(HostRoute<4>, tables::Operation), u32> {
    let [dest, index, metric1, _, _, _, next_hop, kind, proto, _, mask, _, _] = fields;
    let op = match kind {
        MIB_IPROUTE_TYPE_INVALID => tables::Operation::Delete,
        MIB_IPROUTE_TYPE_DIRECT | MIB_IPROUTE_TYPE_INDIRECT => tables::Operation::CreateOrSet,
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let delete = op == tables::Operation::Delete;
    let prefix_len = admin::mask_length(mask)?;
    let dest_bytes = dest.to_ne_bytes();
    let next_bytes = next_hop.to_ne_bytes();
    if index == 0
        || dest & !mask != 0
        || dest_bytes[0] == 127
        || dest_bytes[0] >= 224
        || next_bytes[0] >= 224
        || (!delete && proto != MIB_IPROUTE_PROTO_NETMGMT)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let owned;
    let iface = match interfaces {
        Some(list) => list
            .iter()
            .find(|i| i.index == index)
            .ok_or(ERROR_FILE_NOT_FOUND)?,
        None => {
            owned = admin::interface(index)?;
            &owned
        }
    };
    let direct = next_hop == 0 || iface.ipv4.iter().any(|ip| ip.addr == next_bytes);
    if !delete && direct != (kind == MIB_IPROUTE_TYPE_DIRECT) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !delete && metric1 < iface.metric() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((
        HostRoute {
            prefix: dest_bytes,
            prefix_len,
            next_hop: if direct { [0; 4] } else { next_bytes },
            if_index: index,
            luid: iface.luid(),
            is_gateway: !direct,
            is_loopback: iface.is_loopback(),
            metric: metric1.saturating_sub(iface.metric()),
        },
        op,
    ))
}

/// Applies a decoded 13-DWORD `IPRouteEntry` to the guest-local route table.
fn apply_ip_route_entry(fields: [u32; 13]) -> u32 {
    let (row, op) = match decode_ip_route_entry(fields, None) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    if !admin::can_write() {
        return ERROR_ACCESS_DENIED;
    }
    tables::apply_guest_route(row, op)
}

pub unsafe extern "win64" fn SetIfEntryToStack(row: *const u8, _force_update: BOOL) -> u32 {
    if readable(row, IF_ENTRY_STACK_READ_BYTES).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let index = row.add(0x200).cast::<u32>().read_unaligned();
    let status = row.add(0x21c).cast::<u32>().read_unaligned();
    // Server 2003 SP2 `0x76cff3c6` / XP SP3 `0x76d6e98b`: unknown/zero index -> ERROR_INVALID_DATA (13).
    if index == 0 {
        return ERROR_INVALID_DATA;
    }
    let iface = match find_interface(|i| i.index == index, ERROR_INVALID_DATA) {
        Ok(iface) => iface,
        Err(code) => return code,
    };
    if !matches!(status, MIB_IF_ADMIN_STATUS_UP | MIB_IF_ADMIN_STATUS_DOWN) {
        return ERROR_INVALID_PARAMETER;
    }
    if iface.is_loopback() {
        return ERROR_NOT_SUPPORTED;
    }
    if !admin::can_write() {
        return ERROR_ACCESS_DENIED;
    }
    admin::set_interface_status_local(iface.luid(), status == MIB_IF_ADMIN_STATUS_UP);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetIpRouteEntryToStack(route_entry: *const u8) -> u32 {
    let Ok(fields) = read(route_entry.cast::<[u32; 13]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    apply_ip_route_entry(fields)
}

pub unsafe extern "win64" fn SetIpForwardEntryToStack(row: *const u8) -> u32 {
    let Ok(fwd) = read(row.cast::<[u32; 14]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    // Exact MIB_IPFORWARDROW -> IPRouteEntry field mapping from Server 2003 SP2
    // `0x76cff62f..0x76cff681` and XP SP3 `0x76d6eb77..0x76d6ebc9`.
    let route_entry: [u32; 13] = [
        fwd[0],  // ire_dest     <- dwForwardDest (+0x00)
        fwd[4],  // ire_index    <- dwForwardIfIndex (+0x10)
        fwd[9],  // ire_metric1  <- dwForwardMetric1 (+0x24)
        fwd[10], // ire_metric2  <- dwForwardMetric2 (+0x28)
        fwd[11], // ire_metric3  <- dwForwardMetric3 (+0x2c)
        fwd[12], // ire_metric4  <- dwForwardMetric4 (+0x30)
        fwd[3],  // ire_nexthop  <- dwForwardNextHop (+0x0c)
        fwd[5],  // ire_type     <- dwForwardType (+0x14)
        fwd[6],  // ire_proto    <- dwForwardProto (+0x18)
        fwd[7],  // ire_age      <- dwForwardAge (+0x1c)
        fwd[1],  // ire_mask     <- dwForwardMask (+0x04)
        fwd[13], // ire_metric5  <- dwForwardMetric5 (+0x34)
        0,       // ire_context  <- 0
    ];
    apply_ip_route_entry(route_entry)
}

pub unsafe extern "win64" fn SetIpNetEntryToStack(arp_entry: *const u8, _force_update: BOOL) -> u32 {
    let Ok(row) = read(arp_entry.cast::<StackIpNetRow>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let op = match row.kind {
        MIB_IPNET_TYPE_INVALID => tables::Operation::Delete,
        MIB_IPNET_TYPE_DYNAMIC | MIB_IPNET_TYPE_STATIC => tables::Operation::CreateOrSet,
        _ => return ERROR_INVALID_PARAMETER,
    };
    if row.index == 0
        || row.addr[0] == 0
        || row.addr[0] >= 224
        || (op != tables::Operation::Delete && !(1..=8).contains(&row.phys_addr_len))
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(iface) = admin::interface(row.index) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !admin::can_write() {
        return ERROR_ACCESS_DENIED;
    }
    let item = tables::Neighbour {
        luid: iface.luid(),
        ip: row.addr,
        permanent: row.kind == MIB_IPNET_TYPE_STATIC,
        physical: if op == tables::Operation::Delete {
            Vec::new()
        } else {
            row.phys_addr[..row.phys_addr_len as usize].to_vec()
        },
    };
    tables::apply_guest_neighbour(item, op)
}

pub unsafe extern "win64" fn SetIpStatsToStack(stats: *const u8) -> u32 {
    if readable(stats, MIB_IPSTATS_SIZE as u32).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    SetIpStatistics(stats)
}

pub unsafe extern "win64" fn SetTcpEntryToStack(row: *const u8) -> u32 {
    SetTcpEntry(row)
}

pub unsafe extern "win64" fn SetRouteWithRef(entry: *const u8) -> u32 {
    let Ok(bytes) = crate::kernel32::guest::read::<IP_ROUTE_ENTRY_SIZE>(entry) else {
        return ERROR_INVALID_PARAMETER;
    };
    match decode_ip_route_entry(parse_route_entry_bytes(&bytes), None) {
        Ok(_) if !admin::can_write() => ERROR_ACCESS_DENIED,
        Ok((row, op)) => tables::referenced_route(row, op),
        Err(ERROR_FILE_NOT_FOUND) => ERROR_INVALID_PARAMETER,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn SetBlockRoutes(
    block: *const u8,
    out_len: *mut u32,
    statuses: *mut i32,
) -> u32 {
    if out_len.is_null() || RecordInput::new(out_len as usize, 4).is_none() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(length_out) = OutputBatch::capture([(out_len as usize, 4)]) else {
        return ERROR_NOACCESS;
    };
    let Some(out_cap) = length_out.read_count(0) else {
        return ERROR_NOACCESS;
    };
    let Some(input) = RecordInput::new(block as usize, BLOCK_ROUTES_MIN_SIZE) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut count_bytes = [0u8; 4];
    if !input.copy(block, &mut count_bytes) {
        return ERROR_INVALID_PARAMETER;
    }
    let count = u32::from_le_bytes(count_bytes) as usize;
    if count == 0 || count > MAX_BLOCK_ROUTES {
        return ERROR_INVALID_PARAMETER;
    }
    let entries_bytes = count * IP_ROUTE_ENTRY_SIZE;
    let total_in_bytes = 4 + entries_bytes;
    if (block as usize)
        .checked_add(total_in_bytes)
        .is_none_or(|end| end > isize::MAX as usize)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut raw_entries = vec![0u8; entries_bytes];
    if !input.copy(block.wrapping_add(4), &mut raw_entries) {
        return ERROR_INVALID_PARAMETER;
    }
    if !admin::can_write() {
        return ERROR_ACCESS_DENIED;
    }
    let needed_out = count * 4;
    let needed_out_bytes = (needed_out as u32).to_le_bytes();
    if (out_cap as usize) < needed_out {
        return if length_out.publish([&needed_out_bytes]) {
            ERROR_INSUFFICIENT_BUFFER
        } else {
            ERROR_NOACCESS
        };
    }
    if statuses.is_null() || spans_overlap(out_len as usize, 4, statuses as usize, needed_out) {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(outputs) = OutputBatch::capture_after(
        Some(length_out),
        [(out_len as usize, 4), (statuses as usize, needed_out)],
    ) else {
        return ERROR_NOACCESS;
    };
    let interfaces = match try_enumerate_host_interfaces() {
        Ok(list) => list,
        Err(code) => return code,
    };
    let mut decoded = Vec::with_capacity(count);
    for chunk in raw_entries.chunks_exact(IP_ROUTE_ENTRY_SIZE) {
        let fields = parse_route_entry_bytes(chunk);
        decoded.push(
            decode_ip_route_entry(fields, Some(&interfaces))
                .map_err(|_| STATUS_INVALID_PARAMETER),
        );
    }
    match tables::apply_guest_route_batch(&decoded, |status_bytes| unsafe {
        outputs.publish([&needed_out_bytes, status_bytes])
    }) {
        Ok(()) => ERROR_SUCCESS,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn SetIpMultihopRouteEntryToStack(entry: *const u8) -> u32 {
    let Some(input) = RecordInput::new(entry as usize, MULTIHOP_MIN_SIZE) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut base_buf = [0u8; MULTIHOP_MIN_SIZE];
    if !input.copy(entry, &mut base_buf) {
        return ERROR_INVALID_PARAMETER;
    }
    let count = u32::from_le_bytes([base_buf[0], base_buf[1], base_buf[2], base_buf[3]]) as usize;
    let flags = u32::from_le_bytes([base_buf[4], base_buf[5], base_buf[6], base_buf[7]]);
    let base_fields = parse_route_entry_bytes(
        &base_buf[MULTIHOP_HEADER_SIZE..MULTIHOP_HEADER_SIZE + IP_ROUTE_ENTRY_SIZE],
    );

    if count == 0 {
        // tcpip.sys `0x67359`: count==0 with ire_type==2 flushes all routes for the prefix.
        return if base_fields[7] == MIB_IPROUTE_TYPE_INVALID {
            ERROR_NOT_SUPPORTED
        } else {
            ERROR_INVALID_PARAMETER
        };
    }
    if count > MAX_MULTIHOP_NEXT_HOPS {
        return ERROR_INVALID_PARAMETER;
    }
    if flags & !IMRE_FLAG_FLUSH_PREFIX != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if flags != 0 {
        // tcpip.sys `0x67337`: flags bit 0 flushes the prefix before adding hops.
        return ERROR_NOT_SUPPORTED;
    }

    let extra_hops = count - 1;
    let mut raw_hops = Vec::new();
    let extra_slice: &[u8] = if extra_hops == 0 {
        &[]
    } else if extra_hops == 1 {
        &base_buf[MULTIHOP_HEADER_SIZE + IP_ROUTE_ENTRY_SIZE..MULTIHOP_MIN_SIZE]
    } else {
        let extra_bytes = extra_hops * MULTIHOP_NEXT_HOP_SIZE;
        let total_bytes = MULTIHOP_HEADER_SIZE + IP_ROUTE_ENTRY_SIZE + extra_bytes;
        if (entry as usize)
            .checked_add(total_bytes)
            .is_none_or(|end| end > isize::MAX as usize)
        {
            return ERROR_INVALID_PARAMETER;
        }
        raw_hops.resize(extra_bytes, 0);
        if !input.copy(
            entry.wrapping_add(MULTIHOP_HEADER_SIZE + IP_ROUTE_ENTRY_SIZE),
            &mut raw_hops,
        ) {
            return ERROR_INVALID_PARAMETER;
        }
        &raw_hops
    };

    let mut hop_fields_list = Vec::with_capacity(count);
    hop_fields_list.push(base_fields);
    for chunk in extra_slice.chunks_exact(MULTIHOP_NEXT_HOP_SIZE) {
        // tcpip.sys `0x67200..0x6721c`: IPRouteNextHopEntry overlays
        // (ire_type, ire_nexthop, ire_index, ire_context) onto imre_routeinfo.
        let hop_type = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let hop_next = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let hop_index = u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
        let hop_ctx = u32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
        let mut fields = base_fields;
        fields[7] = hop_type;
        fields[6] = hop_next;
        fields[1] = hop_index;
        fields[12] = hop_ctx;
        hop_fields_list.push(fields);
    }

    let interfaces = match try_enumerate_host_interfaces() {
        Ok(list) => list,
        Err(code) => return code,
    };
    let mut decoded = Vec::with_capacity(count);
    for fields in hop_fields_list {
        match decode_ip_route_entry(fields, Some(&interfaces)) {
            Ok(pair) => decoded.push(pair),
            Err(code) => return code,
        }
    }
    if !admin::can_write() {
        return ERROR_ACCESS_DENIED;
    }
    let is_add = base_fields[7] != MIB_IPROUTE_TYPE_INVALID;
    tables::apply_guest_route_multihop(&decoded, is_add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::iphlpapi::{
        FlushIpNetTableFromStack, GetIfEntry, GetIfEntryFromStack, GetIpForwardTable,
        GetIpForwardTableFromStack, GetIpNetTableFromStack, GetIpStatistics, GetIpStatsFromStack,
        GetTcpTableFromStack, SendARP,
    };
    use crate::misc::ws2_32;
    use crate::types::err::ERROR_NOT_FOUND;
    use crate::types::{FALSE, TRUE};
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x0000_3000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const MIB_TCP_STATE_DELETE_TCB: u32 = 12;

    fn make_fwd_row(
        dest: [u8; 4],
        mask: [u8; 4],
        next_hop: [u8; 4],
        if_index: u32,
        kind: u32,
        proto: u32,
        metric1: u32,
    ) -> [u32; 14] {
        [
            u32::from_ne_bytes(dest),
            u32::from_ne_bytes(mask),
            0,
            u32::from_ne_bytes(next_hop),
            if_index,
            kind,
            proto,
            0,
            0,
            metric1,
            u32::MAX,
            u32::MAX,
            u32::MAX,
            u32::MAX,
        ]
    }

    fn make_route_entry(
        dest: [u8; 4],
        mask: [u8; 4],
        next_hop: [u8; 4],
        if_index: u32,
        kind: u32,
        proto: u32,
        metric1: u32,
    ) -> [u32; 13] {
        [
            u32::from_ne_bytes(dest),
            if_index,
            metric1,
            u32::MAX,
            u32::MAX,
            u32::MAX,
            u32::from_ne_bytes(next_hop),
            kind,
            proto,
            0,
            u32::from_ne_bytes(mask),
            u32::MAX,
            0,
        ]
    }

    unsafe fn find_forward_metric(dest: [u8; 4], mask: [u8; 4], if_index: u32) -> Option<u32> {
        let mut needed = 0u32;
        let _ = GetIpForwardTable(null_mut(), &mut needed, TRUE);
        let len = (needed as usize).max(4) + 8 * MIB_IPFORWARDROW_SIZE;
        let mut buf = vec![0u8; len];
        if GetIpForwardTableFromStack(buf.as_mut_ptr(), len as u32, TRUE) != ERROR_SUCCESS {
            return None;
        }
        let count = buf.as_ptr().cast::<u32>().read_unaligned() as usize;
        for i in 0..count {
            let p = buf.as_ptr().add(4 + i * MIB_IPFORWARDROW_SIZE);
            let d = p.cast::<[u8; 4]>().read_unaligned();
            let m = p.add(0x04).cast::<[u8; 4]>().read_unaligned();
            let idx = p.add(0x10).cast::<u32>().read_unaligned();
            if d == dest && m == mask && idx == if_index {
                return Some(p.add(0x24).cast::<u32>().read_unaligned());
            }
        }
        None
    }

    unsafe fn find_forward_metric_hop(
        dest: [u8; 4],
        mask: [u8; 4],
        next_hop: [u8; 4],
        if_index: u32,
    ) -> Option<u32> {
        let mut needed = 0u32;
        let _ = GetIpForwardTable(null_mut(), &mut needed, TRUE);
        let len = (needed as usize).max(4) + 8 * MIB_IPFORWARDROW_SIZE;
        let mut buf = vec![0u8; len];
        if GetIpForwardTableFromStack(buf.as_mut_ptr(), len as u32, TRUE) != ERROR_SUCCESS {
            return None;
        }
        let count = buf.as_ptr().cast::<u32>().read_unaligned() as usize;
        for i in 0..count {
            let p = buf.as_ptr().add(4 + i * MIB_IPFORWARDROW_SIZE);
            let d = p.cast::<[u8; 4]>().read_unaligned();
            let m = p.add(0x04).cast::<[u8; 4]>().read_unaligned();
            let nh = p.add(0x0c).cast::<[u8; 4]>().read_unaligned();
            let idx = p.add(0x10).cast::<u32>().read_unaligned();
            if d == dest && m == mask && nh == next_hop && idx == if_index {
                return Some(p.add(0x24).cast::<u32>().read_unaligned());
            }
        }
        None
    }

    fn build_route_block(entries: &[[u32; 13]]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(4 + entries.len() * IP_ROUTE_ENTRY_SIZE);
        buf.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for entry in entries {
            for word in entry {
                buf.extend_from_slice(&word.to_le_bytes());
            }
        }
        buf
    }

    fn build_multihop_entry(
        count: u32,
        flags: u32,
        base: [u32; 13],
        more: &[[u32; 4]],
    ) -> Vec<u8> {
        let mut buf = Vec::with_capacity(
            MULTIHOP_MIN_SIZE.max(MULTIHOP_HEADER_SIZE + IP_ROUTE_ENTRY_SIZE + more.len() * 16),
        );
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&flags.to_le_bytes());
        for word in base {
            buf.extend_from_slice(&word.to_le_bytes());
        }
        if more.is_empty() {
            buf.extend_from_slice(&[0u8; MULTIHOP_NEXT_HOP_SIZE]);
        } else {
            for hop in more {
                for word in hop {
                    buf.extend_from_slice(&word.to_le_bytes());
                }
            }
        }
        buf
    }

    unsafe fn find_net_row(if_index: u32, ip: [u8; 4]) -> Option<([u8; 8], u32, u32)> {
        let mut needed = 0u32;
        let _ = super::super::GetIpNetTable(null_mut(), &mut needed, TRUE);
        let len = (needed as usize).max(4 + 8 * MIB_IPNETROW_SIZE);
        let mut buf = vec![0u8; len];
        if GetIpNetTableFromStack(buf.as_mut_ptr(), len as u32, TRUE, TRUE) != ERROR_SUCCESS {
            return None;
        }
        let count = buf.as_ptr().cast::<u32>().read_unaligned() as usize;
        for i in 0..count {
            let p = buf.as_ptr().add(4 + i * MIB_IPNETROW_SIZE);
            let row = p.cast::<StackIpNetRow>().read_unaligned();
            if row.index == if_index && row.addr == ip {
                return Some((row.phys_addr, row.phys_addr_len, row.kind));
            }
        }
        None
    }

    #[test]
    fn set_if_entry_to_stack_validates_and_round_trips_guest_admin_status() {
        unsafe {
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            let lo = ifaces.iter().find(|i| i.is_loopback()).expect("loopback");

            // Negative pointers and truncated buffer before NOACCESS page.
            assert_eq!(SetIfEntryToStack(null(), FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetIfEntryToStack(0x1000usize as *const u8, TRUE),
                ERROR_INVALID_PARAMETER
            );
            let pages = VirtualAlloc(null_mut(), 0x8000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(pages.cast::<u8>().add(0x4000).cast(), 0x4000, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            let short_if = pages.cast::<u8>().add(0x4000 - 0x220);
            assert_eq!(SetIfEntryToStack(short_if, FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);

            // Unaligned buffer with sentinels: unknown/zero index -> ERROR_INVALID_DATA (13).
            let mut raw = [0x5au8; MIB_IFROW_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);
            p.add(0x200).cast::<u32>().write_unaligned(0);
            p.add(0x21c).cast::<u32>().write_unaligned(MIB_IF_ADMIN_STATUS_UP);
            assert_eq!(SetIfEntryToStack(p, FALSE), ERROR_INVALID_DATA);
            p.add(0x200).cast::<u32>().write_unaligned(0x00ff_fffe);
            assert_eq!(SetIfEntryToStack(p, TRUE), ERROR_INVALID_DATA);

            // Invalid admin status -> ERROR_INVALID_PARAMETER; loopback -> ERROR_NOT_SUPPORTED.
            p.add(0x200).cast::<u32>().write_unaligned(lo.index);
            p.add(0x21c).cast::<u32>().write_unaligned(9);
            assert_eq!(SetIfEntryToStack(p, FALSE), ERROR_INVALID_PARAMETER);
            p.add(0x21c).cast::<u32>().write_unaligned(MIB_IF_ADMIN_STATUS_DOWN);
            assert_eq!(SetIfEntryToStack(p, FALSE), ERROR_NOT_SUPPORTED);
            assert_eq!((raw[0], raw[MIB_IFROW_SIZE + 1]), (0x5a, 0x5a));

            // Positive round-trip on a non-loopback interface, restored via Drop.
            if let Some(nic) = ifaces.iter().find(|i| !i.is_loopback()) {
                struct RestoreIf(u64, bool);
                impl Drop for RestoreIf {
                    fn drop(&mut self) {
                        admin::set_interface_status_local(self.0, self.1);
                    }
                }
                let orig_up = nic.is_up();
                let _restore = RestoreIf(nic.luid(), orig_up);

                let toggled_status = if orig_up {
                    MIB_IF_ADMIN_STATUS_DOWN
                } else {
                    MIB_IF_ADMIN_STATUS_UP
                };
                p.add(0x200).cast::<u32>().write_unaligned(nic.index);
                p.add(0x21c).cast::<u32>().write_unaligned(toggled_status);

                if !admin::can_write() {
                    assert_eq!(SetIfEntryToStack(p, FALSE), ERROR_ACCESS_DENIED);
                }

                let _admin = crate::advapi32::test_admin_token();
                assert_eq!(SetIfEntryToStack(p, TRUE), ERROR_SUCCESS);
                assert_eq!((raw[0], raw[MIB_IFROW_SIZE + 1]), (0x5a, 0x5a));

                // Interoperating readers: GetIfEntry and GetIfEntryFromStack observe the change.
                let mut read_row = [0u8; MIB_IFROW_SIZE];
                read_row.as_mut_ptr().add(0x200).cast::<u32>().write_unaligned(nic.index);
                assert_eq!(GetIfEntry(read_row.as_mut_ptr()), ERROR_SUCCESS);
                assert_eq!(
                    read_row.as_ptr().add(0x21c).cast::<u32>().read_unaligned(),
                    toggled_status
                );

                let mut stack_row = [0u8; MIB_IFROW_SIZE];
                assert_eq!(
                    GetIfEntryFromStack(stack_row.as_mut_ptr(), nic.index, TRUE),
                    ERROR_SUCCESS
                );
                assert_eq!(
                    stack_row.as_ptr().add(0x21c).cast::<u32>().read_unaligned(),
                    toggled_status
                );

                // Restore via SetIfEntryToStack and confirm readback matches original state.
                let orig_status = if orig_up {
                    MIB_IF_ADMIN_STATUS_UP
                } else {
                    MIB_IF_ADMIN_STATUS_DOWN
                };
                p.add(0x21c).cast::<u32>().write_unaligned(orig_status);
                assert_eq!(SetIfEntryToStack(p, FALSE), ERROR_SUCCESS);
                assert_eq!(
                    GetIfEntryFromStack(stack_row.as_mut_ptr(), nic.index, FALSE),
                    ERROR_SUCCESS
                );
                assert_eq!(
                    stack_row.as_ptr().add(0x21c).cast::<u32>().read_unaligned(),
                    orig_status
                );
            }
        }
    }

    #[test]
    fn set_ip_forward_and_route_entry_to_stack_interoperate_and_clean_up() {
        unsafe {
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            let lo = ifaces.iter().find(|i| i.is_loopback()).expect("loopback");
            let lo_idx = lo.index;
            let base_metric = lo.metric().max(1);

            // Null / unmapped pointers.
            assert_eq!(SetIpForwardEntryToStack(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(SetIpRouteEntryToStack(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetIpForwardEntryToStack(0x1000usize as *const u8),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetIpRouteEntryToStack(0x1000usize as *const u8),
                ERROR_INVALID_PARAMETER
            );

            // Invalid mask, host bits set, bad type, bad proto, unknown interface, low metric.
            let bad_mask = make_fwd_row(
                [198, 51, 100, 0],
                [255, 0, 255, 0],
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 10,
            );
            assert_eq!(
                SetIpForwardEntryToStack(bad_mask.as_ptr().cast()),
                ERROR_INVALID_PARAMETER
            );
            let bad_type = make_route_entry(
                [198, 51, 100, 0],
                [255, 255, 255, 0],
                [0; 4],
                lo_idx,
                9,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 10,
            );
            assert_eq!(
                SetIpRouteEntryToStack(bad_type.as_ptr().cast()),
                ERROR_INVALID_PARAMETER
            );
            let unknown_if = make_fwd_row(
                [198, 51, 100, 0],
                [255, 255, 255, 0],
                [0; 4],
                0x00ff_fffe,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 10,
            );
            assert_eq!(
                SetIpForwardEntryToStack(unknown_if.as_ptr().cast()),
                ERROR_FILE_NOT_FOUND
            );

            // RFC 5737 TEST-NET-2 prefix strictly in guest overlay; ensure cleanup on Drop.
            let dest = [198, 51, 100, 128];
            let mask = [255, 255, 255, 192];
            struct CleanupRoute(u32, [u8; 4], [u8; 4]);
            impl Drop for CleanupRoute {
                fn drop(&mut self) {
                    let _admin = crate::advapi32::test_admin_token();
                    let del = make_fwd_row(
                        self.1,
                        self.2,
                        [0; 4],
                        self.0,
                        MIB_IPROUTE_TYPE_INVALID,
                        MIB_IPROUTE_PROTO_NETMGMT,
                        0,
                    );
                    unsafe {
                        let _ = SetIpForwardEntryToStack(del.as_ptr().cast());
                    }
                }
            }
            let _cleanup = CleanupRoute(lo_idx, dest, mask);

            let mut fwd_raw = [0x6bu8; MIB_IPFORWARDROW_SIZE + 2];
            let fwd_p = fwd_raw.as_mut_ptr().add(1);
            let create_row = make_fwd_row(
                dest,
                mask,
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 40,
            );
            fwd_p.cast::<[u32; 14]>().write_unaligned(create_row);

            if !admin::can_write() {
                assert_eq!(SetIpForwardEntryToStack(fwd_p), ERROR_ACCESS_DENIED);
            }

            let _admin = crate::advapi32::test_admin_token();

            // 1. Create via SetIpForwardEntryToStack (unaligned), read via GetIpForwardTableFromStack.
            assert_eq!(SetIpForwardEntryToStack(fwd_p), ERROR_SUCCESS);
            assert_eq!((fwd_raw[0], fwd_raw[MIB_IPFORWARDROW_SIZE + 1]), (0x6b, 0x6b));
            assert_eq!(find_forward_metric(dest, mask, lo_idx), Some(base_metric + 40));

            // 2. Update metric via SetIpRouteEntryToStack (unaligned) using 127.0.0.1 local next hop.
            let mut rte_raw = [0x7cu8; IP_ROUTE_ENTRY_SIZE + 2];
            let rte_p = rte_raw.as_mut_ptr().add(1);
            let update_rte = make_route_entry(
                dest,
                mask,
                [127, 0, 0, 1],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 75,
            );
            rte_p.cast::<[u32; 13]>().write_unaligned(update_rte);
            assert_eq!(SetIpRouteEntryToStack(rte_p), ERROR_SUCCESS);
            assert_eq!((rte_raw[0], rte_raw[IP_ROUTE_ENTRY_SIZE + 1]), (0x7c, 0x7c));
            assert_eq!(find_forward_metric(dest, mask, lo_idx), Some(base_metric + 75));

            // 3. Delete via SetIpForwardEntryToStack(dwForwardType = 2); second delete -> ERROR_NOT_FOUND.
            let del_row = make_fwd_row(
                dest,
                mask,
                [127, 0, 0, 1],
                lo_idx,
                MIB_IPROUTE_TYPE_INVALID,
                0,
                0,
            );
            fwd_p.cast::<[u32; 14]>().write_unaligned(del_row);
            assert_eq!(SetIpForwardEntryToStack(fwd_p), ERROR_SUCCESS);
            assert_eq!(find_forward_metric(dest, mask, lo_idx), None);
            assert_eq!(SetIpForwardEntryToStack(fwd_p), ERROR_NOT_FOUND);

            // 4. Create via SetIpRouteEntryToStack, delete via SetIpRouteEntryToStack(ire_type = 2).
            let create_rte = make_route_entry(
                dest,
                mask,
                [198, 51, 100, 1],
                lo_idx,
                MIB_IPROUTE_TYPE_INDIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 90,
            );
            rte_p.cast::<[u32; 13]>().write_unaligned(create_rte);
            assert_eq!(SetIpRouteEntryToStack(rte_p), ERROR_SUCCESS);
            assert_eq!(find_forward_metric(dest, mask, lo_idx), Some(base_metric + 90));

            let del_rte = make_route_entry(
                dest,
                mask,
                [198, 51, 100, 1],
                lo_idx,
                MIB_IPROUTE_TYPE_INVALID,
                0,
                0,
            );
            rte_p.cast::<[u32; 13]>().write_unaligned(del_rte);
            assert_eq!(SetIpRouteEntryToStack(rte_p), ERROR_SUCCESS);
            assert_eq!(find_forward_metric(dest, mask, lo_idx), None);
            assert_eq!(SetIpRouteEntryToStack(rte_p), ERROR_NOT_FOUND);
        }
    }

    #[test]
    fn set_ip_net_entry_to_stack_creates_updates_flushes_and_deletes() {
        unsafe {
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            let lo = ifaces.iter().find(|i| i.is_loopback()).expect("loopback");
            let lo_idx = lo.index;
            let test_ip = [198, 51, 100, 194];

            struct CleanupNet(u32, [u8; 4]);
            impl Drop for CleanupNet {
                fn drop(&mut self) {
                    let _admin = crate::advapi32::test_admin_token();
                    let del = StackIpNetRow {
                        index: self.0,
                        phys_addr_len: 0,
                        phys_addr: [0; 8],
                        addr: self.1,
                        kind: MIB_IPNET_TYPE_INVALID,
                    };
                    unsafe {
                        let _ = SetIpNetEntryToStack((&del as *const StackIpNetRow).cast(), FALSE);
                    }
                }
            }
            let _cleanup = CleanupNet(lo_idx, test_ip);

            // Null / unmapped / invalid fields.
            assert_eq!(SetIpNetEntryToStack(null(), FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetIpNetEntryToStack(0x1000usize as *const u8, TRUE),
                ERROR_INVALID_PARAMETER
            );
            let bad_kind = StackIpNetRow {
                index: lo_idx,
                phys_addr_len: 6,
                phys_addr: [0x02, 0x94, 0, 0, 0, 1, 0, 0],
                addr: test_ip,
                kind: 5,
            };
            assert_eq!(
                SetIpNetEntryToStack((&bad_kind as *const StackIpNetRow).cast(), FALSE),
                ERROR_INVALID_PARAMETER
            );
            let bad_len = StackIpNetRow {
                kind: MIB_IPNET_TYPE_STATIC,
                phys_addr_len: 9,
                ..bad_kind
            };
            assert_eq!(
                SetIpNetEntryToStack((&bad_len as *const StackIpNetRow).cast(), FALSE),
                ERROR_INVALID_PARAMETER
            );
            let bad_if = StackIpNetRow {
                index: 0x00ff_fffe,
                kind: MIB_IPNET_TYPE_STATIC,
                ..bad_kind
            };
            assert_eq!(
                SetIpNetEntryToStack((&bad_if as *const StackIpNetRow).cast(), FALSE),
                ERROR_INVALID_PARAMETER
            );

            let mut raw = [0x8du8; MIB_IPNETROW_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);
            let dyn_row = StackIpNetRow {
                index: lo_idx,
                phys_addr_len: 6,
                phys_addr: [0x02, 0x94, 0x01, 0x02, 0x03, 0x04, 0, 0],
                addr: test_ip,
                kind: MIB_IPNET_TYPE_DYNAMIC,
            };
            p.cast::<StackIpNetRow>().write_unaligned(dyn_row);

            if !admin::can_write() {
                assert_eq!(SetIpNetEntryToStack(p, FALSE), ERROR_ACCESS_DENIED);
            }

            let _admin = crate::advapi32::test_admin_token();

            // 1. Create dynamic neighbour via unaligned pointer; read via GetIpNetTableFromStack & SendARP.
            assert_eq!(SetIpNetEntryToStack(p, TRUE), ERROR_SUCCESS);
            assert_eq!((raw[0], raw[MIB_IPNETROW_SIZE + 1]), (0x8d, 0x8d));
            assert_eq!(
                find_net_row(lo_idx, test_ip),
                Some(([0x02, 0x94, 0x01, 0x02, 0x03, 0x04, 0, 0], 6, MIB_IPNET_TYPE_DYNAMIC))
            );
            let mut mac_out = [0u8; 8];
            let mut mac_len = 6u32;
            assert_eq!(
                SendARP(u32::from_ne_bytes(test_ip), 0, mac_out.as_mut_ptr(), &mut mac_len),
                ERROR_SUCCESS
            );
            assert_eq!(mac_len, 6);
            assert_eq!(&mac_out[..6], &[0x02, 0x94, 0x01, 0x02, 0x03, 0x04]);

            // 2. Upsert same entry to static with a new MAC; FlushIpNetTableFromStack retains it.
            let static_row = StackIpNetRow {
                phys_addr: [0x02, 0x94, 0xAA, 0xBB, 0xCC, 0xDD, 0, 0],
                kind: MIB_IPNET_TYPE_STATIC,
                ..dyn_row
            };
            p.cast::<StackIpNetRow>().write_unaligned(static_row);
            assert_eq!(SetIpNetEntryToStack(p, FALSE), ERROR_SUCCESS);
            assert_eq!(FlushIpNetTableFromStack(lo_idx), ERROR_SUCCESS);
            assert_eq!(
                find_net_row(lo_idx, test_ip),
                Some(([0x02, 0x94, 0xAA, 0xBB, 0xCC, 0xDD, 0, 0], 6, MIB_IPNET_TYPE_STATIC))
            );

            // 3. Delete via dwType = 2; second delete returns ERROR_NOT_FOUND.
            let del_row = StackIpNetRow {
                kind: MIB_IPNET_TYPE_INVALID,
                phys_addr_len: 0,
                phys_addr: [0; 8],
                ..static_row
            };
            p.cast::<StackIpNetRow>().write_unaligned(del_row);
            assert_eq!(SetIpNetEntryToStack(p, FALSE), ERROR_SUCCESS);
            assert_eq!(find_net_row(lo_idx, test_ip), None);
            assert_eq!(SetIpNetEntryToStack(p, FALSE), ERROR_NOT_FOUND);
        }
    }

    #[test]
    fn set_ip_stats_to_stack_validates_full_struct_and_updates_guest_ttl() {
        struct RestoreTtl(u8);
        impl Drop for RestoreTtl {
            fn drop(&mut self) {
                admin::set_ipv4_default_ttl_local(self.0);
            }
        }
        let _restore = RestoreTtl(admin::ipv4_default_ttl().unwrap_or(0));

        unsafe {
            assert_eq!(SetIpStatsToStack(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetIpStatsToStack(0x1000usize as *const u8),
                ERROR_INVALID_PARAMETER
            );

            // Short buffer (< 92 bytes before NOACCESS page) rejected cleanly.
            let pages = VirtualAlloc(null_mut(), 0x8000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(pages.cast::<u8>().add(0x4000).cast(), 0x4000, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            let short_stats = pages.cast::<u8>().add(0x4000 - 16);
            short_stats.cast::<[u32; 2]>().write_unaligned([2, 64]);
            assert_eq!(SetIpStatsToStack(short_stats), ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);

            let mut raw = [0x9eu8; MIB_IPSTATS_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);
            p.write_bytes(0, MIB_IPSTATS_SIZE);

            // Invalid forwarding / TTL rejected before ACL.
            p.cast::<[u32; 2]>().write_unaligned([0, 64]);
            assert_eq!(SetIpStatsToStack(p), ERROR_INVALID_PARAMETER);
            p.cast::<[u32; 2]>().write_unaligned([2, 256]);
            assert_eq!(SetIpStatsToStack(p), ERROR_INVALID_PARAMETER);

            p.cast::<[u32; 2]>().write_unaligned([2, 73]);
            if !admin::can_write() {
                assert_eq!(SetIpStatsToStack(p), ERROR_ACCESS_DENIED);
            }

            let _admin = crate::advapi32::test_admin_token();
            assert_eq!(SetIpStatsToStack(p), ERROR_SUCCESS);
            assert_eq!((raw[0], raw[MIB_IPSTATS_SIZE + 1]), (0x9e, 0x9e));

            let mut pub_stats = [0u32; MIB_IPSTATS_SIZE / 4];
            let mut stack_stats = [0u32; MIB_IPSTATS_SIZE / 4];
            assert_eq!(GetIpStatistics(pub_stats.as_mut_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(GetIpStatsFromStack(stack_stats.as_mut_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(pub_stats[1], 73);
            assert_eq!(stack_stats[1], 73);

            // Forwarding=1 rejected with ERROR_NOT_SUPPORTED without mutating TTL.
            p.cast::<[u32; 2]>().write_unaligned([1, 99]);
            assert_eq!(SetIpStatsToStack(p), ERROR_NOT_SUPPORTED);
            assert_eq!(GetIpStatsFromStack(stack_stats.as_mut_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(stack_stats[1], 73);

            // MIB_USE_CURRENT_FORWARDING + MIB_USE_CURRENT_TTL succeeds as a no-op.
            p.cast::<[u32; 2]>().write_unaligned([u32::MAX, u32::MAX]);
            assert_eq!(SetIpStatsToStack(p), ERROR_SUCCESS);
            assert_eq!(GetIpStatsFromStack(stack_stats.as_mut_ptr().cast()), ERROR_SUCCESS);
            assert_eq!(stack_stats[1], 73);
        }
    }

    #[test]
    fn set_tcp_entry_to_stack_aborts_only_guest_loopback_connection() {
        struct Sockets {
            wsa: bool,
            handles: [usize; 3],
        }
        impl Drop for Sockets {
            fn drop(&mut self) {
                unsafe {
                    for h in self.handles {
                        if h != usize::MAX {
                            let _ = ws2_32::closesocket(h);
                        }
                    }
                    if self.wsa {
                        let _ = ws2_32::WSACleanup();
                    }
                }
            }
        }

        unsafe {
            assert_eq!(SetTcpEntryToStack(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetTcpEntryToStack(0x1000usize as *const u8),
                ERROR_INVALID_PARAMETER
            );

            let mut wsa_data = [0u8; 408];
            assert_eq!(ws2_32::WSAStartup(0x0202, wsa_data.as_mut_ptr()), 0);
            let mut socks = Sockets {
                wsa: true,
                handles: [usize::MAX; 3],
            };
            let listener = ws2_32::socket(2, libc::SOCK_STREAM, 0);
            let client = ws2_32::socket(2, libc::SOCK_STREAM, 0);
            assert_ne!(listener, usize::MAX);
            assert_ne!(client, usize::MAX);
            socks.handles[0] = listener;
            socks.handles[1] = client;

            let mut listen_addr = [0u8; 16];
            listen_addr[0] = 2; // AF_INET
            listen_addr[4..8].copy_from_slice(&[127, 0, 0, 1]);
            assert_eq!(ws2_32::bind(listener, listen_addr.as_ptr(), 16), 0);
            assert_eq!(ws2_32::listen(listener, 1), 0);
            let mut addr_len = 16i32;
            assert_eq!(
                ws2_32::getsockname(listener, listen_addr.as_mut_ptr(), &mut addr_len),
                0
            );
            assert_eq!(ws2_32::connect(client, listen_addr.as_ptr(), 16), 0);
            let accepted = ws2_32::accept(listener, null_mut(), null_mut());
            assert_ne!(accepted, usize::MAX);
            socks.handles[2] = accepted;

            let mut client_addr = [0u8; 16];
            let mut client_len = 16i32;
            assert_eq!(
                ws2_32::getsockname(client, client_addr.as_mut_ptr(), &mut client_len),
                0
            );

            let mut raw = [0x4eu8; MIB_TCPROW_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);
            let mut row = [0u8; MIB_TCPROW_SIZE];
            row[0..4].copy_from_slice(&5u32.to_le_bytes()); // ESTAB -> invalid for SetTcpEntryToStack
            row[4..8].copy_from_slice(&client_addr[4..8]);
            row[8..10].copy_from_slice(&client_addr[2..4]);
            row[12..16].copy_from_slice(&listen_addr[4..8]);
            row[16..18].copy_from_slice(&listen_addr[2..4]);
            std::ptr::copy_nonoverlapping(row.as_ptr(), p, MIB_TCPROW_SIZE);
            assert_eq!(SetTcpEntryToStack(p), ERROR_INVALID_PARAMETER);

            // Switch state to MIB_TCP_STATE_DELETE_TCB (12).
            p.cast::<u32>().write_unaligned(MIB_TCP_STATE_DELETE_TCB);
            if !admin::can_write() {
                assert_eq!(SetTcpEntryToStack(p), ERROR_ACCESS_DENIED);
            }

            let _admin = crate::advapi32::test_admin_token();
            assert_eq!(SetTcpEntryToStack(p), ERROR_SUCCESS);
            assert_eq!((raw[0], raw[MIB_TCPROW_SIZE + 1]), (0x4e, 0x4e));

            // Second abort of the same flow returns ERROR_NOT_FOUND.
            assert_eq!(SetTcpEntryToStack(p), ERROR_NOT_FOUND);

            // Verify the aborted client flow is no longer listed as ESTABLISHED in GetTcpTableFromStack.
            let mut tcp_sz = 0u32;
            let probe = super::super::GetTcpTable(null_mut(), &mut tcp_sz, TRUE);
            assert!(probe == ERROR_INSUFFICIENT_BUFFER || probe == ERROR_SUCCESS);
            let cap = (tcp_sz as usize).max(4) + 16 * MIB_TCPROW_SIZE;
            let mut tbl = vec![0u8; cap];
            assert_eq!(
                GetTcpTableFromStack(tbl.as_mut_ptr(), cap as u32, TRUE),
                ERROR_SUCCESS
            );
            let cnt = tbl.as_ptr().cast::<u32>().read_unaligned() as usize;
            let client_port = u16::from_ne_bytes([client_addr[2], client_addr[3]]) as u32;
            let listen_port = u16::from_ne_bytes([listen_addr[2], listen_addr[3]]) as u32;
            for i in 0..cnt {
                let entry = tbl.as_ptr().add(4 + i * MIB_TCPROW_SIZE);
                let laddr = entry.add(4).cast::<[u8; 4]>().read_unaligned();
                let lport = entry.add(8).cast::<u32>().read_unaligned() & 0xffff;
                let raddr = entry.add(12).cast::<[u8; 4]>().read_unaligned();
                let rport = entry.add(16).cast::<u32>().read_unaligned() & 0xffff;
                assert!(
                    !(laddr == [127, 0, 0, 1]
                        && lport == client_port
                        && raddr == [127, 0, 0, 1]
                        && rport == listen_port),
                    "aborted guest loopback flow must not remain in GetTcpTableFromStack"
                );
            }
        }
    }

    #[test]
    fn restricted_multihop_and_last_reference_use_distinct_change_lists() {
        use crate::kernel32::file::OVERLAPPED;
        use crate::kernel32::threads::{CreateEventW, WaitForSingleObject};
        use crate::misc::iphlpapi::NotifyRouteChangeEx;
        unsafe {
            let _admin = crate::advapi32::test_admin_token();
            let interfaces = try_enumerate_host_interfaces().unwrap();
            let lo = interfaces.iter().find(|i| i.is_loopback()).unwrap();
            let row = make_route_entry([192, 0, 2, 81], [255; 4], [0; 4], lo.index, 3, 3, 245);
            let mut del = row;
            del[7] = 2;
            let add = build_multihop_entry(1, 0, row, &[]);
            let mut ov: [OVERLAPPED; 2] = std::mem::zeroed();
            let mut dev = null_mut();
            let events = [CreateEventW(null_mut(), 1, 1, null()), CreateEventW(null_mut(), 1, 1, null())];
            let arm = |i: usize, request: &mut OVERLAPPED, dev: &mut _| {
                request.h_event = events[i];
                assert_eq!(NotifyRouteChangeEx(dev, std::ptr::from_mut(request).cast(), i as i32), 997);
                assert_eq!(WaitForSingleObject(events[i], 0), 258);
            };
            arm(0, &mut ov[0], &mut dev);
            arm(1, &mut ov[1], &mut dev);
            assert_eq!(SetIpMultihopRouteEntryToStack(add.as_ptr()), 0);
            assert_eq!(WaitForSingleObject(events[0], 1000), 0);
            assert_eq!(WaitForSingleObject(events[1], 0), 258);
            assert_eq!(SetRouteWithRef(row.as_ptr().cast()), 0);
            assert_eq!(WaitForSingleObject(events[1], 1000), 0);
            arm(0, &mut ov[0], &mut dev);
            arm(1, &mut ov[1], &mut dev);
            assert_eq!(SetRouteWithRef(del.as_ptr().cast()), 0);
            for event in events {
                assert_eq!(WaitForSingleObject(event, 0), 258);
            }
            assert_eq!(SetRouteWithRef(del.as_ptr().cast()), 0);
            for event in events {
                assert_eq!(WaitForSingleObject(event, 1000), 0);
                assert!(crate::handles::close(event));
            }
        }
    }

    #[test]
    fn referenced_route_lives_until_last_release_or_unconditional_delete() {
        unsafe {
            let _token = crate::advapi32::test_admin_token();
            let interfaces = try_enumerate_host_interfaces().unwrap();
            let lo = interfaces.iter().find(|i| i.is_loopback()).unwrap();
            let dest = [198, 51, 100, 172];
            let mask = [255; 4];
            let mut row = make_route_entry(dest, mask, [0; 4], lo.index, 3, 3, 251);
            let mut del = row;
            del[7] = 2;
            let get = || find_forward_metric(dest, mask, lo.index);
            assert_eq!(SetRouteWithRef(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(SetRouteWithRef(row.as_ptr().cast()), 0);
            row[2] += 1;
            assert_eq!(SetRouteWithRef(row.as_ptr().cast()), 0);
            assert_eq!(get(), Some(252));
            assert_eq!(SetRouteWithRef(del.as_ptr().cast()), 0);
            assert_eq!(get(), Some(252));
            assert_eq!(SetRouteWithRef(del.as_ptr().cast()), 0);
            assert_eq!(get(), None);
            assert_eq!(SetIpRouteEntryToStack(row.as_ptr().cast()), 0);
            assert_eq!(SetRouteWithRef(row.as_ptr().cast()), 0);
            assert_eq!(SetRouteWithRef(del.as_ptr().cast()), 0);
            assert_eq!(get(), Some(252));
            assert_eq!(SetRouteWithRef(row.as_ptr().cast()), 0);
            assert_eq!(SetIpRouteEntryToStack(del.as_ptr().cast()), 0);
            assert_eq!(get(), None);
        }
    }

    #[test]
    fn set_block_routes_validates_buffers_stages_and_round_trips() {
        unsafe {
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            let lo = ifaces.iter().find(|i| i.is_loopback()).expect("loopback");
            let lo_idx = lo.index;
            let base_metric = lo.metric().max(1);

            let d1 = [198, 51, 100, 64];
            let d2 = [198, 51, 100, 192];
            let mask = [255, 255, 255, 192];
            let gw = [198, 51, 100, 1];

            struct CleanupBlock(u32, [u8; 4], [u8; 4], [u8; 4], [u8; 4]);
            impl Drop for CleanupBlock {
                fn drop(&mut self) {
                    let _admin = crate::advapi32::test_admin_token();
                    let r1 = make_route_entry(
                        self.1,
                        self.3,
                        [0; 4],
                        self.0,
                        MIB_IPROUTE_TYPE_INVALID,
                        0,
                        0,
                    );
                    let r2 = make_route_entry(
                        self.2,
                        self.3,
                        self.4,
                        self.0,
                        MIB_IPROUTE_TYPE_INVALID,
                        0,
                        0,
                    );
                    unsafe {
                        let _ = SetIpRouteEntryToStack(r1.as_ptr().cast());
                        let _ = SetIpRouteEntryToStack(r2.as_ptr().cast());
                    }
                }
            }
            let _cleanup = CleanupBlock(lo_idx, d1, d2, mask, gw);

            let valid_entry = make_route_entry(
                d1,
                mask,
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 30,
            );
            let one_block = build_route_block(&[valid_entry]);
            let mut out_len = 4u32;
            let mut st = [0i32; 4];

            // Null / unmapped pointers and invalid counts.
            assert_eq!(
                SetBlockRoutes(null(), &mut out_len, st.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetBlockRoutes(one_block.as_ptr(), null_mut(), st.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetBlockRoutes(
                    one_block.as_ptr(),
                    0x1000usize as *mut u32,
                    st.as_mut_ptr(),
                ),
                ERROR_INVALID_PARAMETER
            );
            let mut zero_block = [0u8; BLOCK_ROUTES_MIN_SIZE];
            assert_eq!(
                SetBlockRoutes(zero_block.as_ptr(), &mut out_len, st.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );
            zero_block[0..4].copy_from_slice(&((MAX_BLOCK_ROUTES + 1) as u32).to_le_bytes());
            assert_eq!(
                SetBlockRoutes(zero_block.as_ptr(), &mut out_len, st.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );

            // Truncated input block and read-only output / out_len before NOACCESS page.
            let pages = VirtualAlloc(null_mut(), 0x8000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.cast::<u8>().add(0x4000).cast(),
                    0x4000,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let short_block = pages.cast::<u8>().add(0x4000 - 80);
            short_block.cast::<u32>().write_unaligned(2);
            assert_eq!(
                SetBlockRoutes(short_block, &mut out_len, st.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );

            // Non-admin rejected without mutating out_len, statuses, or tables.
            if !admin::can_write() {
                let mut cap = 4u32;
                let mut untouched = [0x1122_3344i32; 1];
                assert_eq!(
                    SetBlockRoutes(one_block.as_ptr(), &mut cap, untouched.as_mut_ptr()),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(cap, 4);
                assert_eq!(untouched[0], 0x1122_3344);
                assert_eq!(find_forward_metric(d1, mask, lo_idx), None);
            }

            let _admin = crate::advapi32::test_admin_token();

            // Read-only out_len rejected with ERROR_NOACCESS.
            pages.cast::<u32>().write_unaligned(16);
            assert_eq!(
                VirtualProtect(pages, 0x4000, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(
                SetBlockRoutes(one_block.as_ptr(), pages.cast(), st.as_mut_ptr()),
                ERROR_NOACCESS
            );
            // Read-only statuses rejected with ERROR_NOACCESS without adding routes.
            let mut ro_cap = 4u32;
            assert_eq!(
                SetBlockRoutes(one_block.as_ptr(), &mut ro_cap, pages.cast()),
                ERROR_NOACCESS
            );
            assert_eq!(ro_cap, 4);
            assert_eq!(find_forward_metric(d1, mask, lo_idx), None);

            // Restore RW on first page to test truncated statuses straddling NOACCESS.
            assert_eq!(
                VirtualProtect(pages, 0x4000, PAGE_READWRITE, &mut old_prot),
                TRUE
            );
            let two_block = build_route_block(&[valid_entry, valid_entry]);
            let mut trunc_cap = 8u32;
            let trunc_statuses = pages.cast::<u8>().add(0x4000 - 4).cast::<i32>();
            assert_eq!(
                SetBlockRoutes(two_block.as_ptr(), &mut trunc_cap, trunc_statuses),
                ERROR_NOACCESS
            );
            assert_eq!(trunc_cap, 8);
            assert_eq!(find_forward_metric(d1, mask, lo_idx), None);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);

            // Short output buffer reports required 4*N bytes and leaves statuses/tables untouched.
            let mut probe_len = 0u32;
            assert_eq!(
                SetBlockRoutes(two_block.as_ptr(), &mut probe_len, null_mut()),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(probe_len, 8);
            let mut short_len = 4u32;
            let mut guard_st = [0x5555_5555i32; 2];
            assert_eq!(
                SetBlockRoutes(two_block.as_ptr(), &mut short_len, guard_st.as_mut_ptr()),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(short_len, 8);
            assert_eq!(guard_st, [0x5555_5555; 2]);
            assert_eq!(find_forward_metric(d1, mask, lo_idx), None);

            // Null statuses with sufficient cap or overlapping out_len/statuses rejected.
            let mut cap_ok = 8u32;
            assert_eq!(
                SetBlockRoutes(two_block.as_ptr(), &mut cap_ok, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            let mut alias_buf = [8u32, 0, 0];
            assert_eq!(
                SetBlockRoutes(
                    two_block.as_ptr(),
                    alias_buf.as_mut_ptr(),
                    alias_buf.as_mut_ptr().cast(),
                ),
                ERROR_INVALID_PARAMETER
            );

            // Unaligned mixed batch: valid direct + dest loopback + dest multicast + valid indirect.
            let lo_dest = make_route_entry(
                [127, 0, 0, 0],
                [255, 0, 0, 0],
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 10,
            );
            let mcast_dest = make_route_entry(
                [224, 0, 0, 0],
                [240, 0, 0, 0],
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 10,
            );
            let indirect_entry = make_route_entry(
                d2,
                mask,
                gw,
                lo_idx,
                MIB_IPROUTE_TYPE_INDIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 50,
            );
            let mixed = build_route_block(&[valid_entry, lo_dest, mcast_dest, indirect_entry]);
            let mut raw_blk = vec![0x3au8; mixed.len() + 2];
            raw_blk[1..1 + mixed.len()].copy_from_slice(&mixed);
            let mut raw_len = [0x4bu8; 6];
            raw_len[1..5].copy_from_slice(&16u32.to_le_bytes());
            let mut raw_st = [0x5cu8; 18];

            assert_eq!(
                SetBlockRoutes(
                    raw_blk.as_ptr().add(1),
                    raw_len.as_mut_ptr().add(1).cast(),
                    raw_st.as_mut_ptr().add(1).cast(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!((raw_blk[0], raw_blk[mixed.len() + 1]), (0x3a, 0x3a));
            assert_eq!((raw_len[0], raw_len[5]), (0x4b, 0x4b));
            assert_eq!((raw_st[0], raw_st[17]), (0x5c, 0x5c));
            assert_eq!(
                u32::from_le_bytes(raw_len[1..5].try_into().unwrap()),
                16
            );
            let out_statuses: [i32; 4] = std::array::from_fn(|i| {
                i32::from_le_bytes(raw_st[1 + i * 4..5 + i * 4].try_into().unwrap())
            });
            assert_eq!(
                out_statuses,
                [0, STATUS_INVALID_PARAMETER, STATUS_INVALID_PARAMETER, 0]
            );
            assert_eq!(find_forward_metric(d1, mask, lo_idx), Some(base_metric + 30));
            assert_eq!(
                find_forward_metric_hop(d2, mask, gw, lo_idx),
                Some(base_metric + 50)
            );

            // Delete both routes plus a duplicate delete in one batch.
            let del1 = make_route_entry(d1, mask, [0; 4], lo_idx, MIB_IPROUTE_TYPE_INVALID, 0, 0);
            let del2 = make_route_entry(d2, mask, gw, lo_idx, MIB_IPROUTE_TYPE_INVALID, 0, 0);
            let del_blk = build_route_block(&[del1, del2, del1]);
            let mut del_len = 12u32;
            let mut del_st = [0i32; 3];
            assert_eq!(
                SetBlockRoutes(del_blk.as_ptr(), &mut del_len, del_st.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(del_len, 12);
            assert_eq!(del_st, [0, 0, STATUS_INVALID_PARAMETER]);
            assert_eq!(find_forward_metric(d1, mask, lo_idx), None);
            assert_eq!(find_forward_metric_hop(d2, mask, gw, lo_idx), None);
        }
    }

    #[test]
    fn set_ip_multihop_route_entry_to_stack_validates_and_round_trips() {
        unsafe {
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            let lo = ifaces.iter().find(|i| i.is_loopback()).expect("loopback");
            let lo_idx = lo.index;
            let base_metric = lo.metric().max(1);

            let d_single = [198, 51, 100, 0];
            let d_multi = [198, 51, 100, 64];
            let mask = [255, 255, 255, 192];
            let hop1 = [198, 51, 100, 10];
            let hop2 = [198, 51, 100, 11];

            struct CleanupMultihop(u32, [u8; 4], [u8; 4], [u8; 4], [u8; 4], [u8; 4]);
            impl Drop for CleanupMultihop {
                fn drop(&mut self) {
                    let _admin = crate::advapi32::test_admin_token();
                    for (d, nh) in [(self.1, [0; 4]), (self.2, self.4), (self.2, self.5)] {
                        let del = make_route_entry(
                            d,
                            self.3,
                            nh,
                            self.0,
                            MIB_IPROUTE_TYPE_INVALID,
                            0,
                            0,
                        );
                        unsafe {
                            let _ = SetIpRouteEntryToStack(del.as_ptr().cast());
                        }
                    }
                }
            }
            let _cleanup = CleanupMultihop(lo_idx, d_single, d_multi, mask, hop1, hop2);

            // Null / unmapped pointers.
            assert_eq!(SetIpMultihopRouteEntryToStack(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetIpMultihopRouteEntryToStack(0x1000usize as *const u8),
                ERROR_INVALID_PARAMETER
            );

            // Truncated buffers before NOACCESS: 60B for count=1 (needs 76B) and 76B for count=3 (needs 92B).
            let pages = VirtualAlloc(null_mut(), 0x8000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.cast::<u8>().add(0x4000).cast(),
                    0x4000,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let short_1 = pages.cast::<u8>().add(0x4000 - 60);
            short_1.cast::<[u32; 2]>().write_unaligned([1, 0]);
            assert_eq!(SetIpMultihopRouteEntryToStack(short_1), ERROR_INVALID_PARAMETER);

            let short_3 = pages.cast::<u8>().add(0x4000 - MULTIHOP_MIN_SIZE);
            short_3.cast::<[u32; 2]>().write_unaligned([3, 0]);
            assert_eq!(SetIpMultihopRouteEntryToStack(short_3), ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);

            let single_add = make_route_entry(
                d_single,
                mask,
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 20,
            );
            let single_del = make_route_entry(
                d_single,
                mask,
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_INVALID,
                0,
                0,
            );

            // Count=0 add -> invalid; count=0 delete (prefix flush) -> unsupported; flags!=0 rejected.
            assert_eq!(
                SetIpMultihopRouteEntryToStack(build_multihop_entry(0, 0, single_add, &[]).as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(build_multihop_entry(0, 0, single_del, &[]).as_ptr()),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(
                    build_multihop_entry(1, IMRE_FLAG_FLUSH_PREFIX, single_add, &[]).as_ptr()
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(build_multihop_entry(1, 2, single_add, &[]).as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(
                    build_multihop_entry((MAX_MULTIHOP_NEXT_HOPS + 1) as u32, 0, single_add, &[])
                        .as_ptr()
                ),
                ERROR_INVALID_PARAMETER
            );

            // Destination loopback / multicast rejected.
            let bad_lo = make_route_entry(
                [127, 0, 0, 0],
                [255, 0, 0, 0],
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 10,
            );
            let bad_mc = make_route_entry(
                [224, 0, 0, 0],
                [240, 0, 0, 0],
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 10,
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(build_multihop_entry(1, 0, bad_lo, &[]).as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(build_multihop_entry(1, 0, bad_mc, &[]).as_ptr()),
                ERROR_INVALID_PARAMETER
            );

            // Unaligned 76-byte count=1 struct with sentinels; enforce admin first.
            let mh_bytes = build_multihop_entry(1, 0, single_add, &[]);
            assert_eq!(mh_bytes.len(), MULTIHOP_MIN_SIZE);
            let mut raw = [0x6du8; MULTIHOP_MIN_SIZE + 2];
            raw[1..1 + MULTIHOP_MIN_SIZE].copy_from_slice(&mh_bytes);

            if !admin::can_write() {
                assert_eq!(
                    SetIpMultihopRouteEntryToStack(raw.as_ptr().add(1)),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(find_forward_metric(d_single, mask, lo_idx), None);
            }

            let _admin = crate::advapi32::test_admin_token();

            // 1. Single-hop create, update, delete, and idempotent second delete.
            assert_eq!(
                SetIpMultihopRouteEntryToStack(raw.as_ptr().add(1)),
                ERROR_SUCCESS
            );
            assert_eq!((raw[0], raw[MULTIHOP_MIN_SIZE + 1]), (0x6d, 0x6d));
            assert_eq!(
                find_forward_metric(d_single, mask, lo_idx),
                Some(base_metric + 20)
            );

            let single_upd = make_route_entry(
                d_single,
                mask,
                [0; 4],
                lo_idx,
                MIB_IPROUTE_TYPE_DIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 45,
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(build_multihop_entry(1, 0, single_upd, &[]).as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                find_forward_metric(d_single, mask, lo_idx),
                Some(base_metric + 45)
            );

            let del_bytes = build_multihop_entry(1, 0, single_del, &[]);
            assert_eq!(SetIpMultihopRouteEntryToStack(del_bytes.as_ptr()), ERROR_SUCCESS);
            assert_eq!(find_forward_metric(d_single, mask, lo_idx), None);
            assert_eq!(SetIpMultihopRouteEntryToStack(del_bytes.as_ptr()), ERROR_SUCCESS);

            // 2. Bounded true multihop (count=2): invalid second hop must not commit first hop.
            let mh_base = make_route_entry(
                d_multi,
                mask,
                hop1,
                lo_idx,
                MIB_IPROUTE_TYPE_INDIRECT,
                MIB_IPROUTE_PROTO_NETMGMT,
                base_metric + 60,
            );
            let bad_second = build_multihop_entry(
                2,
                0,
                mh_base,
                &[[9, u32::from_ne_bytes(hop2), lo_idx, 0]],
            );
            assert_eq!(
                SetIpMultihopRouteEntryToStack(bad_second.as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(find_forward_metric_hop(d_multi, mask, hop1, lo_idx), None);

            // Valid 2-hop add and delete.
            let good_two = build_multihop_entry(
                2,
                0,
                mh_base,
                &[[MIB_IPROUTE_TYPE_INDIRECT, u32::from_ne_bytes(hop2), lo_idx, 0]],
            );
            assert_eq!(good_two.len(), MULTIHOP_MIN_SIZE);
            assert_eq!(SetIpMultihopRouteEntryToStack(good_two.as_ptr()), ERROR_SUCCESS);
            assert_eq!(
                find_forward_metric_hop(d_multi, mask, hop1, lo_idx),
                Some(base_metric + 60)
            );
            assert_eq!(
                find_forward_metric_hop(d_multi, mask, hop2, lo_idx),
                Some(base_metric + 60)
            );

            let mh_del_base = make_route_entry(
                d_multi,
                mask,
                hop1,
                lo_idx,
                MIB_IPROUTE_TYPE_INVALID,
                0,
                0,
            );
            let del_two = build_multihop_entry(
                2,
                0,
                mh_del_base,
                &[[MIB_IPROUTE_TYPE_INVALID, u32::from_ne_bytes(hop2), lo_idx, 0]],
            );
            assert_eq!(SetIpMultihopRouteEntryToStack(del_two.as_ptr()), ERROR_SUCCESS);
            assert_eq!(find_forward_metric_hop(d_multi, mask, hop1, lo_idx), None);
            assert_eq!(find_forward_metric_hop(d_multi, mask, hop2, lo_idx), None);
        }
    }
}
