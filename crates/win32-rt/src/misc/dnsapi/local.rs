//! Guest-local dynamic DNS record-set store, update-eligibility checks, and
//! registration cleanup for `dnsapi.dll`.
//!
//! Contracts cross-referenced against:
//! - Windows SDK / mingw-w64 `windns.h` (`DnsModifyRecordsInSet_*`,
//!   `DnsReplaceRecordSet*`, `DNS_UPDATE_*`, `DNSREC_DELETE`, `IP4_ARRAY`)
//! - Microsoft Learn (`nf-windns-dnsmodifyrecordsinset_w`,
//!   `nf-windns-dnsreplacerecordsetw`)
//! - mingw-w64 `lib32/dnsapi.def` (`DnsUpdateTest_{A,UTF8,W}@16`,
//!   `DnsRemoveRegistrations`, `DnsModifyRecordsInSet_*@24`,
//!   `DnsReplaceRecordSet*@20`)
//! - Wine 12.0-rc2 `dlls/dnsapi/dnsapi.spec` (Win2000 underscored aliases
//!   `DnsReplaceRecordSet_{A,UTF8,W}`)
//!
//! All state is strictly guest-local and in-memory: no RFC 2136 wire packets,
//! remote DNS mutations, or host resolver configuration changes are performed.

use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

// DNS update options and record flags from windns.h.
const DNS_UPDATE_RESERVED: DWORD = 0xffff_0000;
const DNSREC_DELETE: DWORD = 0x0000_0004;

// Upper bound on IP4_ARRAY server entries validated from guest memory.
const MAX_IP4_SERVER_COUNT: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LocalRecordKey {
    name_lower: String,
    rtype: WORD,
}

#[derive(Default)]
struct LocalDnsStore {
    /// Owned heap-allocated single-node UTF-8 `DNS_RECORDA` pointers.
    sets: BTreeMap<LocalRecordKey, Vec<usize>>,
}

fn local_store() -> &'static Mutex<LocalDnsStore> {
    static STORE: OnceLock<Mutex<LocalDnsStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(LocalDnsStore::default()))
}

