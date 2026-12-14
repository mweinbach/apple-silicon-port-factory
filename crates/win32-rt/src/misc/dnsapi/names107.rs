//! Historical Windows 2000 (`5.0.2195`) `dnsapi.dll` exports replacing 7
//! Wine 12 stubs in `db/wine12_exports.tsv`:
//! `DnsRelationalCompare_UTF8`, `DnsRelationalCompare_W`,
//! `DnsWinsRecordFlagForString`, `DnsWinsRecordFlagString`,
//! `DnsCheckNameCollision_A`, `DnsCheckNameCollision_UTF8`, and
//! `DnsCheckNameCollision_W`.
//!
//! # Static historical ABI evidence (Microsoft Symbol Server)
//! Verified read-only via `llvm-objdump -p`, `llvm-objdump -d --no-show-raw-insn
//! --print-imm-hex`, and CodeView MSF 2.0 PDB/DBG parsing against two official
//! Microsoft Windows 2000 SP4 `dnsapi.dll` builds (absent from Windows XP
//! `5.1.2600` and Windows 7 SP1 x64 `6.1.7601`):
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
//!
//! ## Verified exports and contracts (KB951748 / KB945553 RVAs)
//! - `DnsWinsRecordFlagForString` (`#125`, `0x10b99` / `0x10b2d`,
//!   `_DnsWinsRecordFlagForString@8` -> `_Dns_WinsRecordFlagForString@8` ->
//!   `_privateFlagForString@16` over `_WinsFlagTable` at `0x20b50` / `0x1fb48`):
//!   `DWORD WINAPI DnsWinsRecordFlagForString(PCSTR pchName, DWORD cchNameLength)`.
//!   Case-insensitively maps `"SCOPE"` -> `0x80000000` (`DNS_WINS_FLAG_SCOPE`)
//!   and `"LOCAL"` -> `0x00010000` (`DNS_WINS_FLAG_LOCAL`). When
//!   `cchNameLength == 0`, computes length to the NUL terminator; otherwise
//!   compares exactly `cchNameLength` bytes. Returns `0xFFFFFFFF` (`(DWORD)-1`)
//!   on unknown/invalid input while preserving `LastError`.
//! - `DnsWinsRecordFlagString` (`#126`, `0x10ba9` / `0x10b3d`,
//!   `_DnsWinsRecordFlagString@8` -> `_Dns_WinsRecordFlagString@8` ->
//!   `_privateWriteStringsForFlag@12` over `_WinsFlagTable` with `"%s "`):
//!   `PCHAR WINAPI DnsWinsRecordFlagString(DWORD dwFlag, PCHAR pchFlag)`.
//!   Writes NUL-terminated flag tokens (`"SCOPE "` and/or `"LOCAL "`, in table
//!   order) into caller buffer `pchFlag`, ignores unrelated flag bits, and
//!   returns a pointer to the terminating NUL byte (or `NULL` with
//!   `ERROR_INVALID_PARAMETER` if `pchFlag` is null/unwritable).
//! - `DnsRelationalCompare_UTF8` (`#99`, `0x10c2f` / `0x10bc3`,
//!   `_DnsRelationalCompare_UTF8@16` -> `_Dns_RelationalCompare_UTF8@16`):
//!   `DNS_STATUS WINAPI DnsRelationalCompare_UTF8(PCSTR pszName1, PCSTR pszName2,
//!   DWORD dwReserved, PDNS_NAME_COMPARE_STATUS pCompareStatus)`.
//!   Requires non-null `pszName1`, `pszName2`, and writable `pCompareStatus`
//!   (returns `ERROR_INVALID_DATA` (`13`) otherwise, without modifying
//!   `*pCompareStatus` on null input strings). Sets `*pCompareStatus =
//!   DNS_NAME_COMPARE_INVALID` (`4`), validates both names as `DnsNameDomain`
//!   (accepting `ERROR_SUCCESS` or `DNS_ERROR_NON_RFC_NAME`), and on success
//!   writes `DNS_NAME_COMPARE_{NOT_EQUAL=0, EQUAL=1, LEFT_PARENT=2,
//!   RIGHT_PARENT=3}` and returns `ERROR_SUCCESS`. Enforces label-dot
//!   boundaries consistently across `_UTF8` and `_W` (improving on Win2000's
//!   unguarded `strstr` suffix check in `_Dns_RelationalCompare_UTF8`).
//! - `DnsRelationalCompare_W` (`#100`, `0x10c47` / `0x10bdb`,
//!   `_DnsRelationalCompare_W@16` -> `_Dns_NameCompareEx@16(..., Unicode)`):
//!   `DNS_STATUS WINAPI DnsRelationalCompare_W(PCWSTR pszName1, PCWSTR pszName2,
//!   DWORD dwReserved, PDNS_NAME_COMPARE_STATUS pCompareStatus)`.
//!   Allows optional `pCompareStatus == NULL`; when non-null, writes the
//!   `DNS_NAME_COMPARE_STATUS` (`0..=4`) including `4` on null/invalid input
//!   names. Returns `ERROR_SUCCESS` (`0`) when comparison status != `4`, or
//!   `ERROR_INVALID_NAME` (`123`) when status == `4`.
//! - `DnsCheckNameCollision_UTF8` (`#25`, `0x0c689` / `0x0c659`,
//!   `_DnsCheckNameCollision_UTF8@8`),
//!   `DnsCheckNameCollision_A` (`#24`, `0x0c82e` / `0x0c7fe`,
//!   `_DnsCheckNameCollision_A@8`),
//!   `DnsCheckNameCollision_W` (`#26`, `0x0c86e` / `0x0c83e`,
//!   `_DnsCheckNameCollision_W@8`):
//!   `DNS_STATUS WINAPI DnsCheckNameCollision_{A,UTF8,W}(PC[W]STR pszName,
//!   DWORD fOptions)`.
//!   Queries strictly local guest state (`DnsQuery_UTF8` with
//!   `DNS_QUERY_BYPASS_CACHE | DNS_QUERY_NO_WIRE_QUERY | DNS_QUERY_NO_HOSTS_FILE`,
//!   plus local guest CNAME records in `local::query_local_records`) — zero wire
//!   networking and zero host `/etc/hosts` leakage. Returns `ERROR_SUCCESS` when
//!   no matching records exist (`DNS_ERROR_RCODE_NAME_ERROR` /
//!   `DNS_INFO_NO_RECORDS`), propagates name-validation errors, and when records
//!   exist returns `DNS_ERROR_RCODE_YXRRSET` (`9007`) for `fOptions == 0` or
//!   `fOptions == 2` (matching Win2000 `0x7798c787..0x7798c80c`), or for other
//!   `fOptions` (e.g. `1`) checks every `DNS_SECTION_ANSWER` record against
//!   `DnsGetIpAddressInfoList`, returning `ERROR_SUCCESS` only if all answer
//!   records are `DNS_TYPE_A` records matching local adapter IPs (any `CNAME` or
//!   foreign IP returns `DNS_ERROR_RCODE_YXRRSET`).

