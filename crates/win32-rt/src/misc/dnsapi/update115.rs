//! Historical Windows 2000 (`5.0.2195`) dynamic-update `dnsapi.dll` exports
//! replacing 7 Wine 12 stubs in `db/wine12_exports.tsv`:
//! `DnsAddRecordSet_A`, `DnsAddRecordSet_UTF8`, `DnsAddRecordSet_W`,
//! `DnsModifyRecordSet_A`, `DnsModifyRecordSet_UTF8`, `DnsModifyRecordSet_W`,
//! and `DnsUpdate`.
//!
//! # Static historical ABI evidence (Microsoft Symbol Server)
//! Verified read-only via `llvm-objdump -d --no-show-raw-insn --print-imm-hex`
//! and CodeView MSF 2.0 / 7.0 PDB public symbol parsing against official
//! Microsoft retail `dnsapi.dll` builds and matched symbols:
//! - Windows 2000 SP4 `5.0.2195.7280` (KB951748 v2):
//!   - `dnsapi.dll` (`Machine=0x014c`, `TimeDateStamp=0x49EC2B84`,
//!     `SizeOfImage=0x25000`, `ImageBase=0x77980000`, MSDL key `49EC2B8425000`,
//!     SHA-256 `80ac63f7d2af2ee4203389add6fc4ef3785ee627a31353afc7db9666d4976070`)
//!   - Matching MSDL `dnsapi.dbg` (`49EC2B8425000`, SHA-256
//!     `c2ce4b5a5a3998d0fb04fc8b157e61215bb7456f7701d894e1a3dc314d94462a`) ->
//!     NB10 `dnsapi.pdb` (`Sig=0x3F635230`, `Age=32`, MSDL key `3F63523020`,
//!     SHA-256 `85d74241bcee84f6657830286d60328c55594b42b4bfe1925f06b4e14a17b61d`)
//! - Cross-checked against Windows 2000 SP4 `5.0.2195.7151` (KB945553):
//!   - Matching MSDL `dnsapi.dbg` (`47B5927924000`, SHA-256
//!     `fcbb4efdba28ee3b333948391f9973334c0021120eef0e980bf8adb8b1b3bc21`) ->
//!     NB10 `dnsapi.pdb` (`Sig=0x3F635230`, `Age=22`, MSDL key `3F63523016`,
//!     SHA-256 `a016a7bd204d2a833ee74101f38557573c4d3efadd2a81c69209c9b4f8736142`)
//! - Cross-checked against Windows 7 SP1 x64 `6.1.7601.17514` (`4CE7C5F25b000`,
//!   SHA-256 `77e0d2b2356e71f9be52fa479c9dde17c453c198bb49cd4a97f2309628d82e3b`)
//!   and Windows 10 x64 `10.0.17134.1456` (`55D15030bf000`, matching RSDS PDB
//!   `67EBD064213F74725FB63BAF0BFD91041`, SHA-256
//!   `752b2e1dd22de3c2132dfe895734ca9b0172f1b28d4ce82b5f3bafaf40437e21`):
//!   confirms `DnsAddRecordSet_*` and `DnsModifyRecordSet_*` are Windows 2000
//!   exports removed in later builds, and `DnsUpdate` was later retired to a
//!   stub returning `ERROR_INVALID_PARAMETER` while internal `DNS_MSG_BUF`
//!   changed layout across OS versions (`0x56`-byte prefix on Win2000 x86 vs
//!   `0x274`-byte prefix on Win10 x64).
//!
//! ## Verified Windows 2000 exports and contracts (KB951748 / KB945553 RVAs)
//! - `DnsAddRecordSet_A` (`#14`, `0x00b9b2` / `0x00b982`, `_DnsAddRecordSet_A@16`),
//!   `DnsAddRecordSet_UTF8` (`#15`, `0x00b942` / `0x00b912`, `_DnsAddRecordSet_UTF8@16`),
//!   `DnsAddRecordSet_W` (`#16`, `0x00b9e6` / `0x00b9b6`, `_DnsAddRecordSet_W@16`):
//!   `DNS_STATUS WINAPI DnsAddRecordSet_{A,UTF8,W}(HANDLE hCredentials,
//!   PDNS_RECORD pRecordSet, DWORD fOptions, PIP4_ARRAY pServerList)`.
//!   Note `hCredentials` is parameter 1. Converts `pRecordSet` to UTF-8 and runs
//!   `_DnsRegisterRRSet_Ex`: rejects `CNAME` conflicts (`DNS_ERROR_RCODE_YXDOMAIN`
//!   when adding `CNAME` onto an occupied name; `DNS_ERROR_RCODE_YXRRSET` in
//!   shared mode or `DNS_ERROR_TRY_AGAIN_LATER` in unique mode when adding a
//!   non-`CNAME` onto a `CNAME` owner). When `(fOptions & DNS_UPDATE_SHARED)`
//!   (`0x1`) is set and `wType != DNS_TYPE_CNAME`, merges records into the
//!   existing RRset. Otherwise enforces unique registration: succeeds if absent,
//!   equal, or a superset of the existing RRset, and returns
//!   `DNS_ERROR_NOT_UNIQUE` (`9555`) when the store holds any conflicting record
//!   not in `pRecordSet`.
//! - `DnsModifyRecordSet_A` (`#69`, `0x00b8a8` / `0x00b878`, `_DnsModifyRecordSet_A@20`),
//!   `DnsModifyRecordSet_UTF8` (`#70`, `0x00b7d1` / `0x00b7a1`, `_DnsModifyRecordSet_UTF8@20`),
//!   `DnsModifyRecordSet_W` (`#71`, `0x00b8f5` / `0x00b8c5`, `_DnsModifyRecordSet_W@20`):
//!   `DNS_STATUS WINAPI DnsModifyRecordSet_{A,UTF8,W}(HANDLE hCredentials,
//!   PDNS_RECORD pCurrentSet, PDNS_RECORD pNewSet, DWORD fOptions,
//!   PIP4_ARRAY pServerList)`.
//!   Note `hCredentials` is parameter 1, `pCurrentSet` is parameter 2, and
//!   `pNewSet` is parameter 3.
//!   - `pCurrentSet == NULL && pNewSet != NULL` -> delegates to `DnsAddRecordSet_*`.
//!   - `pCurrentSet != NULL && pNewSet == NULL` -> deletes `pCurrentSet` records.
//!   - `pCurrentSet == NULL && pNewSet == NULL` -> `ERROR_INVALID_PARAMETER`.
//!   - Both non-null -> requires uniform sets sharing the same owner name;
//!     when equal, delegates to registration; when `(fOptions & DNS_UPDATE_SHARED)`
//!     is set, deletes `pCurrentSet \ pNewSet` and adds `pNewSet`; otherwise
//!     performs compare-and-swap against the store, replacing the set when the
//!     store matches `pCurrentSet`, is absent, or is contained in
//!     `pCurrentSet ∪ pNewSet`, and returning `DNS_ERROR_NOT_UNIQUE` (`9555`) if
//!     any foreign record exists.
//! - `DnsUpdate` (`#117`, `0x011507` / `0x01149b`, `_DnsUpdate@20`):
//!   `DNS_STATUS WINAPI DnsUpdate(PDNS_RECORD pRecord, DWORD dwFlags,
//!   PDNS_NETINFO pNetworkInfo, HANDLE hCreds, PDNS_MSG_BUF *ppMsgRecv)`.
//!   Validates RFC 2136 section ordering (`DNSREC_PREREQ` <= `DNSREC_UPDATE` <=
//!   `DNSREC_ADDITIONAL`, rejecting section `0`) and Win2000 `_PrereqClassArray`
//!   / `_UpdateClassArray` flag+length combinations (`ERROR_INVALID_DATA` on
//!   malformed records), evaluates all prerequisites atomically against the
//!   guest-local dynamic store (`DNS_ERROR_RCODE_{NAME_ERROR,YXDOMAIN,YXRRSET,
//!   NXRRSET}`), and only if all prerequisites pass applies every update
//!   operation (add RR, delete RR, delete RRset, delete all RRsets at name) and
//!   flushes affected resolver cache entries. When `ppMsgRecv` is non-null,
//!   validates writability (`ERROR_INVALID_PARAMETER` if unwritable), clears
//!   `*ppMsgRecv = NULL`, and returns `ERROR_NOT_SUPPORTED` because internal
//!   `dnslib` `DNS_MSG_BUF` has no public ABI and no wire exchange occurs.
//!
//! Strictly guest-local in-memory state (`super::local`): zero RFC 2136 wire
//! packets, zero outbound networking, and zero host mutations.