// A prerequisite check and the writes it authorizes must be indivisible
// relative to ordinary queries, replacements and registration removal.
pub(super) fn transaction() -> std::sync::MutexGuard<'static, ()> {
    static GATE: Mutex<()> = Mutex::new(());
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn normalize_owner_name(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

fn is_writable_update_type(w_type: WORD) -> bool {
    !matches!(
        w_type,
        DNS_TYPE_ZERO
            | DNS_TYPE_OPT
            | DNS_TYPE_TKEY
            | DNS_TYPE_TSIG
            | DNS_TYPE_ANY
            | 0x00f8
            | 0x00fb
            | 0x00fc
            | 0x00fd
            | 0x00fe
    )
}

unsafe fn validate_ip4_array(servers: LPVOID) -> bool {
    if servers.is_null() {
        return true;
    }
    if inaccessible(servers as usize, 4, false).is_some() {
        return false;
    }
    let count = std::ptr::read_unaligned(servers.cast::<u32>()) as usize;
    if count > MAX_IP4_SERVER_COUNT {
        return false;
    }
    let Some(total_bytes) = count.checked_mul(4).and_then(|n| n.checked_add(4)) else {
        return false;
    };
    inaccessible(servers as usize, total_bytes, false).is_none()
}

unsafe fn validate_and_read_owner_name(
    hdr: &DnsRecordHeader,
    default_charset: u32,
) -> Result<String, LONG> {
    if hdr.p_name.is_null() {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }
    let hdr_cs = flags_charset(hdr.flags);
    let eff_cs = if matches!(hdr_cs, DNS_CHARSET_UNICODE | DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI) {
        hdr_cs
    } else {
        default_charset
    };
    let Some(name) = read_str_charset(hdr.p_name, eff_cs) else {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    };
    let units: Vec<u16> = name.encode_utf16().collect();
    let vstatus = dns_validate_name_units(&units, DNS_NAME_DOMAIN);
    if vstatus != ERROR_SUCCESS as LONG && vstatus != DNS_ERROR_NON_RFC_NAME {
        return Err(vstatus);
    }
    Ok(name)
}

fn has_valid_min_rdata_length(hdr: &DnsRecordHeader) -> bool {
    match hdr.w_type {
        DNS_TYPE_A => hdr.w_data_length >= 4,
        DNS_TYPE_AAAA => hdr.w_data_length >= 16,
        _ => true,
    }
}

unsafe fn free_owned_nodes(nodes: Vec<usize>) {
    for ptr in nodes {
        DnsRecordListFree(ptr as *mut u8, DNS_FREE_RECORD_LIST);
    }
}

/// Deep-copies and canonicalizes a caller record list into independent
/// single-node UTF-8 `DNS_RECORDA` entries, enforcing uniform owner name and
/// writable RR type across the set.
unsafe fn snapshot_record_set(
    list: *const u8,
    default_charset: u32,
    expected_key: &mut Option<(String, WORD)>,
) -> Result<Vec<usize>, LONG> {
    if list.is_null() {
        return Ok(Vec::new());
    }
    let Some(views) = checked_record_set(list) else {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    };
    let mut owned = Vec::with_capacity(views.len());
    for view in views {
        if !is_writable_update_type(view.header.w_type)
            || !has_valid_min_rdata_length(&view.header)
        {
            free_owned_nodes(owned);
            return Err(ERROR_INVALID_PARAMETER as LONG);
        }
        let owner = match validate_and_read_owner_name(&view.header, default_charset) {
            Ok(name) => name,
            Err(status) => {
                free_owned_nodes(owned);
                return Err(status);
            }
        };
        let norm = normalize_owner_name(&owner);
        if let Some((ref exp_name, exp_type)) = *expected_key {
            if *exp_name != norm || exp_type != view.header.w_type {
                free_owned_nodes(owned);
                return Err(ERROR_INVALID_PARAMETER as LONG);
            }
        } else {
            *expected_key = Some((norm, view.header.w_type));
        }

        let copy = copy_record(view, default_charset, DNS_CHARSET_UTF8);
        if copy.is_null() {
            free_owned_nodes(owned);
            return Err(ERROR_NOT_ENOUGH_MEMORY as LONG);
        }
        let mut ch = rd_hdr(copy);
        ch.p_next = std::ptr::null_mut();
        ch.flags = make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0);
        ch.dw_reserved = 0;
        wr_hdr(copy, ch);
        owned.push(copy as usize);
    }
    Ok(owned)
}

unsafe fn records_match(a: usize, b: usize) -> bool {
    let (Some(va), Some(vb)) = (checked_record(a as *const u8), checked_record(b as *const u8))
    else {
        return false;
    };
    compare_records(va, vb, true) != FALSE
}

/// Detects the documented `DnsReplaceRecordSet*` whole-RRset deletion form:
/// a single record with empty RDATA (`wDataLength == 0`, `DNSREC_DELETE`, or
/// NULL primary RDATA pointer / zero TXT string count).
unsafe fn try_parse_replace_delete_sentinel(
    set: *const u8,
    default_charset: u32,
) -> Result<Option<LocalRecordKey>, LONG> {
    if set.is_null() || inaccessible(set as usize, DNS_RECORD_HEADER_SIZE, false).is_some() {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }
    let hdr = rd_hdr(set);
    if !hdr.p_next.is_null() {
        return Ok(None);
    }
    if !is_writable_update_type(hdr.w_type) {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }
    let is_empty_rdata = hdr.w_data_length == 0
        || (hdr.flags & DNSREC_DELETE) != 0
        || match hdr.w_type {
            DNS_TYPE_PTR
            | DNS_TYPE_NS
            | DNS_TYPE_CNAME
            | DNS_TYPE_MB
            | DNS_TYPE_MD
            | DNS_TYPE_MF
            | DNS_TYPE_MG
            | DNS_TYPE_MR
            | DNS_TYPE_MX
            | DNS_TYPE_AFSDB
            | DNS_TYPE_RT
            | DNS_TYPE_SRV
            | DNS_TYPE_SOA
            | DNS_TYPE_MINFO
            | DNS_TYPE_RP => {
                hdr.w_data_length >= 8
                    && inaccessible(set as usize + DNS_RECORD_HEADER_SIZE, 8, false).is_none()
                    && rd_data_ptr(set, 0).is_null()
            }
            DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25 => {
                hdr.w_data_length >= 4
                    && inaccessible(set as usize + DNS_RECORD_HEADER_SIZE, 4, false).is_none()
                    && rd_data_u32(set, 0) == 0
            }
            _ => false,
        };
    if !is_empty_rdata {
        return Ok(None);
    }
    let owner = validate_and_read_owner_name(&hdr, default_charset)?;
    Ok(Some(LocalRecordKey {
        name_lower: normalize_owner_name(&owner),
        rtype: hdr.w_type,
    }))
}