use super::{
    checked_record, dns_validate_name_units, local, rd_data_u32, wide_name_bytes, wide_name_units,
    DnsFree, DnsGetIpAddressInfoList, DnsQuery_UTF8, DnsRecordListFree, DNS_ERROR_NON_RFC_NAME,
    DNS_ERROR_RCODE_NAME_ERROR, DNS_ERROR_RCODE_YXRRSET, DNS_FREE_FLAT, DNS_FREE_RECORD_LIST,
    DNS_INFO_NO_RECORDS, DNS_MAX_NAME_LENGTH, DNS_NAME_DOMAIN, DNS_QUERY_BYPASS_CACHE,
    DNS_QUERY_NO_HOSTS_FILE, DNS_QUERY_NO_WIRE_QUERY, DNS_SECTION_ANSWER, DNS_TYPE_A,
    DNS_TYPE_CNAME, DWORD, LONG, LPCSTR, LPCWSTR, LPVOID,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::string::MultiByteToWideChar;
use crate::strings::{wupper, DEFAULT_MAX_STR_LEN};
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER,
    ERROR_SUCCESS,
};
use std::ptr::{copy_nonoverlapping, null_mut, read_unaligned, write_unaligned};

// Windows 2000 `_WinsFlagTable` (`0x20b50` / `0x1fb48`) flag constants.
const DNS_WINS_FLAG_SCOPE: DWORD = 0x8000_0000;
const DNS_WINS_FLAG_LOCAL: DWORD = 0x0001_0000;
const DNS_WINS_FLAG_INVALID: DWORD = u32::MAX;

const WINS_FLAG_TABLE: &[(DWORD, DWORD, &[u8])] = &[
    (DNS_WINS_FLAG_SCOPE, DNS_WINS_FLAG_SCOPE, b"SCOPE"),
    (DNS_WINS_FLAG_LOCAL, DNS_WINS_FLAG_LOCAL, b"LOCAL"),
];

// `DNS_NAME_COMPARE_STATUS` values.
const DNS_NAME_COMPARE_NOT_EQUAL: DWORD = 0;
const DNS_NAME_COMPARE_EQUAL: DWORD = 1;
const DNS_NAME_COMPARE_LEFT_PARENT: DWORD = 2;
const DNS_NAME_COMPARE_RIGHT_PARENT: DWORD = 3;
const DNS_NAME_COMPARE_INVALID: DWORD = 4;

const CP_ACP: u32 = 0;
const MAX_WINS_FLAG_SCAN: usize = 64;
const MAX_WINS_FLAG_TOKEN_LEN: usize = 5;
const MAX_COLLISION_RECORDS: usize = 1024;
const MAX_LOCAL_IP_ENTRIES: usize = 1024;
const DNS_ADDRESS_INFO_SIZE: usize = 8;

