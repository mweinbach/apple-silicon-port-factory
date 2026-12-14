//! Offline DNS record metadata, status/RCODE conversion, reverse-IP formatting,
//! relational name comparison, and charset copy helpers for `dnsapi.dll`.
//!
//! Contracts cross-referenced against:
//! - Windows SDK / mingw-w64 `windns.h`, `winerror.h`, and `lib32/dnsapi.def`
//! - RFC 1035 (DNS RR types, mailbox types, RCODEs, `in-addr.arpa`),
//!   RFC 1183 (ISDN/X25 text counts), RFC 2136 / RFC 2845 (extended RCODEs),
//!   and RFC 3597 (`TYPE<n>` mnemonics)
//! - ReactOS `sdk/lib/dnslib/string.c` (`Dns_StringCopy` 6-arg contract)
//!
//! All helpers are strictly offline and guest-local: no real network queries,
//! host reconnaissance, dynamic DNS updates, or resolver configuration writes.

use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::teb::set_last_error;
use std::ffi::CStr;

// Additional DNS_TYPE_* constants from windns.h not defined in parent module.
const DNS_TYPE_NSAP: WORD = 0x0016;
const DNS_TYPE_NSAPPTR: WORD = 0x0017;
const DNS_TYPE_PX: WORD = 0x001a;
const DNS_TYPE_GPOS: WORD = 0x001b;
const DNS_TYPE_EID: WORD = 0x001f;
const DNS_TYPE_NIMLOC: WORD = 0x0020;
const DNS_TYPE_NAPTR: WORD = 0x0023;
const DNS_TYPE_KX: WORD = 0x0024;
const DNS_TYPE_CERT: WORD = 0x0025;
const DNS_TYPE_A6: WORD = 0x0026;
const DNS_TYPE_DNAME: WORD = 0x0027;
const DNS_TYPE_SINK: WORD = 0x0028;
const DNS_TYPE_DS: WORD = 0x002b;
const DNS_TYPE_RRSIG: WORD = 0x002e;
const DNS_TYPE_NSEC: WORD = 0x002f;
const DNS_TYPE_DNSKEY: WORD = 0x0030;
const DNS_TYPE_DHCID: WORD = 0x0031;
const DNS_TYPE_NSEC3: WORD = 0x0032;
const DNS_TYPE_NSEC3PARAM: WORD = 0x0033;
const DNS_TYPE_TLSA: WORD = 0x0034;
const DNS_TYPE_UINFO: WORD = 0x0064;
const DNS_TYPE_UID: WORD = 0x0065;
const DNS_TYPE_GID: WORD = 0x0066;
const DNS_TYPE_UNSPEC: WORD = 0x0067;
const DNS_TYPE_ADDRS: WORD = 0x00f8;
const DNS_TYPE_IXFR: WORD = 0x00fb;
const DNS_TYPE_AXFR: WORD = 0x00fc;
const DNS_TYPE_MAILB: WORD = 0x00fd;
const DNS_TYPE_MAILA: WORD = 0x00fe;

// Extended DNS RCODE status values from winerror.h.
const DNS_ERROR_RCODE_BADSIG: LONG = 9016;
const DNS_ERROR_RCODE_BADKEY: LONG = 9017;
const DNS_ERROR_RCODE_BADTIME: LONG = 9018;

// DNS_NAME_COMPARE_STATUS values.
const DNS_NAME_COMPARE_NOT_EQUAL: DWORD = 0;
const DNS_NAME_COMPARE_EQUAL: DWORD = 1;
const DNS_NAME_COMPARE_LEFT_PARENT: DWORD = 2;
const DNS_NAME_COMPARE_RIGHT_PARENT: DWORD = 3;
const DNS_NAME_COMPARE_INVALID: DWORD = 4;

const MAX_TYPE_NAME_LEN: usize = 64;