/// Queries the guest-local dynamic RRset store, returning a newly allocated
/// UTF-8 `DNS_RECORDA` list when matching records exist.
pub(super) unsafe fn query_local_records(name: &str, qtype: WORD) -> Option<*mut u8> {
    let _transaction = transaction();
    query_locked(name, qtype)
}

pub(super) unsafe fn query_locked(name: &str, qtype: WORD) -> Option<*mut u8> {
    let norm = normalize_owner_name(name);
    let mut head: *mut u8 = std::ptr::null_mut();
    let mut tail: *mut u8 = std::ptr::null_mut();

    let store = local_store().lock().unwrap_or_else(|e| e.into_inner());
    let mut matched_ptrs: Vec<usize> = Vec::new();
    if qtype == DNS_TYPE_ANY {
        for (k, recs) in &store.sets {
            if k.name_lower == norm {
                matched_ptrs.extend_from_slice(recs);
            }
        }
    } else if let Some(recs) = store.sets.get(&LocalRecordKey {
        name_lower: norm,
        rtype: qtype,
    }) {
        matched_ptrs.extend_from_slice(recs);
    }

    if matched_ptrs.is_empty() {
        return None;
    }

    for ptr in matched_ptrs {
        let Some(view) = checked_record(ptr as *const u8) else {
            continue;
        };
        let copy = copy_record(view, DNS_CHARSET_UTF8, DNS_CHARSET_UTF8);
        if copy.is_null() {
            drop(store);
            DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
            return None;
        }
        append_record(&mut head, &mut tail, copy);
    }
    drop(store);

    if head.is_null() { None } else { Some(head) }
}

pub(super) unsafe fn modify_records_in_set(
    add: LPVOID,
    delete: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
    default_charset: u32,
) -> LONG {
    let _transaction = transaction();
    modify_locked(add, delete, options, context, servers, reserved, default_charset)
}

pub(super) unsafe fn modify_locked(
    add: LPVOID,
    delete: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
    default_charset: u32,
) -> LONG {
    if !valid_update_context(context) { return ERROR_INVALID_HANDLE as LONG; }
    if (add.is_null() && delete.is_null())
        || (options & DNS_UPDATE_RESERVED) != 0
        || !reserved.is_null()
        || !validate_ip4_array(servers)
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let mut expected_key: Option<(String, WORD)> = None;
    let delete_nodes = match snapshot_record_set(delete.cast(), default_charset, &mut expected_key) {
        Ok(nodes) => nodes,
        Err(status) => return status,
    };
    let add_nodes = match snapshot_record_set(add.cast(), default_charset, &mut expected_key) {
        Ok(nodes) => nodes,
        Err(status) => {
            free_owned_nodes(delete_nodes);
            return status;
        }
    };

    let Some((name_lower, rtype)) = expected_key else {
        free_owned_nodes(delete_nodes);
        free_owned_nodes(add_nodes);
        return ERROR_INVALID_PARAMETER as LONG;
    };

    let key = LocalRecordKey {
        name_lower: name_lower.clone(),
        rtype,
    };
    let mut to_free: Vec<usize> = Vec::new();
    {
        let mut store = local_store().lock().unwrap_or_else(|e| e.into_inner());
        let entry = store.sets.entry(key.clone()).or_default();

        if !delete_nodes.is_empty() {
            let mut kept = Vec::with_capacity(entry.len());
            for existing in entry.drain(..) {
                let should_delete = delete_nodes.iter().any(|&del| records_match(existing, del));
                if should_delete {
                    to_free.push(existing);
                } else {
                    kept.push(existing);
                }
            }
            *entry = kept;
        }

        for candidate in add_nodes {
            if entry.iter().any(|&existing| records_match(existing, candidate)) {
                to_free.push(candidate);
            } else {
                entry.push(candidate);
            }
        }

        if entry.is_empty() {
            store.sets.remove(&key);
        }
    }

    free_owned_nodes(delete_nodes);
    free_owned_nodes(to_free);
    cache_flush_entry(&name_lower);
    ERROR_SUCCESS as LONG
}