use super::{
    cache_flush_entry, checked_record, checked_record_set, compare_records, copy_record,
    dns_validate_name_units, flags_charset, local, make_flags, rd_data_ptr, rd_data_u32, rd_hdr,
    read_str_charset, wr_hdr, DnsRecordHeader, DnsRecordListFree, RecordView,
    DNS_CHARSET_ANSI, DNS_CHARSET_UNICODE, DNS_CHARSET_UTF8,
    DNS_ERROR_NON_RFC_NAME, DNS_ERROR_RCODE_NAME_ERROR, DNS_ERROR_RCODE_NXRRSET,
    DNS_ERROR_RCODE_YXDOMAIN, DNS_ERROR_RCODE_YXRRSET, DNS_FREE_RECORD_LIST, DNS_NAME_DOMAIN,
    DNS_SECTION_ANSWER, DNS_TYPE_A, DNS_TYPE_AAAA, DNS_TYPE_AFSDB, DNS_TYPE_ANY, DNS_TYPE_CNAME,
    DNS_TYPE_HINFO, DNS_TYPE_ISDN, DNS_TYPE_MB, DNS_TYPE_MD, DNS_TYPE_MF, DNS_TYPE_MG,
    DNS_TYPE_MINFO, DNS_TYPE_MR, DNS_TYPE_MX, DNS_TYPE_NS, DNS_TYPE_NXT, DNS_TYPE_OPT,
    DNS_TYPE_PTR, DNS_TYPE_RP, DNS_TYPE_RT, DNS_TYPE_SIG, DNS_TYPE_SOA, DNS_TYPE_SRV,
    DNS_TYPE_TEXT, DNS_TYPE_TKEY, DNS_TYPE_TSIG, DNS_TYPE_WINSR, DNS_TYPE_X25, DNS_TYPE_ZERO,
    DNS_RECORD_HEADER_SIZE, DWORD, FALSE, HANDLE, LONG, LPVOID, WORD,
};
use crate::kernel32::memory::inaccessible;
use crate::types::err::{
    ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED,
    ERROR_SUCCESS,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::CString;
use std::ptr::{null_mut, read_unaligned, write_unaligned};

// Windows 2000 / windns.h update option and record section/delete flags.
const DNS_UPDATE_SHARED: DWORD = 0x0000_0001;
const DNS_UPDATE_RESERVED: DWORD = 0xffff_0000;

const DNSREC_PREREQ: DWORD = 0x0000_0001;
const DNSREC_UPDATE: DWORD = 0x0000_0002;
const DNSREC_ADDITIONAL: DWORD = 0x0000_0003;
const DNSREC_DELETE: DWORD = 0x0000_0004;

// winerror.h DNS dynamic update status codes verified in Win2000 dnsapi.dll.
const DNS_ERROR_TRY_AGAIN_LATER: LONG = 9554; // 0x2552
const DNS_ERROR_NOT_UNIQUE: LONG = 9555; // 0x2553

// Defensive caps matching local.rs and bounding untrusted guest chains.
const MAX_IP4_SERVER_COUNT: usize = 4096;
const MAX_UPDATE_RECORDS: usize = 4096;
const MIN_NETINFO_PROBE_BYTES: usize = 16;

/// RAII owner of independent single-node UTF-8 `DNS_RECORDA` heap allocations.
/// Each node's `p_next` is kept `NULL` except while temporarily chained during
/// a `local::*` call (and immediately unlinked afterwards).
struct OwnedRecordList {
    nodes: Vec<*mut u8>,
}

impl OwnedRecordList {
    fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn as_slice(&self) -> &[*mut u8] {
        &self.nodes
    }

    fn push(&mut self, ptr: *mut u8) {
        self.nodes.push(ptr);
    }
}

impl Drop for OwnedRecordList {
    fn drop(&mut self) {
        for ptr in self.nodes.drain(..) {
            if !ptr.is_null() {
                unsafe {
                    let mut hdr = rd_hdr(ptr);
                    hdr.p_next = null_mut();
                    wr_hdr(ptr, hdr);
                    DnsRecordListFree(ptr, DNS_FREE_RECORD_LIST);
                }
            }
        }
    }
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

fn has_valid_min_rdata_length(hdr: &DnsRecordHeader) -> bool {
    match hdr.w_type {
        DNS_TYPE_A => hdr.w_data_length >= 4,
        DNS_TYPE_AAAA => hdr.w_data_length >= 16,
        _ => true,
    }
}

fn effective_charset(flags: DWORD, default_charset: u32) -> u32 {
    let hdr_cs = flags_charset(flags);
    if matches!(
        hdr_cs,
        DNS_CHARSET_UNICODE | DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI
    ) {
        hdr_cs
    } else if matches!(
        default_charset,
        DNS_CHARSET_UNICODE | DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI
    ) {
        default_charset
    } else {
        DNS_CHARSET_UTF8
    }
}

unsafe fn validate_ip4_array(servers: LPVOID) -> bool {
    if servers.is_null() {
        return true;
    }
    if inaccessible(servers as usize, 4, false).is_some() {
        return false;
    }
    let count = read_unaligned(servers.cast::<u32>()) as usize;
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
    let eff_cs = effective_charset(hdr.flags, default_charset);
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

/// Validates embedded guest string pointers inside typed RDATA before calling
/// `copy_record`, ensuring unreadable guest pointers deterministically yield
/// `ERROR_INVALID_PARAMETER` instead of `ERROR_NOT_ENOUGH_MEMORY`.
unsafe fn validate_rdata_strings(view: &RecordView, default_charset: u32) -> bool {
    let eff_cs = effective_charset(view.header.flags, default_charset);
    let base = view.base;
    let check_req_str = |off: usize| -> bool {
        if off + 8 > view.inline {
            return false;
        }
        let p = rd_data_ptr(base, off);
        !p.is_null() && read_str_charset(p, eff_cs).is_some()
    };
    let check_opt_str = |off: usize| -> bool {
        if off + 8 > view.inline {
            return false;
        }
        let p = rd_data_ptr(base, off);
        p.is_null() || read_str_charset(p, eff_cs).is_some()
    };

    match view.header.w_type {
        DNS_TYPE_CNAME
        | DNS_TYPE_PTR
        | DNS_TYPE_NS
        | DNS_TYPE_MB
        | DNS_TYPE_MD
        | DNS_TYPE_MF
        | DNS_TYPE_MG
        | DNS_TYPE_MR
        | DNS_TYPE_MX
        | DNS_TYPE_AFSDB
        | DNS_TYPE_RT
        | DNS_TYPE_SRV => check_req_str(0),
        DNS_TYPE_SOA | DNS_TYPE_MINFO | DNS_TYPE_RP => check_req_str(0) && check_req_str(8),
        DNS_TYPE_NXT => check_opt_str(0),
        DNS_TYPE_WINSR => check_opt_str(16),
        DNS_TYPE_SIG => check_opt_str(24),
        DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25 => {
            if view.inline < 4 {
                return false;
            }
            let count = rd_data_u32(base, 0) as usize;
            if count == 0 {
                return false;
            }
            let Some(needed) = count.checked_mul(8).and_then(|n| n.checked_add(8)) else {
                return false;
            };
            if view.inline < needed {
                return false;
            }
            (0..count).all(|i| check_opt_str(8 + i * 8))
        }
        _ => true,
    }
}

unsafe fn copy_normalized_utf8_record(
    view: RecordView,
    default_charset: u32,
) -> Result<*mut u8, LONG> {
    if !is_writable_update_type(view.header.w_type) || !has_valid_min_rdata_length(&view.header) {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }
    if !validate_rdata_strings(&view, default_charset) {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }
    let copy = copy_record(view, default_charset, DNS_CHARSET_UTF8);
    if copy.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY as LONG);
    }
    let mut hdr = rd_hdr(copy);
    hdr.p_next = null_mut();
    hdr.flags = make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0);
    hdr.dw_reserved = 0;
    wr_hdr(copy, hdr);
    Ok(copy)
}

/// Compares two normalized private UTF-8 records by `(owner_name_ci_no_dot,
/// w_type, RDATA)`, tolerating trailing-dot differences on the owner name.
unsafe fn records_equal_canonical(a: *const u8, b: *const u8) -> bool {
    let (Some(va), Some(vb)) = (checked_record(a), checked_record(b)) else {
        return false;
    };
    if va.header.w_type != vb.header.w_type || va.inline != vb.inline {
        return false;
    }
    let (Some(na), Some(nb)) = (
        read_str_charset(va.header.p_name, DNS_CHARSET_UTF8),
        read_str_charset(vb.header.p_name, DNS_CHARSET_UTF8),
    ) else {
        return false;
    };
    if normalize_owner_name(&na) != normalize_owner_name(&nb) {
        return false;
    }
    if na.eq_ignore_ascii_case(&nb) {
        return compare_records(va, vb, true) != FALSE;
    }
    // Owner names differ only in trailing dot: compare RDATA using a read-only
    // stack/heap mirror of `b` with `p_name` aliased to `va.header.p_name`.
    let total = DNS_RECORD_HEADER_SIZE + vb.inline;
    let mut scratch = vec![0u8; total];
    std::ptr::copy_nonoverlapping(vb.base, scratch.as_mut_ptr(), total);
    let mut patched_hdr = vb.header;
    patched_hdr.p_name = va.header.p_name;
    wr_hdr(scratch.as_mut_ptr(), patched_hdr);
    let vb_patched = RecordView {
        base: scratch.as_ptr(),
        header: patched_hdr,
        inline: vb.inline,
    };
    compare_records(va, vb_patched, true) != FALSE
}