const RECORD_TYPE_TABLE: &[(WORD, &CStr, bool)] = &[
    (DNS_TYPE_A, c"A", true),
    (DNS_TYPE_NS, c"NS", true),
    (DNS_TYPE_MD, c"MD", true),
    (DNS_TYPE_MF, c"MF", true),
    (DNS_TYPE_CNAME, c"CNAME", true),
    (DNS_TYPE_SOA, c"SOA", true),
    (DNS_TYPE_MB, c"MB", true),
    (DNS_TYPE_MG, c"MG", true),
    (DNS_TYPE_MR, c"MR", true),
    (DNS_TYPE_NULL, c"NULL", true),
    (DNS_TYPE_WKS, c"WKS", true),
    (DNS_TYPE_PTR, c"PTR", true),
    (DNS_TYPE_HINFO, c"HINFO", true),
    (DNS_TYPE_MINFO, c"MINFO", true),
    (DNS_TYPE_MX, c"MX", true),
    (DNS_TYPE_TEXT, c"TXT", true),
    (DNS_TYPE_RP, c"RP", true),
    (DNS_TYPE_AFSDB, c"AFSDB", true),
    (DNS_TYPE_X25, c"X25", true),
    (DNS_TYPE_ISDN, c"ISDN", true),
    (DNS_TYPE_RT, c"RT", true),
    (DNS_TYPE_NSAP, c"NSAP", true),
    (DNS_TYPE_NSAPPTR, c"NSAPPTR", true),
    (DNS_TYPE_SIG, c"SIG", true),
    (DNS_TYPE_KEY, c"KEY", true),
    (DNS_TYPE_PX, c"PX", true),
    (DNS_TYPE_GPOS, c"GPOS", true),
    (DNS_TYPE_AAAA, c"AAAA", true),
    (DNS_TYPE_LOC, c"LOC", true),
    (DNS_TYPE_NXT, c"NXT", true),
    (DNS_TYPE_EID, c"EID", true),
    (DNS_TYPE_NIMLOC, c"NIMLOC", true),
    (DNS_TYPE_SRV, c"SRV", true),
    (DNS_TYPE_ATMA, c"ATMA", true),
    (DNS_TYPE_NAPTR, c"NAPTR", true),
    (DNS_TYPE_KX, c"KX", true),
    (DNS_TYPE_CERT, c"CERT", true),
    (DNS_TYPE_A6, c"A6", true),
    (DNS_TYPE_DNAME, c"DNAME", true),
    (DNS_TYPE_SINK, c"SINK", true),
    (DNS_TYPE_OPT, c"OPT", false),
    (DNS_TYPE_DS, c"DS", true),
    (DNS_TYPE_RRSIG, c"RRSIG", true),
    (DNS_TYPE_NSEC, c"NSEC", true),
    (DNS_TYPE_DNSKEY, c"DNSKEY", true),
    (DNS_TYPE_DHCID, c"DHCID", true),
    (DNS_TYPE_NSEC3, c"NSEC3", true),
    (DNS_TYPE_NSEC3PARAM, c"NSEC3PARAM", true),
    (DNS_TYPE_TLSA, c"TLSA", true),
    (DNS_TYPE_UINFO, c"UINFO", true),
    (DNS_TYPE_UID, c"UID", true),
    (DNS_TYPE_GID, c"GID", true),
    (DNS_TYPE_UNSPEC, c"UNSPEC", true),
    (DNS_TYPE_ADDRS, c"ADDRS", false),
    (DNS_TYPE_TKEY, c"TKEY", false),
    (DNS_TYPE_TSIG, c"TSIG", false),
    (DNS_TYPE_IXFR, c"IXFR", false),
    (DNS_TYPE_AXFR, c"AXFR", false),
    (DNS_TYPE_MAILB, c"MAILB", false),
    (DNS_TYPE_MAILA, c"MAILA", false),
    (DNS_TYPE_ANY, c"ALL", false),
    (DNS_TYPE_WINS, c"WINS", true),
    (DNS_TYPE_WINSR, c"WINSR", true),
];

// ---------------------------------------------------------------------------
// Record allocation
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsAllocateRecord(w_buffer_length: WORD) -> *mut u8 {
    let size = (DNS_RECORD_HEADER_SIZE + w_buffer_length as usize).max(DNS_RECORD_MIN_SIZE);
    let rec = zone137::allocate_record(size);
    if rec.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }
    wr_hdr(
        rec,
        DnsRecordHeader {
            p_next: std::ptr::null_mut(),
            p_name: std::ptr::null_mut(),
            w_type: DNS_TYPE_ZERO,
            w_data_length: w_buffer_length,
            flags: 0,
            dw_ttl: 0,
            dw_reserved: 0,
        },
    );
    rec
}

// ---------------------------------------------------------------------------
// RCODE / status helpers
// ---------------------------------------------------------------------------

pub extern "win64" fn DnsMapRcodeToStatus(rcode: u8) -> LONG {
    match rcode {
        0 => ERROR_SUCCESS as LONG,
        1 => DNS_ERROR_RCODE_FORMAT_ERROR,
        2 => DNS_ERROR_RCODE_SERVER_FAILURE,
        3 => DNS_ERROR_RCODE_NAME_ERROR,
        4 => DNS_ERROR_RCODE_NOT_IMPLEMENTED,
        5 => DNS_ERROR_RCODE_REFUSED,
        6 => DNS_ERROR_RCODE_YXDOMAIN,
        7 => DNS_ERROR_RCODE_YXRRSET,
        8 => DNS_ERROR_RCODE_NXRRSET,
        9 => DNS_ERROR_RCODE_NOTAUTH,
        10 => DNS_ERROR_RCODE_NOTZONE,
        16 => DNS_ERROR_RCODE_BADSIG,
        17 => DNS_ERROR_RCODE_BADKEY,
        18 => DNS_ERROR_RCODE_BADTIME,
        _ => DNS_ERROR_RCODE,
    }
}

pub extern "win64" fn DnsIsStatusRcode(status: LONG) -> DWORD {
    match status {
        9001..=9010 | 9016..=9018 => (status - 9000) as DWORD,
        _ => 0,
    }
}