pub(super) unsafe fn replace_record_set(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
    default_charset: u32,
) -> LONG {
    let _transaction = transaction();
    replace_locked(set, options, context, servers, reserved, default_charset)
}

pub(super) unsafe fn replace_locked(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
    default_charset: u32,
) -> LONG {
    if !valid_update_context(context) { return ERROR_INVALID_HANDLE as LONG; }
    if set.is_null()
        || (options & DNS_UPDATE_RESERVED) != 0
        || !reserved.is_null()
        || !validate_ip4_array(servers)
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    match try_parse_replace_delete_sentinel(set.cast(), default_charset) {
        Ok(Some(key)) => {
            let removed = {
                let mut store = local_store().lock().unwrap_or_else(|e| e.into_inner());
                store.sets.remove(&key).unwrap_or_default()
            };
            free_owned_nodes(removed);
            cache_flush_entry(&key.name_lower);
            return ERROR_SUCCESS as LONG;
        }
        Ok(None) => {}
        Err(status) => return status,
    }

    let mut expected_key: Option<(String, WORD)> = None;
    let new_nodes = match snapshot_record_set(set.cast(), default_charset, &mut expected_key) {
        Ok(nodes) => nodes,
        Err(status) => return status,
    };
    let Some((name_lower, rtype)) = expected_key else {
        free_owned_nodes(new_nodes);
        return ERROR_INVALID_PARAMETER as LONG;
    };

    // Deduplicate caller-supplied replacement nodes while preserving order.
    let mut deduped = Vec::with_capacity(new_nodes.len());
    let mut dupes = Vec::new();
    for node in new_nodes {
        if deduped.iter().any(|&existing| records_match(existing, node)) {
            dupes.push(node);
        } else {
            deduped.push(node);
        }
    }

    let key = LocalRecordKey {
        name_lower: name_lower.clone(),
        rtype,
    };
    let old_nodes = {
        let mut store = local_store().lock().unwrap_or_else(|e| e.into_inner());
        store.sets.insert(key, deduped).unwrap_or_default()
    };

    free_owned_nodes(dupes);
    free_owned_nodes(old_nodes);
    cache_flush_entry(&name_lower);
    ERROR_SUCCESS as LONG
}

