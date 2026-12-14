//! Guest-local Computer Browser enumeration, other-domains discovery, browser
//! statistics, and Server Service statistics providers:
//! - `I_BrowserQueryOtherDomains` (`[MS-BRWSA]` 3.2.4.1 Opnum 2, OpenNT `lmbrowsr.h`,
//!   MinGW `lib32/netapi32.def` `@16`)
//! - `I_BrowserServerEnum` (OpenNT `lmbrowsr.h`, `BrowserrServerEnum` Opnum 0,
//!   MinGW `lib32/netapi32.def` `@44`)
//! - `I_BrowserQueryStatistics` / `I_BrowserResetStatistics` (OpenNT `lmbrowsr.h`,
//!   `BrowserrQueryStatistics` Opnum 5 / `BrowserrResetStatistics` Opnum 6,
//!   MinGW `lib32/netapi32.def` `@8` / `@4`)
//! - `NetBrowserStatisticsGet` (OpenNT `lmbrowsr.h`, `NetrBrowserStatisticsGet`
//!   Opnum 8, MinGW `lib32/netapi32.def` `@12`)
//! - `NetServerStatisticsGet` (`[MS-SRVS]` 2.2.4.37 / 3.1.4.25 Opnum 24,
//!   MinGW `lmstats.h` + `lib32/srvcli.def` `@16`)
//!
//! Scope and limits:
//! - All state stays strictly inside the running guest process; remote
//!   `ServerName` targets always fail with `NERR_INVALID_COMPUTER`.
//! - `I_BrowserQueryOtherDomains` observes `config::domains()` (set via
//!   `NetWkstaUserSetInfo` level 1/1101) merged with guest registry
//!   `HKLM\System\CurrentControlSet\Services\LanmanWorkstation\Parameters\OtherDomains`
//!   (`REG_MULTI_SZ` via `NetpOpenConfigData`/`NetpGetConfigTStrArray`),
//!   deduplicated case-insensitively and packed as `SERVER_INFO_100`.
//! - `I_BrowserServerEnum` enumerates only live guest-local records observed
//!   from `host_computer_name()`, `workgroup()`, `config::server()`,
//!   `legacy_log::server_service_bits()`, `advapi32::guest_service_bits()`,
//!   `I_BrowserQueryEmulatedDomains`, `NetServerTransportEnum` (level 1),
//!   `NetServerAliasEnum` (level 0), and `OtherDomains`; no network browsing
//!   or NetBIOS broadcasts occur.
//! - `I_BrowserQueryStatistics` (`BROWSER_STATISTICS`), `NetBrowserStatisticsGet`
//!   (levels 100/101), and `I_BrowserResetStatistics` report genuine Windows
//!   `FILETIME` start timestamps and real process-local counters driven by
//!   enumeration queries in this module. There is no network browser traffic.
//! - `NetServerStatisticsGet` (`srvcli.dll`) observes `advapi32`'s guest SCM
//!   for `LanmanServer`: returns `NERR_SERVER_NOT_STARTED` (2114) whenever
//!   `LanmanServer` is absent or stopped, refuses with `ERROR_NOT_SUPPORTED`
//!   if any share reports unmeasured active `current_uses != 0`, and otherwise
//!   returns a 68-byte `STAT_SERVER_0` with a real Unix-epoch `sts0_start`
//!   captured on service start plus measured runtime counters.
//! - `I_BrowserDebugCall` and `I_BrowserDebugTrace` remain blocked (not
//!   exported here): checked-build (`#if DBG`) internal RPCs returning
//!   `ERROR_NOT_SUPPORTED` on retail Windows, marked unused on wire in
//!   `[MS-BRWSA]`, with no public verified `BROWSER_DEBUG_*` control-code ABI.

use super::aliases::{NetServerAliasEnum, ServerAliasInfo0};
use super::transports::ServerTransportInfo1;
use super::*;
use crate::misc::mswsock::storage::{string, writable};
use crate::strings::{read_wide_z, to_wide_z};
use crate::types::HANDLE;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Constants verified against OpenNT lmbrowsr.h, MinGW lmserver.h / lmstats.h /
// winsvc.h, [MS-BRWSA], and [MS-SRVS]
// ---------------------------------------------------------------------------

const SV_TYPE_SERVER: DWORD = 0x0000_0002;
const SV_TYPE_DOMAIN_CTRL: DWORD = 0x0000_0008;
const SV_TYPE_DOMAIN_BAKCTRL: DWORD = 0x0000_0010;
const SV_TYPE_LOCAL_LIST_ONLY: DWORD = 0x4000_0000;
const SV_TYPE_DOMAIN_ENUM: DWORD = 0x8000_0000;
const SV_TYPE_ALL: DWORD = 0xFFFF_FFFF;

const BROWSER_ROLE_PDC: DWORD = 0x0000_0001;
const BROWSER_ROLE_BDC: DWORD = 0x0000_0002;