pub extern "win64" fn DnsStatusString(status: LONG) -> LPCSTR {
    let s: &'static CStr = match status {
        0 => c"ERROR_SUCCESS",
        8 => c"ERROR_NOT_ENOUGH_MEMORY",
        14 => c"ERROR_OUTOFMEMORY",
        87 => c"ERROR_INVALID_PARAMETER",
        123 => c"ERROR_INVALID_NAME",
        234 => c"ERROR_MORE_DATA",
        9001 => c"DNS_ERROR_RCODE_FORMAT_ERROR",
        9002 => c"DNS_ERROR_RCODE_SERVER_FAILURE",
        9003 => c"DNS_ERROR_RCODE_NAME_ERROR",
        9004 => c"DNS_ERROR_RCODE_NOT_IMPLEMENTED",
        9005 => c"DNS_ERROR_RCODE_REFUSED",
        9006 => c"DNS_ERROR_RCODE_YXDOMAIN",
        9007 => c"DNS_ERROR_RCODE_YXRRSET",
        9008 => c"DNS_ERROR_RCODE_NXRRSET",
        9009 => c"DNS_ERROR_RCODE_NOTAUTH",
        9010 => c"DNS_ERROR_RCODE_NOTZONE",
        9016 => c"DNS_ERROR_RCODE_BADSIG",
        9017 => c"DNS_ERROR_RCODE_BADKEY",
        9018 => c"DNS_ERROR_RCODE_BADTIME",
        9501 => c"DNS_INFO_NO_RECORDS",
        9502 => c"DNS_ERROR_BAD_PACKET",
        9503 => c"DNS_ERROR_NO_PACKET",
        9504 => c"DNS_ERROR_RCODE",
        9505 => c"DNS_ERROR_UNSECURE_PACKET",
        9551 => c"DNS_ERROR_INVALID_TYPE",
        9552 => c"DNS_ERROR_INVALID_IP_ADDRESS",
        9553 => c"DNS_ERROR_INVALID_PROPERTY",
        9554 => c"DNS_ERROR_TRY_AGAIN_LATER",
        9555 => c"DNS_ERROR_NOT_UNIQUE",
        9556 => c"DNS_ERROR_NON_RFC_NAME",
        9557 => c"DNS_STATUS_FQDN",
        9558 => c"DNS_STATUS_DOTTED_NAME",
        9559 => c"DNS_STATUS_SINGLE_PART_NAME",
        9560 => c"DNS_ERROR_INVALID_NAME_CHAR",
        9561 => c"DNS_ERROR_NUMERIC_NAME",
        9701 => c"DNS_ERROR_RECORD_DOES_NOT_EXIST",
        9702 => c"DNS_ERROR_RECORD_FORMAT",
        9703 => c"DNS_ERROR_NODE_CREATION_FAILED",
        9704 => c"DNS_ERROR_UNKNOWN_RECORD_TYPE",
        9705 => c"DNS_ERROR_RECORD_TIMED_OUT",
        9706 => c"DNS_ERROR_NAME_NOT_IN_ZONE",
        9707 => c"DNS_ERROR_CNAME_LOOP",
        9708 => c"DNS_ERROR_NODE_IS_CNAME",
        9709 => c"DNS_ERROR_CNAME_COLLISION",
        9710 => c"DNS_ERROR_RECORD_ONLY_AT_ZONE_ROOT",
        9711 => c"DNS_ERROR_RECORD_ALREADY_EXISTS",
        9712 => c"DNS_ERROR_SECONDARY_DATA",
        9713 => c"DNS_ERROR_NO_CREATE_CACHE_DATA",
        9714 => c"DNS_ERROR_NAME_DOES_NOT_EXIST",
        9852 => c"DNS_ERROR_NO_DNS_SERVERS",
        _ => c"DNS_STATUS_UNKNOWN",
    };
    s.as_ptr().cast::<u8>()
}

// ---------------------------------------------------------------------------
// Record type predicates and mnemonic tables
// ---------------------------------------------------------------------------

pub extern "win64" fn DnsIsAMailboxType(w_type: WORD) -> BOOL {
    matches!(
        w_type,
        DNS_TYPE_MD | DNS_TYPE_MF | DNS_TYPE_MB | DNS_TYPE_MG | DNS_TYPE_MR
    ) as BOOL
}

pub extern "win64" fn DnsIsStringCountValidForTextType(w_type: WORD, string_count: WORD) -> BOOL {
    match w_type {
        DNS_TYPE_TEXT => (string_count >= 1) as BOOL,
        DNS_TYPE_HINFO => (string_count == 2) as BOOL,
        DNS_TYPE_ISDN => matches!(string_count, 1 | 2) as BOOL,
        DNS_TYPE_X25 => (string_count == 1) as BOOL,
        _ => FALSE,
    }
}

pub extern "win64" fn DnsRecordStringForType(w_type: WORD) -> LPCSTR {
    for &(ty, name, _) in RECORD_TYPE_TABLE {
        if ty == w_type {
            return name.as_ptr().cast::<u8>();
        }
    }
    std::ptr::null()
}

