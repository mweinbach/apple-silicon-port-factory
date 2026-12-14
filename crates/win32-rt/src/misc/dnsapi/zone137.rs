//! Retail-verified guest-local `dnsapi.dll` authoritative-zone discovery,
//! resolver notification, and custom DNS heap callback exports replacing 3
//! Wine 12 stubs in `db/wine12_exports.tsv`:
//! - `DnsFindAuthoritativeZone`
//! - `DnsNotifyResolver`
//! - `DnsApiHeapReset`
//!
//! # Static retail ABI evidence (Microsoft Symbol Server)
//! Verified read-only via `llvm-objdump -d --no-show-raw-insn --print-imm-hex`
//! and CodeView MSF 2.0 / 7.0 PDB public symbol parsing against official
//! Microsoft retail `dnsapi.dll` builds and matched PDBs:
//! - Windows 10 x64 `dnsapi.dll` (`Machine=0x8664`, MSDL key `5B347246a8000`,
//!   SHA-256 `29ef4f6b8ca3bb8eac417371623b1605eb6e0b666e4bb9034dffa0a8cc3065ea`,
//!   matching RSDS PDB `dnsapi.pdb` `EC3C40700A18495497CC27D7915EC3561`):
//!   - `DnsFindAuthoritativeZone` (ord `#43`, RVA `0x40ff0`, WPP `WPP_SF_sDqq`):
//!     `DNS_STATUS WINAPI DnsFindAuthoritativeZone(PCSTR pszName, DWORD dwFlags,
//!     PIP4_ARRAY pServerList, PDNS_NETINFO *ppQueryResults)`.
//!     Converts UTF-8 `pszName` to UTF-16 (`Dns_StringCopyAllocate`), runs
//!     `Faz_PrivateEx` (`0x3d89c`) walking domain labels upward for an `SOA`
//!     record (`wType == 6`), validates the zone name via
//!     `Faz_ValidateZoneNameForUpdate` (`0x3df30`: rejects root `"."`,
//!     single-label zones, `"in-addr.arpa"`, and `"ip6.arpa"` with
//!     `DNS_ERROR_RCODE_SERVER_FAILURE = 9002 / 0x232a`), resolves server
//!     addresses in `buildUpdateNetworkInfoFromFAZ` (`0x3e4dc`) +
//!     `NetInfo_CreateForUpdate` (`0x3fbc8`), converts to XP/x64 `DNS_NETINFO`
//!     via `XpNetinfo_CreateFromPrivate` (`0x41d88`), verifies
//!     `NetInfo_IsForUpdate` (`0x41ae0`: `pSearchList != NULL`,
//!     `pSearchList->pszDomainOrZoneName != NULL`, `cAdapterCount == 1`,
//!     `AdapterArray[0] != NULL`), and writes `*ppQueryResults` (freed via
//!     `DnsFree(p, 0x20001)` -> `XpNetinfo_Free` at `0x41e58`, or
//!     `DnsFree(p, DNS_FREE_FLAT)`).
//!   - `DnsNotifyResolver` (ord `#85`, RVA `0x21880`):
//!     `VOID WINAPI DnsNotifyResolver(DWORD fClusterIp, PVOID pReserved)`.
//!     Calls `Dns_SendServiceControl(L"dnscache")` (`0x218e0`: `OpenSCManagerW`
//!     with `SC_MANAGER_CONNECT = 1`, `OpenServiceW` with `0x140`,
//!     `ControlService` with `SERVICE_CONTROL_PARAMCHANGE = 6`), then checks
//!     `Reg_IsMicrosoftDnsServer` (`0x5ff8`: opens
//!     `HKLM\System\CurrentControlSet\Services\DNS` with `KEY_QUERY_VALUE = 1`)
//!     and, when present, sends `SERVICE_CONTROL_PARAMCHANGE` to `L"dns"`.
//!   - `DnsApiHeapReset` (ord `#15`, RVA `0x3f5e0`):
//!     `VOID WINAPI DnsApiHeapReset(DNS_ALLOC_FUNCTION pAlloc,
//!     DNS_REALLOC_FUNCTION pRealloc, DNS_FREE_FUNCTION pFree)`.
//!     Stores `pDnsAllocFunction` (`0x96498`), `pDnsReallocFunction` (`0x964b0`),
//!     and `pDnsFreeFunction` (`0x96460`), consumed by `DnsApiAlloc`/`Dns_AllocZero`,
//!     `DnsApiRealloc`, and `DnsApiFree`/`Dns_Free`.
//! - Windows 11 x64 `dnsapi.dll` (`Machine=0x8664`, MSDL key `B2A0773711d000`,
//!   SHA-256 `9d028e00837c4d1a7ab423a45f4897cb48f965acb825944f8587788e9b19eab4`,
//!   matching RSDS PDB `dnsapi.pdb` `4257E2FD99518F5BFC81E438998647311`):
//!   - `DnsFindAuthoritativeZone` (ord `#75`, RVA `0x963f0`) and
//!     `XpNetinfo_CreateFromPrivate` (`0x96b84`) / `XpAdapter_CreateFromPrivate`
//!     (`0x96a18`) confirm identical Win64 `XP_NETINFO` / `XP_SEARCH_LIST` /
//!     `XP_ADAPTER` / 24-byte `XP_SERVER_INFO` field offsets.
//!   - `DnsNotifyResolver` (ord `#158`, RVA `0x78d10`) confirms identical
//!     `dnscache` + `dns` `SERVICE_CONTROL_PARAMCHANGE` flow.
//!   - `DnsApiHeapReset` (ord `#20`, RVA `0x995e0`) was retired to `ret 0` in
//!     Windows 11; we implement the verified Windows 2000–Windows 10 custom
//!     allocator callback path with executable callback validation, bounded
//!     allocation tracking, and callback reentry protection.
//! - Windows 2000 SP4 `5.0.2195.7280` (`dnsapi.dbg` `49EC2B8425000`, matching
//!   NB10 `dnsapi.pdb` `3F63523020`): confirms `_DnsFindAuthoritativeZone@16`,
//!   `_DnsNotifyResolver@8`, and `_DnsApiHeapReset@12`.
//!
//! # Skipped unsupported candidates (left unwired as Wine 12 stubs)
//! - `DnsEnableBNodeResolverThread` and `DnsDisableBNodeResolverThread`:
//!   Windows 2000-only exports removed in Windows XP SP2/SP3, Server 2003,
//!   Windows 7, Windows 10, and Windows 11. In Windows 2000 SP4 (`3F63523020`),
//!   `_DnsEnableBNodeResolverThread@0` sits at `1:0xbec6` immediately before
//!   `_DnsEnableDynamicRegistration@4` at `1:0xbec7` — a 1-byte `ret` pure void
//!   no-op (with `DnsDisableBNodeResolverThread` ICF-folded onto the same `ret`).
//!   Skipped because pure void no-ops have no verifiable positive effect.
//!
//! # Scope, invariants, and shared wiring hooks
//! - Strictly guest-local: `DnsFindAuthoritativeZone` queries ONLY the in-memory
//!   guest-local store (`super::local::query_locked`) for real local
//!   `SOA`/`NS`/`A` records — zero wire DNS packets, zero host `/etc/hosts` or
//!   `libresolv` queries, and zero host OS mutations.
//! - `DnsNotifyResolver` flushes only the guest-local resolver cache and sends
//!   `SERVICE_CONTROL_PARAMCHANGE` (`6`) only through the in-process guest SCM
//!   (`advapi32`), never touching the host OS.
//! - Custom heaps apply to DnsAllocateRecord and XP_NETINFO only. Internal
//!   record copies and caches always use the runtime allocator. Neither
//!   supported path grows a block after allocation.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    cache_flush_all, dns_validate_name_units, local, rd_data_ptr, rd_data_u32, rd_hdr,
    read_str_charset, DnsRecordListFree, DNS_CHARSET_UTF8, DNS_ERROR_NON_RFC_NAME,
    DNS_ERROR_RCODE_SERVER_FAILURE, DNS_FREE_RECORD_LIST, DNS_MAX_NAME_LENGTH, DNS_NAME_DOMAIN,
    DNS_TYPE_A, DNS_TYPE_NS, DNS_TYPE_SOA, DWORD, HANDLE, LONG, LPCSTR, LPVOID,
};
use crate::advapi32::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, RegCloseKey, RegOpenKeyExW,
    SERVICE_STATUS,
};
use crate::kernel32::{memory, threadpool};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_INVALID_PARAMETER, ERROR_OUTOFMEMORY, ERROR_SUCCESS,
};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ptr::{copy_nonoverlapping, null, null_mut, read_unaligned, write_unaligned};
use std::sync::{Mutex, OnceLock};