unsafe fn slice_contains_record(haystack: &[*mut u8], needle: *const u8) -> bool {
    haystack
        .iter()
        .any(|&cand| records_equal_canonical(cand, needle))
}

unsafe fn sets_equal(a: &[*mut u8], b: &[*mut u8]) -> bool {
    a.iter().all(|&x| slice_contains_record(b, x))
        && b.iter().all(|&y| slice_contains_record(a, y))
}

/// Deep-copies and deduplicates a caller's uniform RRset into private owned
/// single-node UTF-8 records, validating owner names, types, and RDATA.
unsafe fn snapshot_uniform_set(
    list: *const u8,
    default_charset: u32,
) -> Result<(String, WORD, OwnedRecordList), LONG> {
    if list.is_null() {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }
    let Some(views) = checked_record_set(list) else {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    };
    if views.is_empty() || views.len() > MAX_UPDATE_RECORDS {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }

    let mut expected: Option<(String, WORD)> = None;
    let mut owned = OwnedRecordList::new();
    for view in views {
        let owner = validate_and_read_owner_name(&view.header, default_charset)?;
        let norm = normalize_owner_name(&owner);
        if let Some((ref exp_name, exp_type)) = expected {
            if *exp_name != norm || exp_type != view.header.w_type {
                return Err(ERROR_INVALID_PARAMETER as LONG);
            }
        } else {
            expected = Some((norm, view.header.w_type));
        }

        let copy = copy_normalized_utf8_record(view, default_charset)?;
        if slice_contains_record(owned.as_slice(), copy) {
            DnsRecordListFree(copy, DNS_FREE_RECORD_LIST);
        } else {
            owned.push(copy);
        }
    }

    let Some((name_lower, rtype)) = expected else {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    };
    Ok((name_lower, rtype, owned))
}

/// Queries the guest-local dynamic store and splits the returned list into
/// independent owned single-node records.
unsafe fn query_local_owned(name: &str, qtype: WORD) -> OwnedRecordList {
    let mut out = OwnedRecordList::new();
    let Some(mut cur) = local::query_locked(name, qtype) else {
        return out;
    };
    while !cur.is_null() {
        let mut hdr = rd_hdr(cur);
        let next = hdr.p_next;
        hdr.p_next = null_mut();
        wr_hdr(cur, hdr);
        out.push(cur);
        cur = next;
    }
    out
}

/// Temporarily chains a non-empty slice of owned single-node UTF-8 records,
/// invokes `f(head)`, and unlinks all `p_next` pointers before returning.
unsafe fn with_chained_nodes<F>(nodes: &[*mut u8], f: F) -> LONG
where
    F: FnOnce(*mut u8) -> LONG,
{
    if nodes.is_empty() {
        return ERROR_SUCCESS as LONG;
    }
    for i in 0..nodes.len() {
        let mut hdr = rd_hdr(nodes[i]);
        hdr.p_next = if i + 1 < nodes.len() {
            nodes[i + 1]
        } else {
            null_mut()
        };
        wr_hdr(nodes[i], hdr);
    }
    let status = f(nodes[0]);
    for &node in nodes {
        let mut hdr = rd_hdr(node);
        hdr.p_next = null_mut();
        wr_hdr(node, hdr);
    }
    status
}