// ---------------------------------------------------------------------------
// WINS record flag string helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsWinsRecordFlagForString(
    pch_name: LPCSTR,
    cch_name_length: DWORD,
) -> DWORD {
    if pch_name.is_null() {
        return DNS_WINS_FLAG_INVALID;
    }

    if cch_name_length == 0 {
        let Ok(raw) = read_terminated_bytes::<1>(pch_name as usize, MAX_WINS_FLAG_SCAN) else {
            return DNS_WINS_FLAG_INVALID;
        };
        for &(flag, _mask, token) in WINS_FLAG_TABLE {
            if raw.len() == token.len() && raw.eq_ignore_ascii_case(token) {
                return flag;
            }
        }
        return DNS_WINS_FLAG_INVALID;
    }

    let len = cch_name_length as usize;
    if len != MAX_WINS_FLAG_TOKEN_LEN {
        return DNS_WINS_FLAG_INVALID;
    }
    if inaccessible(pch_name as usize, len, false).is_some() {
        return DNS_WINS_FLAG_INVALID;
    }

    let mut buf = [0u8; MAX_WINS_FLAG_TOKEN_LEN];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = read_unaligned(pch_name.add(i));
    }

    for &(flag, _mask, token) in WINS_FLAG_TABLE {
        if buf.eq_ignore_ascii_case(token) {
            return flag;
        }
    }
    DNS_WINS_FLAG_INVALID
}

pub unsafe extern "win64" fn DnsWinsRecordFlagString(
    dw_flag: DWORD,
    pch_flag: *mut u8,
) -> *mut u8 {
    // Max output: "SCOPE LOCAL \0" (13 bytes).
    let mut out = [0u8; 16];
    let mut len = 0usize;

    for &(flag, mask, token) in WINS_FLAG_TABLE {
        if (dw_flag & mask) == flag {
            out[len..len + token.len()].copy_from_slice(token);
            len += token.len();
            out[len] = b' ';
            len += 1;
        }
    }
    out[len] = 0;

    if pch_flag.is_null() || inaccessible(pch_flag as usize, len + 1, true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return null_mut();
    }

    copy_nonoverlapping(out.as_ptr(), pch_flag, len + 1);
    pch_flag.add(len)
}

// ---------------------------------------------------------------------------
// Relational DNS name comparison (`DnsRelationalCompare_{UTF8,W}`)
// ---------------------------------------------------------------------------

fn validate_domain_units(units: &[u16]) -> bool {
    let status = dns_validate_name_units(units, DNS_NAME_DOMAIN);
    status == ERROR_SUCCESS as LONG || status == DNS_ERROR_NON_RFC_NAME
}

fn parse_validated_labels(units: &[u16]) -> Option<Vec<Vec<u16>>> {
    if units.is_empty() || units.contains(&0) {
        return None;
    }
    let trimmed = units.strip_suffix(&[b'.' as u16]).unwrap_or(units);
    if trimmed.is_empty() {
        // Root domain ".".
        return Some(Vec::new());
    }
    let mut labels = Vec::new();
    for part in trimmed.split(|&c| c == b'.' as u16) {
        if part.is_empty() || part.len() > 63 {
            return None;
        }
        labels.push(part.iter().map(|&c| wupper(c)).collect());
    }
    Some(labels)
}

fn compare_label_hierarchy(left: &[Vec<u16>], right: &[Vec<u16>]) -> DWORD {
    if left == right {
        return DNS_NAME_COMPARE_EQUAL;
    }
    if left.len() < right.len() && right[right.len() - left.len()..] == *left {
        return DNS_NAME_COMPARE_LEFT_PARENT;
    }
    if right.len() < left.len() && left[left.len() - right.len()..] == *right {
        return DNS_NAME_COMPARE_RIGHT_PARENT;
    }
    DNS_NAME_COMPARE_NOT_EQUAL
}

pub unsafe extern "win64" fn DnsRelationalCompare_UTF8(
    psz_name1: LPCSTR,
    psz_name2: LPCSTR,
    _dw_reserved: DWORD,
    p_compare_status: *mut DWORD,
) -> LONG {
    if p_compare_status.is_null()
        || inaccessible(p_compare_status as usize, std::mem::size_of::<DWORD>(), true).is_some()
        || psz_name1.is_null()
        || psz_name2.is_null()
    {
        return ERROR_INVALID_DATA as LONG;
    }

    // Retail `_Dns_RelationalCompare_UTF8@16` (`0x7799a178`) initializes
    // `*pCompareStatus = DNS_NAME_COMPARE_INVALID` before validating inputs.
    write_unaligned(p_compare_status, DNS_NAME_COMPARE_INVALID);

    let Ok(b1) = read_terminated_bytes::<1>(psz_name1 as usize, DNS_MAX_NAME_LENGTH + 1) else {
        return ERROR_INVALID_DATA as LONG;
    };
    let Ok(b2) = read_terminated_bytes::<1>(psz_name2 as usize, DNS_MAX_NAME_LENGTH + 1) else {
        return ERROR_INVALID_DATA as LONG;
    };
    if b1.len() > DNS_MAX_NAME_LENGTH || b2.len() > DNS_MAX_NAME_LENGTH {
        return ERROR_INVALID_DATA as LONG;
    }
    let (Ok(s1), Ok(s2)) = (std::str::from_utf8(&b1), std::str::from_utf8(&b2)) else {
        return ERROR_INVALID_DATA as LONG;
    };

    let u1: Vec<u16> = s1.encode_utf16().collect();
    let u2: Vec<u16> = s2.encode_utf16().collect();
    if !validate_domain_units(&u1) || !validate_domain_units(&u2) {
        return ERROR_INVALID_DATA as LONG;
    }
    let (Some(l1), Some(l2)) = (parse_validated_labels(&u1), parse_validated_labels(&u2)) else {
        return ERROR_INVALID_DATA as LONG;
    };

    write_unaligned(p_compare_status, compare_label_hierarchy(&l1, &l2));
    ERROR_SUCCESS as LONG
}