unsafe fn update_test_impl(
    h_context: HANDLE,
    psz_name: *const u8,
    wide: bool,
    f_options: DWORD,
    aip_servers: LPVOID,
) -> LONG {
    if !valid_update_context(h_context) { return ERROR_INVALID_HANDLE as LONG; }
    if psz_name.is_null()
        || (f_options & DNS_UPDATE_RESERVED) != 0
        || !validate_ip4_array(aip_servers)
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let units: Vec<u16> = if wide {
        let Ok(bytes) = read_terminated_bytes::<2>(psz_name as usize, DNS_MAX_NAME_LENGTH + 1)
        else {
            return ERROR_INVALID_PARAMETER as LONG;
        };
        wide_name_units(&bytes).collect()
    } else {
        let Ok(text) = crate::kernel32::memory::read_terminated_text(
            psz_name as usize,
            false,
            3 * DNS_MAX_NAME_LENGTH + 1,
        ) else {
            return ERROR_INVALID_PARAMETER as LONG;
        };
        text.encode_utf16().collect()
    };

    let vstatus = dns_validate_name_units(&units, DNS_NAME_DOMAIN);
    if vstatus != ERROR_SUCCESS as LONG && vstatus != DNS_ERROR_NON_RFC_NAME {
        return vstatus;
    }

    let name_text = String::from_utf16_lossy(&units);
    let norm = normalize_owner_name(&name_text);

    let exists_locally = {
        let _transaction = transaction();
        let store = local_store().lock().unwrap_or_else(|e| e.into_inner());
        store.sets.keys().any(|k| k.name_lower == norm)
    };
    if exists_locally
        || norm.eq_ignore_ascii_case(&crate::config::app_config().computer_name)
    {
        return DNS_ERROR_RCODE_YXDOMAIN;
    }

    ERROR_SUCCESS as LONG
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via `pub use local::*` in misc/dnsapi.rs)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsReplaceRecordSet_A(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    replace_record_set(set, options, context, servers, reserved, DNS_CHARSET_ANSI)
}

pub unsafe extern "win64" fn DnsReplaceRecordSet_UTF8(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    replace_record_set(set, options, context, servers, reserved, DNS_CHARSET_UTF8)
}

pub unsafe extern "win64" fn DnsReplaceRecordSet_W(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    replace_record_set(
        set,
        options,
        context,
        servers,
        reserved,
        DNS_CHARSET_UNICODE,
    )
}

pub unsafe extern "win64" fn DnsUpdateTest_A(
    h_context: HANDLE,
    psz_name: LPCSTR,
    f_options: DWORD,
    aip_servers: LPVOID,
) -> LONG {
    update_test_impl(h_context, psz_name, false, f_options, aip_servers)
}

pub unsafe extern "win64" fn DnsUpdateTest_UTF8(
    h_context: HANDLE,
    psz_name: LPCSTR,
    f_options: DWORD,
    aip_servers: LPVOID,
) -> LONG {
    update_test_impl(h_context, psz_name, false, f_options, aip_servers)
}

pub unsafe extern "win64" fn DnsUpdateTest_W(
    h_context: HANDLE,
    psz_name: LPCWSTR,
    f_options: DWORD,
    aip_servers: LPVOID,
) -> LONG {
    update_test_impl(h_context, psz_name.cast(), true, f_options, aip_servers)
}