/// Retail `DnsFree` type for XP/Win64 `DNS_NETINFO` returned by
/// `DnsFindAuthoritativeZone` (`dnsapi.dll!DnsFree` -> `XpNetinfo_Free`).
pub(super) const DNS_FREE_XP_NETINFO: u32 = 0x20001;

const HKEY_LOCAL_MACHINE_VAL: usize = 0x8000_0002;
const KEY_QUERY_VALUE: u32 = 0x0001;
const SC_MANAGER_CONNECT: u32 = 0x0001;
const SERVICE_PAUSE_CONTINUE: u32 = 0x0040;
const SERVICE_USER_DEFINED_CONTROL: u32 = 0x0100;
const SERVICE_CONTROL_PARAMCHANGE: u32 = 0x0006;

const DNS_SERVER_REG_SUBKEY: &str = r"System\CurrentControlSet\Services\DNS";

// Bounded private state limits.
const MAX_IP4_SERVER_COUNT: usize = 4096;
const MAX_FAZ_SERVERS: usize = 64;
const MAX_FAZ_NS_RECORDS: usize = 64;
const MAX_CUSTOM_ALLOCS: usize = 16_384;
const MAX_LIVE_NETINFO: usize = 4_096;
const MAX_CUSTOM_ALLOC_BYTES: usize = 64 * 1024 * 1024;
const MAX_CALLBACK_DEPTH: u32 = 8;
const MAX_NOTIFY_DEPTH: u32 = 2;