unsafe fn compare_wide_relational(psz_name1: LPCWSTR, psz_name2: LPCWSTR) -> DWORD {
    if psz_name1.is_null() || psz_name2.is_null() {
        return DNS_NAME_COMPARE_INVALID;
    }
    let Some(b1) = wide_name_bytes(psz_name1, DNS_MAX_NAME_LENGTH + 1) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    let Some(b2) = wide_name_bytes(psz_name2, DNS_MAX_NAME_LENGTH + 1) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    let u1: Vec<u16> = wide_name_units(&b1).collect();
    let u2: Vec<u16> = wide_name_units(&b2).collect();
    let (Ok(s1), Ok(s2)) = (String::from_utf16(&u1), String::from_utf16(&u2)) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    if s1.len() > DNS_MAX_NAME_LENGTH || s2.len() > DNS_MAX_NAME_LENGTH {
        return DNS_NAME_COMPARE_INVALID;
    }
    if !validate_domain_units(&u1) || !validate_domain_units(&u2) {
        return DNS_NAME_COMPARE_INVALID;
    }
    let (Some(l1), Some(l2)) = (parse_validated_labels(&u1), parse_validated_labels(&u2)) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    compare_label_hierarchy(&l1, &l2)
}

pub unsafe extern "win64" fn DnsRelationalCompare_W(
    psz_name1: LPCWSTR,
    psz_name2: LPCWSTR,
    _dw_reserved: DWORD,
    p_compare_status: *mut DWORD,
) -> LONG {
    if !p_compare_status.is_null()
        && inaccessible(p_compare_status as usize, std::mem::size_of::<DWORD>(), true).is_some()
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let cmp_status = compare_wide_relational(psz_name1, psz_name2);
    if !p_compare_status.is_null() {
        write_unaligned(p_compare_status, cmp_status);
    }

    if cmp_status == DNS_NAME_COMPARE_INVALID {
        ERROR_INVALID_NAME as LONG
    } else {
        ERROR_SUCCESS as LONG
    }
}

// ---------------------------------------------------------------------------
// Strictly local DNS name collision check (`DnsCheckNameCollision_{A,UTF8,W}`)
// ---------------------------------------------------------------------------

unsafe fn collect_local_adapter_ips() -> Vec<u32> {
    let mut addr_list: LPVOID = null_mut();
    let count = DnsGetIpAddressInfoList(&mut addr_list);
    if addr_list.is_null() {
        return Vec::new();
    }

    let bounded = (count as usize).min(MAX_LOCAL_IP_ENTRIES);
    let mut ips = Vec::with_capacity(bounded);
    let byte_len = bounded.saturating_mul(DNS_ADDRESS_INFO_SIZE);
    if bounded > 0 && inaccessible(addr_list as usize, byte_len, false).is_none() {
        let base = addr_list.cast::<u8>();
        for i in 0..bounded {
            let ip = read_unaligned(base.add(i * DNS_ADDRESS_INFO_SIZE).cast::<u32>());
            ips.push(ip);
        }
    }

    DnsFree(addr_list, DNS_FREE_FLAT);
    ips
}