unsafe fn local_add_nodes(nodes: &[*mut u8]) -> LONG {
    with_chained_nodes(nodes, |head| {
        local::modify_locked(
            head.cast(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            DNS_CHARSET_UTF8,
        )
    })
}

unsafe fn local_delete_nodes(nodes: &[*mut u8]) -> LONG {
    with_chained_nodes(nodes, |head| {
        local::modify_locked(
            null_mut(),
            head.cast(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            DNS_CHARSET_UTF8,
        )
    })
}

unsafe fn local_replace_nodes(nodes: &[*mut u8]) -> LONG {
    with_chained_nodes(nodes, |head| {
        local::replace_locked(
            head.cast(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            DNS_CHARSET_UTF8,
        )
    })
}

/// Removes an entire `(name, rtype)` RRset from the guest-local store using
/// `local::replace_record_set`'s whole-RRset delete sentinel.
unsafe fn local_delete_rrset(name: &str, rtype: WORD) -> LONG {
    if !is_writable_update_type(rtype) {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let Ok(c_name) = CString::new(name) else {
        return ERROR_INVALID_PARAMETER as LONG;
    };
    let mut hdr = DnsRecordHeader {
        p_next: null_mut(),
        p_name: c_name.as_ptr().cast_mut().cast(),
        w_type: rtype,
        w_data_length: 0,
        flags: make_flags(DNS_SECTION_ANSWER, 1, DNS_CHARSET_UTF8, 0, 0),
        dw_ttl: 0,
        dw_reserved: 0,
    };
    local::replace_locked(
        (&mut hdr as *mut DnsRecordHeader).cast(),
        0,
        null_mut(),
        null_mut(),
        null_mut(),
        DNS_CHARSET_UTF8,
    )
}

/// Deletes every stored record in `(norm_name, rtype)` matching any node in
/// `targets` under canonical trailing-dot-insensitive comparison.
unsafe fn local_delete_matching(norm_name: &str, rtype: WORD, targets: &[*mut u8]) -> LONG {
    if targets.is_empty() {
        return ERROR_SUCCESS as LONG;
    }
    let existing = query_local_owned(norm_name, rtype);
    let matched: Vec<*mut u8> = existing
        .as_slice()
        .iter()
        .copied()
        .filter(|&ex| slice_contains_record(targets, ex))
        .collect();
    if matched.is_empty() {
        cache_flush_entry(norm_name);
        return ERROR_SUCCESS as LONG;
    }
    local_delete_nodes(&matched)
}

/// Adds every record in `candidates` not already present in `(norm_name, rtype)`
/// under canonical trailing-dot-insensitive comparison.
unsafe fn local_add_missing(norm_name: &str, rtype: WORD, candidates: &[*mut u8]) -> LONG {
    if candidates.is_empty() {
        return ERROR_SUCCESS as LONG;
    }
    let existing = query_local_owned(norm_name, rtype);
    let to_add: Vec<*mut u8> = candidates
        .iter()
        .copied()
        .filter(|&cand| !slice_contains_record(existing.as_slice(), cand))
        .collect();
    if to_add.is_empty() {
        cache_flush_entry(norm_name);
        return ERROR_SUCCESS as LONG;
    }
    local_add_nodes(&to_add)
}

// ---------------------------------------------------------------------------
// Core Windows 2000 registration & modification logic (`_DnsRegisterRRSet_Ex`
// and `_DnsModifyRRSet_Ex`) backed by `super::local`
// ---------------------------------------------------------------------------

unsafe fn register_rrset_locked(
    norm_name: &str,
    rtype: WORD,
    req_nodes: &[*mut u8],
    f_options: DWORD,
) -> LONG {
    let shared = (f_options & DNS_UPDATE_SHARED) != 0;

    if rtype == DNS_TYPE_CNAME {
        let existing_any = query_local_owned(norm_name, DNS_TYPE_ANY);
        if existing_any.is_empty() {
            return local_replace_nodes(req_nodes);
        }
        let all_cname = existing_any
            .as_slice()
            .iter()
            .all(|&p| rd_hdr(p).w_type == DNS_TYPE_CNAME);
        if all_cname && sets_equal(existing_any.as_slice(), req_nodes) {
            cache_flush_entry(norm_name);
            return ERROR_SUCCESS as LONG;
        }
        return DNS_ERROR_RCODE_YXDOMAIN;
    }

    // Non-CNAME: Win2000 always prepends a CNAME-must-not-exist prerequisite.
    let existing_cname = query_local_owned(norm_name, DNS_TYPE_CNAME);
    if !existing_cname.is_empty() {
        return if shared {
            DNS_ERROR_RCODE_YXRRSET
        } else {
            DNS_ERROR_TRY_AGAIN_LATER
        };
    }

    if shared {
        return local_add_missing(norm_name, rtype, req_nodes);
    }

    // Unique registration: succeed if absent, equal, or superset of existing;
    // reject with DNS_ERROR_NOT_UNIQUE if any existing record is not in req.
    let existing_type = query_local_owned(norm_name, rtype);
    if existing_type.is_empty() {
        return local_replace_nodes(req_nodes);
    }
    let has_foreign = existing_type
        .as_slice()
        .iter()
        .any(|&ex| !slice_contains_record(req_nodes, ex));
    if has_foreign {
        return DNS_ERROR_NOT_UNIQUE;
    }
    local_add_missing(norm_name, rtype, req_nodes)
}

unsafe fn add_record_set_impl(
    h_credentials: HANDLE,
    p_record_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
    default_charset: u32,
) -> LONG {
    if !super::valid_update_context(h_credentials) { return crate::types::err::ERROR_INVALID_HANDLE as LONG; }
    if p_record_set.is_null()
        || (f_options & DNS_UPDATE_RESERVED) != 0
        || !validate_ip4_array(p_server_list)
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let (norm_name, rtype, req_nodes) =
        match snapshot_uniform_set(p_record_set.cast(), default_charset) {
            Ok(parsed) => parsed,
            Err(status) => return status,
        };

    let _guard = local::transaction();
    register_rrset_locked(&norm_name, rtype, req_nodes.as_slice(), f_options)
}

unsafe fn modify_record_set_impl(
    h_credentials: HANDLE,
    p_current_set: LPVOID,
    p_new_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
    default_charset: u32,
) -> LONG {
    if !super::valid_update_context(h_credentials) { return crate::types::err::ERROR_INVALID_HANDLE as LONG; }
    if (f_options & DNS_UPDATE_RESERVED) != 0 || !validate_ip4_array(p_server_list) {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    match (p_current_set.is_null(), p_new_set.is_null()) {
        (true, true) => return ERROR_INVALID_PARAMETER as LONG,
        (true, false) => {
            // Win2000 0x7798b7e5: pCurrentSet == NULL && pNewSet != NULL -> DnsAddRecordSet.
            return add_record_set_impl(
                h_credentials,
                p_new_set,
                f_options,
                p_server_list,
                default_charset,
            );
        }
        (false, true) => {
            // Win2000 0x7798b7ff: pCurrentSet != NULL && pNewSet == NULL -> delete pCurrentSet.
            let (cur_name, cur_type, cur_nodes) =
                match snapshot_uniform_set(p_current_set.cast(), default_charset) {
                    Ok(parsed) => parsed,
                    Err(status) => return status,
                };
            let _guard = local::transaction();
            return local_delete_matching(&cur_name, cur_type, cur_nodes.as_slice());
        }
        (false, false) => {}
    }

    let (cur_name, cur_type, cur_nodes) =
        match snapshot_uniform_set(p_current_set.cast(), default_charset) {
            Ok(parsed) => parsed,
            Err(status) => return status,
        };
    let (new_name, new_type, new_nodes) =
        match snapshot_uniform_set(p_new_set.cast(), default_charset) {
            Ok(parsed) => parsed,
            Err(status) => return status,
        };
    if cur_name != new_name {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let _guard = local::transaction();

    // Win2000 _DnsModifyRRSet_Ex 0x7798d9ac: identical sets delegate to registration.
    if cur_type == new_type && sets_equal(cur_nodes.as_slice(), new_nodes.as_slice()) {
        return register_rrset_locked(&new_name, new_type, new_nodes.as_slice(), f_options);
    }

    let shared = (f_options & DNS_UPDATE_SHARED) != 0;

    // Enforce CNAME exclusivity before mutating when installing CNAME or
    // adding a non-CNAME where a CNAME still remains.
    if new_type == DNS_TYPE_CNAME {
        let existing_any = query_local_owned(&cur_name, DNS_TYPE_ANY);
        let non_removable_other = existing_any.as_slice().iter().any(|&ex| {
            let ex_type = rd_hdr(ex).w_type;
            ex_type != DNS_TYPE_CNAME && !(ex_type == cur_type && slice_contains_record(cur_nodes.as_slice(), ex))
        });
        if non_removable_other {
            return DNS_ERROR_RCODE_YXDOMAIN;
        }
    } else if cur_type != DNS_TYPE_CNAME {
        let existing_cname = query_local_owned(&cur_name, DNS_TYPE_CNAME);
        if !existing_cname.is_empty() {
            return if shared {
                DNS_ERROR_RCODE_YXRRSET
            } else {
                DNS_ERROR_TRY_AGAIN_LATER
            };
        }
    }

    let diff_cur: Vec<*mut u8> = cur_nodes
        .as_slice()
        .iter()
        .copied()
        .filter(|&c| cur_type != new_type || !slice_contains_record(new_nodes.as_slice(), c))
        .collect();

    if shared {
        // Win2000 0x7798d9c6: delete pCurrentSet \ pNewSet, add pNewSet.
        let status = local_delete_matching(&cur_name, cur_type, &diff_cur);
        if status != ERROR_SUCCESS as LONG {
            return status;
        }
        return local_add_missing(&new_name, new_type, new_nodes.as_slice());
    }

    // Unique compare-and-swap (Win2000 0x7798da01..0x7798dc44):
    // 1. If stored RRset for cur_type matches cur_nodes exactly, apply diff.
    // 2. Otherwise verify every existing record in new_type (and cur_type)
    //    belongs to cur_nodes ∪ new_nodes; reject with DNS_ERROR_NOT_UNIQUE
    //    when any foreign record is present, else replace with new_nodes.
    let existing_cur = query_local_owned(&cur_name, cur_type);
    if cur_type == new_type {
        if sets_equal(existing_cur.as_slice(), cur_nodes.as_slice()) {
            let status = local_delete_matching(&cur_name, cur_type, &diff_cur);
            if status != ERROR_SUCCESS as LONG {
                return status;
            }
            return local_add_missing(&new_name, new_type, new_nodes.as_slice());
        }
        if existing_cur.is_empty() {
            return local_replace_nodes(new_nodes.as_slice());
        }
        let has_unaccounted = existing_cur.as_slice().iter().any(|&ex| {
            !slice_contains_record(new_nodes.as_slice(), ex)
                && !slice_contains_record(cur_nodes.as_slice(), ex)
        });
        if has_unaccounted {
            return DNS_ERROR_NOT_UNIQUE;
        }
        return local_replace_nodes(new_nodes.as_slice());
    }

    let existing_new = query_local_owned(&new_name, new_type);
    let cur_has_foreign = existing_cur
        .as_slice()
        .iter()
        .any(|&ex| !slice_contains_record(cur_nodes.as_slice(), ex));
    let new_has_foreign = existing_new
        .as_slice()
        .iter()
        .any(|&ex| !slice_contains_record(new_nodes.as_slice(), ex));
    if cur_has_foreign || new_has_foreign {
        return DNS_ERROR_NOT_UNIQUE;
    }
    let status = local_delete_matching(&cur_name, cur_type, &diff_cur);
    if status != ERROR_SUCCESS as LONG {
        return status;
    }
    local_replace_nodes(new_nodes.as_slice())
}

// ---------------------------------------------------------------------------
// Core Windows 2000 `DnsUpdate` RFC 2136 prerequisite & update engine
// ---------------------------------------------------------------------------

enum PrereqOp {
    NameInUse {
        norm_name: String,
    },
    NameNotInUse {
        norm_name: String,
    },
    RrsetExists {
        norm_name: String,
        rtype: WORD,
    },
    RrsetNotExists {
        norm_name: String,
        rtype: WORD,
    },
    RrExistsExact {
        norm_name: String,
        rtype: WORD,
        rec_index: usize,
    },
}

enum UpdateOp {
    AddRr {
        norm_name: String,
        rtype: WORD,
        rec_index: usize,
    },
    DeleteRr {
        norm_name: String,
        rtype: WORD,
        rec_index: usize,
    },
    DeleteRrset {
        norm_name: String,
        rtype: WORD,
    },
    DeleteAllAtName {
        norm_name: String,
    },
}

struct ParsedDnsUpdate {
    prereqs: Vec<PrereqOp>,
    updates: Vec<UpdateOp>,
    owned_recs: OwnedRecordList,
}

/// Parses and validates a `DnsUpdate` linked list following Win2000
/// `_Dns_AddRecordsToMessage` section ordering and `_Dns_WriteRecordStructureToPacket`
/// (`_PrereqClassArray` / `_UpdateClassArray`) rules before mutating state.
unsafe fn parse_dns_update_list(p_record: *const u8) -> Result<ParsedDnsUpdate, LONG> {
    if p_record.is_null() {
        return Err(ERROR_INVALID_PARAMETER as LONG);
    }

    let mut visited = HashSet::new();
    let mut prereqs = Vec::new();
    let mut updates = Vec::new();
    let mut owned_recs = OwnedRecordList::new();

    let mut cur = p_record;
    let mut last_section: DWORD = 0;
    let mut count: usize = 0;

    while !cur.is_null() {
        count += 1;
        if count > MAX_UPDATE_RECORDS {
            return Err(ERROR_INVALID_PARAMETER as LONG);
        }
        if !visited.insert(cur as usize) {
            return Err(ERROR_INVALID_PARAMETER as LONG);
        }
        if inaccessible(cur as usize, DNS_RECORD_HEADER_SIZE, false).is_some() {
            return Err(ERROR_INVALID_PARAMETER as LONG);
        }

        let hdr = rd_hdr(cur);
        let section = hdr.flags & 0x3;
        let is_delete = (hdr.flags & DNSREC_DELETE) != 0;
        let empty_rdata = hdr.w_data_length == 0;

        // Win2000 _Dns_WriteRecordStructureToPacket + _Dns_AddRecordsToMessage:
        // section must be 1..=3 and monotonically non-decreasing.
        if !(DNSREC_PREREQ..=DNSREC_ADDITIONAL).contains(&section) || section < last_section {
            return Err(ERROR_INVALID_DATA as LONG);
        }
        last_section = section;

        let owner = validate_and_read_owner_name(&hdr, DNS_CHARSET_UTF8)?;
        let norm_name = normalize_owner_name(&owner);

        match section {
            DNSREC_PREREQ => {
                // Win2000 _PrereqClassArray: [IN, 0(invalid), ANY, NONE]
                if !empty_rdata && is_delete {
                    return Err(ERROR_INVALID_DATA as LONG);
                }
                if empty_rdata {
                    if hdr.w_type == DNS_TYPE_ANY {
                        if is_delete {
                            prereqs.push(PrereqOp::NameNotInUse { norm_name });
                        } else {
                            prereqs.push(PrereqOp::NameInUse { norm_name });
                        }
                    } else {
                        if !is_writable_update_type(hdr.w_type) {
                            return Err(ERROR_INVALID_PARAMETER as LONG);
                        }
                        if is_delete {
                            prereqs.push(PrereqOp::RrsetNotExists {
                                norm_name,
                                rtype: hdr.w_type,
                            });
                        } else {
                            prereqs.push(PrereqOp::RrsetExists {
                                norm_name,
                                rtype: hdr.w_type,
                            });
                        }
                    }
                } else {
                    let Some(view) = checked_record(cur) else {
                        return Err(ERROR_INVALID_PARAMETER as LONG);
                    };
                    let copy = copy_normalized_utf8_record(view, DNS_CHARSET_UTF8)?;
                    let rec_index = owned_recs.as_slice().len();
                    owned_recs.push(copy);
                    prereqs.push(PrereqOp::RrExistsExact {
                        norm_name,
                        rtype: hdr.w_type,
                        rec_index,
                    });
                }
            }
            DNSREC_UPDATE => {
                // Win2000 _UpdateClassArray: [IN, NONE, 0(invalid), ANY]
                if empty_rdata && !is_delete {
                    return Err(ERROR_INVALID_DATA as LONG);
                }
                if empty_rdata {
                    // empty_rdata && is_delete -> CLASS=ANY deletion
                    if hdr.w_type == DNS_TYPE_ANY {
                        updates.push(UpdateOp::DeleteAllAtName { norm_name });
                    } else {
                        if !is_writable_update_type(hdr.w_type) {
                            return Err(ERROR_INVALID_PARAMETER as LONG);
                        }
                        updates.push(UpdateOp::DeleteRrset {
                            norm_name,
                            rtype: hdr.w_type,
                        });
                    }
                } else {
                    let Some(view) = checked_record(cur) else {
                        return Err(ERROR_INVALID_PARAMETER as LONG);
                    };
                    let copy = copy_normalized_utf8_record(view, DNS_CHARSET_UTF8)?;
                    let rec_index = owned_recs.as_slice().len();
                    owned_recs.push(copy);
                    if is_delete {
                        updates.push(UpdateOp::DeleteRr {
                            norm_name,
                            rtype: hdr.w_type,
                            rec_index,
                        });
                    } else {
                        updates.push(UpdateOp::AddRr {
                            norm_name,
                            rtype: hdr.w_type,
                            rec_index,
                        });
                    }
                }
            }
            DNSREC_ADDITIONAL => {
                // Validate packet well-formedness; additional records do not
                // mutate zone RRsets.
                if empty_rdata && !is_delete {
                    return Err(ERROR_INVALID_DATA as LONG);
                }
                if !empty_rdata && checked_record(cur).is_none() {
                    return Err(ERROR_INVALID_PARAMETER as LONG);
                }
            }
            _ => return Err(ERROR_INVALID_DATA as LONG),
        }

        cur = hdr.p_next;
    }

    Ok(ParsedDnsUpdate {
        prereqs,
        updates,
        owned_recs,
    })
}

unsafe fn evaluate_prereqs_locked(parsed: &ParsedDnsUpdate) -> Result<(), LONG> {
    let mut exact_groups: BTreeMap<(String, WORD), Vec<*mut u8>> = BTreeMap::new();

    for op in &parsed.prereqs {
        match op {
            PrereqOp::NameInUse { norm_name } => {
                if query_local_owned(norm_name, DNS_TYPE_ANY).is_empty() {
                    return Err(DNS_ERROR_RCODE_NAME_ERROR);
                }
            }
            PrereqOp::NameNotInUse { norm_name } => {
                if !query_local_owned(norm_name, DNS_TYPE_ANY).is_empty() {
                    return Err(DNS_ERROR_RCODE_YXDOMAIN);
                }
            }
            PrereqOp::RrsetExists { norm_name, rtype } => {
                if query_local_owned(norm_name, *rtype).is_empty() {
                    return Err(DNS_ERROR_RCODE_NXRRSET);
                }
            }
            PrereqOp::RrsetNotExists { norm_name, rtype } => {
                if !query_local_owned(norm_name, *rtype).is_empty() {
                    return Err(DNS_ERROR_RCODE_YXRRSET);
                }
            }
            PrereqOp::RrExistsExact {
                norm_name,
                rtype,
                rec_index,
            } => {
                let rec = parsed.owned_recs.as_slice()[*rec_index];
                let group = exact_groups
                    .entry((norm_name.clone(), *rtype))
                    .or_default();
                if !slice_contains_record(group, rec) {
                    group.push(rec);
                }
            }
        }
    }

    // RFC 2136 §3.2.5: each value-dependent prereq RRset must match the zone
    // RRset for (name, type) exactly.
    for ((norm_name, rtype), req_set) in exact_groups {
        let existing = query_local_owned(&norm_name, rtype);
        if !sets_equal(existing.as_slice(), &req_set) {
            return Err(DNS_ERROR_RCODE_NXRRSET);
        }
    }

    Ok(())
}

unsafe fn apply_updates_locked(parsed: &ParsedDnsUpdate) -> LONG {
    let mut touched_names = BTreeSet::new();

    for op in &parsed.updates {
        match op {
            UpdateOp::AddRr {
                norm_name,
                rtype,
                rec_index,
            } => {
                touched_names.insert(norm_name.clone());
                let rec = parsed.owned_recs.as_slice()[*rec_index];
                // RFC 2136 §3.4.2.2 CNAME exclusivity rules:
                if *rtype == DNS_TYPE_CNAME {
                    let existing_any = query_local_owned(norm_name, DNS_TYPE_ANY);
                    let has_non_cname = existing_any
                        .as_slice()
                        .iter()
                        .any(|&p| rd_hdr(p).w_type != DNS_TYPE_CNAME);
                    if !has_non_cname {
                        let status = local_replace_nodes(&[rec]);
                        if status != ERROR_SUCCESS as LONG {
                            return status;
                        }
                    }
                } else {
                    let existing_cname = query_local_owned(norm_name, DNS_TYPE_CNAME);
                    if existing_cname.is_empty() {
                        let status = local_add_missing(norm_name, *rtype, &[rec]);
                        if status != ERROR_SUCCESS as LONG {
                            return status;
                        }
                    }
                }
            }
            UpdateOp::DeleteRr {
                norm_name,
                rtype,
                rec_index,
            } => {
                touched_names.insert(norm_name.clone());
                let rec = parsed.owned_recs.as_slice()[*rec_index];
                let status = local_delete_matching(norm_name, *rtype, &[rec]);
                if status != ERROR_SUCCESS as LONG {
                    return status;
                }
            }
            UpdateOp::DeleteRrset { norm_name, rtype } => {
                touched_names.insert(norm_name.clone());
                let status = local_delete_rrset(norm_name, *rtype);
                if status != ERROR_SUCCESS as LONG {
                    return status;
                }
            }
            UpdateOp::DeleteAllAtName { norm_name } => {
                touched_names.insert(norm_name.clone());
                let existing_any = query_local_owned(norm_name, DNS_TYPE_ANY);
                let mut types = BTreeSet::new();
                for &p in existing_any.as_slice() {
                    types.insert(rd_hdr(p).w_type);
                }
                for rtype in types {
                    let status = local_delete_rrset(norm_name, rtype);
                    if status != ERROR_SUCCESS as LONG {
                        return status;
                    }
                }
            }
        }
    }

    for name in touched_names {
        cache_flush_entry(&name);
    }
    ERROR_SUCCESS as LONG
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via `pub use update115::*;` in misc/dnsapi.rs)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsAddRecordSet_A(
    h_credentials: HANDLE,
    p_record_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
) -> LONG {
    add_record_set_impl(
        h_credentials,
        p_record_set,
        f_options,
        p_server_list,
        DNS_CHARSET_ANSI,
    )
}

pub unsafe extern "win64" fn DnsAddRecordSet_UTF8(
    h_credentials: HANDLE,
    p_record_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
) -> LONG {
    add_record_set_impl(
        h_credentials,
        p_record_set,
        f_options,
        p_server_list,
        DNS_CHARSET_UTF8,
    )
}

pub unsafe extern "win64" fn DnsAddRecordSet_W(
    h_credentials: HANDLE,
    p_record_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
) -> LONG {
    add_record_set_impl(
        h_credentials,
        p_record_set,
        f_options,
        p_server_list,
        DNS_CHARSET_UNICODE,
    )
}

pub unsafe extern "win64" fn DnsModifyRecordSet_A(
    h_credentials: HANDLE,
    p_current_set: LPVOID,
    p_new_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
) -> LONG {
    modify_record_set_impl(
        h_credentials,
        p_current_set,
        p_new_set,
        f_options,
        p_server_list,
        DNS_CHARSET_ANSI,
    )
}

pub unsafe extern "win64" fn DnsModifyRecordSet_UTF8(
    h_credentials: HANDLE,
    p_current_set: LPVOID,
    p_new_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
) -> LONG {
    modify_record_set_impl(
        h_credentials,
        p_current_set,
        p_new_set,
        f_options,
        p_server_list,
        DNS_CHARSET_UTF8,
    )
}

pub unsafe extern "win64" fn DnsModifyRecordSet_W(
    h_credentials: HANDLE,
    p_current_set: LPVOID,
    p_new_set: LPVOID,
    f_options: DWORD,
    p_server_list: LPVOID,
) -> LONG {
    modify_record_set_impl(
        h_credentials,
        p_current_set,
        p_new_set,
        f_options,
        p_server_list,
        DNS_CHARSET_UNICODE,
    )
}

pub unsafe extern "win64" fn DnsUpdate(
    p_record: LPVOID,
    dw_flags: DWORD,
    p_network_info: LPVOID,
    h_creds: HANDLE,
    pp_msg_recv: *mut LPVOID,
) -> LONG {
    if !pp_msg_recv.is_null() {
        if inaccessible(pp_msg_recv as usize, std::mem::size_of::<LPVOID>(), true).is_some() {
            return ERROR_INVALID_PARAMETER as LONG;
        }
        write_unaligned(pp_msg_recv, null_mut());
        return ERROR_NOT_SUPPORTED as LONG;
    }

    if !super::valid_update_context(h_creds) { return crate::types::err::ERROR_INVALID_HANDLE as LONG; }
    if p_record.is_null() || (dw_flags & DNS_UPDATE_RESERVED) != 0 {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    if !p_network_info.is_null()
        && inaccessible(p_network_info as usize, MIN_NETINFO_PROBE_BYTES, false).is_some()
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    if !p_network_info.is_null() {
        return ERROR_NOT_SUPPORTED as LONG;
    }
    let parsed = match parse_dns_update_list(p_record.cast()) {
        Ok(p) => p,
        Err(status) => return status,
    };

    let _guard = local::transaction();
    if let Err(status) = evaluate_prereqs_locked(&parsed) {
        return status;
    }
    apply_updates_locked(&parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{
        wr_data_ptr, wr_data_u32, DnsAcquireContextHandle_W, DnsQuery_A, DnsQuery_W,
        DnsReleaseContextHandle, DnsRemoveRegistrations, DnsUpdateTest_W, DNS_CHARSET_UNKNOWN,
        DNS_QUERY_NO_WIRE_QUERY, DNS_RECORD_MIN_SIZE,
    };
    use crate::strings::to_wide_z;
    use crate::types::err::ERROR_INVALID_NAME;

    fn make_odd_a_buf(
        name_ptr: *mut u8,
        ip: [u8; 4],
        flags: DWORD,
        ttl: u32,
        next: *mut u8,
    ) -> Vec<u8> {
        let mut buf = vec![0x5au8; DNS_RECORD_MIN_SIZE + 2];
        let base = unsafe { buf.as_mut_ptr().add(1) };
        unsafe {
            wr_hdr(
                base,
                DnsRecordHeader {
                    p_next: next,
                    p_name: name_ptr,
                    w_type: DNS_TYPE_A,
                    w_data_length: 4,
                    flags,
                    dw_ttl: ttl,
                    dw_reserved: 0,
                },
            );
            wr_data_u32(base, 0, u32::from_ne_bytes(ip));
        }
        buf
    }

    fn make_odd_cname_buf(
        name_ptr: *mut u8,
        target_ptr: *mut u8,
        flags: DWORD,
        ttl: u32,
        next: *mut u8,
    ) -> Vec<u8> {
        let mut buf = vec![0x6bu8; DNS_RECORD_MIN_SIZE + 2];
        let base = unsafe { buf.as_mut_ptr().add(1) };
        unsafe {
            wr_hdr(
                base,
                DnsRecordHeader {
                    p_next: next,
                    p_name: name_ptr,
                    w_type: DNS_TYPE_CNAME,
                    w_data_length: 8,
                    flags,
                    dw_ttl: ttl,
                    dw_reserved: 0,
                },
            );
            wr_data_ptr(base, 0, target_ptr);
        }
        buf
    }

    fn make_odd_header_only_buf(
        name_ptr: *mut u8,
        w_type: WORD,
        flags: DWORD,
        next: *mut u8,
    ) -> Vec<u8> {
        let mut buf = vec![0x7cu8; DNS_RECORD_HEADER_SIZE + 2];
        let base = unsafe { buf.as_mut_ptr().add(1) };
        unsafe {
            wr_hdr(
                base,
                DnsRecordHeader {
                    p_next: next,
                    p_name: name_ptr,
                    w_type,
                    w_data_length: 0,
                    flags,
                    dw_ttl: 0,
                    dw_reserved: 0,
                },
            );
        }
        buf
    }

    unsafe fn query_a_ips(name_a: &[u8]) -> Vec<[u8; 4]> {
        let mut out: *mut u8 = null_mut();
        let status = DnsQuery_A(
            name_a.as_ptr(),
            DNS_TYPE_A,
            DNS_QUERY_NO_WIRE_QUERY,
            null_mut(),
            &mut out,
            null_mut(),
        );
        if status != ERROR_SUCCESS as LONG || out.is_null() {
            return Vec::new();
        }
        let mut ips = Vec::new();
        let mut cur = out as *const u8;
        while !cur.is_null() {
            let hdr = rd_hdr(cur);
            if hdr.w_type == DNS_TYPE_A {
                ips.push(rd_data_u32(cur, 0).to_ne_bytes());
            }
            cur = hdr.p_next;
        }
        DnsRecordListFree(out, DNS_FREE_RECORD_LIST);
        ips
    }

    #[test]
    fn add_record_set_unique_shared_cname_and_ownership() {
        unsafe {
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);

            let mut ctx: HANDLE = null_mut();
            assert_eq!(DnsAcquireContextHandle_W(0, null_mut(), &mut ctx), 0);

            let host_a = b"add115.local.test\0";
            let mut host_w = to_wide_z("ADD115.LOCAL.TEST.");
            let host_u8 = b"add115.local.test\0";

            // Odd-aligned valid IP4_ARRAY server list.
            let mut odd_servers = [0x33u8; 10];
            write_unaligned(odd_servers.as_mut_ptr().add(1).cast::<u32>(), 1u32);
            write_unaligned(
                odd_servers.as_mut_ptr().add(5).cast::<u32>(),
                u32::from_ne_bytes([127, 0, 0, 1]),
            );

            // 1. Unique add via odd-aligned DnsAddRecordSet_W.
            let mut rec1_w = make_odd_a_buf(
                host_w.as_mut_ptr().cast(),
                [192, 0, 2, 11],
                make_flags(0, 0, DNS_CHARSET_UNKNOWN, 0, 0),
                120,
                null_mut(),
            );
            assert_eq!(
                DnsAddRecordSet_W(
                    ctx,
                    rec1_w.as_mut_ptr().add(1).cast(),
                    0,
                    odd_servers.as_mut_ptr().add(1).cast(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(rec1_w[0], 0x5a);
            assert_eq!(*rec1_w.last().unwrap(), 0x5a);
            assert_eq!(odd_servers[0], 0x33);
            assert_eq!(odd_servers[9], 0x33);

            // Mutating caller's buffer afterwards must NOT alter stored private copy.
            host_w[0] = b'Z' as u16;
            wr_data_u32(
                rec1_w.as_mut_ptr().add(1),
                0,
                u32::from_ne_bytes([10, 0, 0, 99]),
            );
            assert_eq!(query_a_ips(host_a), vec![[192, 0, 2, 11]]);

            // 2. Idempotent re-add via DnsAddRecordSet_A with same IP succeeds.
            let mut rec1_a = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [192, 0, 2, 11],
                make_flags(0, 0, DNS_CHARSET_ANSI, 0, 0),
                60,
                null_mut(),
            );
            assert_eq!(
                DnsAddRecordSet_A(ctx, rec1_a.as_mut_ptr().add(1).cast(), 0, null_mut()),
                ERROR_SUCCESS as LONG
            );

            // 3. Unique add with a different IP fails with DNS_ERROR_NOT_UNIQUE.
            let mut rec2_u8 = make_odd_a_buf(
                host_u8.as_ptr().cast_mut(),
                [192, 0, 2, 22],
                make_flags(0, 0, DNS_CHARSET_UTF8, 0, 0),
                60,
                null_mut(),
            );
            assert_eq!(
                DnsAddRecordSet_UTF8(ctx, rec2_u8.as_mut_ptr().add(1).cast(), 0, null_mut()),
                DNS_ERROR_NOT_UNIQUE
            );
            assert_eq!(query_a_ips(host_a), vec![[192, 0, 2, 11]]);

            // 4. Shared add (DNS_UPDATE_SHARED) merges second IP.
            assert_eq!(
                DnsAddRecordSet_UTF8(
                    ctx,
                    rec2_u8.as_mut_ptr().add(1).cast(),
                    DNS_UPDATE_SHARED,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), vec![[192, 0, 2, 11], [192, 0, 2, 22]]);

            // 5. Adding a CNAME on an occupied owner fails with YXDOMAIN.
            let target_a = b"canon.local.test\0";
            let mut cname_on_a = make_odd_cname_buf(
                host_a.as_ptr().cast_mut(),
                target_a.as_ptr().cast_mut(),
                make_flags(0, 0, DNS_CHARSET_ANSI, 0, 0),
                60,
                null_mut(),
            );
            assert_eq!(
                DnsAddRecordSet_A(ctx, cname_on_a.as_mut_ptr().add(1).cast(), 0, null_mut()),
                DNS_ERROR_RCODE_YXDOMAIN
            );

            // 6. CNAME on a fresh name succeeds; adding A onto that CNAME fails.
            let alias_a = b"alias115.local.test\0";
            let mut cname_ok = make_odd_cname_buf(
                alias_a.as_ptr().cast_mut(),
                target_a.as_ptr().cast_mut(),
                make_flags(0, 0, DNS_CHARSET_ANSI, 0, 0),
                60,
                null_mut(),
            );
            assert_eq!(
                DnsAddRecordSet_A(ctx, cname_ok.as_mut_ptr().add(1).cast(), 0, null_mut()),
                ERROR_SUCCESS as LONG
            );
            // Re-adding exact same CNAME succeeds.
            assert_eq!(
                DnsAddRecordSet_A(ctx, cname_ok.as_mut_ptr().add(1).cast(), 0, null_mut()),
                ERROR_SUCCESS as LONG
            );
            let mut a_on_cname = make_odd_a_buf(
                alias_a.as_ptr().cast_mut(),
                [192, 0, 2, 33],
                make_flags(0, 0, DNS_CHARSET_ANSI, 0, 0),
                60,
                null_mut(),
            );
            assert_eq!(
                DnsAddRecordSet_A(ctx, a_on_cname.as_mut_ptr().add(1).cast(), 0, null_mut()),
                DNS_ERROR_TRY_AGAIN_LATER
            );
            assert_eq!(
                DnsAddRecordSet_A(
                    ctx,
                    a_on_cname.as_mut_ptr().add(1).cast(),
                    DNS_UPDATE_SHARED,
                    null_mut(),
                ),
                DNS_ERROR_RCODE_YXRRSET
            );

            // Negative parameter checks.
            assert_eq!(
                DnsAddRecordSet_A(ctx, null_mut(), 0, null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsAddRecordSet_W(ctx, 1usize as LPVOID, 0, null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsAddRecordSet_A(
                    ctx,
                    rec1_a.as_mut_ptr().add(1).cast(),
                    DNS_UPDATE_RESERVED,
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsAddRecordSet_A(
                    ctx,
                    rec1_a.as_mut_ptr().add(1).cast(),
                    0,
                    1usize as LPVOID,
                ),
                ERROR_INVALID_PARAMETER as LONG
            );

            DnsReleaseContextHandle(ctx);
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);
        }
    }

    #[test]
    fn modify_record_set_add_delete_unique_cas_and_shared() {
        unsafe {
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);

            let host_a = b"mod115.local.test\0";
            let host_w = to_wide_z("MOD115.LOCAL.TEST.");
            let other_a = b"other115.local.test\0";

            // Both NULL -> ERROR_INVALID_PARAMETER.
            assert_eq!(
                DnsModifyRecordSet_A(null_mut(), null_mut(), null_mut(), 0, null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );

            // pCurrentSet == NULL && pNewSet != NULL -> delegates to add.
            let mut r1 = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [198, 51, 100, 1],
                make_flags(0, 0, DNS_CHARSET_ANSI, 0, 0),
                100,
                null_mut(),
            );
            assert_eq!(
                DnsModifyRecordSet_A(
                    null_mut(),
                    null_mut(),
                    r1.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), vec![[198, 51, 100, 1]]);

            // Unique compare-and-swap r1 -> r2 via W (with trailing dot difference).
            let mut r1_w = make_odd_a_buf(
                host_w.as_ptr().cast_mut().cast(),
                [198, 51, 100, 1],
                make_flags(0, 0, DNS_CHARSET_UNKNOWN, 0, 0),
                100,
                null_mut(),
            );
            let mut r2_w = make_odd_a_buf(
                host_w.as_ptr().cast_mut().cast(),
                [198, 51, 100, 2],
                make_flags(0, 0, DNS_CHARSET_UNKNOWN, 0, 0),
                100,
                null_mut(),
            );
            assert_eq!(
                DnsModifyRecordSet_W(
                    null_mut(),
                    r1_w.as_mut_ptr().add(1).cast(),
                    r2_w.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), vec![[198, 51, 100, 2]]);

            // Stale unique modify (cur = r1, new = r3 while store holds r2) -> NOT_UNIQUE.
            let mut r3 = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [198, 51, 100, 3],
                make_flags(0, 0, DNS_CHARSET_UTF8, 0, 0),
                100,
                null_mut(),
            );
            assert_eq!(
                DnsModifyRecordSet_UTF8(
                    null_mut(),
                    r1.as_mut_ptr().add(1).cast(),
                    r3.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                ),
                DNS_ERROR_NOT_UNIQUE
            );
            assert_eq!(query_a_ips(host_a), vec![[198, 51, 100, 2]]);

            // Shared modify (cur = r1, new = r3) leaves r2 intact and adds r3.
            assert_eq!(
                DnsModifyRecordSet_UTF8(
                    null_mut(),
                    r1.as_mut_ptr().add(1).cast(),
                    r3.as_mut_ptr().add(1).cast(),
                    DNS_UPDATE_SHARED,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                query_a_ips(host_a),
                vec![[198, 51, 100, 2], [198, 51, 100, 3]]
            );

            // Mismatched owner names between pCurrentSet and pNewSet -> INVALID_PARAMETER.
            let mut r_other = make_odd_a_buf(
                other_a.as_ptr().cast_mut(),
                [198, 51, 100, 9],
                make_flags(0, 0, DNS_CHARSET_ANSI, 0, 0),
                100,
                null_mut(),
            );
            assert_eq!(
                DnsModifyRecordSet_A(
                    null_mut(),
                    r3.as_mut_ptr().add(1).cast(),
                    r_other.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER as LONG
            );

            // pCurrentSet != NULL && pNewSet == NULL -> deletes pCurrentSet (r2) only.
            assert_eq!(
                DnsModifyRecordSet_W(
                    null_mut(),
                    r2_w.as_mut_ptr().add(1).cast(),
                    null_mut(),
                    0,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), vec![[198, 51, 100, 3]]);

            // Delete last remaining record -> name disappears from DnsUpdateTest_W.
            assert_eq!(
                DnsModifyRecordSet_UTF8(
                    null_mut(),
                    r3.as_mut_ptr().add(1).cast(),
                    null_mut(),
                    0,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), Vec::<[u8; 4]>::new());
            assert_eq!(
                DnsUpdateTest_W(null_mut(), host_w.as_ptr(), 0, null_mut()),
                ERROR_SUCCESS as LONG
            );

            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);
        }
    }

    #[test]
    fn dns_update_rfc2136_prereqs_updates_and_guards() {
        unsafe {
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);

            let host_a = b"upd115.local.test\0";
            let host_w = to_wide_z("upd115.local.test");
            let bad_name = b"bad..upd115.test\0";

            // Non-null ppMsgRecv: unwritable -> INVALID_PARAMETER; writable -> clears to NULL + NOT_SUPPORTED.
            assert_eq!(
                DnsUpdate(null_mut(), 0, null_mut(), null_mut(), 1usize as *mut LPVOID),
                ERROR_INVALID_PARAMETER as LONG
            );
            let mut odd_out = [0xAAu8; 10];
            write_unaligned(
                odd_out.as_mut_ptr().add(1).cast::<LPVOID>(),
                0x1234usize as LPVOID,
            );
            assert_eq!(
                DnsUpdate(
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    odd_out.as_mut_ptr().add(1).cast(),
                ),
                ERROR_NOT_SUPPORTED as LONG
            );
            assert!(read_unaligned(odd_out.as_ptr().add(1).cast::<LPVOID>()).is_null());
            assert_eq!(odd_out[0], 0xAA);
            assert_eq!(odd_out[9], 0xAA);

            // Null record / reserved flags / bad pNetworkInfo.
            assert_eq!(
                DnsUpdate(null_mut(), 0, null_mut(), null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );
            let mut add1 = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [203, 0, 113, 10],
                make_flags(DNSREC_UPDATE, 0, DNS_CHARSET_UTF8, 0, 0),
                90,
                null_mut(),
            );
            assert_eq!(
                DnsUpdate(
                    add1.as_mut_ptr().add(1).cast(),
                    DNS_UPDATE_RESERVED,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsUpdate(
                    add1.as_mut_ptr().add(1).cast(),
                    0,
                    1usize as LPVOID,
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER as LONG
            );

            // Section 0 or invalid flag+length combos -> ERROR_INVALID_DATA.
            let mut bad_sec0 = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [203, 0, 113, 10],
                make_flags(0, 0, DNS_CHARSET_UTF8, 0, 0),
                90,
                null_mut(),
            );
            assert_eq!(
                DnsUpdate(
                    bad_sec0.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_DATA as LONG
            );
            let mut bad_prereq_del_rdata = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [203, 0, 113, 10],
                make_flags(DNSREC_PREREQ, 1, DNS_CHARSET_UTF8, 0, 0),
                0,
                null_mut(),
            );
            assert_eq!(
                DnsUpdate(
                    bad_prereq_del_rdata.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_DATA as LONG
            );
            let mut bad_upd_empty_add = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_A,
                make_flags(DNSREC_UPDATE, 0, DNS_CHARSET_UTF8, 0, 0),
                null_mut(),
            );
            assert_eq!(
                DnsUpdate(
                    bad_upd_empty_add.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_DATA as LONG
            );

            // Invalid domain name -> ERROR_INVALID_NAME.
            let mut bad_name_rec = make_odd_a_buf(
                bad_name.as_ptr().cast_mut(),
                [203, 0, 113, 10],
                make_flags(DNSREC_UPDATE, 0, DNS_CHARSET_UTF8, 0, 0),
                90,
                null_mut(),
            );
            assert_eq!(
                DnsUpdate(
                    bad_name_rec.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_NAME as LONG
            );

            // 1. Prereq NameInUse on empty store fails with NAME_ERROR and does not add.
            let mut pr_in_use = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_ANY,
                make_flags(DNSREC_PREREQ, 0, DNS_CHARSET_UTF8, 0, 0),
                add1.as_mut_ptr().add(1),
            );
            assert_eq!(
                DnsUpdate(
                    pr_in_use.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                DNS_ERROR_RCODE_NAME_ERROR
            );
            assert_eq!(query_a_ips(host_a), Vec::<[u8; 4]>::new());

            // 2. Prereq NameNotInUse + Update Add -> succeeds!
            let mut pr_not_in_use = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_ANY,
                make_flags(DNSREC_PREREQ, 1, DNS_CHARSET_UTF8, 0, 0),
                add1.as_mut_ptr().add(1),
            );
            assert_eq!(
                DnsUpdate(
                    pr_not_in_use.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), vec![[203, 0, 113, 10]]);

            // 3. Repeating NameNotInUse now fails with YXDOMAIN.
            assert_eq!(
                DnsUpdate(
                    pr_not_in_use.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                DNS_ERROR_RCODE_YXDOMAIN
            );

            // 4. Exact RRset prereq + delete old + add new (Unicode flag respected too).
            let mut add2 = make_odd_a_buf(
                host_w.as_ptr().cast_mut().cast(),
                [203, 0, 113, 20],
                make_flags(DNSREC_UPDATE, 0, DNS_CHARSET_UNICODE, 0, 0),
                90,
                null_mut(),
            );
            let mut del1 = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [203, 0, 113, 10],
                make_flags(DNSREC_UPDATE, 1, DNS_CHARSET_UTF8, 0, 0),
                0,
                add2.as_mut_ptr().add(1),
            );
            let mut pr_exact = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [203, 0, 113, 10],
                make_flags(DNSREC_PREREQ, 0, DNS_CHARSET_UTF8, 0, 0),
                0,
                del1.as_mut_ptr().add(1),
            );
            assert_eq!(
                DnsUpdate(
                    pr_exact.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), vec![[203, 0, 113, 20]]);

            // Verify visible through DnsQuery_W with NO_WIRE_QUERY.
            let mut q_w: *mut u8 = null_mut();
            assert_eq!(
                DnsQuery_W(
                    host_w.as_ptr(),
                    DNS_TYPE_A,
                    DNS_QUERY_NO_WIRE_QUERY,
                    null_mut(),
                    &mut q_w,
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert!(!q_w.is_null());
            assert_eq!(rd_data_u32(q_w, 0), u32::from_ne_bytes([203, 0, 113, 20]));
            DnsRecordListFree(q_w, DNS_FREE_RECORD_LIST);

            // 5. Out-of-order section (UPDATE followed by PREREQ) -> ERROR_INVALID_DATA.
            let mut pr_tail = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_A,
                make_flags(DNSREC_PREREQ, 0, DNS_CHARSET_UTF8, 0, 0),
                null_mut(),
            );
            let mut upd_head = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_A,
                make_flags(DNSREC_UPDATE, 1, DNS_CHARSET_UTF8, 0, 0),
                pr_tail.as_mut_ptr().add(1),
            );
            assert_eq!(
                DnsUpdate(
                    upd_head.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_INVALID_DATA as LONG
            );
            assert_eq!(query_a_ips(host_a), vec![[203, 0, 113, 20]]);

            // 6. RrsetNotExists fails with YXRRSET while A exists; RrsetExists passes + DeleteRrset.
            let mut pr_no_a = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_A,
                make_flags(DNSREC_PREREQ, 1, DNS_CHARSET_UTF8, 0, 0),
                null_mut(),
            );
            assert_eq!(
                DnsUpdate(
                    pr_no_a.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                DNS_ERROR_RCODE_YXRRSET
            );

            // A custom network configuration cannot authorize a local update.
            let fake_netinfo = [0u8; MIN_NETINFO_PROBE_BYTES];
            let mut del_a_rrset = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_A,
                make_flags(DNSREC_UPDATE, 1, DNS_CHARSET_UTF8, 0, 0),
                null_mut(),
            );
            let mut pr_has_a = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_A,
                make_flags(DNSREC_PREREQ, 0, DNS_CHARSET_UTF8, 0, 0),
                del_a_rrset.as_mut_ptr().add(1),
            );
            assert_eq!(
                DnsUpdate(
                    pr_has_a.as_mut_ptr().add(1).cast(),
                    0,
                    fake_netinfo.as_ptr().cast_mut().cast(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_NOT_SUPPORTED as LONG
            );
            assert_eq!(
                DnsUpdate(pr_has_a.as_mut_ptr().add(1).cast(), 0, null_mut(), null_mut(), null_mut()),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), Vec::<[u8; 4]>::new());

            // RrsetExists now fails with NXRRSET; cyclic record chain fails with INVALID_PARAMETER.
            assert_eq!(
                DnsUpdate(
                    pr_has_a.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                DNS_ERROR_RCODE_NXRRSET
            );
            let mut cyc = make_odd_a_buf(
                host_a.as_ptr().cast_mut(),
                [203, 0, 113, 30],
                make_flags(DNSREC_UPDATE, 0, DNS_CHARSET_UTF8, 0, 0),
                60,
                null_mut(),
            );
            let cyc_ptr = cyc.as_mut_ptr().add(1);
            let mut cyc_hdr = rd_hdr(cyc_ptr);
            cyc_hdr.p_next = cyc_ptr;
            wr_hdr(cyc_ptr, cyc_hdr);
            assert_eq!(
                DnsUpdate(cyc_ptr.cast(), 0, null_mut(), null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );

            // 7. Re-add then delete all RRsets at name (TYPE=ANY, wDataLength=0, DNSREC_DELETE).
            assert_eq!(
                DnsUpdate(
                    add1.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            let mut del_all = make_odd_header_only_buf(
                host_a.as_ptr().cast_mut(),
                DNS_TYPE_ANY,
                make_flags(DNSREC_UPDATE, 1, DNS_CHARSET_UTF8, 0, 0),
                null_mut(),
            );
            assert_eq!(
                DnsUpdate(
                    del_all.as_mut_ptr().add(1).cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(query_a_ips(host_a), Vec::<[u8; 4]>::new());

            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);
        }
    }
}