const WINDOWS_EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
const MAX_MULTI_SZ_UNITS: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) structures (lmbrowsr.h / lmstats.h / [MS-SRVS])
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BrowserStatistics {
    pub statistics_start_time: i64,
    pub number_of_server_announcements: i64,
    pub number_of_domain_announcements: i64,
    pub number_of_election_packets: DWORD,
    pub number_of_mailslot_writes: DWORD,
    pub number_of_get_browser_server_list_requests: DWORD,
    pub number_of_server_enumerations: DWORD,
    pub number_of_domain_enumerations: DWORD,
    pub number_of_other_enumerations: DWORD,
    pub number_of_missed_server_announcements: DWORD,
    pub number_of_missed_mailslot_datagrams: DWORD,
    pub number_of_missed_get_browser_server_list_requests: DWORD,
    pub number_of_failed_server_announce_allocations: DWORD,
    pub number_of_failed_mailslot_allocations: DWORD,
    pub number_of_failed_mailslot_receives: DWORD,
    pub number_of_failed_mailslot_writes: DWORD,
    pub number_of_failed_mailslot_opens: DWORD,
    pub number_of_duplicate_master_announcements: DWORD,
    pub number_of_illegal_datagrams: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BrowserStatistics100 {
    pub start_time: i64,
    pub number_of_server_announcements: i64,
    pub number_of_domain_announcements: i64,
    pub number_of_election_packets: DWORD,
    pub number_of_mailslot_writes: DWORD,
    pub number_of_get_browser_server_list_requests: DWORD,
    pub number_of_illegal_datagrams: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BrowserStatistics101 {
    pub start_time: i64,
    pub number_of_server_announcements: i64,
    pub number_of_domain_announcements: i64,
    pub number_of_election_packets: DWORD,
    pub number_of_mailslot_writes: DWORD,
    pub number_of_get_browser_server_list_requests: DWORD,
    pub number_of_illegal_datagrams: i64,
    pub number_of_missed_server_announcements: DWORD,
    pub number_of_missed_mailslot_datagrams: DWORD,
    pub number_of_missed_get_browser_server_list_requests: DWORD,
    pub number_of_failed_server_announce_allocations: DWORD,
    pub number_of_failed_mailslot_allocations: DWORD,
    pub number_of_failed_mailslot_receives: DWORD,
    pub number_of_failed_mailslot_writes: DWORD,
    pub number_of_failed_mailslot_opens: DWORD,
    pub number_of_duplicate_master_announcements: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct StatServer0 {
    pub sts0_start: DWORD,
    pub sts0_fopens: DWORD,
    pub sts0_devopens: DWORD,
    pub sts0_jobsqueued: DWORD,
    pub sts0_sopens: DWORD,
    pub sts0_stimedout: DWORD,
    pub sts0_serrorout: DWORD,
    pub sts0_pwerrors: DWORD,
    pub sts0_permerrors: DWORD,
    pub sts0_syserrors: DWORD,
    pub sts0_bytessent_low: DWORD,
    pub sts0_bytessent_high: DWORD,
    pub sts0_bytesrcvd_low: DWORD,
    pub sts0_bytesrcvd_high: DWORD,
    pub sts0_avresponse: DWORD,
    pub sts0_reqbufneed: DWORD,
    pub sts0_bigbufneed: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BrowserEmulatedDomain {
    domain_name: LPWSTR,
    emulated_server_name: LPWSTR,
    role: DWORD,
}

const _: () = {
    assert!(size_of::<BrowserStatistics>() == 96);
    assert!(offset_of!(BrowserStatistics, statistics_start_time) == 0);
    assert!(offset_of!(BrowserStatistics, number_of_server_announcements) == 8);
    assert!(offset_of!(BrowserStatistics, number_of_domain_announcements) == 16);
    assert!(offset_of!(BrowserStatistics, number_of_election_packets) == 24);
    assert!(offset_of!(BrowserStatistics, number_of_mailslot_writes) == 28);
    assert!(offset_of!(BrowserStatistics, number_of_get_browser_server_list_requests) == 32);
    assert!(offset_of!(BrowserStatistics, number_of_server_enumerations) == 36);
    assert!(offset_of!(BrowserStatistics, number_of_domain_enumerations) == 40);
    assert!(offset_of!(BrowserStatistics, number_of_other_enumerations) == 44);
    assert!(offset_of!(BrowserStatistics, number_of_missed_server_announcements) == 48);
    assert!(offset_of!(BrowserStatistics, number_of_duplicate_master_announcements) == 80);
    assert!(offset_of!(BrowserStatistics, number_of_illegal_datagrams) == 88);

    assert!(size_of::<BrowserStatistics100>() == 48);
    assert!(offset_of!(BrowserStatistics100, start_time) == 0);
    assert!(offset_of!(BrowserStatistics100, number_of_server_announcements) == 8);
    assert!(offset_of!(BrowserStatistics100, number_of_domain_announcements) == 16);
    assert!(offset_of!(BrowserStatistics100, number_of_election_packets) == 24);
    assert!(offset_of!(BrowserStatistics100, number_of_mailslot_writes) == 28);
    assert!(offset_of!(BrowserStatistics100, number_of_get_browser_server_list_requests) == 32);
    assert!(offset_of!(BrowserStatistics100, number_of_illegal_datagrams) == 40);

    assert!(size_of::<BrowserStatistics101>() == 88);
    assert!(offset_of!(BrowserStatistics101, start_time) == 0);
    assert!(offset_of!(BrowserStatistics101, number_of_illegal_datagrams) == 40);
    assert!(offset_of!(BrowserStatistics101, number_of_missed_server_announcements) == 48);
    assert!(offset_of!(BrowserStatistics101, number_of_duplicate_master_announcements) == 80);

    assert!(size_of::<StatServer0>() == 68);
    assert!(offset_of!(StatServer0, sts0_start) == 0);
    assert!(offset_of!(StatServer0, sts0_sopens) == 16);
    assert!(offset_of!(StatServer0, sts0_permerrors) == 32);
    assert!(offset_of!(StatServer0, sts0_bytessent_low) == 40);
    assert!(offset_of!(StatServer0, sts0_bytesrcvd_low) == 48);
    assert!(offset_of!(StatServer0, sts0_bigbufneed) == 64);

    assert!(size_of::<BrowserEmulatedDomain>() == 24);
    assert!(offset_of!(BrowserEmulatedDomain, emulated_server_name) == 8);
    assert!(offset_of!(BrowserEmulatedDomain, role) == 16);

    assert!(size_of::<ServerInfo100>() == 16);
    assert!(size_of::<ServerInfo101>() == 40);
};

// ---------------------------------------------------------------------------
// RAII guards and wall-clock helpers
// ---------------------------------------------------------------------------

struct RestoreLastError(u32);

impl RestoreLastError {
    fn capture() -> Self {
        Self(crate::teb::last_error())
    }
}

impl Drop for RestoreLastError {
    fn drop(&mut self) {
        crate::teb::set_last_error(self.0);
    }
}

fn now_filetime() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = dur
        .as_secs()
        .saturating_mul(10_000_000)
        .saturating_add((dur.subsec_nanos() / 100) as u64)
        .saturating_add(WINDOWS_EPOCH_DIFF_100NS);
    ticks as i64
}

// ---------------------------------------------------------------------------
// Runtime statistics observers
// ---------------------------------------------------------------------------

fn browser_stats_state() -> &'static Mutex<BrowserStatistics> {
    static STATE: OnceLock<Mutex<BrowserStatistics>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(BrowserStatistics {
            statistics_start_time: now_filetime(),
            ..Default::default()
        })
    })
}

fn record_server_enumeration() {
    let mut s = browser_stats_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    s.number_of_server_enumerations = s.number_of_server_enumerations.saturating_add(1);
}

fn record_domain_enumeration() {
    let mut s = browser_stats_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    s.number_of_domain_enumerations = s.number_of_domain_enumerations.saturating_add(1);
}

fn record_other_enumeration() {
    let mut s = browser_stats_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    s.number_of_other_enumerations = s.number_of_other_enumerations.saturating_add(1);
}

fn browser_stats_snapshot() -> BrowserStatistics {
    *browser_stats_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn project_100(s: &BrowserStatistics) -> BrowserStatistics100 {
    BrowserStatistics100 {
        start_time: s.statistics_start_time,
        number_of_server_announcements: s.number_of_server_announcements,
        number_of_domain_announcements: s.number_of_domain_announcements,
        number_of_election_packets: s.number_of_election_packets,
        number_of_mailslot_writes: s.number_of_mailslot_writes,
        number_of_get_browser_server_list_requests: s.number_of_get_browser_server_list_requests,
        number_of_illegal_datagrams: s.number_of_illegal_datagrams,
    }
}

fn project_101(s: &BrowserStatistics) -> BrowserStatistics101 {
    BrowserStatistics101 {
        start_time: s.statistics_start_time,
        number_of_server_announcements: s.number_of_server_announcements,
        number_of_domain_announcements: s.number_of_domain_announcements,
        number_of_election_packets: s.number_of_election_packets,
        number_of_mailslot_writes: s.number_of_mailslot_writes,
        number_of_get_browser_server_list_requests: s.number_of_get_browser_server_list_requests,
        number_of_illegal_datagrams: s.number_of_illegal_datagrams,
        number_of_missed_server_announcements: s.number_of_missed_server_announcements,
        number_of_missed_mailslot_datagrams: s.number_of_missed_mailslot_datagrams,
        number_of_missed_get_browser_server_list_requests: s
            .number_of_missed_get_browser_server_list_requests,
        number_of_failed_server_announce_allocations: s
            .number_of_failed_server_announce_allocations,
        number_of_failed_mailslot_allocations: s.number_of_failed_mailslot_allocations,
        number_of_failed_mailslot_receives: s.number_of_failed_mailslot_receives,
        number_of_failed_mailslot_writes: s.number_of_failed_mailslot_writes,
        number_of_failed_mailslot_opens: s.number_of_failed_mailslot_opens,
        number_of_duplicate_master_announcements: s.number_of_duplicate_master_announcements,
    }
}

// ---------------------------------------------------------------------------
// Live guest runtime observers for domains, transports, emulated servers, aliases
// ---------------------------------------------------------------------------

fn push_unique_name(list: &mut Vec<String>, candidate: &str) {
    if candidate.is_empty() {
        return;
    }
    if !list
        .iter()
        .any(|existing| accounts::compare(existing, candidate).is_eq())
    {
        list.push(candidate.to_string());
    }
}

/// Reads `OtherDomains` from both `config::domains()` (`NetWkstaUserSetInfo`)
/// and `HKLM\System\CurrentControlSet\Services\LanmanWorkstation\Parameters\OtherDomains`
/// (`REG_MULTI_SZ` via `NetpOpenConfigData` / `NetpGetConfigTStrArray`).
unsafe fn collect_other_domains() -> Vec<String> {
    let mut out = Vec::new();
    for part in config::domains().split(' ').filter(|s| !s.is_empty()) {
        push_unique_name(&mut out, part);
    }

    let _teb = RestoreLastError::capture();
    let comp_w = to_wide_z("LanmanWorkstation");
    let key_w = to_wide_z("OtherDomains");
    let mut cfg_handle: HANDLE = null_mut();
    if NetpOpenConfigData(&mut cfg_handle, null(), comp_w.as_ptr(), 1) == NERR_SUCCESS
        && !cfg_handle.is_null()
    {
        let mut multi: LPWSTR = null_mut();
        if NetpGetConfigTStrArray(cfg_handle, key_w.as_ptr(), &mut multi) == NERR_SUCCESS
            && !multi.is_null()
        {
            let mut offset = 0usize;
            while offset < MAX_MULTI_SZ_UNITS {
                let first = multi.add(offset).read_unaligned();
                if first == 0 {
                    break;
                }
                let mut len = 0usize;
                while offset + len < MAX_MULTI_SZ_UNITS
                    && multi.add(offset + len).read_unaligned() != 0
                {
                    len += 1;
                }
                let mut units = Vec::with_capacity(len);
                for i in 0..len {
                    units.push(multi.add(offset + i).read_unaligned());
                }
                if let Ok(name) = String::from_utf16(&units) {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        let w = to_wide_z(trimmed);
                        if checked_name(w.as_ptr(), NAMETYPE_DOMAIN).is_ok() {
                            push_unique_name(&mut out, trimmed);
                        }
                    }
                }
                offset += len + 1;
            }
            let _ = NetApiBufferFree(multi.cast());
        }
        let _ = NetpCloseConfigData(cfg_handle);
    }

    out
}