// ---------------------------------------------------------------------------
// Verified Win64 XP_NETINFO / XP_SEARCH_LIST / XP_ADAPTER / XP_SERVER_INFO
// layouts (identical across Windows 10 5B347246a8000 & Windows 11 B2A0773711d000)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct XpServerInfo {
    reserved0: DWORD,
    priority: DWORD,
    ip_address: DWORD,
    reserved1: [DWORD; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XpAdapterHeader {
    psz_adapter_guid_name: *mut u8,
    psz_adapter_domain: *mut u8,
    p_adapter_ip_addresses: LPVOID,
    p_adapter_ip_subnet_masks: LPVOID,
    status: DWORD,
    info_flags: DWORD,
    return_flags: DWORD,
    ip_last_send: DWORD,
    reserved0: DWORD,
    reserved1: DWORD,
    c_server_count: DWORD,
    c_total_list_size: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XpSearchList {
    psz_domain_or_zone_name: *mut u8,
    reserved: [u64; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XpNetinfoHeader {
    p_next: LPVOID,
    psz_domain_name: *mut u8,
    p_search_list: *mut u8,
    time_stamp: DWORD,
    info_flags: DWORD,
    tag: DWORD,
    return_flags: DWORD,
    c_adapter_count: DWORD,
    c_max_count: DWORD,
}

const XP_SERVER_INFO_SIZE: usize = std::mem::size_of::<XpServerInfo>();
const XP_ADAPTER_HEADER_SIZE: usize = std::mem::size_of::<XpAdapterHeader>();
const XP_SEARCH_LIST_SIZE: usize = std::mem::size_of::<XpSearchList>();
const XP_NETINFO_HEADER_SIZE: usize = std::mem::size_of::<XpNetinfoHeader>();

const _: () = {
    assert!(XP_SERVER_INFO_SIZE == 0x18);
    assert!(std::mem::offset_of!(XpServerInfo, priority) == 0x04);
    assert!(std::mem::offset_of!(XpServerInfo, ip_address) == 0x08);

    assert!(XP_ADAPTER_HEADER_SIZE == 0x40);
    assert!(std::mem::offset_of!(XpAdapterHeader, psz_adapter_guid_name) == 0x00);
    assert!(std::mem::offset_of!(XpAdapterHeader, psz_adapter_domain) == 0x08);
    assert!(std::mem::offset_of!(XpAdapterHeader, p_adapter_ip_addresses) == 0x10);
    assert!(std::mem::offset_of!(XpAdapterHeader, p_adapter_ip_subnet_masks) == 0x18);
    assert!(std::mem::offset_of!(XpAdapterHeader, status) == 0x20);
    assert!(std::mem::offset_of!(XpAdapterHeader, info_flags) == 0x24);
    assert!(std::mem::offset_of!(XpAdapterHeader, c_server_count) == 0x38);

    assert!(XP_SEARCH_LIST_SIZE == 0x28);
    assert!(std::mem::offset_of!(XpSearchList, psz_domain_or_zone_name) == 0x00);

    assert!(XP_NETINFO_HEADER_SIZE == 0x30);
    assert!(std::mem::offset_of!(XpNetinfoHeader, p_search_list) == 0x10);
    assert!(std::mem::offset_of!(XpNetinfoHeader, c_adapter_count) == 0x28);
};

// ---------------------------------------------------------------------------
// Bounded private custom DNS heap state & reentry guards
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct DnsHeapCallbacks {
    alloc: usize,
    free: usize,
}

// Keep ownership with the allocator selected *before* calling into the
// guest. Either callback may replace the entire callback table.
pub(super) struct Block {
    addr: usize,
    len: usize,
    netinfo: bool,
    free: usize,
    _storage: Option<Box<[u8]>>,
}

impl Drop for Block {
    fn drop(&mut self) {
        if self.free != 0 && threadpool::valid_callback(self.free) {
            if let Some(_depth) = CallbackDepthGuard::try_enter() {
                unsafe { crate::call_guest8(self.free, self.addr as u64, 0, 0, 0, 0, 0, 0, 0); }
            }
        }
    }
}

#[derive(Default)]
struct DnsHeapState {
    callbacks: DnsHeapCallbacks,
    blocks: BTreeMap<usize, Block>,
    bytes: usize,
    netinfo_count: usize,
}

fn heap_state() -> &'static Mutex<DnsHeapState> {
    static STATE: OnceLock<Mutex<DnsHeapState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(DnsHeapState::default()))
}

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
    static NOTIFY_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn try_enter() -> Option<Self> {
        CALLBACK_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_CALLBACK_DEPTH {
                None
            } else {
                d.set(cur + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct NotifyDepthGuard;

impl NotifyDepthGuard {
    fn try_enter() -> Option<Self> {
        NOTIFY_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_NOTIFY_DEPTH {
                None
            } else {
                d.set(cur + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for NotifyDepthGuard {
    fn drop(&mut self) {
        NOTIFY_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

// A custom allocator must not hand back a subrange of another live
// result. Check before zeroing, including after allocator reentry.
unsafe fn allocate(size: usize, netinfo: bool, output: usize) -> *mut u8 {
    let callbacks = heap_state().lock().unwrap_or_else(|e| e.into_inner()).callbacks;
    if callbacks.alloc == 0 && !netinfo {
        return crate::heap::alloc(size, true).cast();
    }
    let mut storage = None;
    let addr = if callbacks.alloc == 0 {
        let mut buf = vec![0u8; size].into_boxed_slice();
        let ptr = buf.as_mut_ptr();
        storage = Some(buf);
        ptr as usize
    } else {
        let Some(_depth) = CallbackDepthGuard::try_enter() else { return null_mut() };
        if !threadpool::valid_callback(callbacks.alloc) {
            return null_mut();
        }
        let ptr = crate::call_guest8(callbacks.alloc, size as u64, 0, 0, 0, 0, 0, 0, 0) as usize;
        if ptr == 0 || !memory::guest_io_accessible(ptr, size, true) {
            return null_mut();
        }
        ptr
    };
    let Some(end) = addr.checked_add(size) else { return null_mut() };
    let mut st = heap_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.blocks.range(..end).next_back().is_some_and(|(_, b)| b.addr + b.len > addr)
        || (output != 0 && output < end && output.saturating_add(size_of::<LPVOID>()) > addr)
    {
        return null_mut();
    }
    let block = Block { addr, len: size, netinfo, free: callbacks.free, _storage: storage };
    if st.blocks.len() >= MAX_CUSTOM_ALLOCS || size > MAX_CUSTOM_ALLOC_BYTES - st.bytes
        || (netinfo && st.netinfo_count >= MAX_LIVE_NETINFO)
    {
        drop(st);
        return null_mut();
    }
    st.bytes += size;
    st.netinfo_count += netinfo as usize;
    st.blocks.insert(addr, block);
    std::ptr::write_bytes(addr as *mut u8, 0, size);
    addr as *mut u8
}

pub(super) unsafe fn allocate_record(size: usize) -> *mut u8 {
    allocate(size, false, 0)
}

// Only the exact base of a record allocation may enter the record-list
// destructor. In particular XP_NETINFO starts with pointer-sized fields too.
pub(super) unsafe fn record_capacity(addr: usize) -> Option<usize> {
    let st = heap_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, b)) = st.blocks.range(..=addr).next_back() {
        if addr < b.addr + b.len {
            return (addr == b.addr && !b.netinfo).then_some(b.len);
        }
    }
    drop(st);
    crate::heap::size(addr as LPVOID)
}

pub(super) fn take_block(ptr: LPVOID, netinfo_only: bool) -> Option<Block> {
    let mut st = heap_state().lock().unwrap_or_else(|e| e.into_inner());
    let addr = ptr as usize;
    if netinfo_only && !st.blocks.get(&addr)?.netinfo {
        return None;
    }
    let block = st.blocks.remove(&addr)?;
    st.bytes -= block.len;
    st.netinfo_count -= block.netinfo as usize;
    Some(block)
}

pub(super) fn free_xp_netinfo(ptr: LPVOID) {
    drop(take_block(ptr, true));
}

// ---------------------------------------------------------------------------
// Local authoritative zone (SOA + NS + A) helpers
// ---------------------------------------------------------------------------

unsafe fn validate_ip4_server_list(servers: LPVOID) -> bool {
    if servers.is_null() {
        return true;
    }
    if memory::inaccessible(servers as usize, 4, false).is_some() {
        return false;
    }
    let count = read_unaligned(servers.cast::<u32>()) as usize;
    if count > MAX_IP4_SERVER_COUNT {
        return false;
    }
    let Some(total_bytes) = count.checked_mul(4).and_then(|n| n.checked_add(4)) else {
        return false;
    };
    memory::inaccessible(servers as usize, total_bytes, false).is_none()
}

/// Matches retail `Faz_ValidateZoneNameForUpdate` (`0x18003df30`):
/// rejects root `"."`, empty names, single-label zones, `"in-addr.arpa"`, and
/// `"ip6.arpa"`.
fn validate_zone_name_for_update(zone_norm: &str) -> bool {
    if zone_norm.is_empty() || zone_norm.starts_with('.') {
        return false;
    }
    let label_count = zone_norm.split('.').filter(|l| !l.is_empty()).count();
    if label_count < 2 {
        return false;
    }
    if label_count == 2
        && (zone_norm.eq_ignore_ascii_case("in-addr.arpa")
            || zone_norm.eq_ignore_ascii_case("ip6.arpa"))
    {
        return false;
    }
    true
}

fn push_unique_ip4(out: &mut Vec<DWORD>, ip: DWORD) {
    if ip == 0 || ip == u32::MAX || out.len() >= MAX_FAZ_SERVERS {
        return;
    }
    if !out.contains(&ip) {
        out.push(ip);
    }
}

unsafe fn collect_local_a_ips(host_name: &str, out: &mut Vec<DWORD>) {
    let Some(mut cur) = local::query_locked(host_name, DNS_TYPE_A) else {
        return;
    };
    let head = cur;
    let mut visited = 0usize;
    while !cur.is_null() && visited < MAX_FAZ_SERVERS && out.len() < MAX_FAZ_SERVERS {
        let hdr = rd_hdr(cur);
        if hdr.w_type == DNS_TYPE_A && hdr.w_data_length >= 4 {
            let ip = rd_data_u32(cur, 0);
            push_unique_ip4(out, ip);
        }
        cur = hdr.p_next;
        visited += 1;
    }
    DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
}

unsafe fn collect_local_ns_hosts(zone_name: &str) -> Vec<String> {
    let Some(mut cur) = local::query_locked(zone_name, DNS_TYPE_NS) else {
        return Vec::new();
    };
    let head = cur;
    let mut hosts = Vec::new();
    let mut visited = 0usize;
    while !cur.is_null() && visited < MAX_FAZ_NS_RECORDS {
        let hdr = rd_hdr(cur);
        if hdr.w_type == DNS_TYPE_NS && hdr.w_data_length >= 8 {
            let ptr = rd_data_ptr(cur, 0);
            if !ptr.is_null() {
                if let Some(host) = read_str_charset(ptr, DNS_CHARSET_UTF8) {
                    let trimmed = host.trim_end_matches('.');
                    if !trimmed.is_empty()
                        && !hosts.iter().any(|h: &String| h.eq_ignore_ascii_case(trimmed))
                    {
                        hosts.push(trimmed.to_string());
                    }
                }
            }
        }
        cur = hdr.p_next;
        visited += 1;
    }
    DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
    hosts
}

unsafe fn find_local_authoritative_zone(name_norm: &str) -> Option<(String, String, Vec<DWORD>)> {
    let _transaction = local::transaction();
    let labels: Vec<&str> = name_norm.split('.').filter(|l| !l.is_empty()).collect();
    if labels.is_empty() {
        return None;
    }

    for start in 0..labels.len() {
        let candidate = labels[start..].join(".");
        let Some(soa_list) = local::query_locked(&candidate, DNS_TYPE_SOA) else {
            continue;
        };

        // Extract SOA primary server name (`DNS_SOA_DATA::pNamePrimaryServer` at data offset 0).
        let mut primary_server: Option<String> = None;
        let mut cur = soa_list;
        let mut visited = 0usize;
        while !cur.is_null() && visited < 16 {
            let hdr = rd_hdr(cur);
            if hdr.w_type == DNS_TYPE_SOA && hdr.w_data_length >= 36 {
                let ptr = rd_data_ptr(cur, 0);
                if !ptr.is_null() {
                    if let Some(s) = read_str_charset(ptr, DNS_CHARSET_UTF8) {
                        let trimmed = s.trim_end_matches('.');
                        if !trimmed.is_empty() {
                            primary_server = Some(trimmed.to_string());
                            break;
                        }
                    }
                }
            }
            cur = hdr.p_next;
            visited += 1;
        }
        DnsRecordListFree(soa_list, DNS_FREE_RECORD_LIST);

        // Once the nearest enclosing SOA is reached, retail FAZ validates this
        // zone rather than skipping over an invalid SOA to an ancestor.
        if !validate_zone_name_for_update(&candidate) {
            return None;
        }
        let primary = primary_server?;

        let mut servers = Vec::new();
        collect_local_a_ips(&primary, &mut servers);
        for ns_host in collect_local_ns_hosts(&candidate) {
            collect_local_a_ips(&ns_host, &mut servers);
        }
        if servers.is_empty() {
            return None;
        }
        return Some((candidate, primary, servers));
    }
    None
}

/// Allocates and packs an `XP_NETINFO` graph (`XpNetinfoHeader` + 1 adapter
/// slot + `XpSearchList` + `XpAdapterHeader` + `XpServerInfo[N]` + UTF-8 zone
/// & primary-server strings) in a single DNS-heap allocation.
unsafe fn build_xp_netinfo(
    zone_name: &str,
    primary_server: &str,
    servers: &[DWORD],
    output: usize,
) -> Option<LPVOID> {
    if servers.is_empty() || servers.len() > MAX_FAZ_SERVERS {
        return None;
    }
    let netinfo_size = XP_NETINFO_HEADER_SIZE + std::mem::size_of::<*mut u8>(); // 0x38
    let search_off = netinfo_size; // 0x38
    let adapter_off = search_off + XP_SEARCH_LIST_SIZE; // 0x60
    let adapter_size = XP_ADAPTER_HEADER_SIZE + servers.len() * XP_SERVER_INFO_SIZE;
    let zone_str_off = adapter_off + adapter_size;
    let zone_bytes = zone_name.as_bytes();
    let primary_str_off = zone_str_off.checked_add(zone_bytes.len() + 1)?;
    let primary_bytes = primary_server.as_bytes();
    let total_size = primary_str_off.checked_add(primary_bytes.len() + 1)?;

    // Allocate outside all internal locks so a custom DnsApiHeapReset callback
    // can re-entrantly invoke DNS APIs without deadlock.
    let base = allocate(total_size, true, output);
    if base.is_null() {
        return None;
    }

    let search_ptr = base.add(search_off);
    let adapter_ptr = base.add(adapter_off);
    let zone_ptr = base.add(zone_str_off);
    let primary_ptr = base.add(primary_str_off);

    copy_nonoverlapping(zone_bytes.as_ptr(), zone_ptr, zone_bytes.len());
    write_unaligned(zone_ptr.add(zone_bytes.len()), 0u8);

    copy_nonoverlapping(primary_bytes.as_ptr(), primary_ptr, primary_bytes.len());
    write_unaligned(primary_ptr.add(primary_bytes.len()), 0u8);

    write_unaligned(
        search_ptr.cast::<XpSearchList>(),
        XpSearchList {
            psz_domain_or_zone_name: zone_ptr,
            reserved: [0; 4],
        },
    );

    write_unaligned(
        adapter_ptr.cast::<XpAdapterHeader>(),
        XpAdapterHeader {
            psz_adapter_guid_name: null_mut(),
            psz_adapter_domain: primary_ptr,
            p_adapter_ip_addresses: null_mut(),
            p_adapter_ip_subnet_masks: null_mut(),
            status: 0,
            info_flags: 0,
            return_flags: 0,
            ip_last_send: 0,
            reserved0: 0,
            reserved1: 0,
            c_server_count: servers.len() as DWORD,
            c_total_list_size: 0,
        },
    );

    for (i, &ip) in servers.iter().enumerate() {
        let slot = adapter_ptr.add(XP_ADAPTER_HEADER_SIZE + i * XP_SERVER_INFO_SIZE);
        write_unaligned(
            slot.cast::<XpServerInfo>(),
            XpServerInfo {
                reserved0: 0,
                priority: 0,
                ip_address: ip,
                reserved1: [0; 3],
            },
        );
    }

    write_unaligned(
        base.cast::<XpNetinfoHeader>(),
        XpNetinfoHeader {
            p_next: null_mut(),
            psz_domain_name: null_mut(),
            p_search_list: search_ptr,
            time_stamp: 0,
            info_flags: 0,
            tag: 0,
            return_flags: 0,
            c_adapter_count: 1,
            c_max_count: 0,
        },
    );
    write_unaligned(base.add(XP_NETINFO_HEADER_SIZE).cast::<*mut u8>(), adapter_ptr);

    Some(base.cast())
}

// ---------------------------------------------------------------------------
// Guest SCM notification helpers for DnsNotifyResolver
// ---------------------------------------------------------------------------

unsafe fn send_guest_service_paramchange(service_name: &str) {
    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        return;
    }
    let name_w = to_wide_z(service_name);
    let svc = OpenServiceW(
        scm,
        name_w.as_ptr(),
        SERVICE_PAUSE_CONTINUE | SERVICE_USER_DEFINED_CONTROL,
    );
    if !svc.is_null() {
        let mut status = SERVICE_STATUS::default();
        let _ = ControlService(svc, SERVICE_CONTROL_PARAMCHANGE, &mut status);
        let _ = CloseServiceHandle(svc);
    }
    let _ = CloseServiceHandle(scm);
}

unsafe fn is_guest_dns_server() -> bool {
    let sub_w = to_wide_z(DNS_SERVER_REG_SUBKEY);
    let mut hkey: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        sub_w.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    );
    if rc == ERROR_SUCCESS {
        let _ = RegCloseKey(hkey);
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via `pub use zone137::*;` in misc/dnsapi.rs)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsFindAuthoritativeZone(
    psz_name: LPCSTR,
    dw_flags: DWORD,
    p_server_list: LPVOID,
    pp_query_results: *mut LPVOID,
) -> LONG {
    if pp_query_results.is_null()
        || !memory::guest_io_accessible(pp_query_results as usize, std::mem::size_of::<LPVOID>(), true)
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    if memory::write_guest_io_bytes(pp_query_results.cast(), &0usize.to_le_bytes()).is_err() {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    if dw_flags != 0 || !validate_ip4_server_list(p_server_list) {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    if psz_name.is_null() {
        return DNS_ERROR_RCODE_SERVER_FAILURE;
    }
    let Ok(raw_name) =
        memory::read_terminated_text(psz_name as usize, false, DNS_MAX_NAME_LENGTH + 2)
    else {
        return ERROR_INVALID_PARAMETER as LONG;
    };
    if raw_name.is_empty() || raw_name.starts_with('.') {
        return DNS_ERROR_RCODE_SERVER_FAILURE;
    }

    let units: Vec<u16> = raw_name.encode_utf16().collect();
    let vstatus = dns_validate_name_units(&units, DNS_NAME_DOMAIN);
    if vstatus != ERROR_SUCCESS as LONG && vstatus != DNS_ERROR_NON_RFC_NAME {
        return vstatus;
    }

    let norm = raw_name.trim_end_matches('.').to_ascii_lowercase();
    if norm.is_empty() {
        return DNS_ERROR_RCODE_SERVER_FAILURE;
    }

    let Some((zone_name, primary_server, servers)) = find_local_authoritative_zone(&norm) else {
        return DNS_ERROR_RCODE_SERVER_FAILURE;
    };
    // A named resolver outside this guest's authoritative set would require
    // a wire query. Do not silently answer it from a different server.
    if !p_server_list.is_null() {
        let list = p_server_list.cast::<DWORD>();
        let count = list.read_unaligned() as usize;
        if count > MAX_IP4_SERVER_COUNT
            || memory::inaccessible(list as usize, (count + 1) * 4, false).is_some()
            || (count != 0 && !(1..=count).any(|i| servers.contains(&list.add(i).read_unaligned())))
        {
            return DNS_ERROR_RCODE_SERVER_FAILURE;
        }
    }

    let Some(netinfo) = build_xp_netinfo(&zone_name, &primary_server, &servers, pp_query_results as usize) else {
        return ERROR_OUTOFMEMORY as LONG;
    };

    // Revalidate output slot after potential guest allocator callback execution.
    if !memory::guest_io_accessible(pp_query_results as usize, std::mem::size_of::<LPVOID>(), true)
        || memory::write_guest_io_bytes(pp_query_results.cast(), &(netinfo as usize).to_le_bytes())
            .is_err()
    {
        free_xp_netinfo(netinfo);
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn DnsNotifyResolver(_f_cluster_ip: DWORD, _p_reserved: LPVOID) {
    let Some(_depth) = NotifyDepthGuard::try_enter() else {
        return;
    };
    let saved_err = last_error();

    // Flush the guest-local DNS resolver cache (mirrors dnscache PARAMCHANGE).
    cache_flush_all();

    // Notify guest-local SCM services (`dnscache`, and `dns` if DNS Server key exists).
    send_guest_service_paramchange("dnscache");
    if is_guest_dns_server() {
        send_guest_service_paramchange("dns");
    }

    set_last_error(saved_err);
}

pub unsafe extern "win64" fn DnsApiHeapReset(
    p_alloc: LPVOID,
    p_realloc: LPVOID,
    p_free: LPVOID,
) {
    let alloc = p_alloc as usize;
    let realloc = p_realloc as usize;
    let free = p_free as usize;

    // Validate all non-null callbacks atomically before mutating active handlers.
    if (alloc == 0 && (free != 0 || realloc != 0))
        || (alloc != 0 && !threadpool::valid_callback(alloc))
        || (realloc != 0 && !threadpool::valid_callback(realloc))
        || (free != 0 && !threadpool::valid_callback(free))
    {
        return;
    }

    let mut st = heap_state().lock().unwrap_or_else(|e| e.into_inner());
    st.callbacks = DnsHeapCallbacks {
        alloc,
        free,
    };
}

#[cfg(test)]
mod tests {
    use super::super::{
        make_flags, wr_data_ptr, wr_data_u32, wr_hdr, DnsAcquireContextHandle_A, DnsCacheEntry,
        DnsFlushResolverCache, DnsFree, DnsGetCacheDataTable, DnsModifyRecordsInSet_A, DnsQuery_A,
        DnsRecordHeader, DnsReleaseContextHandle, DnsRemoveRegistrations, DNS_FREE_FLAT,
        DNS_QUERY_NO_WIRE_QUERY, DNS_RECORD_MIN_SIZE, DNS_SECTION_ANSWER, FALSE, TRUE,
    };
    use super::*;
    use crate::advapi32::{
        CreateServiceW, DeleteService, RegCreateKeyExW, RegDeleteKeyW,
        RegisterServiceCtrlHandlerExW, SetServiceStatus,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use std::ffi::{c_void, CStr, CString};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    const PAGE_STRIDE: usize = 0x4000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const SC_MANAGER_ALL_ACCESS: u32 = 0x000F_003F;
    const SERVICE_ALL_ACCESS: u32 = 0x000F_01FF;
    const SERVICE_WIN32_OWN_PROCESS: u32 = 0x10;
    const SERVICE_DEMAND_START: u32 = 0x03;
    const SERVICE_ERROR_NORMAL: u32 = 0x01;
    const SERVICE_RUNNING: u32 = 0x04;
    const SERVICE_ACCEPT_STOP: u32 = 0x01;
    const KEY_WRITE: u32 = 0x0002_0006;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_state() {
        unsafe {
            DnsApiHeapReset(null_mut(), null_mut(), null_mut());
            let _ = DnsRemoveRegistrations();
            DnsFlushResolverCache();
        }
    }

    unsafe fn add_local_soa(ctx: HANDLE, zone: &str, primary: &str, admin: &str) {
        let zone_c = CString::new(zone).unwrap();
        let primary_c = CString::new(primary).unwrap();
        let admin_c = CString::new(admin).unwrap();
        let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
        let base = buf.as_mut_ptr();
        wr_hdr(
            base,
            DnsRecordHeader {
                p_next: null_mut(),
                p_name: zone_c.as_ptr() as *mut u8,
                w_type: DNS_TYPE_SOA,
                w_data_length: 40,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: 300,
                dw_reserved: 0,
            },
        );
        wr_data_ptr(base, 0, primary_c.as_ptr() as *mut u8);
        wr_data_ptr(base, 8, admin_c.as_ptr() as *mut u8);
        wr_data_u32(base, 16, 2026121401);
        wr_data_u32(base, 20, 900);
        wr_data_u32(base, 24, 600);
        wr_data_u32(base, 28, 86400);
        wr_data_u32(base, 32, 300);
        assert_eq!(
            DnsModifyRecordsInSet_A(base.cast(), null_mut(), 0, ctx, null_mut(), null_mut()),
            ERROR_SUCCESS as LONG
        );
    }

    unsafe fn add_local_ns(ctx: HANDLE, zone: &str, host: &str) {
        let zone_c = CString::new(zone).unwrap();
        let host_c = CString::new(host).unwrap();
        let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
        let base = buf.as_mut_ptr();
        wr_hdr(
            base,
            DnsRecordHeader {
                p_next: null_mut(),
                p_name: zone_c.as_ptr() as *mut u8,
                w_type: DNS_TYPE_NS,
                w_data_length: 8,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: 300,
                dw_reserved: 0,
            },
        );
        wr_data_ptr(base, 0, host_c.as_ptr() as *mut u8);
        assert_eq!(
            DnsModifyRecordsInSet_A(base.cast(), null_mut(), 0, ctx, null_mut(), null_mut()),
            ERROR_SUCCESS as LONG
        );
    }

    unsafe fn add_local_a(ctx: HANDLE, host: &str, ip: [u8; 4]) {
        let host_c = CString::new(host).unwrap();
        let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE];
        let base = buf.as_mut_ptr();
        wr_hdr(
            base,
            DnsRecordHeader {
                p_next: null_mut(),
                p_name: host_c.as_ptr() as *mut u8,
                w_type: DNS_TYPE_A,
                w_data_length: 4,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: 300,
                dw_reserved: 0,
            },
        );
        wr_data_u32(base, 0, u32::from_ne_bytes(ip));
        assert_eq!(
            DnsModifyRecordsInSet_A(base.cast(), null_mut(), 0, ctx, null_mut(), null_mut()),
            ERROR_SUCCESS as LONG
        );
    }

    // -----------------------------------------------------------------------
    // Custom allocator callback test fixtures
    // -----------------------------------------------------------------------

    static ALLOC_HITS: AtomicU32 = AtomicU32::new(0);
    static REALLOC_HITS: AtomicU32 = AtomicU32::new(0);
    static FREE_HITS: AtomicU32 = AtomicU32::new(0);
    static LAST_ALLOC_SIZE: AtomicUsize = AtomicUsize::new(0);
    static LAST_FREED_PTR: AtomicUsize = AtomicUsize::new(0);
    static ODD_OFFSET_MODE: AtomicBool = AtomicBool::new(false);
    static REENTRANT_PROBE_MODE: AtomicBool = AtomicBool::new(false);
    static REENTRANT_PROBE_RC: AtomicU32 = AtomicU32::new(u32::MAX);
    static BAD_ALLOC_RETURN: AtomicUsize = AtomicUsize::new(0);

    fn test_arena() -> &'static Mutex<(Vec<u8>, usize)> {
        static ARENA: OnceLock<Mutex<(Vec<u8>, usize)>> = OnceLock::new();
        ARENA.get_or_init(|| Mutex::new((vec![0u8; 64 * 1024], 0)))
    }

    fn reset_alloc_fixtures() {
        ALLOC_HITS.store(0, Ordering::SeqCst);
        REALLOC_HITS.store(0, Ordering::SeqCst);
        FREE_HITS.store(0, Ordering::SeqCst);
        LAST_ALLOC_SIZE.store(0, Ordering::SeqCst);
        LAST_FREED_PTR.store(0, Ordering::SeqCst);
        ODD_OFFSET_MODE.store(false, Ordering::SeqCst);
        REENTRANT_PROBE_MODE.store(false, Ordering::SeqCst);
        REENTRANT_PROBE_RC.store(u32::MAX, Ordering::SeqCst);
        BAD_ALLOC_RETURN.store(0, Ordering::SeqCst);
        let mut arena = test_arena().lock().unwrap_or_else(|e| e.into_inner());
        arena.0.fill(0);
        arena.1 = 0;
    }

    unsafe extern "win64" fn custom_test_alloc(size: usize) -> LPVOID {
        ALLOC_HITS.fetch_add(1, Ordering::SeqCst);
        LAST_ALLOC_SIZE.store(size, Ordering::SeqCst);
        if REENTRANT_PROBE_MODE.swap(false, Ordering::SeqCst) {
            let mut inner: LPVOID = null_mut();
            let rc = DnsFindAuthoritativeZone(
                c"app.corp.zone137.test".as_ptr().cast(),
                0,
                null_mut(),
                &mut inner,
            );
            REENTRANT_PROBE_RC.store(rc as u32, Ordering::SeqCst);
            if !inner.is_null() {
                free_xp_netinfo(inner);
            }
        }
        let mut arena = test_arena().lock().unwrap_or_else(|e| e.into_inner());
        let align_bump = if ODD_OFFSET_MODE.load(Ordering::SeqCst) {
            1usize
        } else {
            (8 - (arena.1 % 8)) % 8
        };
        let start = arena.1.saturating_add(align_bump);
        let end = start.saturating_add(size.max(1));
        if end > arena.0.len() {
            return null_mut();
        }
        arena.1 = end.saturating_add(16);
        arena.0.as_mut_ptr().add(start).cast()
    }

    unsafe extern "win64" fn custom_test_realloc(ptr: LPVOID, new_size: usize) -> LPVOID {
        REALLOC_HITS.fetch_add(1, Ordering::SeqCst);
        let fresh = custom_test_alloc(new_size);
        if !fresh.is_null() && !ptr.is_null() {
            copy_nonoverlapping(ptr.cast::<u8>(), fresh.cast::<u8>(), new_size.min(64));
        }
        fresh
    }

    unsafe extern "win64" fn custom_test_free(ptr: LPVOID) {
        FREE_HITS.fetch_add(1, Ordering::SeqCst);
        LAST_FREED_PTR.store(ptr as usize, Ordering::SeqCst);
    }

    unsafe extern "win64" fn oom_test_alloc(_size: usize) -> LPVOID {
        ALLOC_HITS.fetch_add(1, Ordering::SeqCst);
        null_mut()
    }

    unsafe extern "win64" fn rogue_test_alloc(_size: usize) -> LPVOID {
        ALLOC_HITS.fetch_add(1, Ordering::SeqCst);
        BAD_ALLOC_RETURN.load(Ordering::SeqCst) as LPVOID
    }

    // -----------------------------------------------------------------------
    // SCM service callback fixtures for DnsNotifyResolver
    // -----------------------------------------------------------------------

    static DNSCACHE_HITS: AtomicU32 = AtomicU32::new(0);
    static DNSCACHE_LAST_CTRL: AtomicU32 = AtomicU32::new(0);
    static DNS_SVC_HITS: AtomicU32 = AtomicU32::new(0);
    static DNS_SVC_LAST_CTRL: AtomicU32 = AtomicU32::new(0);
    static DNSCACHE_REENTER: AtomicBool = AtomicBool::new(false);

    unsafe extern "win64" fn dnscache_handler_ex(
        control: u32,
        _event_type: u32,
        _event_data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        DNSCACHE_HITS.fetch_add(1, Ordering::SeqCst);
        DNSCACHE_LAST_CTRL.store(control, Ordering::SeqCst);
        if DNSCACHE_REENTER.swap(false, Ordering::SeqCst) {
            // Re-entrant call inside SCM callback must not deadlock or recurse infinitely.
            DnsNotifyResolver(0, null_mut());
            DnsNotifyResolver(0, null_mut());
        }
        ERROR_SUCCESS
    }

    unsafe extern "win64" fn dns_server_handler_ex(
        control: u32,
        _event_type: u32,
        _event_data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        DNS_SVC_HITS.fetch_add(1, Ordering::SeqCst);
        DNS_SVC_LAST_CTRL.store(control, Ordering::SeqCst);
        ERROR_SUCCESS
    }

    #[test]
    fn faz_local_soa_ns_walk_and_negative_guards() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            let noaccess = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            let straddle =
                VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!noaccess.is_null() && !ro_page.is_null() && !straddle.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(
                VirtualProtect(
                    (straddle as *mut u8).add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old
                ),
                TRUE
            );

            // Output guard checks.
            assert_eq!(
                DnsFindAuthoritativeZone(c"host.corp.zone137.test".as_ptr().cast(), 0, null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"host.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    noaccess.cast()
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"host.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    ro_page.cast()
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            let straddle_out = (straddle as *mut u8).add(PAGE_STRIDE - 4).cast::<LPVOID>();
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"host.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    straddle_out
                ),
                ERROR_INVALID_PARAMETER as LONG
            );

            // Input name & server list guard checks.
            let mut out: LPVOID = 0x1234usize as LPVOID;
            assert_eq!(
                DnsFindAuthoritativeZone(null(), 0, null_mut(), &mut out),
                DNS_ERROR_RCODE_SERVER_FAILURE
            );
            assert!(out.is_null());

            out = 0x1234usize as LPVOID;
            assert_eq!(
                DnsFindAuthoritativeZone(noaccess.cast(), 0, null_mut(), &mut out),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert!(out.is_null());

            let bad_name_edge = (straddle as *mut u8).add(PAGE_STRIDE - 3);
            copy_nonoverlapping(b"abc".as_ptr(), bad_name_edge, 3);
            assert_eq!(
                DnsFindAuthoritativeZone(bad_name_edge.cast(), 0, null_mut(), &mut out),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert!(out.is_null());

            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"host.corp.zone137.test".as_ptr().cast(),
                    0,
                    noaccess,
                    &mut out
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert!(out.is_null());

            // Unseeded domain -> SERVER_FAILURE.
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"host.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut out
                ),
                DNS_ERROR_RCODE_SERVER_FAILURE
            );
            assert!(out.is_null());

            // Seed NS + A without SOA -> still fails (SOA required).
            let mut ctx: HANDLE = null_mut();
            assert_eq!(
                DnsAcquireContextHandle_A(0, null_mut(), &mut ctx),
                ERROR_SUCCESS as LONG
            );
            add_local_ns(ctx, "corp.zone137.test", "ns1.corp.zone137.test");
            add_local_ns(ctx, "corp.zone137.test", "ns2.corp.zone137.test");
            add_local_a(ctx, "ns1.corp.zone137.test", [10, 137, 1, 10]);
            add_local_a(ctx, "ns2.corp.zone137.test", [10, 137, 1, 20]);
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"host.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut out
                ),
                DNS_ERROR_RCODE_SERVER_FAILURE
            );
            assert!(out.is_null());

            // Seed SOA with unresolvable primary and no NS -> fails.
            add_local_soa(ctx, "orphan.zone137.test", "missing.orphan.zone137.test", "admin.orphan.zone137.test");
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"host.orphan.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut out
                ),
                DNS_ERROR_RCODE_SERVER_FAILURE
            );
            assert!(out.is_null());

            // Seed single-label SOA + A and in-addr.arpa SOA + A -> rejected by update validation.
            add_local_soa(ctx, "singlelabel", "ns1.corp.zone137.test", "admin.singlelabel");
            assert_eq!(
                DnsFindAuthoritativeZone(c"singlelabel".as_ptr().cast(), 0, null_mut(), &mut out),
                DNS_ERROR_RCODE_SERVER_FAILURE
            );
            add_local_soa(ctx, "in-addr.arpa", "ns1.corp.zone137.test", "admin.in-addr.arpa");
            assert_eq!(
                DnsFindAuthoritativeZone(c"1.137.10.in-addr.arpa".as_ptr().cast(), 0, null_mut(), &mut out),
                DNS_ERROR_RCODE_SERVER_FAILURE
            );

            // Seed real SOA for corp.zone137.test -> succeeds with exact XP_NETINFO layout.
            add_local_soa(
                ctx,
                "corp.zone137.test",
                "ns1.corp.zone137.test",
                "hostmaster.corp.zone137.test",
            );
            let mut odd_out_buf = [0u8; 16];
            let odd_out_ptr = odd_out_buf.as_mut_ptr().add(1).cast::<LPVOID>();
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"App.Dept.CORP.zone137.test.".as_ptr().cast(),
                    0,
                    null_mut(),
                    odd_out_ptr
                ),
                ERROR_SUCCESS as LONG
            );
            let net = read_unaligned(odd_out_ptr);
            assert!(!net.is_null());
            // The wrong destructor must leave both the graph and ownership intact.
            DnsRecordListFree(net.cast(), DNS_FREE_RECORD_LIST);
            assert!(heap_state().lock().unwrap().blocks.contains_key(&(net as usize)));

            let hdr = read_unaligned(net.cast::<XpNetinfoHeader>());
            assert_eq!(hdr.c_adapter_count, 1);
            assert!(!hdr.p_search_list.is_null());
            let search = read_unaligned(hdr.p_search_list.cast::<XpSearchList>());
            assert!(!search.psz_domain_or_zone_name.is_null());
            assert_eq!(
                CStr::from_ptr(search.psz_domain_or_zone_name.cast()).to_str().unwrap(),
                "corp.zone137.test"
            );

            let adapter_ptr = read_unaligned((net as *const u8).add(XP_NETINFO_HEADER_SIZE).cast::<*mut u8>());
            assert!(!adapter_ptr.is_null());
            let adapter = read_unaligned(adapter_ptr.cast::<XpAdapterHeader>());
            assert!(adapter.psz_adapter_guid_name.is_null());
            assert_eq!(
                CStr::from_ptr(adapter.psz_adapter_domain.cast()).to_str().unwrap(),
                "ns1.corp.zone137.test"
            );
            assert_eq!(adapter.c_server_count, 2);

            let srv0 = read_unaligned(adapter_ptr.add(XP_ADAPTER_HEADER_SIZE).cast::<XpServerInfo>());
            let srv1 = read_unaligned(
                adapter_ptr
                    .add(XP_ADAPTER_HEADER_SIZE + XP_SERVER_INFO_SIZE)
                    .cast::<XpServerInfo>(),
            );
            assert_eq!(srv0.ip_address, u32::from_ne_bytes([10, 137, 1, 10]));
            assert_eq!(srv1.ip_address, u32::from_ne_bytes([10, 137, 1, 20]));

            // Free via dedicated XP_NETINFO destructor; double-free and bogus pointer are safe no-ops.
            free_xp_netinfo(net);
            free_xp_netinfo(net);
            free_xp_netinfo(0x1000usize as LPVOID);

            // Subzone SOA shadows parent SOA for descendants.
            add_local_a(ctx, "ns-sub.sub.corp.zone137.test", [10, 137, 2, 50]);
            add_local_soa(
                ctx,
                "sub.corp.zone137.test",
                "ns-sub.sub.corp.zone137.test",
                "admin.sub.corp.zone137.test",
            );
            let mut sub_net: LPVOID = null_mut();
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"leaf.sub.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut sub_net
                ),
                ERROR_SUCCESS as LONG
            );
            let sub_hdr = read_unaligned(sub_net.cast::<XpNetinfoHeader>());
            let sub_search = read_unaligned(sub_hdr.p_search_list.cast::<XpSearchList>());
            assert_eq!(
                CStr::from_ptr(sub_search.psz_domain_or_zone_name.cast()).to_str().unwrap(),
                "sub.corp.zone137.test"
            );
            free_xp_netinfo(sub_net);

            DnsReleaseContextHandle(ctx);
            assert_eq!(VirtualFree(straddle, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(noaccess, 0, MEM_RELEASE), TRUE);
        }

        reset_state();
    }

    #[test]
    fn notify_resolver_flushes_cache_and_signals_guest_scm_services() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        DNSCACHE_HITS.store(0, Ordering::SeqCst);
        DNSCACHE_LAST_CTRL.store(0, Ordering::SeqCst);
        DNS_SVC_HITS.store(0, Ordering::SeqCst);
        DNS_SVC_LAST_CTRL.store(0, Ordering::SeqCst);
        DNSCACHE_REENTER.store(false, Ordering::SeqCst);

        unsafe {
            let mut ctx: HANDLE = null_mut();
            assert_eq!(
                DnsAcquireContextHandle_A(0, null_mut(), &mut ctx),
                ERROR_SUCCESS as LONG
            );
            add_local_a(ctx, "cache.zone137.test", [10, 137, 9, 1]);

            // Populate local resolver cache with NO_WIRE_QUERY.
            let mut rec: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_A(
                    c"cache.zone137.test".as_ptr().cast(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut rec,
                    null_mut()
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!rec.is_null());
            DnsRecordListFree(rec, DNS_FREE_RECORD_LIST);

            let mut table: *mut DnsCacheEntry = null_mut();
            assert_eq!(DnsGetCacheDataTable(&mut table), TRUE);
            assert!(!table.is_null());
            DnsFree(table.cast(), DNS_FREE_FLAT);

            // Notify without registered SCM services: flushes cache and preserves LastError.
            set_last_error(0x1337);
            DnsNotifyResolver(0, null_mut());
            assert_eq!(last_error(), 0x1337);

            table = null_mut();
            assert_eq!(DnsGetCacheDataTable(&mut table), FALSE);
            assert!(table.is_null());

            // Register guest-local `dnscache` and `dns` SCM services + DNS server registry key.
            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm.is_null());
            let dnscache_w = to_wide_z("dnscache");
            let dns_w = to_wide_z("dns");
            let bin_w = to_wide_z(r"C:\Guest\dnscache.exe");
            let h_dnscache = CreateServiceW(
                scm,
                dnscache_w.as_ptr(),
                dnscache_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            let h_dns = CreateServiceW(
                scm,
                dns_w.as_ptr(),
                dns_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!h_dnscache.is_null() && !h_dns.is_null());

            let sh_cache = RegisterServiceCtrlHandlerExW(
                dnscache_w.as_ptr(),
                dnscache_handler_ex as *const c_void,
                null_mut(),
            );
            let sh_dns = RegisterServiceCtrlHandlerExW(
                dns_w.as_ptr(),
                dns_server_handler_ex as *const c_void,
                null_mut(),
            );
            assert!(!sh_cache.is_null() && !sh_dns.is_null());
            let running = SERVICE_STATUS {
                dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_STOP,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(sh_cache, &running), TRUE);
            assert_eq!(SetServiceStatus(sh_dns, &running), TRUE);

            // Without DNS Server registry key, only `dnscache` receives PARAMCHANGE (6).
            DNSCACHE_REENTER.store(true, Ordering::SeqCst);
            DnsNotifyResolver(1, null_mut());
            assert!(DNSCACHE_HITS.load(Ordering::SeqCst) >= 1);
            assert_eq!(DNSCACHE_LAST_CTRL.load(Ordering::SeqCst), SERVICE_CONTROL_PARAMCHANGE);
            assert_eq!(DNS_SVC_HITS.load(Ordering::SeqCst), 0);

            // Ensure `Services` ancestor exists non-volatile before creating the
            // volatile `DNS` leaf so later tests under `Services` never hit 1021.
            let services_w = to_wide_z(r"System\CurrentControlSet\Services");
            let mut hservices: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    services_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut hservices,
                    null_mut()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hservices), ERROR_SUCCESS);

            // Create guest `HKLM\System\CurrentControlSet\Services\DNS` key -> both signaled.
            let dns_key_w = to_wide_z(DNS_SERVER_REG_SUBKEY);
            let mut hkey: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE_VAL as HANDLE,
                    dns_key_w.as_ptr(),
                    0,
                    null_mut(),
                    1, // REG_OPTION_VOLATILE
                    KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    &mut disp
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);

            let prev_cache = DNSCACHE_HITS.load(Ordering::SeqCst);
            DnsNotifyResolver(0, null_mut());
            assert_eq!(DNSCACHE_HITS.load(Ordering::SeqCst), prev_cache + 1);
            assert_eq!(DNS_SVC_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(DNS_SVC_LAST_CTRL.load(Ordering::SeqCst), SERVICE_CONTROL_PARAMCHANGE);

            let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE_VAL as HANDLE, dns_key_w.as_ptr());
            let _ = DeleteService(h_dnscache);
            let _ = DeleteService(h_dns);
            let _ = CloseServiceHandle(h_dnscache);
            let _ = CloseServiceHandle(h_dns);
            let _ = CloseServiceHandle(scm);
            DnsReleaseContextHandle(ctx);
        }

        reset_state();
    }

    #[test]
    fn heap_reset_custom_callbacks_reentry_overlap_and_guards() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();
        reset_alloc_fixtures();

        unsafe {
            let noaccess = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!noaccess.is_null() && !ro_page.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &mut old), TRUE);

            let mut ctx: HANDLE = null_mut();
            assert_eq!(
                DnsAcquireContextHandle_A(0, null_mut(), &mut ctx),
                ERROR_SUCCESS as LONG
            );
            add_local_a(ctx, "ns1.corp.zone137.test", [10, 137, 5, 5]);
            add_local_soa(
                ctx,
                "corp.zone137.test",
                "ns1.corp.zone137.test",
                "admin.corp.zone137.test",
            );

            // Non-executable / inaccessible callbacks are rejected atomically.
            DnsApiHeapReset(noaccess, null_mut(), null_mut());
            DnsApiHeapReset(ro_page, null_mut(), null_mut());
            DnsApiHeapReset(
                custom_test_alloc as *const c_void as LPVOID,
                null_mut(),
                ro_page,
            );

            // Default heap still works when rejected callbacks were ignored.
            let mut net0: LPVOID = null_mut();
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"app.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut net0
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!net0.is_null());
            assert_eq!(ALLOC_HITS.load(Ordering::SeqCst), 0);
            free_xp_netinfo(net0);

            // Install valid custom allocator/reallocator/free callbacks (with odd alignment + reentry).
            DnsApiHeapReset(
                custom_test_alloc as *const c_void as LPVOID,
                custom_test_realloc as *const c_void as LPVOID,
                custom_test_free as *const c_void as LPVOID,
            );
            ODD_OFFSET_MODE.store(true, Ordering::SeqCst);
            REENTRANT_PROBE_MODE.store(true, Ordering::SeqCst);

            let mut net1: LPVOID = null_mut();
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"app.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut net1
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!net1.is_null());
            assert_eq!(REENTRANT_PROBE_RC.load(Ordering::SeqCst), ERROR_SUCCESS);
            assert_eq!(ALLOC_HITS.load(Ordering::SeqCst), 2);
            assert_eq!(FREE_HITS.load(Ordering::SeqCst), 1);

            // A replacement allocator must not overwrite part of net1.
            let original = read_unaligned(net1.cast::<XpNetinfoHeader>()).p_search_list;
            BAD_ALLOC_RETURN.store(net1 as usize + 1, Ordering::SeqCst);
            DnsApiHeapReset(rogue_test_alloc as *const c_void as LPVOID, null_mut(), null_mut());
            assert!(allocate_record(32).is_null());
            assert_eq!(read_unaligned(net1.cast::<XpNetinfoHeader>()).p_search_list, original);
            BAD_ALLOC_RETURN.store(0, Ordering::SeqCst);

            // Reset to default heap BEFORE freeing `net1`: recorded custom free still runs safely.
            DnsApiHeapReset(null_mut(), null_mut(), null_mut());
            let prev_free = FREE_HITS.load(Ordering::SeqCst);
            free_xp_netinfo(net1);
            assert_eq!(FREE_HITS.load(Ordering::SeqCst), prev_free + 1);
            assert_eq!(LAST_FREED_PTR.load(Ordering::SeqCst), net1 as usize);

            // OOM custom allocator -> ERROR_OUTOFMEMORY and NULL output.
            DnsApiHeapReset(oom_test_alloc as *const c_void as LPVOID, null_mut(), null_mut());
            let mut oom_out: LPVOID = 0x5555usize as LPVOID;
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"app.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut oom_out
                ),
                ERROR_OUTOFMEMORY as LONG
            );
            assert!(oom_out.is_null());

            // Rogue custom allocator returning PAGE_NOACCESS -> caught safely without fault.
            BAD_ALLOC_RETURN.store(noaccess as usize, Ordering::SeqCst);
            DnsApiHeapReset(rogue_test_alloc as *const c_void as LPVOID, null_mut(), null_mut());
            let mut rogue_out: LPVOID = 0x6666usize as LPVOID;
            assert_eq!(
                DnsFindAuthoritativeZone(
                    c"app.corp.zone137.test".as_ptr().cast(),
                    0,
                    null_mut(),
                    &mut rogue_out
                ),
                ERROR_OUTOFMEMORY as LONG
            );
            assert!(rogue_out.is_null());

            DnsApiHeapReset(null_mut(), null_mut(), null_mut());
            DnsReleaseContextHandle(ctx);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(noaccess, 0, MEM_RELEASE), TRUE);
        }

        reset_state();
    }
}