pub unsafe extern "win64" fn DnsRemoveRegistrations() -> LONG {
    let _transaction = transaction();
    let drained: Vec<usize> = {
        let mut store = local_store().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut store.sets)
            .into_values()
            .flatten()
            .collect()
    };
    free_owned_nodes(drained);
    cache_flush_all();
    ERROR_SUCCESS as LONG
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    fn make_a_buf(name_ptr: *mut u8, ip: [u8; 4], charset: u32, ttl: u32) -> Vec<u8> {
        let mut buf = vec![0u8; DNS_RECORD_MIN_SIZE + 2];
        let base = unsafe { buf.as_mut_ptr().add(1) };
        unsafe {
            wr_hdr(
                base,
                DnsRecordHeader {
                    p_next: std::ptr::null_mut(),
                    p_name: name_ptr,
                    w_type: DNS_TYPE_A,
                    w_data_length: 4,
                    flags: make_flags(0, 0, charset, 0, 0),
                    dw_ttl: ttl,
                    dw_reserved: 0,
                },
            );
            wr_data_u32(base, 0, u32::from_ne_bytes(ip));
        }
        buf
    }

    #[test]
    fn replace_modify_query_update_test_and_remove_registrations_roundtrip() {
        unsafe {
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);

            let host_a = b"alpha.local.test\0";
            let host_w = to_wide_z("alpha.local.test.");
            let host_u8 = b"ALPHA.LOCAL.TEST\0";

            // Initially absent -> DnsUpdateTest returns ERROR_SUCCESS.
            assert_eq!(
                DnsUpdateTest_A(std::ptr::null_mut(), host_a.as_ptr(), 0, std::ptr::null_mut()),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsUpdateTest_W(std::ptr::null_mut(), host_w.as_ptr(), 0, std::ptr::null_mut()),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsUpdateTest_UTF8(std::ptr::null_mut(), host_u8.as_ptr(), 0, std::ptr::null_mut()),
                ERROR_SUCCESS as LONG
            );

            // Register via unaligned DnsReplaceRecordSet_W (odd address).
            let mut rec_w1 = make_a_buf(
                host_w.as_ptr().cast_mut().cast(),
                [192, 0, 2, 10],
                DNS_CHARSET_UNKNOWN,
                120,
            );
            rec_w1[0] = 0x5a;
            *rec_w1.last_mut().unwrap() = 0x5a;
            let mut ctx: HANDLE = std::ptr::null_mut();
            assert_eq!(DnsAcquireContextHandle_W(0, std::ptr::null_mut(), &mut ctx), 0);
            assert_eq!(
                DnsReplaceRecordSet_W(
                    rec_w1.as_mut_ptr().add(1).cast(),
                    0,
                    ctx,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(rec_w1[0], 0x5a);
            assert_eq!(*rec_w1.last().unwrap(), 0x5a);

            // Now registered -> DnsUpdateTest reports YXDOMAIN across all charsets.
            assert_eq!(
                DnsUpdateTest_A(ctx, host_a.as_ptr(), 0, std::ptr::null_mut()),
                DNS_ERROR_RCODE_YXDOMAIN
            );
            assert_eq!(
                DnsUpdateTest_UTF8(ctx, host_u8.as_ptr(), 0, std::ptr::null_mut()),
                DNS_ERROR_RCODE_YXDOMAIN
            );
            assert_eq!(
                DnsUpdateTest_W(ctx, host_w.as_ptr(), 0, std::ptr::null_mut()),
                DNS_ERROR_RCODE_YXDOMAIN
            );

            // Query via DnsQuery_W with NO_WIRE_QUERY returns registered IP.
            let mut out: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                DnsQuery_W(
                    host_w.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    std::ptr::null_mut(),
                    &mut out,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!out.is_null());
            assert_eq!(rd_data_u32(out, 0), u32::from_ne_bytes([192, 0, 2, 10]));
            assert!(rd_hdr(out).p_next.is_null());
            DnsRecordListFree(out, DNS_FREE_RECORD_LIST);

            // Add a second A record via DnsModifyRecordsInSet_A, then delete the first.
            let mut rec_a2 = make_a_buf(
                host_a.as_ptr().cast_mut(),
                [192, 0, 2, 20],
                DNS_CHARSET_ANSI,
                60,
            );
            assert_eq!(
                DnsModifyRecordsInSet_A(
                    rec_a2.as_mut_ptr().add(1).cast(),
                    std::ptr::null_mut(),
                    0,
                    ctx,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsModifyRecordsInSet_W(
                    std::ptr::null_mut(),
                    rec_w1.as_mut_ptr().add(1).cast(),
                    0,
                    ctx,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );

            let mut out_after: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                DnsQuery_A(
                    host_a.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    std::ptr::null_mut(),
                    &mut out_after,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!out_after.is_null());
            assert_eq!(rd_data_u32(out_after, 0), u32::from_ne_bytes([192, 0, 2, 20]));
            assert!(rd_hdr(out_after).p_next.is_null());
            DnsRecordListFree(out_after, DNS_FREE_RECORD_LIST);

            // Empty-RDATA sentinel via DnsReplaceRecordSet_UTF8 deletes the RRset.
            let mut del_u8 = make_a_buf(
                host_u8.as_ptr().cast_mut(),
                [0, 0, 0, 0],
                DNS_CHARSET_UTF8,
                0,
            );
            let mut h = rd_hdr(del_u8.as_ptr().add(1));
            h.w_data_length = 0;
            wr_hdr(del_u8.as_mut_ptr().add(1), h);
            assert_eq!(
                DnsReplaceRecordSet_UTF8(
                    del_u8.as_mut_ptr().add(1).cast(),
                    0,
                    ctx,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsUpdateTest_W(ctx, host_w.as_ptr(), 0, std::ptr::null_mut()),
                ERROR_SUCCESS as LONG
            );
            let mut missing: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                DnsQuery_UTF8(
                    host_u8.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    std::ptr::null_mut(),
                    &mut missing,
                    std::ptr::null_mut(),
                ),
                DNS_INFO_NO_RECORDS
            );

            // Re-register via DnsReplaceRecordSet_A, then clear everything via DnsRemoveRegistrations.
            assert_eq!(
                DnsReplaceRecordSet_A(
                    rec_a2.as_mut_ptr().add(1).cast(),
                    0,
                    ctx,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsUpdateTest_A(ctx, host_a.as_ptr(), 0, std::ptr::null_mut()),
                DNS_ERROR_RCODE_YXDOMAIN
            );
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);
            assert_eq!(
                DnsUpdateTest_A(ctx, host_a.as_ptr(), 0, std::ptr::null_mut()),
                ERROR_SUCCESS as LONG
            );

            DnsReleaseContextHandle(ctx);
        }
    }

    #[test]
    fn reject_invalid_inputs_bad_pointers_and_mismatched_sets() {
        unsafe {
            let denied = 1usize as LPVOID;
            let good_name = b"valid.local.test\0";
            let other_name = b"other.local.test\0";
            let bad_name = b"bad..local.test\0";

            assert_eq!(
                DnsReplaceRecordSet_A(
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsReplaceRecordSet_W(
                    denied,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsModifyRecordsInSet_W(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsUpdateTest_A(std::ptr::null_mut(), std::ptr::null(), 0, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsUpdateTest_W(std::ptr::null_mut(), denied.cast(), 0, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsUpdateTest_UTF8(std::ptr::null_mut(), bad_name.as_ptr(), 0, std::ptr::null_mut()),
                ERROR_INVALID_NAME as LONG
            );
            assert_eq!(
                DnsUpdateTest_A(
                    std::ptr::null_mut(),
                    good_name.as_ptr(),
                    DNS_UPDATE_RESERVED,
                    std::ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsUpdateTest_A(std::ptr::null_mut(), good_name.as_ptr(), 0, denied),
                ERROR_INVALID_PARAMETER as LONG
            );

            // Mismatched owner names in a single set must fail.
            let mut r1 = make_a_buf(good_name.as_ptr().cast_mut(), [192, 0, 2, 1], DNS_CHARSET_ANSI, 60);
            let mut r2 = make_a_buf(other_name.as_ptr().cast_mut(), [192, 0, 2, 2], DNS_CHARSET_ANSI, 60);
            let p1 = r1.as_mut_ptr().add(1);
            let p2 = r2.as_mut_ptr().add(1);
            let mut h1 = rd_hdr(p1);
            h1.p_next = p2;
            wr_hdr(p1, h1);
            assert_eq!(
                DnsReplaceRecordSet_A(
                    p1.cast(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER as LONG
            );

            // Unaligned valid IP4_ARRAY must be accepted by DnsUpdateTest.
            let mut ip_arr = [0u8; 10];
            ip_arr[1..5].copy_from_slice(&1u32.to_le_bytes());
            ip_arr[5..9].copy_from_slice(&[127, 0, 0, 1]);
            assert_eq!(
                DnsUpdateTest_A(
                    std::ptr::null_mut(),
                    good_name.as_ptr(),
                    0,
                    ip_arr.as_mut_ptr().add(1).cast()
                ),
                ERROR_SUCCESS as LONG
            );

            // Guest computer name is treated as already existing (YXDOMAIN).
            let comp = format!("{}\0", crate::config::app_config().computer_name);
            assert_eq!(
                DnsUpdateTest_UTF8(std::ptr::null_mut(), comp.as_ptr(), 0, std::ptr::null_mut()),
                DNS_ERROR_RCODE_YXDOMAIN
            );
        }
    }
}