unsafe fn check_name_collision_utf8_str(name: &str, f_options: DWORD) -> LONG {
    let saved_err = last_error();

    if name.is_empty() || name.len() > 3 * DNS_MAX_NAME_LENGTH {
        set_last_error(saved_err);
        return ERROR_INVALID_NAME as LONG;
    }

    let mut c_name = Vec::with_capacity(name.len() + 1);
    c_name.extend_from_slice(name.as_bytes());
    c_name.push(0);

    let mut records: *mut u8 = null_mut();
    let mut status = DnsQuery_UTF8(
        c_name.as_ptr(),
        DNS_TYPE_A,
        DNS_QUERY_BYPASS_CACHE | DNS_QUERY_NO_WIRE_QUERY | DNS_QUERY_NO_HOSTS_FILE,
        null_mut(),
        &mut records,
        null_mut(),
    );

    // Local guest CNAME records also collide on an A query (`0x7798c7ce`).
    if status == DNS_INFO_NO_RECORDS {
        if let Some(cname_recs) = local::query_local_records(name, DNS_TYPE_CNAME) {
            records = cname_recs;
            status = ERROR_SUCCESS as LONG;
        }
    }

    if status == DNS_ERROR_RCODE_NAME_ERROR || status == DNS_INFO_NO_RECORDS {
        if !records.is_null() {
            DnsRecordListFree(records, DNS_FREE_RECORD_LIST);
        }
        set_last_error(saved_err);
        return ERROR_SUCCESS as LONG;
    }
    if status != ERROR_SUCCESS as LONG {
        if !records.is_null() {
            DnsRecordListFree(records, DNS_FREE_RECORD_LIST);
        }
        set_last_error(saved_err);
        return status;
    }

    if records.is_null() {
        set_last_error(saved_err);
        return ERROR_SUCCESS as LONG;
    }

    // Retail `fOptions == 0` (any existing record collides) and `fOptions == 2`
    // (Win2000 `0x7798c6ea..0x7798c80c` always resolves to YXRRSET).
    if f_options == 0 || f_options == 2 {
        DnsRecordListFree(records, DNS_FREE_RECORD_LIST);
        set_last_error(saved_err);
        return DNS_ERROR_RCODE_YXRRSET;
    }

    // Retail `fOptions != 0 && fOptions != 2` (e.g. `1`): allow only when every
    // answer record is a `DNS_TYPE_A` record whose IPv4 address belongs to this
    // machine's local adapter list (`DnsGetIpAddressInfoList`).
    let local_ips = collect_local_adapter_ips();
    if local_ips.is_empty() {
        DnsRecordListFree(records, DNS_FREE_RECORD_LIST);
        set_last_error(saved_err);
        return DNS_ERROR_RCODE_YXRRSET;
    }

    let mut collision = false;
    let mut cur = records as *const u8;
    let mut visited = 0usize;
    while !cur.is_null() {
        if visited >= MAX_COLLISION_RECORDS {
            collision = true;
            break;
        }
        visited += 1;

        let Some(view) = checked_record(cur) else {
            collision = true;
            break;
        };
        if (view.header.flags & 0x3) == DNS_SECTION_ANSWER {
            if view.header.w_type == DNS_TYPE_CNAME {
                collision = true;
                break;
            }
            if view.header.w_type != DNS_TYPE_A || view.header.w_data_length < 4 {
                collision = true;
                break;
            }
            let rec_ip = rd_data_u32(cur, 0);
            if !local_ips.contains(&rec_ip) {
                collision = true;
                break;
            }
        }
        cur = view.header.p_next as *const u8;
    }

    DnsRecordListFree(records, DNS_FREE_RECORD_LIST);
    set_last_error(saved_err);
    if collision {
        DNS_ERROR_RCODE_YXRRSET
    } else {
        ERROR_SUCCESS as LONG
    }
}