struct EmulatedDomainRow {
    domain: String,
    server: String,
    role: DWORD,
}

unsafe fn collect_emulated_domains() -> Vec<EmulatedDomainRow> {
    let mut raw: *mut u8 = null_mut();
    let mut count: DWORD = 0;
    if I_BrowserQueryEmulatedDomains(null(), &mut raw, &mut count) != NERR_SUCCESS || raw.is_null()
    {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count as usize);
    let base = raw.cast::<BrowserEmulatedDomain>();
    for i in 0..count as usize {
        let row = base.add(i).read_unaligned();
        let domain = if row.domain_name.is_null() {
            String::new()
        } else {
            read_wide_z(row.domain_name, 256)
        };
        let server = if row.emulated_server_name.is_null() {
            String::new()
        } else {
            read_wide_z(row.emulated_server_name, 260)
        };
        if !domain.is_empty() {
            out.push(EmulatedDomainRow {
                domain,
                server,
                role: row.role,
            });
        }
    }
    let _ = NetApiBufferFree(raw.cast());
    out
}

struct TransportServerRow {
    transport: String,
    server_name: String,
    domain: String,
}

fn decode_netbios_server_name(bytes: &[u8]) -> String {
    let take = bytes.len().min(15);
    let end = bytes[..take]
        .iter()
        .rposition(|&b| b != b' ' && b != 0)
        .map_or(0, |idx| idx + 1);
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

unsafe fn collect_server_transports() -> Vec<TransportServerRow> {
    let mut raw: *mut u8 = null_mut();
    let mut entries: DWORD = 0;
    let mut total: DWORD = 0;
    let rc = NetServerTransportEnum(
        null(),
        1,
        &mut raw,
        MAX_PREFERRED_LENGTH,
        &mut entries,
        &mut total,
        null_mut(),
    );
    if rc != NERR_SUCCESS || raw.is_null() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(entries as usize);
    let base = raw.cast::<ServerTransportInfo1>();
    for i in 0..entries as usize {
        let row = base.add(i).read_unaligned();
        let transport = if row.svti1_transportname.is_null() {
            String::new()
        } else {
            read_wide_z(row.svti1_transportname, 260)
        };
        let domain = if row.svti1_domain.is_null() {
            workgroup()
        } else {
            let d = read_wide_z(row.svti1_domain, 256);
            if d.is_empty() { workgroup() } else { d }
        };
        let server_name = if !row.svti1_transportaddress.is_null()
            && row.svti1_transportaddresslength > 0
            && (row.svti1_transportaddresslength as usize) <= 256
        {
            let slice = std::slice::from_raw_parts(
                row.svti1_transportaddress,
                row.svti1_transportaddresslength as usize,
            );
            decode_netbios_server_name(slice)
        } else {
            host_computer_name()
        };
        if !transport.is_empty() && !server_name.is_empty() {
            out.push(TransportServerRow {
                transport,
                server_name,
                domain,
            });
        }
    }
    let _ = NetApiBufferFree(raw.cast());
    out
}

unsafe fn collect_server_aliases() -> Vec<String> {
    let mut raw: *mut u8 = null_mut();
    let mut entries: DWORD = 0;
    let mut total: DWORD = 0;
    let rc = NetServerAliasEnum(
        null(),
        0,
        &mut raw,
        MAX_PREFERRED_LENGTH,
        &mut entries,
        &mut total,
        null_mut(),
    );
    if rc != NERR_SUCCESS || raw.is_null() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(entries as usize);
    let base = raw.cast::<ServerAliasInfo0>();
    for i in 0..entries as usize {
        let row = base.add(i).read_unaligned();
        if !row.srvai0_alias.is_null() {
            let alias = read_wide_z(row.srvai0_alias, 260);
            if !alias.is_empty() {
                push_unique_name(&mut out, &alias);
            }
        }
    }
    let _ = NetApiBufferFree(raw.cast());
    out
}

struct BrowseEntry {
    name: String,
    sv_type: DWORD,
    comment: String,
}

fn push_unique_browse_entry(entries: &mut Vec<BrowseEntry>, candidate: BrowseEntry) {
    if candidate.name.is_empty() {
        return;
    }
    if let Some(existing) = entries
        .iter_mut()
        .find(|e| accounts::compare(&e.name, &candidate.name).is_eq())
    {
        existing.sv_type |= candidate.sv_type;
        if existing.comment.is_empty() && !candidate.comment.is_empty() {
            existing.comment = candidate.comment;
        }
    } else {
        entries.push(candidate);
    }
}

unsafe fn pack_server_entries(
    entries: &[BrowseEntry],
    level: DWORD,
    prefmaxlen: DWORD,
    bufptr: *mut *mut u8,
    entries_read: *mut DWORD,
    total_entries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    let start = if resume_handle.is_null() {
        0usize
    } else {
        resume_handle.read_unaligned() as usize
    };
    if start >= entries.len() {
        bufptr.write_unaligned(null_mut());
        entries_read.write_unaligned(0);
        total_entries.write_unaligned(0);
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }

    let remaining = &entries[start..];
    let limit = if prefmaxlen == MAX_PREFERRED_LENGTH {
        usize::MAX
    } else {
        prefmaxlen as usize
    };
    let fixed_size = match level {
        100 => size_of::<ServerInfo100>(),
        101 => size_of::<ServerInfo101>(),
        _ => return ERROR_INVALID_LEVEL,
    };

    let mut count = 0usize;
    let mut used_bytes = 0usize;
    for entry in remaining {
        let entry_bytes = match level {
            100 => fixed_size.checked_add(wstr_bytes(&entry.name)),
            101 => fixed_size
                .checked_add(wstr_bytes(&entry.name))
                .and_then(|v| v.checked_add(wstr_bytes(&entry.comment))),
            _ => None,
        };
        let Some(cost) = entry_bytes else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next_used) = used_bytes.checked_add(cost) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if next_used > limit {
            break;
        }
        used_bytes = next_used;
        count += 1;
    }

    if count == 0 {
        bufptr.write_unaligned(null_mut());
        entries_read.write_unaligned(0);
        total_entries.write_unaligned(remaining.len() as DWORD);
        return NERR_BUF_TOO_SMALL;
    }

    let header_bytes = match fixed_size.checked_mul(count) {
        Some(v) => v,
        None => return ERROR_NOT_ENOUGH_MEMORY,
    };
    let mut packer = match NetBufPacker::alloc(used_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };

    for (i, entry) in remaining[..count].iter().enumerate() {
        match level {
            100 => {
                let row = ServerInfo100 {
                    sv100_platform_id: PLATFORM_ID_NT,
                    sv100_name: packer.push_wstr(&entry.name),
                };
                packer
                    .base()
                    .add(i * size_of::<ServerInfo100>())
                    .cast::<ServerInfo100>()
                    .write_unaligned(row);
            }
            101 => {
                let row = ServerInfo101 {
                    sv101_platform_id: PLATFORM_ID_NT,
                    sv101_name: packer.push_wstr(&entry.name),
                    sv101_version_major: WIN_VER_MAJOR,
                    sv101_version_minor: WIN_VER_MINOR,
                    sv101_type: entry.sv_type,
                    sv101_comment: packer.push_wstr(&entry.comment),
                };
                packer
                    .base()
                    .add(i * size_of::<ServerInfo101>())
                    .cast::<ServerInfo101>()
                    .write_unaligned(row);
            }
            _ => return ERROR_INVALID_LEVEL,
        }
    }

    let status = packer.publish(bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entries_read.write_unaligned(count as DWORD);
    total_entries.write_unaligned(remaining.len() as DWORD);
    if start + count < entries.len() {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned((start + count) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        NERR_SUCCESS
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — netapi32.dll (Browser enumeration & statistics)
// ---------------------------------------------------------------------------

/// `[MS-BRWSA]` 3.2.4.1 `I_BrowserrQueryOtherDomains` (Opnum 2) /
/// OpenNT `lmbrowsr.h` `I_BrowserQueryOtherDomains@16`.
pub unsafe extern "win64" fn I_BrowserQueryOtherDomains(
    server_name: LPCWSTR,
    bufptr: *mut *mut u8,
    entries_read: *mut DWORD,
    total_entries: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entries_read, 1).is_err()
        || writable(total_entries, 1).is_err()
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entries_read.write_unaligned(0);
    total_entries.write_unaligned(0);

    if let Err(code) = local_request(server_name) {
        return code;
    }

    let domains = collect_other_domains();
    record_other_enumeration();

    if domains.is_empty() {
        return NERR_SUCCESS;
    }

    let entries: Vec<BrowseEntry> = domains
        .into_iter()
        .map(|name| BrowseEntry {
            name,
            sv_type: SV_TYPE_DOMAIN_ENUM,
            comment: String::new(),
        })
        .collect();

    pack_server_entries(
        &entries,
        100,
        MAX_PREFERRED_LENGTH,
        bufptr,
        entries_read,
        total_entries,
        null_mut(),
    )
}

/// OpenNT `lmbrowsr.h` `I_BrowserServerEnum@44` / `BrowserrServerEnum` (Opnum 0).
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn I_BrowserServerEnum(
    server_name: LPCWSTR,
    transport_name: LPCWSTR,
    client_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entries_read: *mut DWORD,
    total_entries: *mut DWORD,
    server_type: DWORD,
    domain: LPCWSTR,
    resume_handle: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entries_read, 1).is_err()
        || writable(total_entries, 1).is_err()
        || (!resume_handle.is_null() && writable(resume_handle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entries_read.write_unaligned(0);
    total_entries.write_unaligned(0);

    if !matches!(level, 100 | 101) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server_name) {
        return code;
    }

    let transport_filter = if transport_name.is_null() {
        String::new()
    } else {
        let Ok(t) = string(transport_name.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if t.encode_utf16().count() > 260 || t.chars().any(|c| c < ' ') {
            return ERROR_INVALID_PARAMETER;
        }
        t
    };

    if !client_name.is_null() {
        let Ok(c) = string(client_name.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if c.encode_utf16().count() > 260 || c.chars().any(|ch| ch < ' ') {
            return ERROR_INVALID_PARAMETER;
        }
    }

    let domain_filter = if domain.is_null() {
        String::new()
    } else {
        let Ok(d) = string(domain.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !d.is_empty() {
            let w = to_wide_z(&d);
            if let Err(code) = checked_name(w.as_ptr(), NAMETYPE_DOMAIN) {
                return code;
            }
        }
        d
    };

    if server_type == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let is_domain_enum = (server_type & SV_TYPE_DOMAIN_ENUM) != 0 && server_type != SV_TYPE_ALL;
    if is_domain_enum {
        if (server_type & !(SV_TYPE_DOMAIN_ENUM | SV_TYPE_LOCAL_LIST_ONLY)) != 0 {
            return ERROR_INVALID_PARAMETER;
        }
        if !domain_filter.is_empty() {
            return ERROR_INVALID_PARAMETER;
        }
    }

    let transports = collect_server_transports();
    if !transport_filter.is_empty()
        && !transports
            .iter()
            .any(|t| accounts::compare(&t.transport, &transport_filter).is_eq())
    {
        return NERR_NET_NAME_NOT_FOUND;
    }

    let mut entries = Vec::new();
    let local_wg = workgroup();
    let local_host = host_computer_name();

    if is_domain_enum {
        record_domain_enumeration();
        if transport_filter.is_empty() {
            push_unique_browse_entry(
                &mut entries,
                BrowseEntry {
                    name: local_wg.clone(),
                    sv_type: SV_TYPE_DOMAIN_ENUM,
                    comment: local_host.clone(),
                },
            );
            for emu in collect_emulated_domains() {
                push_unique_browse_entry(
                    &mut entries,
                    BrowseEntry {
                        name: emu.domain,
                        sv_type: SV_TYPE_DOMAIN_ENUM,
                        comment: emu.server,
                    },
                );
            }
            for t in &transports {
                push_unique_browse_entry(
                    &mut entries,
                    BrowseEntry {
                        name: t.domain.clone(),
                        sv_type: SV_TYPE_DOMAIN_ENUM,
                        comment: t.server_name.clone(),
                    },
                );
            }
            for other in collect_other_domains() {
                push_unique_browse_entry(
                    &mut entries,
                    BrowseEntry {
                        name: other,
                        sv_type: SV_TYPE_DOMAIN_ENUM,
                        comment: String::new(),
                    },
                );
            }
        } else {
            for t in transports
                .iter()
                .filter(|t| accounts::compare(&t.transport, &transport_filter).is_eq())
            {
                push_unique_browse_entry(
                    &mut entries,
                    BrowseEntry {
                        name: t.domain.clone(),
                        sv_type: SV_TYPE_DOMAIN_ENUM,
                        comment: t.server_name.clone(),
                    },
                );
            }
        }
    } else {
        record_server_enumeration();
        let target_domain = if domain_filter.is_empty() {
            local_wg.clone()
        } else {
            domain_filter
        };
        let srv_cfg = config::server();
        let primary_bits = SV_TYPE_WORKSTATION
            | SV_TYPE_NT
            | crate::advapi32::guest_service_bits()
            | legacy_log::server_service_bits();

        if srv_cfg.hidden == 0 {
            let include_local = if transport_filter.is_empty() {
                true
            } else {
                transports.iter().any(|t| {
                    accounts::compare(&t.transport, &transport_filter).is_eq()
                        && accounts::compare(&t.server_name, &local_host).is_eq()
                })
            };
            if include_local && accounts::compare(&local_wg, &target_domain).is_eq() {
                push_unique_browse_entry(
                    &mut entries,
                    BrowseEntry {
                        name: local_host.clone(),
                        sv_type: primary_bits,
                        comment: srv_cfg.comment.clone(),
                    },
                );
            }
        }

        if transport_filter.is_empty() {
            for emu in collect_emulated_domains() {
                if accounts::compare(&emu.domain, &target_domain).is_eq()
                    && !emu.server.is_empty()
                {
                    let mut bits = SV_TYPE_SERVER | SV_TYPE_NT;
                    if emu.role & BROWSER_ROLE_PDC != 0 {
                        bits |= SV_TYPE_DOMAIN_CTRL;
                    }
                    if emu.role & BROWSER_ROLE_BDC != 0 {
                        bits |= SV_TYPE_DOMAIN_BAKCTRL;
                    }
                    push_unique_browse_entry(
                        &mut entries,
                        BrowseEntry {
                            name: emu.server,
                            sv_type: bits,
                            comment: String::new(),
                        },
                    );
                }
            }
            if accounts::compare(&local_wg, &target_domain).is_eq() && srv_cfg.hidden == 0 {
                for alias in collect_server_aliases() {
                    push_unique_browse_entry(
                        &mut entries,
                        BrowseEntry {
                            name: alias,
                            sv_type: primary_bits,
                            comment: srv_cfg.comment.clone(),
                        },
                    );
                }
            }
        }

        for t in &transports {
            if !transport_filter.is_empty()
                && !accounts::compare(&t.transport, &transport_filter).is_eq()
            {
                continue;
            }
            if accounts::compare(&t.domain, &target_domain).is_eq() {
                let bits = if accounts::compare(&t.server_name, &local_host).is_eq() {
                    primary_bits
                } else {
                    SV_TYPE_SERVER | SV_TYPE_NT | legacy_log::server_service_bits()
                };
                push_unique_browse_entry(
                    &mut entries,
                    BrowseEntry {
                        name: t.server_name.clone(),
                        sv_type: bits,
                        comment: String::new(),
                    },
                );
            }
        }

        let mask = if server_type == SV_TYPE_ALL {
            u32::MAX
        } else {
            server_type & !SV_TYPE_LOCAL_LIST_ONLY
        };
        entries.retain(|e| (e.sv_type & mask) != 0);
    }

    pack_server_entries(
        &entries,
        level,
        prefmaxlen,
        bufptr,
        entries_read,
        total_entries,
        resume_handle,
    )
}

/// OpenNT `lmbrowsr.h` `I_BrowserQueryStatistics@8` / `BrowserrQueryStatistics` (Opnum 5).
pub unsafe extern "win64" fn I_BrowserQueryStatistics(
    server_name: LPCWSTR,
    statistics: *mut *mut BrowserStatistics,
) -> DWORD {
    if writable(statistics, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    statistics.write_unaligned(null_mut());
    if let Err(code) = local_request(server_name) {
        return code;
    }

    let snap = browser_stats_snapshot();
    let bytes = size_of::<BrowserStatistics>();
    let packer = match NetBufPacker::alloc(bytes, bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };
    packer
        .base()
        .cast::<BrowserStatistics>()
        .write_unaligned(snap);
    packer.publish(statistics.cast())
}

/// OpenNT `lmbrowsr.h` `I_BrowserResetStatistics@4` / `BrowserrResetStatistics` (Opnum 6).
pub unsafe extern "win64" fn I_BrowserResetStatistics(server_name: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    if !config::server_operator() {
        return ERROR_ACCESS_DENIED;
    }
    let mut state = browser_stats_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *state = BrowserStatistics {
        statistics_start_time: now_filetime(),
        ..Default::default()
    };
    NERR_SUCCESS
}

/// OpenNT `lmbrowsr.h` `NetBrowserStatisticsGet@12` / `NetrBrowserStatisticsGet` (Opnum 8).
pub unsafe extern "win64" fn NetBrowserStatisticsGet(
    server_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if !matches!(level, 100 | 101) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server_name) {
        return code;
    }

    let snap = browser_stats_snapshot();
    match level {
        100 => {
            let bytes = size_of::<BrowserStatistics100>();
            let packer = match NetBufPacker::alloc(bytes, bytes) {
                Ok(p) => p,
                Err(code) => return code,
            };
            packer
                .base()
                .cast::<BrowserStatistics100>()
                .write_unaligned(project_100(&snap));
            packer.publish(bufptr)
        }
        101 => {
            let bytes = size_of::<BrowserStatistics101>();
            let packer = match NetBufPacker::alloc(bytes, bytes) {
                Ok(p) => p,
                Err(code) => return code,
            };
            packer
                .base()
                .cast::<BrowserStatistics101>()
                .write_unaligned(project_101(&snap));
            packer.publish(bufptr)
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 API — srvcli.dll (`NetServerStatisticsGet@16`)
// ---------------------------------------------------------------------------

/// `[MS-SRVS]` 3.1.4.25 `NetrServerStatisticsGet` (Opnum 24) /
/// MinGW `lib32/srvcli.def` `NetServerStatisticsGet@16`.
///
/// Observes `advapi32`'s in-memory guest SCM for `LanmanServer`: returns
/// `NERR_SERVER_NOT_STARTED` (2114) while `LanmanServer` is absent or stopped,
/// refuses with `ERROR_NOT_SUPPORTED` if any share has unmeasured active
/// `current_uses != 0`, and otherwise returns a `NetApiBufferAllocate`-owned
/// `STAT_SERVER_0` block with a live start timestamp and measured counters.
pub unsafe extern "win64" fn NetServerStatisticsGet(
    server_name: LPCWSTR,
    level: DWORD,
    options: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if options != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server_name) {
        return code;
    }
    if !config::server_operator() {
        return ERROR_ACCESS_DENIED;
    }

    let Some(run) = crate::advapi32::guest_server_run(false) else {
        return NERR_SERVER_NOT_STARTED;
    };
    if sam_state().lock().unwrap().shares.iter().any(|s| s.current_uses != 0) {
        return ERROR_NOT_SUPPORTED;
    }
    let snap = StatServer0 {
        sts0_start: run.start_secs,
        sts0_permerrors: run.permission_errors,
        ..Default::default()
    };

    let bytes = size_of::<StatServer0>();
    let packer = match NetBufPacker::alloc(bytes, bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };
    packer.base().cast::<StatServer0>().write_unaligned(snap);
    packer.publish(bufptr)
}

/// Shared local-server-name validation helper for `wkscli!NetWkstaStatisticsGet`
/// so `wkscli` and `netapi32!NetStatisticsGet` apply identical `ServerName` rules.
pub(in crate::misc) unsafe fn validate_local_server(server_name: LPCWSTR) -> Result<(), DWORD> {
    local_request(server_name)
}

/// Shared workstation statistics entry point for `netapi32!NetStatisticsGet`
/// (`SERVICE_WORKSTATION` / `"LanmanWorkstation"`), backed by `wkscli::wkstats`.
pub(super) use crate::misc::wkscli::NetWkstaStatisticsGet;

#[cfg(test)]
mod tests {
    use super::aliases::{NetServerAliasAdd, NetServerAliasDel};
    use super::netconfig::ConfigInfo0;
    use super::*;
    use crate::advapi32::{
        CloseServiceHandle, OpenSCManagerW,
        CreateServiceW, DeleteService, RegisterServiceCtrlHandlerW, SetServiceStatus,
        StartServiceCtrlDispatcherW, SERVICE_STATUS, SERVICE_TABLE_ENTRYW,
    };
    use crate::types::TRUE;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    const SERVICE_CONTROL_STOP: u32 = 1;
    const SERVICE_STOPPED: u32 = 1;
    const SERVICE_RUNNING: u32 = 4;
    const SERVICE_ACCEPT_STOP: u32 = 0x1;
    const SERVICE_CTRL_UNINSTALL: DWORD = 3;

    #[test]
    fn other_domains_merges_wksta_and_registry_observers_with_unaligned_outputs() {
        let _admin = crate::advapi32::test_admin_token();
        unsafe {
            let prev_domains = config::domains();
            struct RestoreDomains(String);
            impl Drop for RestoreDomains {
                fn drop(&mut self) {
                    unsafe {
                        let mut w = to_wide_z(&self.0);
                        let row = WkstaUserInfo1101 {
                            wkui1101_oth_domains: w.as_mut_ptr(),
                        };
                        let _ = NetWkstaUserSetInfo(null(), 1101, (&raw const row).cast(), null_mut());
                        let comp = to_wide_z("LanmanWorkstation");
                        let key = to_wide_z("OtherDomains");
                        let mut h: HANDLE = null_mut();
                        if NetpOpenConfigData(&mut h, null(), comp.as_ptr(), 0) == NERR_SUCCESS
                            && !h.is_null()
                        {
                            let empty = [0u16, 0u16];
                            let _ = NetpSetConfigTStrArray(h, key.as_ptr(), empty.as_ptr());
                            let _ = NetpCloseConfigData(h);
                        }
                    }
                }
            }
            let _restore = RestoreDomains(prev_domains);

            // Negative checks: null outputs and remote server
            let remote = to_wide_z(r"\\remote.invalid");
            let mut out: *mut u8 = std::ptr::dangling_mut();
            let mut read_cnt: DWORD = 7;
            let mut total_cnt: DWORD = 9;
            assert_eq!(
                I_BrowserQueryOtherDomains(null(), null_mut(), &mut read_cnt, &mut total_cnt),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_BrowserQueryOtherDomains(remote.as_ptr(), &mut out, &mut read_cnt, &mut total_cnt),
                NERR_INVALID_COMPUTER
            );
            assert!(out.is_null() && read_cnt == 0 && total_cnt == 0);

            // Configure wksta other domains ("ALPHA BETA") and registry OtherDomains ("beta\0GAMMA\0\0")
            let mut wksta_doms = to_wide_z("ALPHA BETA");
            let set_row = WkstaUserInfo1101 {
                wkui1101_oth_domains: wksta_doms.as_mut_ptr(),
            };
            assert_eq!(
                NetWkstaUserSetInfo(null(), 1101, (&raw const set_row).cast(), null_mut()),
                NERR_SUCCESS
            );

            // Ensure LanmanWorkstation Parameters key exists via NetConfigSet, then write REG_MULTI_SZ
            let comp = to_wide_z("LanmanWorkstation");
            let mut seed_k = to_wide_z("OtherDomainsSeed");
            let mut seed_v = to_wide_z("1");
            let seed = ConfigInfo0 {
                cfgi0_key: seed_k.as_mut_ptr(),
                cfgi0_data: seed_v.as_mut_ptr(),
            };
            assert_eq!(
                NetConfigSet(null(), null(), comp.as_ptr(), 0, 0, (&raw const seed).cast(), 0),
                NERR_SUCCESS
            );
            let mut cfg_h: HANDLE = null_mut();
            assert_eq!(
                NetpOpenConfigData(&mut cfg_h, null(), comp.as_ptr(), 0),
                NERR_SUCCESS
            );
            let key = to_wide_z("OtherDomains");
            let multi: Vec<u16> = "beta\0GAMMA\0\0".encode_utf16().collect();
            assert_eq!(
                NetpSetConfigTStrArray(cfg_h, key.as_ptr(), multi.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(NetpCloseConfigData(cfg_h), NERR_SUCCESS);

            // Query using unaligned output slots with sentinel guard bytes
            let mut buf_slot = [0xA5u8; 10];
            let mut read_slot = [0x5Au8; 6];
            let mut total_slot = [0x3Cu8; 6];
            let p_buf = buf_slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let p_read = read_slot.as_mut_ptr().add(1).cast::<DWORD>();
            let p_total = total_slot.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(
                I_BrowserQueryOtherDomains(null(), p_buf, p_read, p_total),
                NERR_SUCCESS
            );
            assert_eq!((buf_slot[0], buf_slot[9]), (0xA5, 0xA5));
            assert_eq!((read_slot[0], read_slot[5]), (0x5A, 0x5A));
            assert_eq!((total_slot[0], total_slot[5]), (0x3C, 0x3C));

            let got_read = p_read.read_unaligned();
            let got_total = p_total.read_unaligned();
            assert_eq!((got_read, got_total), (3, 3));
            let base = p_buf.read_unaligned().cast::<ServerInfo100>();
            assert!(!base.is_null());
            let mut names = Vec::new();
            for i in 0..3 {
                let row = base.add(i).read_unaligned();
                assert_eq!(row.sv100_platform_id, PLATFORM_ID_NT);
                names.push(read_wide_z(row.sv100_name, 64));
            }
            assert_eq!(names, vec!["ALPHA", "BETA", "GAMMA"]);
            assert_eq!(NetApiBufferFree(base.cast()), NERR_SUCCESS);
        }
    }

    #[test]
    fn browser_server_enum_observes_local_emulated_transport_and_alias_records_with_paging() {
        let _admin = crate::advapi32::test_admin_token();
        unsafe {
            struct Cleanup;
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    unsafe {
                        let _ = I_BrowserResetNetlogonState(null());
                        let mut xname = to_wide_z(r"\Device\NetBT_ZeroBrws");
                        let mut nb = *b"BRWSEMU1        ";
                        let mut dom = to_wide_z("BRWSDOM");
                        let row = ServerTransportInfo1 {
                            svti1_numberofvcs: 0,
                            svti1_transportname: xname.as_mut_ptr(),
                            svti1_transportaddress: nb.as_mut_ptr(),
                            svti1_transportaddresslength: 16,
                            svti1_networkaddress: null_mut(),
                            svti1_domain: dom.as_mut_ptr(),
                        };
                        let _ = NetServerTransportDel(null(), 1, (&raw const row).cast());
                        let mut alias_w = to_wide_z("BRWSALIAS1");
                        let alias_row = ServerAliasInfo0 {
                            srvai0_alias: alias_w.as_mut_ptr(),
                            srvai0_target: null_mut(),
                            srvai0_default: 0,
                            srvai0_reserved: 0,
                        };
                        let _ = NetServerAliasDel(null(), 0, (&raw const alias_row).cast());
                    }
                }
            }
            let _cleanup = Cleanup;

            let remote = to_wide_z(r"\\remote.invalid");
            let missing_xport = to_wide_z(r"\Device\MissingTransport99");
            let mut out: *mut u8 = std::ptr::dangling_mut();
            let mut read_cnt: DWORD = 0;
            let mut total_cnt: DWORD = 0;
            let mut resume: DWORD = 0;

            // Negative checks
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    102,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_ALL,
                    null(),
                    &mut resume
                ),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                I_BrowserServerEnum(
                    remote.as_ptr(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_ALL,
                    null(),
                    &mut resume
                ),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    0,
                    null(),
                    &mut resume
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_DOMAIN_ENUM | SV_TYPE_WORKSTATION,
                    null(),
                    &mut resume
                ),
                ERROR_INVALID_PARAMETER
            );
            let bad_dom = to_wide_z("WORKGROUP");
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_DOMAIN_ENUM,
                    bad_dom.as_ptr(),
                    &mut resume
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    missing_xport.as_ptr(),
                    null(),
                    100,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_ALL,
                    null(),
                    &mut resume
                ),
                NERR_NET_NAME_NOT_FOUND
            );

            // Register live emulated domain, transport server, and alias
            let dom_w = to_wide_z("BRWSDOM");
            let emu_w = to_wide_z("BRWSPDC1");
            assert_eq!(
                I_BrowserSetNetlogonState(null(), dom_w.as_ptr(), emu_w.as_ptr(), BROWSER_ROLE_PDC),
                NERR_SUCCESS
            );
            let mut xname = to_wide_z(r"\Device\NetBT_ZeroBrws");
            let mut nb = *b"BRWSEMU1        ";
            let mut dom_mut = to_wide_z("BRWSDOM");
            let xrow = ServerTransportInfo1 {
                svti1_numberofvcs: 0,
                svti1_transportname: xname.as_mut_ptr(),
                svti1_transportaddress: nb.as_mut_ptr(),
                svti1_transportaddresslength: 16,
                svti1_networkaddress: null_mut(),
                svti1_domain: dom_mut.as_mut_ptr(),
            };
            assert_eq!(
                NetServerTransportAddEx(null(), 1, (&raw const xrow).cast()),
                NERR_SUCCESS
            );
            let mut alias_w = to_wide_z("BRWSALIAS1");
            let alias_row = ServerAliasInfo0 {
                srvai0_alias: alias_w.as_mut_ptr(),
                srvai0_target: null_mut(),
                srvai0_default: 0,
                srvai0_reserved: 0,
            };
            assert_eq!(
                NetServerAliasAdd(null(), 0, (&raw const alias_row).cast()),
                NERR_SUCCESS
            );

            // Reset stats before positive queries so observer counts are deterministic
            assert_eq!(I_BrowserResetStatistics(null()), NERR_SUCCESS);

            // 1) Enumerate domains (level 101)
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    101,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_DOMAIN_ENUM,
                    null(),
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert!(read_cnt >= 2 && read_cnt == total_cnt && resume == 0);
            let mut found_brwsdom = false;
            let base101 = out.cast::<ServerInfo101>();
            for i in 0..read_cnt as usize {
                let row = base101.add(i).read_unaligned();
                assert_eq!(row.sv101_type, SV_TYPE_DOMAIN_ENUM);
                if read_wide_z(row.sv101_name, 64) == "BRWSDOM" {
                    found_brwsdom = true;
                }
            }
            assert!(found_brwsdom);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // 2) Enumerate servers in BRWSDOM with tight prefmaxlen pagination
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    8, // too small for even 1 SERVER_INFO_100
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_ALL,
                    dom_w.as_ptr(),
                    &mut resume
                ),
                NERR_BUF_TOO_SMALL
            );
            assert!(out.is_null() && read_cnt == 0 && total_cnt == 2);

            // Page 1: fits 1 entry (16 + 18 = 34 bytes -> cap at 48 bytes)
            resume = 0;
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    48,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_ALL,
                    dom_w.as_ptr(),
                    &mut resume
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((read_cnt, total_cnt, resume), (1, 2, 1));
            let first_name = read_wide_z(out.cast::<ServerInfo100>().read_unaligned().sv100_name, 64);
            assert_eq!(first_name, "BRWSPDC1");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Page 2: remaining entry
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    48,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_ALL,
                    dom_w.as_ptr(),
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((read_cnt, total_cnt, resume), (1, 1, 0));
            let second_name = read_wide_z(out.cast::<ServerInfo100>().read_unaligned().sv100_name, 64);
            assert_eq!(second_name, "BRWSEMU1");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // 3) Transport-filtered server enum sees only BRWSEMU1 on \Device\NetBT_ZeroBrws
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    xname.as_ptr(),
                    null(),
                    101,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_SERVER,
                    dom_w.as_ptr(),
                    null_mut()
                ),
                NERR_SUCCESS
            );
            assert_eq!((read_cnt, total_cnt), (1, 1));
            let row = out.cast::<ServerInfo101>().read_unaligned();
            assert_eq!(read_wide_z(row.sv101_name, 64), "BRWSEMU1");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // 4) Default workgroup server enum includes local host + BRWSALIAS1
            assert_eq!(
                I_BrowserServerEnum(
                    null(),
                    null(),
                    null(),
                    100,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    SV_TYPE_WORKSTATION,
                    null(),
                    null_mut()
                ),
                NERR_SUCCESS
            );
            assert!(read_cnt >= 2);
            let base100 = out.cast::<ServerInfo100>();
            let mut local_names = Vec::new();
            for i in 0..read_cnt as usize {
                local_names.push(read_wide_z(base100.add(i).read_unaligned().sv100_name, 64));
            }
            assert!(local_names.iter().any(|n| n == &host_computer_name()));
            assert!(local_names.iter().any(|n| n == "BRWSALIAS1"));
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // 5) Verify browser statistics observed exact query counts + reset
            let mut stats_ptr: *mut BrowserStatistics = null_mut();
            assert_eq!(I_BrowserQueryStatistics(null(), &mut stats_ptr), NERR_SUCCESS);
            let st = stats_ptr.read_unaligned();
            assert!(st.statistics_start_time > WINDOWS_EPOCH_DIFF_100NS as i64);
            assert_eq!(st.number_of_domain_enumerations, 1);
            assert_eq!(st.number_of_server_enumerations, 5);
            assert_eq!(NetApiBufferFree(stats_ptr.cast()), NERR_SUCCESS);
        }
    }

    #[test]
    fn browser_statistics_query_get_and_reset_stay_consistent() {
        let _admin = crate::advapi32::test_admin_token();
        unsafe {
            let remote = to_wide_z(r"\\remote.invalid");
            let mut raw: *mut u8 = std::ptr::dangling_mut();
            let mut full: *mut BrowserStatistics = std::ptr::dangling_mut();

            // Negative checks
            assert_eq!(I_BrowserQueryStatistics(null(), null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(I_BrowserQueryStatistics(remote.as_ptr(), &mut full), NERR_INVALID_COMPUTER);
            assert!(full.is_null());
            assert_eq!(I_BrowserResetStatistics(remote.as_ptr()), NERR_INVALID_COMPUTER);
            assert_eq!(NetBrowserStatisticsGet(null(), 100, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(NetBrowserStatisticsGet(null(), 99, &mut raw), ERROR_INVALID_LEVEL);
            assert!(raw.is_null());
            assert_eq!(
                NetBrowserStatisticsGet(remote.as_ptr(), 100, &mut raw),
                NERR_INVALID_COMPUTER
            );
            assert!(raw.is_null());

            // Reset, drive real observer hooks, and verify full / 100 / 101 match identically
            assert_eq!(I_BrowserResetStatistics(null()), NERR_SUCCESS);
            let mut entries = 0;
            let mut total = 0;
            assert_eq!(I_BrowserQueryOtherDomains(null(), &mut raw, &mut entries, &mut total), NERR_SUCCESS);
            if !raw.is_null() {
                assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            }

            assert_eq!(I_BrowserQueryStatistics(null(), &mut full), NERR_SUCCESS);
            let sf = full.read_unaligned();
            assert!(sf.statistics_start_time > WINDOWS_EPOCH_DIFF_100NS as i64);
            assert_eq!(sf.number_of_other_enumerations, 1);
            assert_eq!(sf.number_of_election_packets, 0);
            assert_eq!(NetApiBufferFree(full.cast()), NERR_SUCCESS);

            // Unaligned output pointer for NetBrowserStatisticsGet level 100 & 101
            let mut slot = [0xCCu8; 10];
            let p_out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(NetBrowserStatisticsGet(null(), 100, p_out), NERR_SUCCESS);
            assert_eq!((slot[0], slot[9]), (0xCC, 0xCC));
            let s100 = p_out.read_unaligned().cast::<BrowserStatistics100>().read_unaligned();
            assert_eq!(s100.start_time, sf.statistics_start_time);
            assert_eq!(s100.number_of_server_announcements, 0);
            assert_eq!(s100.number_of_domain_announcements, 0);
            assert_eq!(s100.number_of_mailslot_writes, 0);
            assert_eq!(NetApiBufferFree(p_out.read_unaligned().cast()), NERR_SUCCESS);

            assert_eq!(NetBrowserStatisticsGet(null(), 101, p_out), NERR_SUCCESS);
            let s101 = p_out.read_unaligned().cast::<BrowserStatistics101>().read_unaligned();
            assert_eq!(s101.start_time, sf.statistics_start_time);
            assert_eq!(s101.number_of_failed_mailslot_writes, 0);
            assert_eq!(s101.number_of_failed_mailslot_opens, 0);
            assert_eq!(NetApiBufferFree(p_out.read_unaligned().cast()), NERR_SUCCESS);

            // Reset clears all counters and refreshes start timestamp
            assert_eq!(I_BrowserResetStatistics(null()), NERR_SUCCESS);
            assert_eq!(I_BrowserQueryStatistics(null(), &mut full), NERR_SUCCESS);
            assert_eq!(full.read_unaligned().number_of_other_enumerations, 0);
            assert_eq!(NetApiBufferFree(full.cast()), NERR_SUCCESS);
            assert_eq!(NetBrowserStatisticsGet(null(), 101, p_out), NERR_SUCCESS);
            let after = p_out.read_unaligned().cast::<BrowserStatistics101>().read_unaligned();
            assert!(after.start_time >= sf.statistics_start_time);
            assert_eq!(after.number_of_server_announcements, 0);
            assert_eq!(after.number_of_domain_announcements, 0);
            assert_eq!(after.number_of_mailslot_writes, 0);
            assert_eq!(after.number_of_failed_mailslot_writes, 0);
            assert_eq!(after.number_of_failed_mailslot_opens, 0);
            assert_eq!(NetApiBufferFree(p_out.read_unaligned().cast()), NERR_SUCCESS);
        }
    }

    #[test]
    fn server_statistics_tracks_live_guest_lanmanserver_lifecycle() {
        let _admin = crate::advapi32::test_admin_token();
        static STATUS_PTR: AtomicUsize = AtomicUsize::new(0);
        static RUNNING_READY: AtomicBool = AtomicBool::new(false);
        static STOP_REQ: AtomicBool = AtomicBool::new(false);

        unsafe extern "win64" fn ctrl_handler(ctrl: u32) {
            let h = STATUS_PTR.load(Ordering::Acquire) as HANDLE;
            if h.is_null() {
                return;
            }
            let next_state = if ctrl == SERVICE_CONTROL_STOP {
                STOP_REQ.store(true, Ordering::Release);
                SERVICE_STOPPED
            } else {
                SERVICE_RUNNING
            };
            let st = SERVICE_STATUS {
                dwServiceType: 0x20,
                dwCurrentState: next_state,
                dwControlsAccepted: if next_state == SERVICE_STOPPED {
                    0
                } else {
                    SERVICE_ACCEPT_STOP
                },
                ..Default::default()
            };
            let _ = SetServiceStatus(h, &st);
        }

        unsafe extern "win64" fn svc_main(_argc: u32, _argv: *const LPCWSTR) {
            let name_w = to_wide_z("LanmanServer");
            let h =
                RegisterServiceCtrlHandlerW(name_w.as_ptr(), ctrl_handler as *const () as *const _);
            STATUS_PTR.store(h as usize, Ordering::Release);
            let st = SERVICE_STATUS {
                dwServiceType: 0x20,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_STOP,
                ..Default::default()
            };
            let _ = SetServiceStatus(h, &st);
            RUNNING_READY.store(true, Ordering::Release);
            for _ in 0..400 {
                if STOP_REQ.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        unsafe {
            STATUS_PTR.store(0, Ordering::Release);
            RUNNING_READY.store(false, Ordering::Release);
            STOP_REQ.store(false, Ordering::Release);

            let remote = to_wide_z(r"\\remote.invalid");
            let mut out: *mut u8 = std::ptr::dangling_mut();

            // Negative checks while LanmanServer is stopped/absent
            assert_eq!(NetServerStatisticsGet(null(), 0, 0, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(NetServerStatisticsGet(null(), 0, 1, &mut out), ERROR_INVALID_PARAMETER);
            assert!(out.is_null());
            assert_eq!(NetServerStatisticsGet(null(), 1, 0, &mut out), ERROR_INVALID_LEVEL);
            assert!(out.is_null());
            assert_eq!(
                NetServerStatisticsGet(remote.as_ptr(), 0, 0, &mut out),
                NERR_INVALID_COMPUTER
            );
            assert!(out.is_null());
            assert_eq!(NetServerStatisticsGet(null(), 0, 0, &mut out), NERR_SERVER_NOT_STARTED);
            assert!(out.is_null());

            // Register and start LanmanServer in guest SCM
            let main_va = svc_main as *const () as usize;
            let ctrl_va = ctrl_handler as *const () as usize;
            crate::register_native_va(main_va as u64, main_va);
            crate::register_native_va(ctrl_va as u64, ctrl_va);

            let scm = OpenSCManagerW(null(), null(), 0xF003F);
            assert!(!scm.is_null());
            struct ScmGuard(HANDLE);
            impl Drop for ScmGuard {
                fn drop(&mut self) {
                    unsafe { CloseServiceHandle(self.0); }
                }
            }
            let _scm_guard = ScmGuard(scm);
            let svc_name = to_wide_z("LanmanServer");
            let disp_name = to_wide_z("Server");
            let bin_path = to_wide_z(r"C:\Windows\System32\svchost.exe");
            let hsvc = CreateServiceW(
                scm,
                svc_name.as_ptr(),
                disp_name.as_ptr(),
                0xF01FF,
                0x20,
                3,
                1,
                bin_path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!hsvc.is_null());

            struct ServiceCleanup(HANDLE);
            impl Drop for ServiceCleanup {
                fn drop(&mut self) {
                    unsafe {
                        STOP_REQ.store(true, Ordering::Release);
                        let _ = DeleteService(self.0);
                        let _ = CloseServiceHandle(self.0);
                    }
                }
            }
            let _svc_cleanup = ServiceCleanup(hsvc);

            let worker = std::thread::spawn(move || {
                let mut nm = to_wide_z("LanmanServer");
                let table = [
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: nm.as_mut_ptr(),
                        lpServiceProc: main_va,
                    },
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: null_mut(),
                        lpServiceProc: 0,
                    },
                ];
                StartServiceCtrlDispatcherW(table.as_ptr())
            });

            let mut inst_buf: *mut u8 = null_mut();
            let mut started = false;
            for _ in 0..100 {
                if NetServiceInstall(null(), svc_name.as_ptr(), 0, null(), &mut inst_buf)
                    == NERR_SUCCESS
                {
                    started = true;
                    let _ = NetApiBufferFree(inst_buf.cast());
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(started);
            for _ in 0..200 {
                if RUNNING_READY.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(RUNNING_READY.load(Ordering::Acquire));

            // Query STAT_SERVER_0 via unaligned output slot while LanmanServer is running
            let mut slot = [0xEEu8; 10];
            let p_out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(NetServerStatisticsGet(null(), 0, 0, p_out), NERR_SUCCESS);
            assert_eq!((slot[0], slot[9]), (0xEE, 0xEE));
            let stat_ptr = p_out.read_unaligned().cast::<StatServer0>();
            assert!(!stat_ptr.is_null());
            let stat = stat_ptr.read_unaligned();
            assert!(stat.sts0_start > 1_700_000_000);
            assert_eq!(stat.sts0_fopens, 0);
            assert_eq!(stat.sts0_sopens, 0);
            assert_eq!(stat.sts0_permerrors, 0);
            assert_eq!(NetApiBufferFree(stat_ptr.cast()), NERR_SUCCESS);

            // An unprivileged thread cannot change the server configuration.
            std::thread::spawn(|| {
                let hidden = 1u32;
                assert_eq!(NetServerSetInfo(null(), 1016, (&raw const hidden).cast(), null_mut()), ERROR_ACCESS_DENIED);
            }).join().unwrap();
            assert_eq!(NetStatisticsGet(null(), svc_name.as_ptr(), 0, 0, p_out), NERR_SUCCESS);
            let stat2 = p_out.read_unaligned().cast::<StatServer0>().read_unaligned();
            assert_eq!(stat2.sts0_start, stat.sts0_start);
            assert_eq!(stat2.sts0_permerrors, 1);
            assert_eq!(NetApiBufferFree(p_out.read_unaligned().cast()), NERR_SUCCESS);

            // Stop LanmanServer -> NetServerStatisticsGet immediately returns NERR_SERVER_NOT_STARTED
            let mut ctrl_buf: *mut u8 = null_mut();
            assert_eq!(
                NetServiceControl(null(), svc_name.as_ptr(), SERVICE_CTRL_UNINSTALL, 0, &mut ctrl_buf),
                NERR_SUCCESS
            );
            let _ = NetApiBufferFree(ctrl_buf.cast());
            assert_eq!(worker.join().unwrap(), TRUE);

            assert_eq!(NetServerStatisticsGet(null(), 0, 0, &mut out), NERR_SERVER_NOT_STARTED);
            assert!(out.is_null());
        }
    }
}