pub extern "win64" fn DnsRecordStringForWritableType(w_type: WORD) -> LPCSTR {
    for &(ty, name, writable) in RECORD_TYPE_TABLE {
        if ty == w_type {
            return if writable {
                name.as_ptr().cast::<u8>()
            } else {
                std::ptr::null()
            };
        }
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn DnsRecordTypeForName(psz_name: LPCSTR, cch_name_length: i32) -> WORD {
    if psz_name.is_null() || cch_name_length < 0 {
        return DNS_TYPE_ZERO;
    }
    let raw = if cch_name_length == 0 {
        let Ok(bytes) = read_terminated_bytes::<1>(psz_name as usize, MAX_TYPE_NAME_LEN) else {
            return DNS_TYPE_ZERO;
        };
        bytes
    } else {
        let len = cch_name_length as usize;
        if len > MAX_TYPE_NAME_LEN || inaccessible(psz_name as usize, len, false).is_some() {
            return DNS_TYPE_ZERO;
        }
        let mut buf = Vec::with_capacity(len);
        for i in 0..len {
            let b = std::ptr::read_unaligned(psz_name.add(i));
            if b == 0 {
                break;
            }
            buf.push(b);
        }
        buf
    };
    let Ok(name) = std::str::from_utf8(&raw) else {
        return DNS_TYPE_ZERO;
    };
    if name.is_empty() {
        return DNS_TYPE_ZERO;
    }
    for &(ty, entry, _) in RECORD_TYPE_TABLE {
        if entry.to_str().is_ok_and(|s| s.eq_ignore_ascii_case(name)) {
            return ty;
        }
    }
    if name.eq_ignore_ascii_case("TEXT") {
        return DNS_TYPE_TEXT;
    }
    if name.eq_ignore_ascii_case("NBSTAT") {
        return DNS_TYPE_WINSR;
    }
    if name.eq_ignore_ascii_case("ANY") {
        return DNS_TYPE_ANY;
    }
    // RFC 3597 generic RR type mnemonic: TYPE<1..65535>
    if name.is_ascii() && name.len() > 4 && name[..4].eq_ignore_ascii_case("TYPE") {
        let digits = &name[4..];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(v) = digits.parse::<u16>() {
                if v != 0 {
                    return v;
                }
            }
        }
    }
    DNS_TYPE_ZERO
}

// ---------------------------------------------------------------------------
// IPv4 reverse lookup name formatting (RFC 1035 §3.5)
// ---------------------------------------------------------------------------

fn format_ipv4_reverse_name(ip4_addr: DWORD) -> String {
    let [a, b, c, d] = ip4_addr.to_ne_bytes();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa.")
}

pub unsafe extern "win64" fn DnsWriteReverseNameStringForIpAddress(
    p_buffer: *mut u8,
    ip4_addr: DWORD,
) -> *mut u8 {
    let text = format_ipv4_reverse_name(ip4_addr);
    let raw = text.as_bytes();
    if p_buffer.is_null() || inaccessible(p_buffer as usize, raw.len() + 1, true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(raw.as_ptr(), p_buffer, raw.len());
    let term = p_buffer.add(raw.len());
    std::ptr::write_unaligned(term, 0u8);
    term
}

pub unsafe extern "win64" fn DnsCreateReverseNameStringForIpAddress(ip4_addr: DWORD) -> *mut u8 {
    let text = format_ipv4_reverse_name(ip4_addr);
    let p = alloc_str_charset(&text, DNS_CHARSET_ANSI);
    if p.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    p
}

// ---------------------------------------------------------------------------
// Extended hierarchical DNS name comparison (DnsNameCompareEx_*)
// ---------------------------------------------------------------------------

fn parse_dns_labels_u16(units: &[u16]) -> Option<Vec<Vec<u16>>> {
    if units.is_empty() || units.len() > DNS_MAX_NAME_LENGTH {
        return None;
    }
    if units.contains(&0) {
        return None;
    }
    let trimmed = if units.last() == Some(&(b'.' as u16)) {
        &units[..units.len() - 1]
    } else {
        units
    };
    // Root domain "."
    if trimmed.is_empty() {
        return Some(Vec::new());
    }
    let mut labels = Vec::new();
    for part in trimmed.split(|&c| c == b'.' as u16) {
        if part.is_empty() || part.len() > 63 {
            return None;
        }
        labels.push(part.iter().map(|&c| crate::strings::wupper(c)).collect());
    }
    Some(labels)
}

fn compare_dns_labels(left: &[Vec<u16>], right: &[Vec<u16>]) -> DWORD {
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

unsafe fn compare_ex_narrow(left: LPCSTR, right: LPCSTR) -> DWORD {
    if left.is_null() || right.is_null() {
        return DNS_NAME_COMPARE_INVALID;
    }
    let Ok(s1) = crate::kernel32::memory::read_terminated_text(
        left as usize,
        false,
        3 * DNS_MAX_NAME_LENGTH + 1,
    ) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    let Ok(s2) = crate::kernel32::memory::read_terminated_text(
        right as usize,
        false,
        3 * DNS_MAX_NAME_LENGTH + 1,
    ) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    let u1: Vec<u16> = s1.encode_utf16().collect();
    let u2: Vec<u16> = s2.encode_utf16().collect();
    let (Some(l1), Some(l2)) = (parse_dns_labels_u16(&u1), parse_dns_labels_u16(&u2)) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    compare_dns_labels(&l1, &l2)
}

pub unsafe extern "win64" fn DnsNameCompareEx_A(
    left: LPCSTR,
    right: LPCSTR,
    _reserved: DWORD,
) -> DWORD {
    compare_ex_narrow(left, right)
}

pub unsafe extern "win64" fn DnsNameCompareEx_UTF8(
    left: LPCSTR,
    right: LPCSTR,
    _reserved: DWORD,
) -> DWORD {
    compare_ex_narrow(left, right)
}

pub unsafe extern "win64" fn DnsNameCompareEx_W(
    left: LPCWSTR,
    right: LPCWSTR,
    _reserved: DWORD,
) -> DWORD {
    if left.is_null() || right.is_null() {
        return DNS_NAME_COMPARE_INVALID;
    }
    let Some(b1) = wide_name_bytes(left, DNS_MAX_NAME_LENGTH + 1) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    let Some(b2) = wide_name_bytes(right, DNS_MAX_NAME_LENGTH + 1) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    let u1: Vec<u16> = wide_name_units(&b1).collect();
    let u2: Vec<u16> = wide_name_units(&b2).collect();
    let (Some(l1), Some(l2)) = (parse_dns_labels_u16(&u1), parse_dns_labels_u16(&u2)) else {
        return DNS_NAME_COMPARE_INVALID;
    };
    compare_dns_labels(&l1, &l2)
}

// ---------------------------------------------------------------------------
// Charset string and DNS name copy / sizing / allocation helpers
// ---------------------------------------------------------------------------

unsafe fn read_charset_input(
    src: *const u8,
    cch: DWORD,
    charset_in: u32,
) -> Result<String, DWORD> {
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    match charset_in {
        DNS_CHARSET_UNICODE => {
            if cch == 0 {
                let bytes = read_terminated_bytes::<2>(src as usize, DEFAULT_MAX_STR_LEN)
                    .map_err(|_| ERROR_INVALID_PARAMETER)?;
                let units: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                    .collect();
                Ok(String::from_utf16_lossy(&units))
            } else {
                let count = (cch as usize).min(DEFAULT_MAX_STR_LEN);
                let byte_len = count.checked_mul(2).ok_or(ERROR_INVALID_PARAMETER)?;
                if inaccessible(src as usize, byte_len, false).is_some() {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let mut units = Vec::with_capacity(count);
                let wptr = src.cast::<u16>();
                for i in 0..count {
                    let u = std::ptr::read_unaligned(wptr.add(i));
                    if u == 0 {
                        break;
                    }
                    units.push(u);
                }
                Ok(String::from_utf16_lossy(&units))
            }
        }
        DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI => {
            if cch == 0 {
                let bytes = read_terminated_bytes::<1>(src as usize, DEFAULT_MAX_STR_LEN)
                    .map_err(|_| ERROR_INVALID_PARAMETER)?;
                Ok(String::from_utf8_lossy(&bytes).into_owned())
            } else {
                let count = (cch as usize).min(DEFAULT_MAX_STR_LEN);
                if inaccessible(src as usize, count, false).is_some() {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let mut bytes = Vec::with_capacity(count);
                for i in 0..count {
                    let b = std::ptr::read_unaligned(src.add(i));
                    if b == 0 {
                        break;
                    }
                    bytes.push(b);
                }
                Ok(String::from_utf8_lossy(&bytes).into_owned())
            }
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

fn encode_charset_output(text: &str, charset_out: u32) -> Result<Vec<u8>, DWORD> {
    match charset_out {
        DNS_CHARSET_UNICODE => {
            let mut out = Vec::with_capacity((text.len() + 1) * 2);
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes());
            Ok(out)
        }
        DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI => {
            let mut out = Vec::with_capacity(text.len() + 1);
            out.extend_from_slice(text.as_bytes());
            out.push(0);
            Ok(out)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

unsafe fn convert_charset_bytes(
    src: *const u8,
    cch: DWORD,
    charset_in: u32,
    charset_out: u32,
) -> Result<Vec<u8>, DWORD> {
    let text = read_charset_input(src, cch, charset_in)?;
    encode_charset_output(&text, charset_out)
}

pub unsafe extern "win64" fn DnsGetBufferLengthForStringCopy(
    pch_string: *const u8,
    cch_string: DWORD,
    charset_in: u32,
    charset_out: u32,
) -> DWORD {
    match convert_charset_bytes(pch_string, cch_string, charset_in, charset_out) {
        Ok(bytes) => bytes.len() as DWORD,
        Err(err_code) => {
            set_last_error(err_code);
            0
        }
    }
}

pub unsafe extern "win64" fn DnsCopyStringEx(
    p_buffer: *mut u8,
    pch_string: *const u8,
    cch_string: DWORD,
    charset_in: u32,
    charset_out: u32,
) -> DWORD {
    let bytes = match convert_charset_bytes(pch_string, cch_string, charset_in, charset_out) {
        Ok(b) => b,
        Err(err_code) => {
            set_last_error(err_code);
            return 0;
        }
    };
    if p_buffer.is_null() || inaccessible(p_buffer as usize, bytes.len(), true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_buffer, bytes.len());
    bytes.len() as DWORD
}

pub unsafe extern "win64" fn DnsStringCopyAllocateEx(
    p_string: *const u8,
    cch_string: DWORD,
    charset_in: u32,
    charset_out: u32,
) -> *mut u8 {
    let bytes = match convert_charset_bytes(p_string, cch_string, charset_in, charset_out) {
        Ok(b) => b,
        Err(err_code) => {
            set_last_error(err_code);
            return std::ptr::null_mut();
        }
    };
    let dst = crate::heap::alloc(bytes.len(), false).cast::<u8>();
    if dst.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    dst
}

pub unsafe extern "win64" fn DnsCreateStringCopy(
    pch_string: *const u8,
    cch_string: DWORD,
) -> *mut u8 {
    DnsStringCopyAllocateEx(pch_string, cch_string, DNS_CHARSET_ANSI, DNS_CHARSET_ANSI)
}

pub unsafe extern "win64" fn DnsNameCopy(
    p_buffer: *mut u8,
    pdw_buf_length: *mut DWORD,
    pch_string: *const u8,
    cch_string: DWORD,
    charset_in: u32,
    charset_out: u32,
) -> DWORD {
    if pdw_buf_length.is_null() || inaccessible(pdw_buf_length as usize, 4, true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let bytes = match convert_charset_bytes(pch_string, cch_string, charset_in, charset_out) {
        Ok(b) => b,
        Err(err_code) => {
            set_last_error(err_code);
            return 0;
        }
    };
    let needed = bytes.len() as DWORD;
    let avail = std::ptr::read_unaligned(pdw_buf_length);
    std::ptr::write_unaligned(pdw_buf_length, needed);
    if p_buffer.is_null() || avail < needed {
        set_last_error(ERROR_MORE_DATA);
        return 0;
    }
    if inaccessible(p_buffer as usize, bytes.len(), true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_buffer, bytes.len());
    needed
}

pub unsafe extern "win64" fn DnsNameCopyAllocate(
    pch_string: *const u8,
    cch_string: DWORD,
    charset_in: u32,
    charset_out: u32,
) -> *mut u8 {
    DnsStringCopyAllocateEx(pch_string, cch_string, charset_in, charset_out)
}

pub unsafe extern "win64" fn DnsCreateStandardDnsNameCopy(
    pch_name: *const u8,
    cch_name: DWORD,
    _dw_flag: DWORD,
) -> *mut u8 {
    let text = match read_charset_input(pch_name, cch_name, DNS_CHARSET_UTF8) {
        Ok(s) => s,
        Err(err_code) => {
            set_last_error(err_code);
            return std::ptr::null_mut();
        }
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    if parse_dns_labels_u16(&units).is_none() {
        set_last_error(ERROR_INVALID_NAME);
        return std::ptr::null_mut();
    }
    let canonical = text.to_ascii_lowercase();
    let dst = alloc_str_charset(&canonical, DNS_CHARSET_UTF8);
    if dst.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_record_and_rcode_status_roundtrip() {
        unsafe {
            let rec = DnsAllocateRecord(16);
            assert!(!rec.is_null());
            let hdr = rd_hdr(rec);
            assert_eq!(hdr.w_type, DNS_TYPE_ZERO);
            assert_eq!(hdr.w_data_length, 16);
            assert!(hdr.p_next.is_null());
            assert!(hdr.p_name.is_null());
            DnsFree(rec.cast(), DNS_FREE_FLAT);

            assert_eq!(DnsMapRcodeToStatus(0), 0);
            assert_eq!(DnsIsStatusRcode(0), 0);
            for rcode in [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 16, 17, 18] {
                let st = DnsMapRcodeToStatus(rcode);
                assert_eq!(st, 9000 + rcode as LONG);
                assert_eq!(DnsIsStatusRcode(st), rcode as DWORD);
                let name = CStr::from_ptr(DnsStatusString(st).cast()).to_str().unwrap();
                assert!(name.starts_with("DNS_ERROR_RCODE_"));
            }
            assert_eq!(DnsMapRcodeToStatus(15), DNS_ERROR_RCODE);
            assert_eq!(DnsIsStatusRcode(DNS_ERROR_RCODE), 0);
            assert_eq!(
                CStr::from_ptr(DnsStatusString(DNS_INFO_NO_RECORDS).cast())
                    .to_str()
                    .unwrap(),
                "DNS_INFO_NO_RECORDS"
            );
            assert_eq!(
                CStr::from_ptr(DnsStatusString(123456).cast())
                    .to_str()
                    .unwrap(),
                "DNS_STATUS_UNKNOWN"
            );
        }
    }

    #[test]
    fn type_tables_mailbox_and_text_count_predicates() {
        unsafe {
            assert_eq!(DnsIsAMailboxType(DNS_TYPE_MB), TRUE);
            assert_eq!(DnsIsAMailboxType(DNS_TYPE_MG), TRUE);
            assert_eq!(DnsIsAMailboxType(DNS_TYPE_MR), TRUE);
            assert_eq!(DnsIsAMailboxType(DNS_TYPE_MD), TRUE);
            assert_eq!(DnsIsAMailboxType(DNS_TYPE_MF), TRUE);
            assert_eq!(DnsIsAMailboxType(DNS_TYPE_A), FALSE);
            assert_eq!(DnsIsAMailboxType(DNS_TYPE_MX), FALSE);

            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_TEXT, 0), FALSE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_TEXT, 1), TRUE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_TEXT, 5), TRUE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_HINFO, 1), FALSE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_HINFO, 2), TRUE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_HINFO, 3), FALSE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_ISDN, 0), FALSE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_ISDN, 1), TRUE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_ISDN, 2), TRUE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_ISDN, 3), FALSE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_X25, 1), TRUE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_X25, 2), FALSE);
            assert_eq!(DnsIsStringCountValidForTextType(DNS_TYPE_A, 1), FALSE);

            assert_eq!(
                CStr::from_ptr(DnsRecordStringForType(DNS_TYPE_AAAA).cast())
                    .to_str()
                    .unwrap(),
                "AAAA"
            );
            assert_eq!(
                CStr::from_ptr(DnsRecordStringForType(DNS_TYPE_ANY).cast())
                    .to_str()
                    .unwrap(),
                "ALL"
            );
            assert!(DnsRecordStringForType(DNS_TYPE_ZERO).is_null());
            assert!(DnsRecordStringForWritableType(DNS_TYPE_ANY).is_null());
            assert!(DnsRecordStringForWritableType(DNS_TYPE_OPT).is_null());
            assert_eq!(
                CStr::from_ptr(DnsRecordStringForWritableType(DNS_TYPE_SRV).cast())
                    .to_str()
                    .unwrap(),
                "SRV"
            );

            assert_eq!(DnsRecordTypeForName(b"aaaa\0".as_ptr(), 0), DNS_TYPE_AAAA);
            assert_eq!(DnsRecordTypeForName(b"txtXXXX".as_ptr(), 3), DNS_TYPE_TEXT);
            assert_eq!(DnsRecordTypeForName(b"NBSTAT\0".as_ptr(), 0), DNS_TYPE_WINSR);
            assert_eq!(DnsRecordTypeForName(b"ANY\0".as_ptr(), 0), DNS_TYPE_ANY);
            assert_eq!(DnsRecordTypeForName(b"TYPE257\0".as_ptr(), 0), 257);
            assert_eq!(DnsRecordTypeForName(b"TYPE0\0".as_ptr(), 0), DNS_TYPE_ZERO);
            assert_eq!(DnsRecordTypeForName(std::ptr::null(), 0), DNS_TYPE_ZERO);
            assert_eq!(DnsRecordTypeForName(b"A\0".as_ptr(), -1), DNS_TYPE_ZERO);
        }
    }

    #[test]
    fn reverse_ipv4_and_hierarchical_name_compare() {
        unsafe {
            // 192.0.2.42 in network byte order -> 42.2.0.192.in-addr.arpa.
            let ip = u32::from_ne_bytes([192, 0, 2, 42]);
            let mut raw = [0x5au8; 64];
            let unaligned = raw.as_mut_ptr().add(1);
            let term = DnsWriteReverseNameStringForIpAddress(unaligned, ip);
            assert!(!term.is_null());
            assert_eq!(
                CStr::from_ptr(unaligned.cast()).to_str().unwrap(),
                "42.2.0.192.in-addr.arpa."
            );
            assert_eq!(term as usize - unaligned as usize, 24);
            assert_eq!(raw[0], 0x5a);
            assert!(DnsWriteReverseNameStringForIpAddress(std::ptr::null_mut(), ip).is_null());

            let heap_rev = DnsCreateReverseNameStringForIpAddress(ip);
            assert!(!heap_rev.is_null());
            assert_eq!(
                CStr::from_ptr(heap_rev.cast()).to_str().unwrap(),
                "42.2.0.192.in-addr.arpa."
            );
            DnsFree(heap_rev.cast(), DNS_FREE_FLAT);

            assert_eq!(
                DnsNameCompareEx_A(b"Example.COM.\0".as_ptr(), b"example.com\0".as_ptr(), 0),
                DNS_NAME_COMPARE_EQUAL
            );
            assert_eq!(
                DnsNameCompareEx_UTF8(b"example.com\0".as_ptr(), b"a.b.example.com.\0".as_ptr(), 0),
                DNS_NAME_COMPARE_LEFT_PARENT
            );
            assert_eq!(
                DnsNameCompareEx_UTF8(b"sub.example.com\0".as_ptr(), b"example.com\0".as_ptr(), 0),
                DNS_NAME_COMPARE_RIGHT_PARENT
            );
            assert_eq!(
                DnsNameCompareEx_A(b"a.example.com\0".as_ptr(), b"b.example.com\0".as_ptr(), 0),
                DNS_NAME_COMPARE_NOT_EQUAL
            );
            assert_eq!(
                DnsNameCompareEx_A(b"bad..name\0".as_ptr(), b"example.com\0".as_ptr(), 0),
                DNS_NAME_COMPARE_INVALID
            );
            assert_eq!(
                DnsNameCompareEx_A(std::ptr::null(), b"example.com\0".as_ptr(), 0),
                DNS_NAME_COMPARE_INVALID
            );

            let left_w: Vec<u16> = "EXAMPLE.TEST".encode_utf16().chain([0]).collect();
            let right_w: Vec<u16> = "node.example.test.".encode_utf16().chain([0]).collect();
            assert_eq!(
                DnsNameCompareEx_W(left_w.as_ptr(), right_w.as_ptr(), 0),
                DNS_NAME_COMPARE_LEFT_PARENT
            );
        }
    }

    #[test]
    fn charset_copy_name_copy_and_standard_name_helpers() {
        unsafe {
            let src_u8 = b"Host.Example.Test\0";
            let needed_w = DnsGetBufferLengthForStringCopy(
                src_u8.as_ptr(),
                0,
                DNS_CHARSET_UTF8,
                DNS_CHARSET_UNICODE,
            );
            assert_eq!(needed_w, (17 + 1) * 2);

            let mut raw = [0u8; 64];
            let unaligned_w = raw.as_mut_ptr().add(1);
            let written = DnsCopyStringEx(
                unaligned_w,
                src_u8.as_ptr(),
                0,
                DNS_CHARSET_UTF8,
                DNS_CHARSET_UNICODE,
            );
            assert_eq!(written, needed_w);

            // Convert back from unaligned UTF-16 via DnsNameCopy with unaligned length slot.
            let mut len_raw = [0u8; 6];
            let len_ptr = len_raw.as_mut_ptr().add(1).cast::<DWORD>();
            len_ptr.write_unaligned(4);
            let mut out_a = [0u8; 32];
            assert_eq!(
                DnsNameCopy(
                    out_a.as_mut_ptr(),
                    len_ptr,
                    unaligned_w,
                    0,
                    DNS_CHARSET_UNICODE,
                    DNS_CHARSET_UTF8,
                ),
                0
            );
            assert_eq!(len_ptr.read_unaligned(), 18);
            assert_eq!(
                DnsNameCopy(
                    out_a.as_mut_ptr(),
                    len_ptr,
                    unaligned_w,
                    0,
                    DNS_CHARSET_UNICODE,
                    DNS_CHARSET_UTF8,
                ),
                18
            );
            assert_eq!(
                CStr::from_ptr(out_a.as_ptr().cast()).to_str().unwrap(),
                "Host.Example.Test"
            );

            let dup = DnsCreateStringCopy(b"alpha-beta".as_ptr(), 5);
            assert!(!dup.is_null());
            assert_eq!(CStr::from_ptr(dup.cast()).to_str().unwrap(), "alpha");
            DnsFree(dup.cast(), DNS_FREE_FLAT);

            let alloc_w = DnsNameCopyAllocate(
                b"Svc.Local\0".as_ptr(),
                0,
                DNS_CHARSET_UTF8,
                DNS_CHARSET_UNICODE,
            );
            assert!(!alloc_w.is_null());
            assert_eq!(
                read_wide_z(alloc_w.cast::<u16>(), DEFAULT_MAX_STR_LEN),
                "Svc.Local"
            );
            DnsFree(alloc_w.cast(), DNS_FREE_FLAT);

            let std_copy = DnsCreateStandardDnsNameCopy(b"MIXED.Case.TEST.\0".as_ptr(), 0, 0);
            assert!(!std_copy.is_null());
            assert_eq!(
                CStr::from_ptr(std_copy.cast()).to_str().unwrap(),
                "mixed.case.test."
            );
            DnsFree(std_copy.cast(), DNS_FREE_FLAT);
            assert!(DnsCreateStandardDnsNameCopy(b"bad..name\0".as_ptr(), 0, 0).is_null());

            for name in [
                "DnsAllocateRecord",
                "DnsCopyStringEx",
                "DnsCreateReverseNameStringForIpAddress",
                "DnsCreateStandardDnsNameCopy",
                "DnsCreateStringCopy",
                "DnsGetBufferLengthForStringCopy",
                "DnsIsAMailboxType",
                "DnsIsStatusRcode",
                "DnsIsStringCountValidForTextType",
                "DnsMapRcodeToStatus",
                "DnsNameCompareEx_A",
                "DnsNameCompareEx_UTF8",
                "DnsNameCompareEx_W",
                "DnsNameCopy",
                "DnsNameCopyAllocate",
                "DnsRecordStringForType",
                "DnsRecordStringForWritableType",
                "DnsRecordTypeForName",
                "DnsStatusString",
                "DnsStringCopyAllocateEx",
                "DnsWriteReverseNameStringForIpAddress",
            ] {
                assert!(
                    crate::lookup("dnsapi.dll", name).is_some(),
                    "missing dnsapi export {name}"
                );
            }
        }
    }
}