unsafe fn ansi_bytes_to_utf8(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    if bytes.iter().all(|&b| b < 0x80) {
        return String::from_utf8(bytes.to_vec()).ok();
    }
    let saved_err = last_error();
    let needed = MultiByteToWideChar(
        CP_ACP,
        0,
        bytes.as_ptr(),
        bytes.len() as i32,
        null_mut(),
        0,
    );
    if needed <= 0 {
        set_last_error(saved_err);
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    let written = MultiByteToWideChar(
        CP_ACP,
        0,
        bytes.as_ptr(),
        bytes.len() as i32,
        wide.as_mut_ptr(),
        needed,
    );
    set_last_error(saved_err);
    if written <= 0 {
        return None;
    }
    wide.truncate(written as usize);
    String::from_utf16(&wide).ok()
}

pub unsafe extern "win64" fn DnsCheckNameCollision_UTF8(
    psz_name: LPCSTR,
    f_options: DWORD,
) -> LONG {
    if psz_name.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let bytes = match read_terminated_bytes::<1>(psz_name as usize, DEFAULT_MAX_STR_LEN) {
        Ok(b) => b,
        Err(ERROR_INSUFFICIENT_BUFFER) => return ERROR_INVALID_NAME as LONG,
        Err(_) => return ERROR_INVALID_PARAMETER as LONG,
    };
    let Ok(name) = std::str::from_utf8(&bytes) else {
        return ERROR_INVALID_NAME as LONG;
    };
    check_name_collision_utf8_str(name, f_options)
}

pub unsafe extern "win64" fn DnsCheckNameCollision_A(
    psz_name: LPCSTR,
    f_options: DWORD,
) -> LONG {
    if psz_name.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let bytes = match read_terminated_bytes::<1>(psz_name as usize, DEFAULT_MAX_STR_LEN) {
        Ok(b) => b,
        Err(ERROR_INSUFFICIENT_BUFFER) => return ERROR_INVALID_NAME as LONG,
        Err(_) => return ERROR_INVALID_PARAMETER as LONG,
    };
    let Some(name) = ansi_bytes_to_utf8(&bytes) else {
        return ERROR_INVALID_NAME as LONG;
    };
    check_name_collision_utf8_str(&name, f_options)
}

pub unsafe extern "win64" fn DnsCheckNameCollision_W(
    psz_name: LPCWSTR,
    f_options: DWORD,
) -> LONG {
    if psz_name.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let bytes = match read_terminated_bytes::<2>(psz_name as usize, DEFAULT_MAX_STR_LEN) {
        Ok(b) => b,
        Err(ERROR_INSUFFICIENT_BUFFER) => return ERROR_INVALID_NAME as LONG,
        Err(_) => return ERROR_INVALID_PARAMETER as LONG,
    };
    let units: Vec<u16> = wide_name_units(&bytes).collect();
    let Ok(name) = String::from_utf16(&units) else {
        return ERROR_INVALID_NAME as LONG;
    };
    check_name_collision_utf8_str(&name, f_options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dnsapi::{
        DnsRecordHeader, DnsRemoveRegistrations, DnsReplaceRecordSet_A,
        DNS_ERROR_INVALID_NAME_CHAR, DNS_RECORD_HEADER_SIZE,
    };
    use crate::strings::to_wide_z;
    use std::ffi::CStr;

    fn ip_nbo(a: u8, b: u8, c: u8, d: u8) -> u32 {
        u32::from_ne_bytes([a, b, c, d])
    }

    fn build_a_record_buf(name_z: &[u8], ip: u32) -> Vec<u8> {
        let mut rec = vec![0u8; DNS_RECORD_HEADER_SIZE + 8];
        let hdr = DnsRecordHeader {
            p_next: null_mut(),
            p_name: name_z.as_ptr() as *mut u8,
            w_type: DNS_TYPE_A,
            w_data_length: 4,
            flags: 0,
            dw_ttl: 60,
            dw_reserved: 0,
        };
        unsafe {
            write_unaligned(rec.as_mut_ptr().cast::<DnsRecordHeader>(), hdr);
            write_unaligned(rec.as_mut_ptr().add(DNS_RECORD_HEADER_SIZE).cast::<u32>(), ip);
        }
        rec
    }

    fn build_cname_record_buf(name_z: &[u8], target_z: &[u8]) -> Vec<u8> {
        let mut rec = vec![0u8; DNS_RECORD_HEADER_SIZE + 8];
        let hdr = DnsRecordHeader {
            p_next: null_mut(),
            p_name: name_z.as_ptr() as *mut u8,
            w_type: DNS_TYPE_CNAME,
            w_data_length: 8,
            flags: 0,
            dw_ttl: 60,
            dw_reserved: 0,
        };
        unsafe {
            write_unaligned(rec.as_mut_ptr().cast::<DnsRecordHeader>(), hdr);
            write_unaligned(
                rec.as_mut_ptr().add(DNS_RECORD_HEADER_SIZE).cast::<*const u8>(),
                target_z.as_ptr(),
            );
        }
        rec
    }

    #[test]
    fn wins_record_flag_for_string_and_flag_string_roundtrip() {
        unsafe {
            let sentinel = 0x1357_9BDFu32;
            set_last_error(sentinel);

            assert_eq!(
                DnsWinsRecordFlagForString(c"SCOPE".as_ptr().cast(), 0),
                DNS_WINS_FLAG_SCOPE
            );
            assert_eq!(
                DnsWinsRecordFlagForString(c"scope".as_ptr().cast(), 0),
                DNS_WINS_FLAG_SCOPE
            );
            assert_eq!(
                DnsWinsRecordFlagForString(c"LoCaL".as_ptr().cast(), 0),
                DNS_WINS_FLAG_LOCAL
            );
            // Explicit length stops before trailing suffix bytes.
            assert_eq!(
                DnsWinsRecordFlagForString(c"SCOPE_EXTRA".as_ptr().cast(), 5),
                DNS_WINS_FLAG_SCOPE
            );
            assert_eq!(
                DnsWinsRecordFlagForString(c"LOCAL123".as_ptr().cast(), 5),
                DNS_WINS_FLAG_LOCAL
            );
            // Odd-aligned slice input.
            let unaligned = b"\xAAscope\xBB";
            assert_eq!(
                DnsWinsRecordFlagForString(unaligned.as_ptr().add(1), 5),
                DNS_WINS_FLAG_SCOPE
            );

            // Negative inputs.
            assert_eq!(
                DnsWinsRecordFlagForString(c"SCOPE".as_ptr().cast(), 4),
                DNS_WINS_FLAG_INVALID
            );
            assert_eq!(
                DnsWinsRecordFlagForString(c"SCOPE".as_ptr().cast(), 6),
                DNS_WINS_FLAG_INVALID
            );
            assert_eq!(
                DnsWinsRecordFlagForString(c"UNKNOWN".as_ptr().cast(), 0),
                DNS_WINS_FLAG_INVALID
            );
            assert_eq!(
                DnsWinsRecordFlagForString(c"".as_ptr().cast(), 0),
                DNS_WINS_FLAG_INVALID
            );
            assert_eq!(
                DnsWinsRecordFlagForString(std::ptr::null(), 0),
                DNS_WINS_FLAG_INVALID
            );
            assert_eq!(
                DnsWinsRecordFlagForString(0x1000usize as LPCSTR, 5),
                DNS_WINS_FLAG_INVALID
            );
            assert_eq!(last_error(), sentinel);

            // DnsWinsRecordFlagString positive paths (odd-aligned output).
            let mut raw = [0xCCu8; 32];
            let dst = raw.as_mut_ptr().add(1);

            let end0 = DnsWinsRecordFlagString(0, dst);
            assert_eq!(end0, dst);
            assert_eq!(CStr::from_ptr(dst.cast()).to_str().unwrap(), "");

            let end_scope = DnsWinsRecordFlagString(DNS_WINS_FLAG_SCOPE, dst);
            assert_eq!(end_scope, dst.add(6));
            assert_eq!(CStr::from_ptr(dst.cast()).to_str().unwrap(), "SCOPE ");

            let end_local = DnsWinsRecordFlagString(DNS_WINS_FLAG_LOCAL, dst);
            assert_eq!(end_local, dst.add(6));
            assert_eq!(CStr::from_ptr(dst.cast()).to_str().unwrap(), "LOCAL ");

            let end_both = DnsWinsRecordFlagString(
                DNS_WINS_FLAG_SCOPE | DNS_WINS_FLAG_LOCAL | 0x0000_00FF,
                dst,
            );
            assert_eq!(end_both, dst.add(12));
            assert_eq!(CStr::from_ptr(dst.cast()).to_str().unwrap(), "SCOPE LOCAL ");
            assert_eq!(raw[0], 0xCC);
            assert_eq!(last_error(), sentinel);

            // Null / inaccessible output buffer guard.
            set_last_error(0);
            assert!(DnsWinsRecordFlagString(DNS_WINS_FLAG_SCOPE, null_mut()).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert!(DnsWinsRecordFlagString(DNS_WINS_FLAG_LOCAL, 0x1000usize as *mut u8).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn relational_compare_utf8_and_w_positive_and_negative() {
        unsafe {
            let mut raw_out = [0xEEu8; 8];
            let out_ptr = raw_out.as_mut_ptr().add(1).cast::<DWORD>();

            // UTF-8 equality, trailing dot, case-insensitivity.
            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"Example.COM.".as_ptr().cast(),
                    c"example.com".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_EQUAL);

            // Parent / child / root / sibling / non-boundary suffix.
            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"example.com".as_ptr().cast(),
                    c"sub.example.com.".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_LEFT_PARENT);

            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"a.b.example.com".as_ptr().cast(),
                    c"EXAMPLE.COM".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_RIGHT_PARENT);

            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c".".as_ptr().cast(),
                    c"example.com".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_LEFT_PARENT);

            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"myexample.com".as_ptr().cast(),
                    c"example.com".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_NOT_EQUAL);

            // Non-RFC underscore name is accepted (DNS_ERROR_NON_RFC_NAME).
            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"_tcp.example.com".as_ptr().cast(),
                    c"example.com".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_RIGHT_PARENT);

            // UTF-8 negative paths return ERROR_INVALID_DATA (13).
            write_unaligned(out_ptr, 0x77);
            assert_eq!(
                DnsRelationalCompare_UTF8(std::ptr::null(), c"a.com".as_ptr().cast(), 0, out_ptr),
                ERROR_INVALID_DATA as LONG
            );
            assert_eq!(read_unaligned(out_ptr), 0x77);
            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"a.com".as_ptr().cast(),
                    c"a.com".as_ptr().cast(),
                    0,
                    null_mut(),
                ),
                ERROR_INVALID_DATA as LONG
            );
            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"bad..name".as_ptr().cast(),
                    c"example.com".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_INVALID_DATA as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_INVALID);
            assert_eq!(
                DnsRelationalCompare_UTF8(
                    c"bad name".as_ptr().cast(),
                    c"example.com".as_ptr().cast(),
                    0,
                    out_ptr,
                ),
                ERROR_INVALID_DATA as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_INVALID);
            assert_eq!(raw_out[0], 0xEE);
            assert_eq!(raw_out[5], 0xEE);

            // Wide relational compare: positive + optional NULL status + ERROR_INVALID_NAME (123).
            let w_ex = to_wide_z("example.com");
            let w_sub = to_wide_z("SUB.EXAMPLE.COM.");
            let w_bad = to_wide_z("bad..name");

            assert_eq!(
                DnsRelationalCompare_W(w_ex.as_ptr(), w_sub.as_ptr(), 0, out_ptr),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_LEFT_PARENT);

            assert_eq!(
                DnsRelationalCompare_W(w_sub.as_ptr(), w_ex.as_ptr(), 0, null_mut()),
                ERROR_SUCCESS as LONG
            );

            assert_eq!(
                DnsRelationalCompare_W(std::ptr::null(), w_ex.as_ptr(), 0, out_ptr),
                ERROR_INVALID_NAME as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_INVALID);

            assert_eq!(
                DnsRelationalCompare_W(w_bad.as_ptr(), w_ex.as_ptr(), 0, out_ptr),
                ERROR_INVALID_NAME as LONG
            );
            assert_eq!(read_unaligned(out_ptr), DNS_NAME_COMPARE_INVALID);

            assert_eq!(
                DnsRelationalCompare_W(w_bad.as_ptr(), w_ex.as_ptr(), 0, null_mut()),
                ERROR_INVALID_NAME as LONG
            );
            assert_eq!(
                DnsRelationalCompare_W(w_ex.as_ptr(), w_sub.as_ptr(), 0, 0x1000usize as *mut DWORD),
                ERROR_INVALID_PARAMETER as LONG
            );
        }
    }

    #[test]
    fn check_name_collision_local_a_cname_and_validation() {
        unsafe {
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);
            let sentinel = 0x2468_ACE0u32;
            set_last_error(sentinel);

            // Parameter & name validation errors.
            assert_eq!(
                DnsCheckNameCollision_A(std::ptr::null(), 0),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsCheckNameCollision_UTF8(std::ptr::null(), 0),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsCheckNameCollision_W(std::ptr::null(), 0),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsCheckNameCollision_UTF8(0x1000usize as LPCSTR, 0),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsCheckNameCollision_A(c"bad..names107.invalid".as_ptr().cast(), 0),
                ERROR_INVALID_NAME as LONG
            );
            let bad_char_w = to_wide_z("bad?.names107.invalid");
            assert_eq!(
                DnsCheckNameCollision_W(bad_char_w.as_ptr(), 0),
                DNS_ERROR_INVALID_NAME_CHAR
            );

            // Unregistered name -> no collision across A / UTF8 / W.
            let free_w = to_wide_z("free.names107.invalid");
            assert_eq!(
                DnsCheckNameCollision_A(c"free.names107.invalid".as_ptr().cast(), 0),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsCheckNameCollision_UTF8(c"free.names107.invalid".as_ptr().cast(), 1),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsCheckNameCollision_W(free_w.as_ptr(), 2),
                ERROR_SUCCESS as LONG
            );

            // Foreign local A record -> collides for fOptions 0, 1, and 2.
            let local_ips = collect_local_adapter_ips();
            let foreign_ip = [
                ip_nbo(192, 0, 2, 77),
                ip_nbo(198, 51, 100, 77),
                ip_nbo(203, 0, 113, 77),
            ]
            .into_iter()
            .find(|ip| !local_ips.contains(ip))
            .unwrap_or(ip_nbo(192, 0, 2, 77));

            let foreign_name = b"foreign.names107.invalid\0";
            let mut foreign_rec = build_a_record_buf(foreign_name, foreign_ip);
            assert_eq!(
                DnsReplaceRecordSet_A(
                    foreign_rec.as_mut_ptr().cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            let foreign_w = to_wide_z("FOREIGN.NAMES107.INVALID.");
            assert_eq!(
                DnsCheckNameCollision_A(foreign_name.as_ptr(), 0),
                DNS_ERROR_RCODE_YXRRSET
            );
            assert_eq!(
                DnsCheckNameCollision_UTF8(foreign_name.as_ptr(), 1),
                DNS_ERROR_RCODE_YXRRSET
            );
            assert_eq!(
                DnsCheckNameCollision_W(foreign_w.as_ptr(), 2),
                DNS_ERROR_RCODE_YXRRSET
            );

            // Local CNAME record -> collides even with fOptions == 1.
            let cname_owner = b"alias.names107.invalid\0";
            let cname_target = b"target.names107.invalid\0";
            let mut cname_rec = build_cname_record_buf(cname_owner, cname_target);
            assert_eq!(
                DnsReplaceRecordSet_A(
                    cname_rec.as_mut_ptr().cast(),
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(
                DnsCheckNameCollision_UTF8(cname_owner.as_ptr(), 1),
                DNS_ERROR_RCODE_YXRRSET
            );

            // Self-owned local A record matching DnsGetIpAddressInfoList ->
            // collides for fOptions == 0 / 2, succeeds for fOptions == 1.
            if let Some(&self_ip) = local_ips.first() {
                let self_name = b"self.names107.invalid\0";
                let mut self_rec = build_a_record_buf(self_name, self_ip);
                assert_eq!(
                    DnsReplaceRecordSet_A(
                        self_rec.as_mut_ptr().cast(),
                        0,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    ),
                    ERROR_SUCCESS as LONG
                );
                let self_w = to_wide_z("SELF.NAMES107.INVALID.");
                assert_eq!(
                    DnsCheckNameCollision_A(self_name.as_ptr(), 0),
                    DNS_ERROR_RCODE_YXRRSET
                );
                assert_eq!(
                    DnsCheckNameCollision_UTF8(self_name.as_ptr(), 1),
                    ERROR_SUCCESS as LONG
                );
                assert_eq!(
                    DnsCheckNameCollision_W(self_w.as_ptr(), 1),
                    ERROR_SUCCESS as LONG
                );
                assert_eq!(
                    DnsCheckNameCollision_UTF8(self_name.as_ptr(), 2),
                    DNS_ERROR_RCODE_YXRRSET
                );
            }

            assert_eq!(last_error(), sentinel);
            assert_eq!(DnsRemoveRegistrations(), ERROR_SUCCESS as LONG);
        }
    }
}
