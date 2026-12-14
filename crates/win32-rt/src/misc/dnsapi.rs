// Ported from Wine 11.23 dlls/dnsapi/ (LGPL-2.1-or-later)
//! `dnsapi.dll`: Windows DNS Client API backed by POSIX `getaddrinfo`,
//! `/etc/hosts`, `/etc/resolv.conf`, Darwin `libresolv`, and an RFC 1035 wire
//! record parser/encoder with in-memory resolver caching.

use crate::strings::{
    read_ansi_z, read_wide_z, write_ansi_z, write_wide_z, DEFAULT_MAX_STR_LEN,
};
use crate::types::{err::*, BOOL, DWORD, FALSE, HANDLE, LONG, LPCSTR, LPCWSTR, LPVOID, LPWSTR, TRUE, WORD};
use std::collections::BTreeMap;
use std::ffi::{c_void, CString};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Mutex, OnceLock};

pub(super) mod wire;
mod local;
mod update115;
mod reg115;
mod zone137;
pub use zone137::{DnsApiHeapReset, DnsFindAuthoritativeZone, DnsNotifyResolver};
// @exports DnsApiHeapReset DnsFindAuthoritativeZone DnsNotifyResolver
pub use reg115::*;
// @exports DnsAsyncRegisterHostAddrs_A DnsAsyncRegisterHostAddrs_UTF8 DnsAsyncRegisterHostAddrs_W
// @exports DnsAsyncRegisterInit DnsAsyncRegisterTerm DnsDhcpSrvRegisterHostName_W
// @exports DnsDhcpSrvRegisterInit DnsDhcpSrvRegisterTerm DnsServiceNotificationDeregister_A
// @exports DnsServiceNotificationDeregister_UTF8 DnsServiceNotificationDeregister_W
// @exports DnsServiceNotificationRegister_A DnsServiceNotificationRegister_UTF8 DnsServiceNotificationRegister_W
pub use update115::*;
// @exports DnsAddRecordSet_A DnsAddRecordSet_UTF8 DnsAddRecordSet_W
// @exports DnsModifyRecordSet_A DnsModifyRecordSet_UTF8 DnsModifyRecordSet_W DnsUpdate
mod addr54;
mod legacy75;
mod dns98;
mod policy107;
mod names107;
pub use names107::*;
// @exports DnsCheckNameCollision_A DnsCheckNameCollision_UTF8 DnsCheckNameCollision_W
// @exports DnsRelationalCompare_UTF8 DnsRelationalCompare_W DnsWinsRecordFlagForString DnsWinsRecordFlagString
pub use policy107::*;
// @exports DnsDisableAdapterDomainNameRegistration DnsDisableDynamicRegistration
// @exports DnsEnableAdapterDomainNameRegistration DnsEnableDynamicRegistration
// @exports DnsGetMaxNumberOfAddressesToRegister DnsIsAdapterDomainNameRegistrationEnabled
// @exports DnsIsDynamicRegistrationEnabled DnsSetMaxNumberOfAddressesToRegister
pub use dns98::*;
// @exports DnsFreeAdapterInformation DnsFreeNetworkInformation DnsFreeSearchInformation
// @exports DnsGetDnsServerList DnsGetHostName_A DnsGetHostName_UTF8 DnsGetHostName_W
// @exports DnsGetIpAddressList DnsGetNetworkInformation DnsGetPrimaryDomainName_UTF8
// @exports DnsGetPrimaryDomainName_W DnsGetSearchInformation
// @exports DnsGetIpAddressInfoList
pub use legacy75::DnsGetIpAddressInfoList;
pub use addr54::*;
// @exports DnsGetDomainName DnsGetPrimaryDomainName_A DnsIpv6AddressToString DnsIpv6StringToAddress DnsRecordBuild_UTF8 DnsRecordBuild_W
mod offline;
mod retail;
// @exports DnsDowncaseDnsNameLabel DnsUnicodeToUtf8 DnsUtf8ToUnicode DnsValidateUtf8Byte
pub use retail::{DnsDowncaseDnsNameLabel, DnsUnicodeToUtf8, DnsUtf8ToUnicode, DnsValidateUtf8Byte};
// @exports DnsRemoveRegistrations DnsReplaceRecordSet_A DnsReplaceRecordSet_UTF8
// @exports DnsReplaceRecordSet_W DnsUpdateTest_A DnsUpdateTest_UTF8 DnsUpdateTest_W
pub use local::{
    DnsRemoveRegistrations, DnsReplaceRecordSet_A, DnsReplaceRecordSet_UTF8,
    DnsReplaceRecordSet_W, DnsUpdateTest_A, DnsUpdateTest_UTF8, DnsUpdateTest_W,
};
// @exports DnsAllocateRecord DnsCopyStringEx DnsCreateReverseNameStringForIpAddress
// @exports DnsCreateStandardDnsNameCopy DnsCreateStringCopy DnsGetBufferLengthForStringCopy
// @exports DnsIsAMailboxType DnsIsStatusRcode DnsIsStringCountValidForTextType
// @exports DnsMapRcodeToStatus DnsNameCompareEx_A DnsNameCompareEx_UTF8 DnsNameCompareEx_W
// @exports DnsNameCopy DnsNameCopyAllocate DnsRecordStringForType DnsRecordStringForWritableType
// @exports DnsRecordTypeForName DnsStatusString DnsStringCopyAllocateEx
// @exports DnsWriteReverseNameStringForIpAddress
pub use offline::{
    DnsAllocateRecord, DnsCopyStringEx, DnsCreateReverseNameStringForIpAddress,
    DnsCreateStandardDnsNameCopy, DnsCreateStringCopy, DnsGetBufferLengthForStringCopy,
    DnsIsAMailboxType, DnsIsStatusRcode, DnsIsStringCountValidForTextType, DnsMapRcodeToStatus,
    DnsNameCompareEx_A, DnsNameCompareEx_UTF8, DnsNameCompareEx_W, DnsNameCopy,
    DnsNameCopyAllocate, DnsRecordStringForType, DnsRecordStringForWritableType,
    DnsRecordTypeForName, DnsStatusString, DnsStringCopyAllocateEx,
    DnsWriteReverseNameStringForIpAddress,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// DNS record types, query flags, enums, and status codes (windns.h / winerror.h)
// ---------------------------------------------------------------------------

pub const DNS_TYPE_ZERO: WORD = 0x0000;
pub const DNS_TYPE_A: WORD = 0x0001;
pub const DNS_TYPE_NS: WORD = 0x0002;
pub const DNS_TYPE_MD: WORD = 0x0003;
pub const DNS_TYPE_MF: WORD = 0x0004;
pub const DNS_TYPE_CNAME: WORD = 0x0005;
pub const DNS_TYPE_SOA: WORD = 0x0006;
pub const DNS_TYPE_MB: WORD = 0x0007;
pub const DNS_TYPE_MG: WORD = 0x0008;
pub const DNS_TYPE_MR: WORD = 0x0009;
pub const DNS_TYPE_NULL: WORD = 0x000a;
pub const DNS_TYPE_WKS: WORD = 0x000b;
pub const DNS_TYPE_PTR: WORD = 0x000c;
pub const DNS_TYPE_HINFO: WORD = 0x000d;
pub const DNS_TYPE_MINFO: WORD = 0x000e;
pub const DNS_TYPE_MX: WORD = 0x000f;
pub const DNS_TYPE_TEXT: WORD = 0x0010;
pub const DNS_TYPE_RP: WORD = 0x0011;
pub const DNS_TYPE_AFSDB: WORD = 0x0012;
pub const DNS_TYPE_X25: WORD = 0x0013;
pub const DNS_TYPE_ISDN: WORD = 0x0014;
pub const DNS_TYPE_RT: WORD = 0x0015;
pub const DNS_TYPE_SIG: WORD = 0x0018;
pub const DNS_TYPE_KEY: WORD = 0x0019;
pub const DNS_TYPE_AAAA: WORD = 0x001c;
pub const DNS_TYPE_LOC: WORD = 0x001d;
pub const DNS_TYPE_NXT: WORD = 0x001e;
pub const DNS_TYPE_SRV: WORD = 0x0021;
pub const DNS_TYPE_ATMA: WORD = 0x0022;
pub const DNS_TYPE_OPT: WORD = 0x0029;
pub const DNS_TYPE_TKEY: WORD = 0x00f9;
pub const DNS_TYPE_TSIG: WORD = 0x00fa;
pub const DNS_TYPE_ANY: WORD = 0x00ff;
pub const DNS_TYPE_WINS: WORD = 0xff01;
pub const DNS_TYPE_WINSR: WORD = 0xff02;

pub const DNS_QUERY_STANDARD: DWORD = 0x0000_0000;
pub const DNS_QUERY_BYPASS_CACHE: DWORD = 0x0000_0008;
pub const DNS_QUERY_NO_WIRE_QUERY: DWORD = 0x0000_0010;
pub const DNS_QUERY_NO_HOSTS_FILE: DWORD = 0x0000_0040;
pub const DNS_QUERY_WIRE_ONLY: DWORD = 0x0000_0100;

// DNS_NAME_FORMAT
pub const DNS_NAME_DOMAIN: u32 = 0;
pub const DNS_NAME_DOMAIN_LABEL: u32 = 1;
pub const DNS_NAME_HOSTNAME_FULL: u32 = 2;
pub const DNS_NAME_HOSTNAME_LABEL: u32 = 3;
pub const DNS_NAME_WILDCARD: u32 = 4;
pub const DNS_NAME_SRV_RECORD: u32 = 5;

// DNS_FREE_TYPE
pub const DNS_FREE_FLAT: u32 = 0;
pub const DNS_FREE_RECORD_LIST: u32 = 1;
pub const DNS_FREE_PARSED_MESSAGE_FIELDS: u32 = 2;

// DNS_CHARSET
pub const DNS_CHARSET_UNKNOWN: u32 = 0;
pub const DNS_CHARSET_UNICODE: u32 = 1;
pub const DNS_CHARSET_UTF8: u32 = 2;
pub const DNS_CHARSET_ANSI: u32 = 3;

// DNS_SECTION
pub const DNS_SECTION_QUESTION: u32 = 0;
pub const DNS_SECTION_ANSWER: u32 = 1;
pub const DNS_SECTION_AUTHORITY: u32 = 2;
pub const DNS_SECTION_ADDITIONAL: u32 = 3;

// DNS_CONFIG_TYPE
pub const DNS_CONFIG_PRIMARY_DOMAIN_NAME_W: u32 = 0;
pub const DNS_CONFIG_PRIMARY_DOMAIN_NAME_A: u32 = 1;
pub const DNS_CONFIG_PRIMARY_DOMAIN_NAME_UTF8: u32 = 2;
pub const DNS_CONFIG_DNS_SERVER_LIST: u32 = 6;
pub const DNS_CONFIG_SEARCH_LIST: u32 = 7;
pub const DNS_CONFIG_HOST_NAME_W: u32 = 12;
pub const DNS_CONFIG_HOST_NAME_A: u32 = 13;
pub const DNS_CONFIG_HOST_NAME_UTF8: u32 = 14;
pub const DNS_CONFIG_FULL_HOST_NAME_W: u32 = 15;
pub const DNS_CONFIG_FULL_HOST_NAME_A: u32 = 16;
pub const DNS_CONFIG_FULL_HOST_NAME_UTF8: u32 = 17;
pub const DNS_CONFIG_DNS_SERVERS_UNSPEC: u32 = 4144;
pub const DNS_CONFIG_DNS_SERVERS_IPV4: u32 = 4145;
pub const DNS_CONFIG_DNS_SERVERS_IPV6: u32 = 4146;

// DNS_STATUS / winerror.h codes
pub const DNS_ERROR_RCODE_FORMAT_ERROR: LONG = 9001;
pub const DNS_ERROR_RCODE_SERVER_FAILURE: LONG = 9002;
pub const DNS_ERROR_RCODE_NAME_ERROR: LONG = 9003;
pub const DNS_ERROR_RCODE_NOT_IMPLEMENTED: LONG = 9004;
pub const DNS_ERROR_RCODE_REFUSED: LONG = 9005;
pub const DNS_ERROR_RCODE_YXDOMAIN: LONG = 9006;
pub const DNS_ERROR_RCODE_YXRRSET: LONG = 9007;
pub const DNS_ERROR_RCODE_NXRRSET: LONG = 9008;
pub const DNS_ERROR_RCODE_NOTAUTH: LONG = 9009;
pub const DNS_ERROR_RCODE_NOTZONE: LONG = 9010;
pub const DNS_INFO_NO_RECORDS: LONG = 9501;
pub const DNS_ERROR_BAD_PACKET: LONG = 9502;
pub const DNS_ERROR_RCODE: LONG = 9504;
pub const DNS_ERROR_NON_RFC_NAME: LONG = 9556;
pub const DNS_ERROR_INVALID_NAME_CHAR: LONG = 9560;
pub const DNS_ERROR_RECORD_DOES_NOT_EXIST: LONG = 9701;
pub const DNS_ERROR_NAME_DOES_NOT_EXIST: LONG = 9714;
pub const DNS_ERROR_NO_DNS_SERVERS: LONG = 9852;

const DNS_QUERY_REQUEST_VERSION1: u32 = 1;
const DNS_QUERY_RESULTS_VERSION1: u32 = 1;

const DNS_MAX_NAME_LENGTH: usize = 255;
const DNS_ATMA_MAX_ADDR_LENGTH: usize = 20;
const DEFAULT_TTL_LITERAL: u32 = 604_800;
const DEFAULT_TTL_HOSTS: u32 = 557_890;
const DEFAULT_TTL_RESOLV: u32 = 300;

// Windows x64 ABI struct layouts.
const DNS_RECORD_HEADER_SIZE: usize = 32;
const DNS_RECORD_MIN_SIZE: usize = 88; // 32-byte header + 56-byte union max (TKEY/TSIG)
const DNS_MESSAGE_HEADER_SIZE: usize = 12;
const DNS_MESSAGE_BUFFER_MIN_SIZE: usize = 13; // sizeof(DNS_HEADER) + 1

const WIN_AF_UNSPEC: u16 = 0;
const WIN_AF_INET: u16 = 2;
const WIN_AF_INET6: u16 = 23;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DnsRecordHeader {
    pub p_next: *mut u8,
    pub p_name: *mut u8,
    pub w_type: WORD,
    pub w_data_length: WORD,
    pub flags: DWORD,
    pub dw_ttl: DWORD,
    pub dw_reserved: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DnsQueryRequest {
    pub version: u32,
    pub query_name: LPCWSTR,
    pub query_type: WORD,
    pub query_options: u64,
    pub p_dns_server_list: *mut c_void,
    pub interface_index: u32,
    pub p_query_completion_callback: *const c_void,
    pub p_query_context: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DnsQueryResult {
    pub version: u32,
    pub query_status: LONG,
    pub query_options: u64,
    pub p_query_records: *mut u8,
    pub reserved: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DnsCacheEntry {
    pub next: *mut DnsCacheEntry,
    pub name: *const u16,
    pub r#type: WORD,
    pub data_length: WORD,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DnsServiceInstance {
    pub psz_instance_name: LPWSTR,
    pub psz_host_name: LPWSTR,
    pub ip4_address: *mut u32,
    pub ip6_address: *mut [u32; 4],
    pub w_port: WORD,
    pub w_priority: WORD,
    pub w_weight: WORD,
    pub dw_property_count: DWORD,
    pub keys: *mut LPWSTR,
    pub values: *mut LPWSTR,
    pub dw_interface_index: DWORD,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DnsAddr {
    max_sa: [u8; 32],
    user_dword: [u32; 8],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DnsAddrArrayHeader {
    max_count: u32,
    addr_count: u32,
    tag: u32,
    family: u16,
    word_reserved: u16,
    flags: u32,
    match_flag: u32,
    reserved1: u32,
    reserved2: u32,
}

const _: () = {
    assert!(std::mem::size_of::<DnsRecordHeader>() == DNS_RECORD_HEADER_SIZE);
    assert!(std::mem::size_of::<DnsQueryRequest>() == 64);
    assert!(std::mem::size_of::<DnsQueryResult>() == 32);
    assert!(std::mem::size_of::<DnsCacheEntry>() == 24);
    assert!(std::mem::size_of::<DnsServiceInstance>() == 72);
    assert!(std::mem::offset_of!(DnsServiceInstance, dw_property_count) == 40);
    assert!(std::mem::offset_of!(DnsServiceInstance, keys) == 48);
    assert!(std::mem::offset_of!(DnsServiceInstance, dw_interface_index) == 64);
    assert!(std::mem::size_of::<DnsAddr>() == 64);
    assert!(std::mem::size_of::<DnsAddrArrayHeader>() == 32);
};

// ---------------------------------------------------------------------------
// DNS_RECORD flag bitfield helpers
// ---------------------------------------------------------------------------

#[inline]
fn make_flags(section: u32, delete: u32, charset: u32, unused: u32, reserved: u32) -> DWORD {
    (section & 0x3)
        | ((delete & 0x1) << 2)
        | ((charset & 0x3) << 3)
        | ((unused & 0x7) << 5)
        | ((reserved & 0x00FF_FFFF) << 8)
}

#[inline]
fn flags_charset(flags: DWORD) -> u32 {
    (flags >> 3) & 0x3
}

#[inline]
fn flags_with_charset(flags: DWORD, charset: u32) -> DWORD {
    (flags & !(0x3 << 3)) | ((charset & 0x3) << 3)
}

#[inline]
fn flags_equal_ignoring_charset(f1: DWORD, f2: DWORD) -> bool {
    let mask = !(0x3u32 << 3);
    (f1 & mask) == (f2 & mask)
}

// ---------------------------------------------------------------------------
// Unaligned DNS_RECORD allocation, string conversion, and field helpers
// ---------------------------------------------------------------------------

unsafe fn alloc_heap_zero(size: usize) -> *mut u8 {
    crate::heap::alloc(size.max(1), true) as *mut u8
}

unsafe fn alloc_record_raw(data_capacity: usize) -> *mut u8 {
    let total = (DNS_RECORD_HEADER_SIZE + data_capacity).max(DNS_RECORD_MIN_SIZE);
    alloc_heap_zero(total)
}

unsafe fn alloc_str_charset(s: &str, charset: u32) -> *mut u8 {
    match charset {
        DNS_CHARSET_UNICODE | DNS_CHARSET_UNKNOWN => {
            let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = units.len() * 2;
            let p = crate::heap::alloc(bytes, false) as *mut u16;
            if p.is_null() {
                return std::ptr::null_mut();
            }
            for (i, &u) in units.iter().enumerate() {
                std::ptr::write_unaligned(p.add(i), u);
            }
            p as *mut u8
        }
        DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI => {
            let bytes = s.as_bytes();
            let p = crate::heap::alloc(bytes.len() + 1, false) as *mut u8;
            if p.is_null() {
                return std::ptr::null_mut();
            }
            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            }
            std::ptr::write_unaligned(p.add(bytes.len()), 0u8);
            p
        }
        _ => std::ptr::null_mut(),
    }
}

unsafe fn read_str_charset(p: *const u8, charset: u32) -> Option<String> {
    let wide = match charset {
        DNS_CHARSET_UNICODE | DNS_CHARSET_UNKNOWN => true,
        DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI => false,
        _ => return None,
    };
    crate::kernel32::memory::read_terminated_text(p as usize, wide, DEFAULT_MAX_STR_LEN).ok()
}

unsafe fn dup_str_charset(src: *const u8, in_cs: u32, out_cs: u32) -> *mut u8 {
    if src.is_null() {
        return std::ptr::null_mut();
    }
    let eff_in = match in_cs {
        DNS_CHARSET_UNICODE | DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI => in_cs,
        _ => DNS_CHARSET_UNICODE,
    };
    let eff_out = match out_cs {
        DNS_CHARSET_UNICODE | DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI => out_cs,
        _ => return std::ptr::null_mut(),
    };
    let Some(s) = read_str_charset(src, eff_in) else {
        return std::ptr::null_mut();
    };
    alloc_str_charset(&s, eff_out)
}

unsafe fn eq_str_ci_charset(p1: *const u8, cs1: u32, p2: *const u8, cs2: u32) -> bool {
    if p1.is_null() || p2.is_null() {
        return p1 == p2;
    }
    match (read_str_charset(p1, cs1), read_str_charset(p2, cs2)) {
        (Some(s1), Some(s2)) => s1.encode_utf16().map(crate::strings::wupper)
            .eq(s2.encode_utf16().map(crate::strings::wupper)),
        _ => false,
    }
}

unsafe fn rd_hdr(rec: *const u8) -> DnsRecordHeader {
    std::ptr::read_unaligned(rec as *const DnsRecordHeader)
}

unsafe fn wr_hdr(rec: *mut u8, hdr: DnsRecordHeader) {
    std::ptr::write_unaligned(rec as *mut DnsRecordHeader, hdr);
}

unsafe fn rd_data_ptr(rec: *const u8, off: usize) -> *mut u8 {
    std::ptr::read_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off) as *const *mut u8)
}

unsafe fn wr_data_ptr(rec: *mut u8, off: usize, v: *mut u8) {
    std::ptr::write_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off) as *mut *mut u8, v);
}

unsafe fn rd_data_u16(rec: *const u8, off: usize) -> u16 {
    std::ptr::read_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off) as *const u16)
}

unsafe fn wr_data_u16(rec: *mut u8, off: usize, v: u16) {
    std::ptr::write_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off) as *mut u16, v);
}

unsafe fn rd_data_u32(rec: *const u8, off: usize) -> u32 {
    std::ptr::read_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off) as *const u32)
}

unsafe fn wr_data_u32(rec: *mut u8, off: usize, v: u32) {
    std::ptr::write_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off) as *mut u32, v);
}

unsafe fn rd_data_u64(rec: *const u8, off: usize) -> u64 {
    std::ptr::read_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off) as *const u64)
}

unsafe fn rd_data_u8(rec: *const u8, off: usize) -> u8 {
    std::ptr::read_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off))
}

unsafe fn wr_data_u8(rec: *mut u8, off: usize, v: u8) {
    std::ptr::write_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + off), v);
}

unsafe fn create_a_record(name: &str, ip4_net: u32, ttl: u32, charset: u32, reserved_flag: u32) -> *mut u8 {
    let rec = alloc_record_raw(4);
    if rec.is_null() {
        return std::ptr::null_mut();
    }
    let pname = alloc_str_charset(name, charset);
    if pname.is_null() {
        crate::heap::free(rec as LPVOID);
        return std::ptr::null_mut();
    }
    wr_hdr(
        rec,
        DnsRecordHeader {
            p_next: std::ptr::null_mut(),
            p_name: pname,
            w_type: DNS_TYPE_A,
            w_data_length: 4,
            flags: make_flags(DNS_SECTION_ANSWER, 0, charset, 0, reserved_flag),
            dw_ttl: ttl,
            dw_reserved: 0,
        },
    );
    wr_data_u32(rec, 0, ip4_net);
    rec
}

unsafe fn create_aaaa_record(
    name: &str,
    ip6_bytes: [u8; 16],
    ttl: u32,
    charset: u32,
    reserved_flag: u32,
) -> *mut u8 {
    let rec = alloc_record_raw(16);
    if rec.is_null() {
        return std::ptr::null_mut();
    }
    let pname = alloc_str_charset(name, charset);
    if pname.is_null() {
        crate::heap::free(rec as LPVOID);
        return std::ptr::null_mut();
    }
    wr_hdr(
        rec,
        DnsRecordHeader {
            p_next: std::ptr::null_mut(),
            p_name: pname,
            w_type: DNS_TYPE_AAAA,
            w_data_length: 16,
            flags: make_flags(DNS_SECTION_ANSWER, 0, charset, 0, reserved_flag),
            dw_ttl: ttl,
            dw_reserved: 0,
        },
    );
    std::ptr::copy_nonoverlapping(ip6_bytes.as_ptr(), rec.add(DNS_RECORD_HEADER_SIZE), 16);
    rec
}

unsafe fn create_cname_record(
    name: &str,
    cname: &str,
    ttl: u32,
    charset: u32,
    reserved_flag: u32,
) -> *mut u8 {
    let rec = alloc_record_raw(8);
    if rec.is_null() {
        return std::ptr::null_mut();
    }
    let pname = alloc_str_charset(name, charset);
    let phost = alloc_str_charset(cname, charset);
    if pname.is_null() || phost.is_null() {
        crate::heap::free(pname as LPVOID);
        crate::heap::free(phost as LPVOID);
        crate::heap::free(rec as LPVOID);
        return std::ptr::null_mut();
    }
    wr_hdr(
        rec,
        DnsRecordHeader {
            p_next: std::ptr::null_mut(),
            p_name: pname,
            w_type: DNS_TYPE_CNAME,
            w_data_length: 8,
            flags: make_flags(DNS_SECTION_ANSWER, 0, charset, 0, reserved_flag),
            dw_ttl: ttl,
            dw_reserved: 0,
        },
    );
    wr_data_ptr(rec, 0, phost);
    rec
}

unsafe fn append_record(head: &mut *mut u8, tail: &mut *mut u8, node: *mut u8) {
    if node.is_null() {
        return;
    }
    if head.is_null() {
        *head = node;
        *tail = node;
    } else {
        let mut h = rd_hdr(*tail);
        h.p_next = node;
        wr_hdr(*tail, h);
        *tail = node;
    }
}

// ---------------------------------------------------------------------------
// In-memory DNS resolver cache
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CacheKey {
    service: u8, // 0 = hosts, 1 = dns
    r#type: WORD,
    name_lower: String,
}

struct CachedEntry {
    name: String,
    updated_secs: u64,
    ttl: u32,
    /// Owned heap-allocated DNS_RECORDA (UTF-8) linked list.
    records_utf8: usize,
}

fn dns_cache() -> &'static Mutex<BTreeMap<CacheKey, CachedEntry>> {
    static CACHE: OnceLock<Mutex<BTreeMap<CacheKey, CachedEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn unix_secs(filetime: u64) -> u64 {
    filetime.saturating_sub(crate::types::EPOCH_DIFF_100NS) / 10_000_000
}

fn now_unix_secs() -> u64 {
    unix_secs(crate::types::now_filetime())
}

unsafe fn min_ttl(mut rec: *const u8) -> u32 {
    let mut best = u32::MAX;
    while !rec.is_null() {
        let h = rd_hdr(rec);
        if h.dw_ttl < best {
            best = h.dw_ttl;
        }
        rec = h.p_next;
    }
    if best == u32::MAX { 60 } else { best }
}

unsafe fn cache_store(service: u8, name: &str, qtype: WORD, result_utf8: *mut u8) {
    if result_utf8.is_null() {
        return;
    }
    let copied = DnsRecordSetCopyEx(result_utf8, DNS_CHARSET_UTF8, DNS_CHARSET_UTF8);
    if copied.is_null() {
        return;
    }
    let ttl = min_ttl(copied);
    let now = now_unix_secs();
    let key = CacheKey {
        service,
        r#type: qtype,
        name_lower: name.to_ascii_lowercase(),
    };
    let mut map = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = map.insert(
        key,
        CachedEntry {
            name: name.to_string(),
            updated_secs: now,
            ttl,
            records_utf8: copied as usize,
        },
    ) {
        DnsRecordListFree(old.records_utf8 as *mut u8, DNS_FREE_RECORD_LIST);
    }
}

unsafe fn cache_lookup(service: u8, name: &str, qtype: WORD) -> Option<*mut u8> {
    let now = now_unix_secs();
    let key = CacheKey {
        service,
        r#type: qtype,
        name_lower: name.to_ascii_lowercase(),
    };
    let mut map = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.get(&key)?;
    let elapsed = now.saturating_sub(entry.updated_secs);
    if elapsed > entry.ttl as u64 {
        if let Some(old) = map.remove(&key) {
            DnsRecordListFree(old.records_utf8 as *mut u8, DNS_FREE_RECORD_LIST);
        }
        return None;
    }
    let copied = DnsRecordSetCopyEx(
        entry.records_utf8 as *mut u8,
        DNS_CHARSET_UTF8,
        DNS_CHARSET_UTF8,
    );
    if copied.is_null() {
        return None;
    }
    let delta = elapsed as u32;
    let mut cur = copied;
    while !cur.is_null() {
        let mut h = rd_hdr(cur);
        h.dw_ttl = h.dw_ttl.saturating_sub(delta);
        wr_hdr(cur, h);
        cur = h.p_next;
    }
    Some(copied)
}

unsafe fn cache_flush_all() {
    let mut map = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
    let entries: Vec<CachedEntry> = std::mem::take(&mut *map).into_values().collect();
    drop(map);
    for e in entries {
        DnsRecordListFree(e.records_utf8 as *mut u8, DNS_FREE_RECORD_LIST);
    }
}

unsafe fn cache_flush_entry(name: &str) {
    let lower = name.trim_end_matches('.').to_ascii_lowercase();
    let mut map = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
    let to_remove: Vec<CacheKey> = map
        .keys()
        .filter(|k| k.name_lower.trim_end_matches('.') == lower)
        .cloned()
        .collect();
    let mut removed = Vec::new();
    for k in to_remove {
        if let Some(v) = map.remove(&k) {
            removed.push(v);
        }
    }
    drop(map);
    for e in removed {
        DnsRecordListFree(e.records_utf8 as *mut u8, DNS_FREE_RECORD_LIST);
    }
}

// ---------------------------------------------------------------------------
// Name validation and comparison. Wine 12.0-rc2 dlls/dnsapi/name.c,
// Copyright 2006 Matthew Kehrer and Hans Leidekker, LGPL-2.1-or-later.
// ---------------------------------------------------------------------------

fn dns_name_compare_str(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches('.').encode_utf16();
    let b = b.trim_end_matches('.').encode_utf16();
    a.map(crate::strings::wupper).eq(b.map(crate::strings::wupper))
}

// Win32 CompareStringOrdinal compares single UTF-16 units. Preserve unpaired
// surrogates and never merge distinct input sequences into one replacement.
fn wide_name_bytes(name: LPCWSTR, limit: usize) -> Option<Vec<u8>> {
    crate::kernel32::memory::read_terminated_bytes::<2>(name as usize, limit).ok()
}

fn wide_name_units(bytes: &[u8]) -> impl DoubleEndedIterator<Item = u16> + '_ {
    bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
}

fn dns_validate_name_units(units: &[u16], format: u32) -> LONG {
    const HAS_EXTENDED: u32 = 0x0001;
    const HAS_NUMERIC: u32 = 0x0002;
    const HAS_NON_NUMERIC: u32 = 0x0004;
    const HAS_DOT: u32 = 0x0008;
    const HAS_DOT_DOT: u32 = 0x0010;
    const HAS_SPACE: u32 = 0x0020;
    const HAS_INVALID: u32 = 0x0040;
    const HAS_ASTERISK: u32 = 0x0080;
    const HAS_UNDERSCORE: u32 = 0x0100;
    const HAS_LONG_LABEL: u32 = 0x0200;

    const INVALID_CHARS: &[u8] = b"{|}~[\\]^':;<=>?@!\"#$%&`()+/,";

    let mut state = 0u32;
    let mut label_len = 0u32;
    for (idx, &ch) in units.iter().enumerate() {
        if ch == b'.' as u16 {
            label_len = 0;
            state |= HAS_DOT;
            if units.get(idx + 1) == Some(&(b'.' as u16)) {
                state |= HAS_DOT_DOT;
            }
        } else {
            if ch < b'0' as u16 || ch > b'9' as u16 {
                state |= HAS_NON_NUMERIC;
            } else {
                state |= HAS_NUMERIC;
            }
            if label_len > 62 {
                state |= HAS_LONG_LABEL;
            }
            label_len += 1;
        }

        if ch <= 127 && INVALID_CHARS.contains(&(ch as u8)) {
            state |= HAS_INVALID;
        } else if ch > 127 {
            state |= HAS_EXTENDED;
        } else if ch == b' ' as u16 {
            state |= HAS_SPACE;
        } else if ch == b'_' as u16 {
            state |= HAS_UNDERSCORE;
        } else if ch == b'*' as u16 {
            state |= HAS_ASTERISK;
        }
    }

    // Each dot becomes a label length octet. A leading length octet
    // and a trailing root label must still fit inside the 255-octet name.
    let bare = units.strip_suffix(&[b'.' as u16]).unwrap_or(units);
    if units.is_empty()
        || bare.len() > DNS_MAX_NAME_LENGTH - 2
        || (state & HAS_LONG_LABEL) != 0
        || (state & HAS_DOT_DOT) != 0
        || (units[0] == b'.' as u16 && units.len() > 1)
    {
        return ERROR_INVALID_NAME as LONG;
    }

    match format {
        DNS_NAME_DOMAIN | DNS_NAME_HOSTNAME_FULL => {
            if (state & (HAS_EXTENDED | HAS_UNDERSCORE)) != 0 {
                return DNS_ERROR_NON_RFC_NAME;
            }
            if (state & (HAS_SPACE | HAS_INVALID | HAS_ASTERISK)) != 0 {
                return DNS_ERROR_INVALID_NAME_CHAR;
            }
        }
        DNS_NAME_DOMAIN_LABEL | DNS_NAME_HOSTNAME_LABEL => {
            if (state & HAS_DOT) != 0 {
                return ERROR_INVALID_NAME as LONG;
            }
            if (state & (HAS_EXTENDED | HAS_UNDERSCORE)) != 0 {
                return DNS_ERROR_NON_RFC_NAME;
            }
            if (state & (HAS_SPACE | HAS_INVALID | HAS_ASTERISK)) != 0 {
                return DNS_ERROR_INVALID_NAME_CHAR;
            }
        }
        DNS_NAME_WILDCARD => {
            if (state & HAS_NON_NUMERIC) == 0 && (state & HAS_NUMERIC) != 0 {
                return ERROR_INVALID_NAME as LONG;
            }
            if units[0] != b'*' as u16 {
                return ERROR_INVALID_NAME as LONG;
            }
            if units.len() > 1 && units[1] != b'.' as u16 {
                return DNS_ERROR_INVALID_NAME_CHAR;
            }
            if (state & (HAS_EXTENDED | HAS_SPACE | HAS_INVALID)) != 0 {
                return ERROR_INVALID_NAME as LONG;
            }
        }
        DNS_NAME_SRV_RECORD => {
            if (state & HAS_NON_NUMERIC) == 0 && (state & HAS_NUMERIC) != 0 {
                return ERROR_INVALID_NAME as LONG;
            }
            if units[0] != b'_' as u16 {
                return ERROR_INVALID_NAME as LONG;
            }
            if (state & HAS_UNDERSCORE) != 0 && units.len() == 1 {
                return DNS_ERROR_NON_RFC_NAME;
            }
            if (state & (HAS_EXTENDED | HAS_SPACE | HAS_INVALID)) != 0 {
                return ERROR_INVALID_NAME as LONG;
            }
        }
        _ => {}
    }

    ERROR_SUCCESS as LONG
}

// ---------------------------------------------------------------------------
// RFC 1035 wire message parsing & question encoding
// ---------------------------------------------------------------------------

fn be_u16_at(buf: &[u8], off: &mut usize) -> Option<u16> {
    let s = buf.get(*off..(*off).checked_add(2)?)?;
    *off += 2;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn be_u32_at(buf: &[u8], off: &mut usize) -> Option<u32> {
    let s = buf.get(*off..(*off).checked_add(4)?)?;
    *off += 4;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn skip_wire_record(buf: &[u8], pos: usize, section: u32) -> Option<usize> {
    let mut p = wire::labels(buf, pos, |_| {})?;
    p = p.checked_add(4)?; // type + class
    if p > buf.len() {
        return None;
    }
    if section != DNS_SECTION_QUESTION {
        p = p.checked_add(4)?; // ttl
        let rdlen = be_u16_at(buf, &mut p)? as usize;
        p = p.checked_add(rdlen)?;
        if p > buf.len() {
            return None;
        }
    }
    Some(p)
}

fn parse_wire_name(buf: &[u8], pos: usize) -> Option<(String, usize)> {
    let mut out = Vec::new();
    let end = wire::labels(buf, pos, |label| {
        if !out.is_empty() {
            out.push(b'.');
        }
        out.extend_from_slice(label);
    })?;
    if out.is_empty() {
        out.push(b'.');
    }
    Some((String::from_utf8_lossy(&out).into_owned(), end))
}

fn wire_record_data_capacity(rtype: WORD, rdata: &[u8]) -> usize {
    match rtype {
        DNS_TYPE_KEY => 8 + rdata.len(),
        DNS_TYPE_SIG => 32 + rdata.len(),
        DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25 => {
            let mut count = 0usize;
            let mut p = 0usize;
            while p < rdata.len() {
                let slen = rdata[p] as usize;
                p = p.saturating_add(slen + 1);
                count += 1;
            }
            8 + count * 8
        }
        DNS_TYPE_NULL | DNS_TYPE_OPT => 4 + rdata.len(),
        DNS_TYPE_WKS => 5 + rdata.len(),
        DNS_TYPE_NXT => 10 + rdata.len() * 16,
        DNS_TYPE_WINS => 16 + rdata.len(),
        _ => 56,
    }
}

// Lengths exposed by DnsExtractRecordsFromMessage follow Wine 12.0-rc2
// dlls/dnsapi/record.c, Copyright 2006 Hans Leidekker, 2021 Alexandre
// Julliard, LGPL-2.1-or-later. These differ from DnsRecordCopyEx for
// pointer-bearing records. The pointed-to strings are separate allocations.
unsafe fn extract_wire_rdata(
    packet: &[u8],
    rdata_start: usize,
    rdlen: usize,
    rtype: WORD,
    charset: u32,
    rec: *mut u8,
) -> LONG {
    let rrend = rdata_start + rdlen;
    // Retain the earlier packet bytes for compression references while
    // preventing a malformed label from consuming the following record.
    let packet = &packet[..rrend];
    let mut pos = rdata_start;
    let mut hdr = rd_hdr(rec);

    match rtype {
        DNS_TYPE_A => {
            if pos + 4 > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            let ip = u32::from_ne_bytes([
                packet[pos],
                packet[pos + 1],
                packet[pos + 2],
                packet[pos + 3],
            ]);
            wr_data_u32(rec, 0, ip);
            hdr.w_data_length = 4;
        }
        DNS_TYPE_AAAA => {
            if pos + 16 > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            std::ptr::copy_nonoverlapping(
                packet.as_ptr().add(pos),
                rec.add(DNS_RECORD_HEADER_SIZE),
                16,
            );
            hdr.w_data_length = 16;
        }
        DNS_TYPE_KEY => {
            if pos + 4 > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            let w_flags = be_u16_at(packet, &mut pos).unwrap();
            let ch_proto = packet[pos];
            let ch_alg = packet[pos + 1];
            pos += 2;
            let key_len = rrend - pos;
            wr_data_u16(rec, 0, w_flags);
            wr_data_u8(rec, 2, ch_proto);
            wr_data_u8(rec, 3, ch_alg);
            wr_data_u16(rec, 4, key_len as u16);
            wr_data_u16(rec, 6, 0);
            if key_len > 0 {
                std::ptr::copy_nonoverlapping(
                    packet.as_ptr().add(pos),
                    rec.add(DNS_RECORD_HEADER_SIZE + 8),
                    key_len,
                );
            }
            hdr.w_data_length = (8 + key_len) as u16;
        }
        DNS_TYPE_RP | DNS_TYPE_MINFO => {
            let Some((mb, next)) = parse_wire_name(packet, pos) else {
                return DNS_ERROR_BAD_PACKET;
            };
            let Some((err_mb, _)) = parse_wire_name(packet, next) else {
                return DNS_ERROR_BAD_PACKET;
            };
            let p1 = alloc_str_charset(&mb, charset);
            let p2 = alloc_str_charset(&err_mb, charset);
            if p1.is_null() || p2.is_null() {
                crate::heap::free(p1 as LPVOID);
                crate::heap::free(p2 as LPVOID);
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            wr_data_ptr(rec, 0, p1);
            wr_data_ptr(rec, 8, p2);
            hdr.w_data_length = 16;
        }
        DNS_TYPE_AFSDB | DNS_TYPE_RT | DNS_TYPE_MX => {
            if pos + 2 > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            let pref = be_u16_at(packet, &mut pos).unwrap();
            let Some((exch, _)) = parse_wire_name(packet, pos) else {
                return DNS_ERROR_BAD_PACKET;
            };
            let p = alloc_str_charset(&exch, charset);
            if p.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            wr_data_ptr(rec, 0, p);
            wr_data_u16(rec, 8, pref);
            wr_data_u16(rec, 10, 0);
            hdr.w_data_length = 16 + 4; // DNS_MX_DATA + DWORD
        }
        DNS_TYPE_NULL => {
            wr_data_u32(rec, 0, rdlen as u32);
            if rdlen > 0 {
                std::ptr::copy_nonoverlapping(
                    packet.as_ptr().add(pos),
                    rec.add(DNS_RECORD_HEADER_SIZE + 4),
                    rdlen,
                );
            }
            hdr.w_data_length = (4 + rdlen) as u16;
        }
        DNS_TYPE_OPT => {
            wr_data_u16(rec, 0, rdlen as u16);
            wr_data_u16(rec, 2, 0);
            if rdlen > 0 {
                std::ptr::copy_nonoverlapping(
                    packet.as_ptr().add(pos),
                    rec.add(DNS_RECORD_HEADER_SIZE + 4),
                    rdlen,
                );
            }
            hdr.w_data_length = (4 + rdlen) as u16;
        }
        DNS_TYPE_CNAME
        | DNS_TYPE_NS
        | DNS_TYPE_MB
        | DNS_TYPE_MD
        | DNS_TYPE_MF
        | DNS_TYPE_MG
        | DNS_TYPE_MR
        | DNS_TYPE_PTR => {
            let Some((host, _)) = parse_wire_name(packet, pos) else {
                return DNS_ERROR_BAD_PACKET;
            };
            let p = alloc_str_charset(&host, charset);
            if p.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            wr_data_ptr(rec, 0, p);
            hdr.w_data_length = 8 + 4; // DNS_PTR_DATA + DWORD
        }
        DNS_TYPE_SIG => {
            if pos + 18 > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            let type_cov = be_u16_at(packet, &mut pos).unwrap();
            let alg = packet[pos];
            let labels = packet[pos + 1];
            pos += 2;
            let orig_ttl = be_u32_at(packet, &mut pos).unwrap();
            let expiration = be_u32_at(packet, &mut pos).unwrap();
            let time_signed = be_u32_at(packet, &mut pos).unwrap();
            let key_tag = be_u16_at(packet, &mut pos).unwrap();
            let Some((signer, next)) = parse_wire_name(packet, pos) else {
                return DNS_ERROR_BAD_PACKET;
            };
            if next > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            let psigner = alloc_str_charset(&signer, charset);
            if psigner.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            let sig_len = rrend - next;
            wr_data_u16(rec, 0, type_cov);
            wr_data_u8(rec, 2, alg);
            wr_data_u8(rec, 3, labels);
            wr_data_u32(rec, 4, orig_ttl);
            wr_data_u32(rec, 8, expiration);
            wr_data_u32(rec, 12, time_signed);
            wr_data_u16(rec, 16, key_tag);
            wr_data_u16(rec, 18, sig_len as u16);
            wr_data_ptr(rec, 24, psigner);
            if sig_len > 0 {
                std::ptr::copy_nonoverlapping(
                    packet.as_ptr().add(next),
                    rec.add(DNS_RECORD_HEADER_SIZE + 32),
                    sig_len,
                );
            }
            hdr.w_data_length = (32 + sig_len) as u16;
        }
        DNS_TYPE_SOA => {
            let Some((primary, next1)) = parse_wire_name(packet, pos) else {
                return DNS_ERROR_BAD_PACKET;
            };
            let Some((admin, mut next2)) = parse_wire_name(packet, next1) else {
                return DNS_ERROR_BAD_PACKET;
            };
            if next2 + 20 > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            let p1 = alloc_str_charset(&primary, charset);
            let p2 = alloc_str_charset(&admin, charset);
            if p1.is_null() || p2.is_null() {
                crate::heap::free(p1 as LPVOID);
                crate::heap::free(p2 as LPVOID);
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            wr_data_ptr(rec, 0, p1);
            wr_data_ptr(rec, 8, p2);
            wr_data_u32(rec, 16, be_u32_at(packet, &mut next2).unwrap());
            wr_data_u32(rec, 20, be_u32_at(packet, &mut next2).unwrap());
            wr_data_u32(rec, 24, be_u32_at(packet, &mut next2).unwrap());
            wr_data_u32(rec, 28, be_u32_at(packet, &mut next2).unwrap());
            wr_data_u32(rec, 32, be_u32_at(packet, &mut next2).unwrap());
            hdr.w_data_length = 40;
        }
        DNS_TYPE_SRV => {
            if pos + 6 > rrend {
                return DNS_ERROR_BAD_PACKET;
            }
            let prio = be_u16_at(packet, &mut pos).unwrap();
            let weight = be_u16_at(packet, &mut pos).unwrap();
            let port = be_u16_at(packet, &mut pos).unwrap();
            let Some((target, _)) = parse_wire_name(packet, pos) else {
                return DNS_ERROR_BAD_PACKET;
            };
            let ptarget = alloc_str_charset(&target, charset);
            if ptarget.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            wr_data_ptr(rec, 0, ptarget);
            wr_data_u16(rec, 8, prio);
            wr_data_u16(rec, 10, weight);
            wr_data_u16(rec, 12, port);
            wr_data_u16(rec, 14, 0);
            let target_bytes = if charset == DNS_CHARSET_UNICODE {
                (target.encode_utf16().count() + 1) * 2
            } else {
                target.len() + 1
            };
            // A decoded target is bounded by the compressed-name parser.
            hdr.w_data_length = (16 + target_bytes) as WORD;
        }
        DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_X25 | DNS_TYPE_TEXT => {
            let mut count = 0usize;
            while pos < rrend {
                let slen = packet[pos] as usize;
                if pos + 1 + slen > rrend {
                    for j in 0..count {
                        crate::heap::free(rd_data_ptr(rec, 8 + j * 8) as LPVOID);
                    }
                    return DNS_ERROR_BAD_PACKET;
                }
                let s = String::from_utf8_lossy(&packet[pos + 1..pos + 1 + slen]);
                let p = alloc_str_charset(&s, charset);
                if p.is_null() {
                    for j in 0..count {
                        crate::heap::free(rd_data_ptr(rec, 8 + j * 8) as LPVOID);
                    }
                    return ERROR_NOT_ENOUGH_MEMORY as LONG;
                }
                wr_data_ptr(rec, 8 + count * 8, p);
                count += 1;
                pos += 1 + slen;
            }
            wr_data_u32(rec, 0, count as u32);
            hdr.w_data_length = (8 + count * 8) as u16;
        }
        _ => return DNS_ERROR_RCODE_NOT_IMPLEMENTED,
    }

    wr_hdr(rec, hdr);
    ERROR_SUCCESS as LONG
}

unsafe fn extract_message_records_impl(
    buffer: *const u8,
    len: WORD,
    charset: u32,
    result: *mut *mut u8,
) -> LONG {
    use crate::kernel32::memory::inaccessible;
    if buffer.is_null()
        || result.is_null()
        || (len as usize) < DNS_MESSAGE_BUFFER_MIN_SIZE
        || inaccessible(buffer as usize, len as usize, false).is_some()
        || inaccessible(result as usize, std::mem::size_of::<*mut u8>(), true).is_some()
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let packet = std::slice::from_raw_parts(buffer, len as usize);
    let flags1 = packet[2];
    let is_response = (flags1 & 0x80) != 0;
    let q_count = u16::from_le_bytes([packet[4], packet[5]]);
    let a_count = u16::from_le_bytes([packet[6], packet[7]]);
    let ns_count = u16::from_le_bytes([packet[8], packet[9]]);
    let add_count = u16::from_le_bytes([packet[10], packet[11]]);

    if is_response && a_count == 0 {
        return DNS_ERROR_BAD_PACKET;
    }

    let mut pos = DNS_MESSAGE_HEADER_SIZE;
    let mut head: *mut u8 = std::ptr::null_mut();
    let mut tail: *mut u8 = std::ptr::null_mut();

    for _ in 0..q_count {
        let Some(next) = skip_wire_record(packet, pos, DNS_SECTION_QUESTION) else {
            return DNS_ERROR_BAD_PACKET;
        };
        pos = next;
    }

    for _ in 0..a_count {
        match extract_one_wire_record(packet, &mut pos, DNS_SECTION_ANSWER, charset) {
            Ok(rec) => append_record(&mut head, &mut tail, rec),
            Err(status) => {
                DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
                return status;
            }
        }
    }

    for _ in 0..ns_count {
        let Some(next) = skip_wire_record(packet, pos, DNS_SECTION_AUTHORITY) else {
            DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
            return DNS_ERROR_BAD_PACKET;
        };
        pos = next;
    }

    for _ in 0..add_count {
        match extract_one_wire_record(packet, &mut pos, DNS_SECTION_ADDITIONAL, charset) {
            Ok(rec) => append_record(&mut head, &mut tail, rec),
            Err(status) => {
                DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
                return status;
            }
        }
    }

    if pos != packet.len() {
        DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
        return DNS_ERROR_BAD_PACKET;
    }

    std::ptr::write_unaligned(result, head);
    ERROR_SUCCESS as LONG
}

unsafe fn extract_one_wire_record(
    packet: &[u8],
    pos: &mut usize,
    section: u32,
    charset: u32,
) -> Result<*mut u8, LONG> {
    let Some((name, mut p)) = parse_wire_name(packet, *pos) else {
        return Err(DNS_ERROR_BAD_PACKET);
    };
    if p + 10 > packet.len() {
        return Err(DNS_ERROR_BAD_PACKET);
    }
    let rtype = be_u16_at(packet, &mut p).ok_or(DNS_ERROR_BAD_PACKET)?;
    let _rclass = be_u16_at(packet, &mut p).ok_or(DNS_ERROR_BAD_PACKET)?;
    let ttl = be_u32_at(packet, &mut p).ok_or(DNS_ERROR_BAD_PACKET)?;
    let rdlen = be_u16_at(packet, &mut p).ok_or(DNS_ERROR_BAD_PACKET)? as usize;
    if p + rdlen > packet.len() {
        return Err(DNS_ERROR_BAD_PACKET);
    }
    *pos = p + rdlen;

    let cap = wire_record_data_capacity(rtype, &packet[p..p + rdlen]);
    // A TXT list expands into pointers, and wDataLength is a WORD.
    if matches!(rtype, DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25)
        && cap > WORD::MAX as usize
    {
        return Err(DNS_ERROR_BAD_PACKET);
    }
    let rec = alloc_record_raw(cap);
    if rec.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY as LONG);
    }
    let pname = alloc_str_charset(&name, charset);
    if pname.is_null() {
        crate::heap::free(rec as LPVOID);
        return Err(ERROR_NOT_ENOUGH_MEMORY as LONG);
    }
    wr_hdr(
        rec,
        DnsRecordHeader {
            p_next: std::ptr::null_mut(),
            p_name: pname,
            w_type: rtype,
            w_data_length: 0,
            flags: make_flags(section, 0, charset, 0, 0),
            dw_ttl: ttl,
            dw_reserved: 0,
        },
    );
    let status = extract_wire_rdata(packet, p, rdlen, rtype, charset, rec);
    if status != ERROR_SUCCESS as LONG {
        crate::heap::free(pname as LPVOID);
        crate::heap::free(rec as LPVOID);
        return Err(status);
    }
    Ok(rec)
}

fn encode_wire_question(name: &str, qtype: WORD, xid: WORD, recurse: bool) -> Option<Vec<u8>> {
    let trimmed = name.strip_suffix('.').unwrap_or(name);
    let mut pkt = Vec::with_capacity(DNS_MESSAGE_HEADER_SIZE + trimmed.len() + 6);
    // DNS_HEADER: Xid (u16 LE/host), flags1, flags2, counts (u16 host order matching DNS_MESSAGE_BUFFER)
    pkt.extend_from_slice(&xid.to_le_bytes());
    pkt.push(if recurse { 0x01 } else { 0x00 });
    pkt.push(0x00);
    pkt.extend_from_slice(&1u16.to_le_bytes()); // QuestionCount = 1
    pkt.extend_from_slice(&0u16.to_le_bytes()); // AnswerCount = 0
    pkt.extend_from_slice(&0u16.to_le_bytes()); // NameServerCount = 0
    pkt.extend_from_slice(&0u16.to_le_bytes()); // AdditionalCount = 0

    if !trimmed.is_empty() {
        for label in trimmed.split('.') {
            let b = label.as_bytes();
            let full_name = pkt.len() - DNS_MESSAGE_HEADER_SIZE + 1 + b.len() + 1;
            if b.is_empty() || b.len() > 63 || full_name > DNS_MAX_NAME_LENGTH {
                return None;
            }
            pkt.push(b.len() as u8);
            pkt.extend_from_slice(b);
        }
    }
    pkt.push(0); // root label
    pkt.extend_from_slice(&qtype.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    Some(pkt)
}

// ---------------------------------------------------------------------------
// Hostname, /etc/hosts, /etc/resolv.conf, getaddrinfo, and libresolv backends
// ---------------------------------------------------------------------------

fn host_short_and_fqdn() -> (String, String, String) {
    // The guest is not joined to a DNS domain. Match GetComputerNameEx
    // even when the host machine has its own name and search domains.
    let name = crate::config::app_config().computer_name;
    (name.clone(), name, String::new())
}

/// Global resolver configuration shared with IP Helper's adapter view.
/// The file is a process-wide fallback, not a per-interface override.
pub(super) struct ResolvConfig {
    pub(super) servers_v4: Vec<[u8; 4]>,
    pub(super) servers_v6: Vec<[u8; 16]>,
    pub(super) search: Vec<String>,
}

pub(super) fn parse_resolv_conf() -> ResolvConfig {
    let mut cfg = ResolvConfig {
        servers_v4: Vec::new(),
        servers_v6: Vec::new(),
        search: Vec::new(),
    };
    let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") else {
        return cfg;
    };
    for line in text.lines() {
        let clean = line.split(['#', ';']).next().unwrap_or("").trim();
        if clean.is_empty() {
            continue;
        }
        let mut parts = clean.split_whitespace();
        let Some(kw) = parts.next() else { continue };
        match kw {
            "nameserver" => {
                if let Some(ip_str) = parts.next() {
                    if let Ok(v4) = ip_str.parse::<Ipv4Addr>() {
                        cfg.servers_v4.push(v4.octets());
                    } else if let Ok(v6) = ip_str.parse::<Ipv6Addr>() {
                        cfg.servers_v6.push(v6.octets());
                    }
                }
            }
            "search" | "domain" => {
                for dom in parts {
                    if !cfg.search.iter().any(|s| s.eq_ignore_ascii_case(dom)) {
                        cfg.search.push(dom.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    cfg
}

unsafe fn query_etc_hosts(name: &str, qtype: WORD) -> Result<*mut u8, LONG> {
    let Ok(text) = std::fs::read_to_string("/etc/hosts") else {
        return Err(DNS_ERROR_RECORD_DOES_NOT_EXIST);
    };
    let mut head: *mut u8 = std::ptr::null_mut();
    let mut tail: *mut u8 = std::ptr::null_mut();

    for line in text.lines() {
        let clean = line.split('#').next().unwrap_or("").trim();
        if clean.is_empty() {
            continue;
        }
        let mut parts = clean.split_whitespace();
        let Some(addr_str) = parts.next() else { continue };
        let Some(canonical) = parts.next() else { continue };
        let aliases: Vec<&str> = parts.collect();

        let matched_canonical = canonical.eq_ignore_ascii_case(name);
        let matched_alias = aliases.iter().find(|a| a.eq_ignore_ascii_case(name)).copied();
        if !matched_canonical && matched_alias.is_none() {
            continue;
        }

        match qtype {
            DNS_TYPE_A => {
                if let Ok(v4) = addr_str.parse::<Ipv4Addr>() {
                    let ip_net = u32::from_ne_bytes(v4.octets());
                    if let Some(alias) = matched_alias {
                        if !matched_canonical {
                            append_record(
                                &mut head,
                                &mut tail,
                                create_cname_record(alias, canonical, DEFAULT_TTL_HOSTS, DNS_CHARSET_UTF8, 0x30),
                            );
                        }
                    }
                    append_record(
                        &mut head,
                        &mut tail,
                        create_a_record(canonical, ip_net, DEFAULT_TTL_HOSTS, DNS_CHARSET_UTF8, 0x20),
                    );
                }
            }
            DNS_TYPE_AAAA => {
                if let Ok(v6) = addr_str.parse::<Ipv6Addr>() {
                    if let Some(alias) = matched_alias {
                        if !matched_canonical {
                            append_record(
                                &mut head,
                                &mut tail,
                                create_cname_record(alias, canonical, DEFAULT_TTL_HOSTS, DNS_CHARSET_UTF8, 0x30),
                            );
                        }
                    }
                    append_record(
                        &mut head,
                        &mut tail,
                        create_aaaa_record(canonical, v6.octets(), DEFAULT_TTL_HOSTS, DNS_CHARSET_UTF8, 0x20),
                    );
                }
            }
            DNS_TYPE_CNAME => {
                if let Some(alias) = matched_alias {
                    if !matched_canonical {
                        append_record(
                            &mut head,
                            &mut tail,
                            create_cname_record(alias, canonical, DEFAULT_TTL_HOSTS, DNS_CHARSET_UTF8, 0x30),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    if head.is_null() {
        Err(DNS_ERROR_RECORD_DOES_NOT_EXIST)
    } else {
        Ok(head)
    }
}

unsafe fn query_via_getaddrinfo(name: &str, qtype: WORD) -> Result<*mut u8, LONG> {
    let Ok(c_name) = CString::new(name) else {
        return Err(ERROR_INVALID_NAME as LONG);
    };
    let mut hints: libc::addrinfo = std::mem::zeroed();
    hints.ai_family = match qtype {
        DNS_TYPE_A => libc::AF_INET,
        DNS_TYPE_AAAA => libc::AF_INET6,
        DNS_TYPE_ANY | DNS_TYPE_CNAME => libc::AF_UNSPEC,
        _ => return Err(DNS_ERROR_RCODE_NOT_IMPLEMENTED),
    };
    hints.ai_socktype = libc::SOCK_STREAM;
    hints.ai_flags = libc::AI_CANONNAME;

    let mut res: *mut libc::addrinfo = std::ptr::null_mut();
    let rc = libc::getaddrinfo(c_name.as_ptr(), std::ptr::null(), &hints, &mut res);
    if rc != 0 || res.is_null() {
        return Err(match rc {
            libc::EAI_AGAIN => DNS_ERROR_RCODE_SERVER_FAILURE,
            libc::EAI_MEMORY => ERROR_NOT_ENOUGH_MEMORY as LONG,
            libc::EAI_NONAME => DNS_ERROR_RCODE_NAME_ERROR,
            _ => DNS_INFO_NO_RECORDS,
        });
    }

    let mut head: *mut u8 = std::ptr::null_mut();
    let mut tail: *mut u8 = std::ptr::null_mut();
    let mut seen_v4: Vec<[u8; 4]> = Vec::new();
    let mut seen_v6: Vec<[u8; 16]> = Vec::new();

    let canon = if !(*res).ai_canonname.is_null() {
        std::ffi::CStr::from_ptr((*res).ai_canonname)
            .to_string_lossy()
            .into_owned()
    } else {
        name.to_string()
    };

    if qtype == DNS_TYPE_CNAME {
        if !canon.is_empty() && !dns_name_compare_str(&canon, name) {
            append_record(
                &mut head,
                &mut tail,
                create_cname_record(name, &canon, DEFAULT_TTL_RESOLV, DNS_CHARSET_UTF8, 0),
            );
        }
        libc::freeaddrinfo(res);
        return if head.is_null() {
            Err(DNS_INFO_NO_RECORDS)
        } else {
            Ok(head)
        };
    }

    let mut cur = res;
    while !cur.is_null() {
        let ai = &*cur;
        if !ai.ai_addr.is_null() {
            let fam = (*ai.ai_addr).sa_family as i32;
            if fam == libc::AF_INET && (qtype == DNS_TYPE_A || qtype == DNS_TYPE_ANY) {
                let sa = &*(ai.ai_addr as *const libc::sockaddr_in);
                let octets = sa.sin_addr.s_addr.to_ne_bytes();
                if !seen_v4.contains(&octets) {
                    seen_v4.push(octets);
                    let r = create_a_record(
                        name,
                        sa.sin_addr.s_addr,
                        DEFAULT_TTL_RESOLV,
                        DNS_CHARSET_UTF8,
                        0,
                    );
                    append_record(&mut head, &mut tail, r);
                }
            } else if fam == libc::AF_INET6 && (qtype == DNS_TYPE_AAAA || qtype == DNS_TYPE_ANY) {
                let sa6 = &*(ai.ai_addr as *const libc::sockaddr_in6);
                let octets = sa6.sin6_addr.s6_addr;
                if !seen_v6.contains(&octets) {
                    seen_v6.push(octets);
                    let r = create_aaaa_record(
                        name,
                        octets,
                        DEFAULT_TTL_RESOLV,
                        DNS_CHARSET_UTF8,
                        0,
                    );
                    append_record(&mut head, &mut tail, r);
                }
            }
        }
        cur = ai.ai_next;
    }

    libc::freeaddrinfo(res);
    if head.is_null() {
        Err(DNS_INFO_NO_RECORDS)
    } else {
        Ok(head)
    }
}

type ResQueryFn = unsafe extern "C" fn(
    dname: *const libc::c_char,
    class: libc::c_int,
    rtype: libc::c_int,
    answer: *mut u8,
    anslen: libc::c_int,
) -> libc::c_int;

fn load_res_query() -> Option<ResQueryFn> {
    static FN_PTR: OnceLock<Option<usize>> = OnceLock::new();
    let ptr = *FN_PTR.get_or_init(|| unsafe {
        let lib = CString::new("/usr/lib/libresolv.9.dylib").ok()?;
        let handle = libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
        let sym_name = CString::new("res_9_query").ok()?;
        let sym = if !handle.is_null() {
            libc::dlsym(handle, sym_name.as_ptr())
        } else {
            libc::dlsym(libc::RTLD_DEFAULT, sym_name.as_ptr())
        };
        if sym.is_null() { None } else { Some(sym as usize) }
    });
    ptr.map(|addr| unsafe { std::mem::transmute::<usize, ResQueryFn>(addr) })
}

unsafe fn query_via_wire_libresolv(name: &str, qtype: WORD) -> Result<*mut u8, LONG> {
    let Some(res_query_fn) = load_res_query() else {
        return Err(DNS_ERROR_RCODE_NOT_IMPLEMENTED);
    };
    let Ok(c_name) = CString::new(name) else {
        return Err(ERROR_INVALID_NAME as LONG);
    };
    let mut answer = vec![0u8; 4096];
    let n = res_query_fn(c_name.as_ptr(), 1 /* C_IN */, qtype as libc::c_int, answer.as_mut_ptr(), answer.len() as libc::c_int);
    if n < DNS_MESSAGE_HEADER_SIZE as libc::c_int {
        return Err(DNS_ERROR_RCODE_NAME_ERROR);
    }
    let len = (n as usize).min(answer.len());
    // Byte-flip DNS_HEADER 16-bit counts from network order to host order before extraction.
    for off in [0usize, 4, 6, 8, 10] {
        let v = u16::from_be_bytes([answer[off], answer[off + 1]]);
        let le = v.to_le_bytes();
        answer[off] = le[0];
        answer[off + 1] = le[1];
    }
    let rcode = answer[3] & 0x0f;
    match rcode {
        0 => {
            let mut out: *mut u8 = std::ptr::null_mut();
            let status = extract_message_records_impl(answer.as_ptr(), len as WORD, DNS_CHARSET_UTF8, &mut out);
            if status == ERROR_SUCCESS as LONG {
                Ok(out)
            } else {
                Err(status)
            }
        }
        1 => Err(DNS_ERROR_RCODE_FORMAT_ERROR),
        2 => Err(DNS_ERROR_RCODE_SERVER_FAILURE),
        3 => Err(DNS_ERROR_RCODE_NAME_ERROR),
        4 => Err(DNS_ERROR_RCODE_NOT_IMPLEMENTED),
        5 => Err(DNS_ERROR_RCODE_REFUSED),
        6 => Err(DNS_ERROR_RCODE_YXDOMAIN),
        7 => Err(DNS_ERROR_RCODE_YXRRSET),
        8 => Err(DNS_ERROR_RCODE_NXRRSET),
        9 => Err(DNS_ERROR_RCODE_NOTAUTH),
        10 => Err(DNS_ERROR_RCODE_NOTZONE),
        _ => Err(DNS_ERROR_RCODE),
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

/// Wine 12.0-rc2 dlls/dnsapi/dnsapi.spec lists this export without a
/// prototype. Its DWORD WINAPI(void) declaration is in the published
/// windns_undoc.h. Share the resolver's guest clock, including frozen time.
pub unsafe extern "win64" fn GetCurrentTimeInSeconds() -> DWORD {
    now_unix_secs() as DWORD
}

// Opaque guest-local update contexts. Never accept a stale token or use
// caller-supplied credentials to authenticate as the host.
static DNS_CONTEXTS: Mutex<std::collections::BTreeSet<usize>> =
    Mutex::new(std::collections::BTreeSet::new());

fn valid_update_context(context: HANDLE) -> bool {
    context.is_null() || DNS_CONTEXTS.lock().unwrap_or_else(|e| e.into_inner()).contains(&(context as usize))
}

pub unsafe extern "win64" fn DnsAcquireContextHandle_A(
    flags: DWORD,
    cred: LPVOID,
    context: *mut HANDLE,
) -> LONG {
    if context.is_null() || crate::kernel32::memory::inaccessible(context as usize, std::mem::size_of::<HANDLE>(), true).is_some() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    context.write_unaligned(std::ptr::null_mut());
    if flags != 0 || !cred.is_null() {
        return ERROR_NOT_SUPPORTED as LONG;
    }
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0xD450_0001);
    let mut live = DNS_CONTEXTS.lock().unwrap_or_else(|e| e.into_inner());
    if live.len() >= 4096 { return ERROR_NOT_ENOUGH_MEMORY as LONG; }
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    live.insert(id);
    context.write_unaligned(id as HANDLE);
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn DnsAcquireContextHandle_UTF8(
    flags: DWORD,
    cred: LPVOID,
    context: *mut HANDLE,
) -> LONG {
    DnsAcquireContextHandle_A(flags, cred, context)
}

pub unsafe extern "win64" fn DnsAcquireContextHandle_W(
    flags: DWORD,
    cred: LPVOID,
    context: *mut HANDLE,
) -> LONG {
    DnsAcquireContextHandle_A(flags, cred, context)
}

pub unsafe extern "win64" fn DnsReleaseContextHandle(context: HANDLE) {
    DNS_CONTEXTS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(context as usize));
}

pub unsafe extern "win64" fn DnsFlushResolverCache() {
    cache_flush_all();
}

pub unsafe extern "win64" fn DnsFlushResolverCacheEntry_A(entry: LPCSTR) -> BOOL {
    if entry.is_null() {
        return FALSE;
    }
    let name = read_ansi_z(entry, DEFAULT_MAX_STR_LEN);
    cache_flush_entry(&name);
    TRUE
}

pub unsafe extern "win64" fn DnsFlushResolverCacheEntry_UTF8(entry: LPCSTR) -> BOOL {
    DnsFlushResolverCacheEntry_A(entry)
}

pub unsafe extern "win64" fn DnsFlushResolverCacheEntry_W(entry: LPCWSTR) -> BOOL {
    if entry.is_null() {
        return FALSE;
    }
    let name = read_wide_z(entry, DEFAULT_MAX_STR_LEN);
    cache_flush_entry(&name);
    TRUE
}

pub unsafe extern "win64" fn DnsGetCacheDataTable(entry_out: *mut *mut DnsCacheEntry) -> BOOL {
    if entry_out.is_null() {
        return FALSE;
    }
    let map = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
    let now = now_unix_secs();
    let live: Vec<(String, WORD)> = map
        .iter()
        .filter(|(_, v)| now.saturating_sub(v.updated_secs) <= v.ttl as u64)
        .map(|(k, v)| (v.name.clone(), k.r#type))
        .collect();
    drop(map);

    if live.is_empty() {
        std::ptr::write_unaligned(entry_out, std::ptr::null_mut());
        return FALSE;
    }

    let wide_names: Vec<Vec<u16>> = live
        .iter()
        .map(|(n, _)| n.encode_utf16().chain(std::iter::once(0)).collect())
        .collect();
    let entry_bytes = live.len() * std::mem::size_of::<DnsCacheEntry>();
    let str_units: usize = wide_names.iter().map(Vec::len).sum();
    let total = entry_bytes + str_units * 2;
    let raw = alloc_heap_zero(total);
    if raw.is_null() {
        return FALSE;
    }

    let entries_base = raw as *mut DnsCacheEntry;
    let mut str_cur = raw.add(entry_bytes) as *mut u16;
    for (i, ((_, qtype), wname)) in live.iter().zip(wide_names.iter()).enumerate() {
        let next = if i + 1 == live.len() {
            std::ptr::null_mut()
        } else {
            entries_base.add(i + 1)
        };
        for (j, &u) in wname.iter().enumerate() {
            std::ptr::write_unaligned(str_cur.add(j), u);
        }
        std::ptr::write_unaligned(
            entries_base.add(i),
            DnsCacheEntry {
                next,
                name: str_cur as *const u16,
                r#type: *qtype,
                data_length: 0,
                flags: 0,
            },
        );
        str_cur = str_cur.add(wname.len());
    }

    std::ptr::write_unaligned(entry_out, entries_base);
    TRUE
}

pub unsafe extern "win64" fn DnsNameCompare_A(name1: LPCSTR, name2: LPCSTR) -> BOOL {
    if name1.is_null() && name2.is_null() {
        return TRUE;
    }
    if name1.is_null() || name2.is_null() {
        return FALSE;
    }
    use crate::kernel32::memory::read_terminated_text;
    let Ok(s1) = read_terminated_text(name1 as usize, false, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    let Ok(s2) = read_terminated_text(name2 as usize, false, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    dns_name_compare_str(&s1, &s2) as BOOL
}

pub unsafe extern "win64" fn DnsNameCompare_W(name1: LPCWSTR, name2: LPCWSTR) -> BOOL {
    if name1.is_null() || name2.is_null() {
        return (name1 == name2) as BOOL;
    }
    let Some(first) = wide_name_bytes(name1, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    let Some(second) = wide_name_bytes(name2, DEFAULT_MAX_STR_LEN) else {
        return FALSE;
    };
    let comparable = |bytes| wide_name_units(bytes)
        .rev()
        .skip_while(|&c| c == b'.' as u16)
        .map(crate::strings::wupper);
    comparable(&first).eq(comparable(&second)) as BOOL
}

pub unsafe extern "win64" fn DnsValidateName_A(name: LPCSTR, format: u32) -> LONG {
    // A valid UTF-16 unit consumes at most three UTF-8 bytes. A surrogate
    // pair consumes four bytes for two units.
    let Ok(text) = crate::kernel32::memory::read_terminated_text(
        name as usize, false, 3 * DNS_MAX_NAME_LENGTH + 1,
    ) else {
        return ERROR_INVALID_NAME as LONG;
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    dns_validate_name_units(&units, format)
}

pub unsafe extern "win64" fn DnsValidateName_UTF8(name: LPCSTR, format: u32) -> LONG {
    DnsValidateName_A(name, format)
}

pub unsafe extern "win64" fn DnsValidateName_W(name: LPCWSTR, format: u32) -> LONG {
    let Some(bytes) = wide_name_bytes(name, DNS_MAX_NAME_LENGTH + 1) else {
        return ERROR_INVALID_NAME as LONG;
    };
    let units: Vec<u16> = wide_name_units(&bytes).collect();
    dns_validate_name_units(&units, format)
}

// wDataLength counts the payload representation. It may include name
// metadata which is not stored inline. Read only fields that fit the
// declared record and never use a caller's TXT count as an allocation size.
#[derive(Clone, Copy)]
struct RecordView {
    base: *const u8,
    header: DnsRecordHeader,
    inline: usize,
}

unsafe fn checked_record(base: *const u8) -> Option<RecordView> {
    checked_record_bounded(base, usize::MAX)
}

unsafe fn checked_record_bounded(base: *const u8, capacity: usize) -> Option<RecordView> {
    use crate::kernel32::memory::inaccessible;
    let available = capacity.checked_sub(DNS_RECORD_HEADER_SIZE)?;
    if base.is_null() || inaccessible(base as usize, DNS_RECORD_HEADER_SIZE, false).is_some() {
        return None;
    }
    let header = rd_hdr(base);
    let declared = header.w_data_length as usize;
    let data = (base as usize).checked_add(DNS_RECORD_HEADER_SIZE)?;
    let (minimum, size) = match header.w_type {
        DNS_TYPE_PTR | DNS_TYPE_NS | DNS_TYPE_CNAME | DNS_TYPE_MB | DNS_TYPE_MD
        | DNS_TYPE_MF | DNS_TYPE_MG | DNS_TYPE_MR => (8, 8),
        DNS_TYPE_MINFO | DNS_TYPE_RP => (16, 16),
        DNS_TYPE_MX | DNS_TYPE_AFSDB | DNS_TYPE_RT => (10, 16),
        DNS_TYPE_SOA => (36, 40),
        DNS_TYPE_SRV => (14, 16),
        DNS_TYPE_WINSR => (24, 24),
        DNS_TYPE_NXT => (10, declared),
        DNS_TYPE_SIG => (32, declared),
        DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25 => {
            if declared < 4 || available < 4 || inaccessible(data, 4, false).is_some() {
                return None;
            }
            let count = rd_data_u32(base, 0) as usize;
            let bytes = count.checked_mul(8)?.checked_add(8)?;
            (if count == 0 { 4 } else { bytes }, bytes)
        }
        _ => (0, declared),
    };
    let inline = declared.min(size);
    if declared < minimum || inline > available || (inline != 0 && inaccessible(data, inline, false).is_some()) {
        return None;
    }
    Some(RecordView { base, header, inline })
}

// Snapshot links before copying, detaching, or freeing anything. A cycle or
// an unreadable successor invalidates the chain without mutating the caller.
unsafe fn checked_record_set(mut base: *const u8) -> Option<Vec<RecordView>> {
    let mut known = std::collections::HashSet::new();
    let mut records = Vec::new();
    while !base.is_null() {
        known.try_reserve(1).ok()?;
        if !known.insert(base) {
            return None;
        }
        let view = checked_record(base)?;
        records.try_reserve(1).ok()?;
        records.push(view);
        base = view.header.p_next;
    }
    Some(records)
}

pub unsafe extern "win64" fn DnsRecordCompare(r1: *const u8, r2: *const u8) -> BOOL {
    let (Some(first), Some(second)) = (checked_record(r1), checked_record(r2)) else {
        return FALSE;
    };
    compare_records(first, second, false)
}

unsafe fn compare_records(first: RecordView, second: RecordView, as_set: bool) -> BOOL {
    let (r1, r2) = (first.base, second.base);
    let (h1, h2) = (first.header, second.header);
    // Set comparison converts both records to the same representation, as
    // DnsRecordCopyEx does. Single-record comparison checks exact lengths.
    if h1.w_type != h2.w_type
        || first.inline != second.inline
        || (!as_set && h1.w_data_length != h2.w_data_length)
        || !flags_equal_ignoring_charset(h1.flags, h2.flags)
        || h1.dw_reserved != h2.dw_reserved
    {
        return FALSE;
    }

    let cs1 = flags_charset(h1.flags);
    let cs2 = flags_charset(h2.flags);
    if !eq_str_ci_charset(h1.p_name, cs1, h2.p_name, cs2) {
        return FALSE;
    }

    let data_len = first.inline;
    let eq_inline_bytes = |offset: usize, len: usize| -> bool {
        if offset.checked_add(len).is_none_or(|end| end > data_len) {
            return false;
        }
        if len == 0 {
            return true;
        }
        std::slice::from_raw_parts(r1.add(DNS_RECORD_HEADER_SIZE + offset), len)
            == std::slice::from_raw_parts(r2.add(DNS_RECORD_HEADER_SIZE + offset), len)
    };
    let eq_opt_ptr_bytes = |p1: *const u8, p2: *const u8, len: usize| -> bool {
        if len == 0 {
            return true;
        }
        if p1.is_null() || p2.is_null()
            || crate::kernel32::memory::inaccessible(p1 as usize, len, false).is_some()
            || crate::kernel32::memory::inaccessible(p2 as usize, len, false).is_some()
        {
            return false;
        }
        std::slice::from_raw_parts(p1, len) == std::slice::from_raw_parts(p2, len)
    };

    let matched = match h1.w_type {
        DNS_TYPE_A => data_len >= 4 && rd_data_u32(r1, 0) == rd_data_u32(r2, 0),
        DNS_TYPE_AAAA => eq_inline_bytes(0, 16),
        DNS_TYPE_SOA => {
            data_len >= 36
                && rd_data_u32(r1, 16) == rd_data_u32(r2, 16)
                && rd_data_u32(r1, 20) == rd_data_u32(r2, 20)
                && rd_data_u32(r1, 24) == rd_data_u32(r2, 24)
                && rd_data_u32(r1, 28) == rd_data_u32(r2, 28)
                && rd_data_u32(r1, 32) == rd_data_u32(r2, 32)
                && eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2)
                && eq_str_ci_charset(rd_data_ptr(r1, 8), cs1, rd_data_ptr(r2, 8), cs2)
        }
        DNS_TYPE_PTR
        | DNS_TYPE_NS
        | DNS_TYPE_CNAME
        | DNS_TYPE_MB
        | DNS_TYPE_MD
        | DNS_TYPE_MF
        | DNS_TYPE_MG
        | DNS_TYPE_MR => data_len >= 8 && eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2),
        DNS_TYPE_MINFO | DNS_TYPE_RP => {
            data_len >= 16
                && eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2)
                && eq_str_ci_charset(rd_data_ptr(r1, 8), cs1, rd_data_ptr(r2, 8), cs2)
        }
        DNS_TYPE_MX | DNS_TYPE_AFSDB | DNS_TYPE_RT => {
            data_len >= 10
                && rd_data_u16(r1, 8) == rd_data_u16(r2, 8)
                && eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2)
        }
        DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25 => {
            if data_len < 4 {
                false
            } else {
                let c1 = rd_data_u32(r1, 0);
                let c2 = rd_data_u32(r2, 0);
                let needed_ok = c1 == 0
                    || (c1 as usize)
                        .checked_mul(8)
                        .and_then(|b| b.checked_add(8))
                        .is_some_and(|end| end <= data_len);
                c1 == c2
                    && needed_ok
                    && (0..c1 as usize).all(|i| {
                        eq_str_ci_charset(
                            rd_data_ptr(r1, 8 + i * 8),
                            cs1,
                            rd_data_ptr(r2, 8 + i * 8),
                            cs2,
                        )
                    })
            }
        }
        DNS_TYPE_NULL => {
            if data_len < 4 {
                false
            } else {
                let n1 = rd_data_u32(r1, 0);
                let n2 = rd_data_u32(r2, 0);
                n1 == n2 && eq_inline_bytes(4, n1 as usize)
            }
        }
        DNS_TYPE_OPT => {
            if data_len < 4 {
                false
            } else {
                let n1 = rd_data_u16(r1, 0);
                let n2 = rd_data_u16(r2, 0);
                n1 == n2 && eq_inline_bytes(4, n1 as usize)
            }
        }
        DNS_TYPE_KEY => {
            if data_len < 8 {
                false
            } else {
                let len1 = rd_data_u16(r1, 4);
                let len2 = rd_data_u16(r2, 4);
                rd_data_u16(r1, 0) == rd_data_u16(r2, 0)
                    && rd_data_u8(r1, 2) == rd_data_u8(r2, 2)
                    && rd_data_u8(r1, 3) == rd_data_u8(r2, 3)
                    && len1 == len2
                    && eq_inline_bytes(8, len1 as usize)
            }
        }
        DNS_TYPE_SIG => {
            if data_len < 32 {
                false
            } else {
                let sl1 = rd_data_u16(r1, 18);
                let sl2 = rd_data_u16(r2, 18);
                eq_str_ci_charset(rd_data_ptr(r1, 24), cs1, rd_data_ptr(r2, 24), cs2)
                    && rd_data_u16(r1, 0) == rd_data_u16(r2, 0)
                    && rd_data_u8(r1, 2) == rd_data_u8(r2, 2)
                    && rd_data_u8(r1, 3) == rd_data_u8(r2, 3)
                    && rd_data_u32(r1, 4) == rd_data_u32(r2, 4)
                    && rd_data_u32(r1, 8) == rd_data_u32(r2, 8)
                    && rd_data_u32(r1, 12) == rd_data_u32(r2, 12)
                    && rd_data_u16(r1, 16) == rd_data_u16(r2, 16)
                    && sl1 == sl2
                    && eq_inline_bytes(32, sl1 as usize)
            }
        }
        DNS_TYPE_ATMA => eq_inline_bytes(0, 1 + DNS_ATMA_MAX_ADDR_LENGTH),
        DNS_TYPE_NXT => {
            if data_len < 10 {
                false
            } else {
                let n1 = rd_data_u16(r1, 8);
                let n2 = rd_data_u16(r2, 8);
                let extra = data_len - 10;
                eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2)
                    && n1 == n2
                    && eq_inline_bytes(10, extra)
            }
        }
        DNS_TYPE_SRV => {
            data_len >= 14
                && eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2)
                && rd_data_u16(r1, 8) == rd_data_u16(r2, 8)
                && rd_data_u16(r1, 10) == rd_data_u16(r2, 10)
                && rd_data_u16(r1, 12) == rd_data_u16(r2, 12)
        }
        DNS_TYPE_WINS => {
            if data_len < 16 {
                false
            } else {
                let extra = data_len - 16;
                rd_data_u32(r1, 0) == rd_data_u32(r2, 0)
                    && rd_data_u32(r1, 4) == rd_data_u32(r2, 4)
                    && rd_data_u32(r1, 8) == rd_data_u32(r2, 8)
                    && rd_data_u32(r1, 12) == rd_data_u32(r2, 12)
                    && eq_inline_bytes(16, extra)
            }
        }
        DNS_TYPE_WINSR => {
            data_len >= 24
                && rd_data_u32(r1, 0) == rd_data_u32(r2, 0)
                && rd_data_u32(r1, 4) == rd_data_u32(r2, 4)
                && rd_data_u32(r1, 8) == rd_data_u32(r2, 8)
                && eq_str_ci_charset(rd_data_ptr(r1, 16), cs1, rd_data_ptr(r2, 16), cs2)
        }
        DNS_TYPE_TKEY => {
            if data_len < 56 {
                false
            } else {
                let kl1 = rd_data_u16(r1, 44) as usize;
                let ol1 = rd_data_u16(r1, 46) as usize;
                eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2)
                    && rd_data_u32(r1, 32) == rd_data_u32(r2, 32)
                    && rd_data_u32(r1, 36) == rd_data_u32(r2, 36)
                    && rd_data_u16(r1, 40) == rd_data_u16(r2, 40)
                    && rd_data_u16(r1, 42) == rd_data_u16(r2, 42)
                    && kl1 == rd_data_u16(r2, 44) as usize
                    && ol1 == rd_data_u16(r2, 46) as usize
                    && rd_data_u8(r1, 48) == rd_data_u8(r2, 48)
                    && rd_data_u32(r1, 52) == rd_data_u32(r2, 52)
                    && eq_opt_ptr_bytes(rd_data_ptr(r1, 16), rd_data_ptr(r2, 16), kl1)
                    && eq_opt_ptr_bytes(rd_data_ptr(r1, 24), rd_data_ptr(r2, 24), ol1)
            }
        }
        DNS_TYPE_TSIG => {
            if data_len < 56 {
                false
            } else {
                let sl1 = rd_data_u16(r1, 46) as usize;
                let ol1 = rd_data_u16(r1, 48) as usize;
                eq_str_ci_charset(rd_data_ptr(r1, 0), cs1, rd_data_ptr(r2, 0), cs2)
                    && rd_data_u64(r1, 32) == rd_data_u64(r2, 32)
                    && rd_data_u16(r1, 40) == rd_data_u16(r2, 40)
                    && rd_data_u16(r1, 42) == rd_data_u16(r2, 42)
                    && rd_data_u16(r1, 44) == rd_data_u16(r2, 44)
                    && sl1 == rd_data_u16(r2, 46) as usize
                    && ol1 == rd_data_u16(r2, 48) as usize
                    && rd_data_u8(r1, 50) == rd_data_u8(r2, 50)
                    && rd_data_u32(r1, 52) == rd_data_u32(r2, 52)
                    && eq_opt_ptr_bytes(rd_data_ptr(r1, 16), rd_data_ptr(r2, 16), sl1)
                    && eq_opt_ptr_bytes(rd_data_ptr(r1, 24), rd_data_ptr(r2, 24), ol1)
            }
        }
        DNS_TYPE_LOC => eq_inline_bytes(0, 20),
        _ => false,
    };

    if matched { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn DnsRecordCopyEx(
    src: *const u8,
    char_set_in: u32,
    char_set_out: u32,
) -> *mut u8 {
    let Some(view) = checked_record(src) else {
        return std::ptr::null_mut();
    };
    copy_record(view, char_set_in, char_set_out)
}

unsafe fn copy_record(view: RecordView, char_set_in: u32, char_set_out: u32) -> *mut u8 {
    let RecordView { base: src, header: src_hdr, inline: data_bytes } = view;
    let copy_len = DNS_RECORD_HEADER_SIZE + data_bytes;
    let dst = alloc_record_raw(data_bytes);
    if dst.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(src, dst, copy_len);

    let src_cs = flags_charset(src_hdr.flags);
    let in_cs = if matches!(src_cs, DNS_CHARSET_UNICODE | DNS_CHARSET_UTF8 | DNS_CHARSET_ANSI) {
        src_cs
    } else {
        char_set_in
    };

    let mut dst_hdr = src_hdr;
    dst_hdr.p_next = std::ptr::null_mut();
    dst_hdr.flags = flags_with_charset(src_hdr.flags, char_set_out);
    dst_hdr.p_name = dup_str_charset(src_hdr.p_name, in_cs, char_set_out);
    if dst_hdr.p_name.is_null() && !src_hdr.p_name.is_null() {
        crate::heap::free(dst as LPVOID);
        return std::ptr::null_mut();
    }

    let ok = match src_hdr.w_type {
        DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25 => {
            let count = data_bytes.saturating_sub(8) / 8;
            wr_data_u32(dst, 0, count as u32);
            let mut all_ok = true;
            for i in 0..count {
                let s = rd_data_ptr(src, 8 + i * 8);
                let d = dup_str_charset(s, in_cs, char_set_out);
                if d.is_null() && !s.is_null() {
                    for j in 0..i {
                        crate::heap::free(rd_data_ptr(dst, 8 + j * 8) as LPVOID);
                    }
                    all_ok = false;
                    break;
                }
                wr_data_ptr(dst, 8 + i * 8, d);
            }
            if all_ok {
                dst_hdr.w_data_length = (8 + count * 8) as u16;
            }
            all_ok
        }
        DNS_TYPE_MINFO | DNS_TYPE_RP => {
            let s1 = rd_data_ptr(src, 0);
            let s2 = rd_data_ptr(src, 8);
            let d1 = dup_str_charset(s1, in_cs, char_set_out);
            let d2 = dup_str_charset(s2, in_cs, char_set_out);
            if (d1.is_null() && !s1.is_null()) || (d2.is_null() && !s2.is_null()) {
                crate::heap::free(d1 as LPVOID);
                crate::heap::free(d2 as LPVOID);
                false
            } else {
                wr_data_ptr(dst, 0, d1);
                wr_data_ptr(dst, 8, d2);
                dst_hdr.w_data_length = 16;
                true
            }
        }
        DNS_TYPE_AFSDB | DNS_TYPE_RT | DNS_TYPE_MX => {
            let s = rd_data_ptr(src, 0);
            let d = dup_str_charset(s, in_cs, char_set_out);
            if d.is_null() && !s.is_null() {
                false
            } else {
                wr_data_ptr(dst, 0, d);
                dst_hdr.w_data_length = 16;
                true
            }
        }
        DNS_TYPE_NXT => {
            let s = rd_data_ptr(src, 0);
            let d = dup_str_charset(s, in_cs, char_set_out);
            if d.is_null() && !s.is_null() {
                false
            } else {
                wr_data_ptr(dst, 0, d);
                true
            }
        }
        DNS_TYPE_CNAME
        | DNS_TYPE_MB
        | DNS_TYPE_MD
        | DNS_TYPE_MF
        | DNS_TYPE_MG
        | DNS_TYPE_MR
        | DNS_TYPE_NS
        | DNS_TYPE_PTR => {
            let s = rd_data_ptr(src, 0);
            let d = dup_str_charset(s, in_cs, char_set_out);
            if d.is_null() && !s.is_null() {
                false
            } else {
                wr_data_ptr(dst, 0, d);
                dst_hdr.w_data_length = 8;
                true
            }
        }
        DNS_TYPE_SIG => {
            let s = rd_data_ptr(src, 24);
            let d = dup_str_charset(s, in_cs, char_set_out);
            if d.is_null() && !s.is_null() {
                false
            } else {
                wr_data_ptr(dst, 24, d);
                true
            }
        }
        DNS_TYPE_SOA => {
            let s1 = rd_data_ptr(src, 0);
            let s2 = rd_data_ptr(src, 8);
            let d1 = dup_str_charset(s1, in_cs, char_set_out);
            let d2 = dup_str_charset(s2, in_cs, char_set_out);
            if (d1.is_null() && !s1.is_null()) || (d2.is_null() && !s2.is_null()) {
                crate::heap::free(d1 as LPVOID);
                crate::heap::free(d2 as LPVOID);
                false
            } else {
                wr_data_ptr(dst, 0, d1);
                wr_data_ptr(dst, 8, d2);
                dst_hdr.w_data_length = 40;
                true
            }
        }
        DNS_TYPE_SRV => {
            let s = rd_data_ptr(src, 0);
            let d = dup_str_charset(s, in_cs, char_set_out);
            if d.is_null() && !s.is_null() {
                false
            } else {
                wr_data_ptr(dst, 0, d);
                dst_hdr.w_data_length = 16;
                true
            }
        }
        DNS_TYPE_WINSR => {
            let s = rd_data_ptr(src, 16);
            let d = dup_str_charset(s, in_cs, char_set_out);
            if d.is_null() && !s.is_null() {
                false
            } else {
                wr_data_ptr(dst, 16, d);
                dst_hdr.w_data_length = 24;
                true
            }
        }
        _ => true,
    };

    if !ok {
        crate::heap::free(dst_hdr.p_name as LPVOID);
        crate::heap::free(dst as LPVOID);
        return std::ptr::null_mut();
    }

    wr_hdr(dst, dst_hdr);
    dst
}

pub unsafe extern "win64" fn DnsRecordSetCopyEx(
    src_set: *const u8,
    char_set_in: u32,
    char_set_out: u32,
) -> *mut u8 {
    let mut head: *mut u8 = std::ptr::null_mut();
    let mut tail: *mut u8 = std::ptr::null_mut();
    let Some(records) = checked_record_set(src_set) else {
        return std::ptr::null_mut();
    };
    for view in records {
        let copied = copy_record(view, char_set_in, char_set_out);
        if copied.is_null() {
            DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
            return std::ptr::null_mut();
        }
        append_record(&mut head, &mut tail, copied);
    }
    head
}

pub unsafe extern "win64" fn DnsRecordListFree(list: *mut u8, free_type: u32) {
    if list.is_null() {
        return;
    }
    match free_type {
        DNS_FREE_RECORD_LIST => {
            // Snapshot every link and nested pointer before freeing anything:
            // a malformed string slot can alias a later record, and allocator
            // callbacks may reenter the DNS APIs.
            let mut nodes = std::collections::HashSet::new();
            let mut strings = std::collections::HashSet::new();
            let mut cur = list as *const u8;
            while !cur.is_null() {
                let Some(capacity) = zone137::record_capacity(cur as usize) else { return };
                if capacity < DNS_RECORD_HEADER_SIZE || nodes.len() >= 65_536 || !nodes.insert(cur) {
                    return;
                }
                let Some(record) = checked_record_bounded(cur, capacity) else { return };
                let hdr = record.header;
                strings.insert(hdr.p_name as usize);
                let mut field = |offset| {
                    strings.insert(rd_data_ptr(cur, offset) as usize);
                };
                match hdr.w_type {
                    DNS_TYPE_HINFO | DNS_TYPE_ISDN | DNS_TYPE_TEXT | DNS_TYPE_X25 => {
                        for offset in (8..record.inline).step_by(8) {
                            field(offset);
                        }
                    }
                    DNS_TYPE_MINFO | DNS_TYPE_RP | DNS_TYPE_SOA => {
                        field(0);
                        field(8);
                    }
                    DNS_TYPE_AFSDB | DNS_TYPE_RT | DNS_TYPE_MX | DNS_TYPE_NXT
                    | DNS_TYPE_CNAME | DNS_TYPE_MB | DNS_TYPE_MD | DNS_TYPE_MF
                    | DNS_TYPE_MG | DNS_TYPE_MR | DNS_TYPE_NS | DNS_TYPE_PTR
                    | DNS_TYPE_SRV => field(0),
                    DNS_TYPE_SIG => field(24),
                    DNS_TYPE_WINSR => field(16),
                    _ => {}
                }
                if strings.len() > 1_048_576 {
                    return;
                }
                cur = hdr.p_next;
            }
            for addr in strings {
                if addr != 0 && !nodes.contains(&(addr as *const u8)) {
                    crate::heap::free(addr as LPVOID);
                }
            }
            let mut custom = Vec::new();
            for cur in nodes {
                if let Some(block) = zone137::take_block(cur as LPVOID, false) {
                    custom.push(block);
                } else {
                    crate::heap::free(cur as LPVOID);
                }
            }
            // A free callback can reenter and invalidate the remaining records.
            drop(custom);
        }
        DNS_FREE_FLAT | DNS_FREE_PARSED_MESSAGE_FIELDS => {
            if zone137::take_block(list.cast(), false).is_none() {
                crate::heap::free(list as LPVOID);
            }
        }
        zone137::DNS_FREE_XP_NETINFO => zone137::free_xp_netinfo(list.cast()),
        _ => {}
    }
}

pub unsafe extern "win64" fn DnsFree(data: LPVOID, free_type: u32) {
    DnsRecordListFree(data as *mut u8, free_type);
}

pub unsafe extern "win64" fn DnsRecordSetCompare(
    set1: *mut u8,
    set2: *mut u8,
    diff1: *mut *mut u8,
    diff2: *mut *mut u8,
) -> BOOL {
    use crate::kernel32::memory::inaccessible;
    let outputs = [diff1, diff2];
    for output in outputs {
        if !output.is_null()
            && inaccessible(output as usize, std::mem::size_of::<*mut u8>(), true).is_some()
        {
            return FALSE;
        }
    }
    for output in outputs {
        if !output.is_null() {
            output.write_unaligned(std::ptr::null_mut());
        }
    }
    if set1.is_null() && set2.is_null() {
        return FALSE;
    }
    let (Some(first), Some(second)) = (checked_record_set(set1), checked_record_set(set2)) else {
        return FALSE;
    };

    let mut equal = true;
    let mut heads = [std::ptr::null_mut(); 2];
    for (index, (rows, other)) in [(&first, &second), (&second, &first)].into_iter().enumerate() {
        let mut tail = std::ptr::null_mut();
        for &row in rows {
            if other.iter().any(|&candidate| compare_records(row, candidate, true) != FALSE) {
                continue;
            }
            equal = false;
            // Only the last write survives when both output slots coincide.
            if outputs[index].is_null() || (index == 0 && diff1 == diff2) {
                break;
            }
            let cs = flags_charset(row.header.flags);
            let out_cs = if cs == DNS_CHARSET_UNKNOWN { DNS_CHARSET_UNICODE } else { cs };
            let copy = copy_record(row, cs, out_cs);
            if copy.is_null() {
                for head in heads {
                    DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
                }
                return FALSE;
            }
            append_record(&mut heads[index], &mut tail, copy);
        }
    }
    for (output, head) in outputs.into_iter().zip(heads) {
        if !output.is_null() {
            output.write_unaligned(head);
        }
    }
    equal as BOOL
}

pub unsafe extern "win64" fn DnsRecordSetDetach(set: *mut u8) -> *mut u8 {
    let Some(records) = checked_record_set(set) else {
        return std::ptr::null_mut();
    };
    let [.., previous, last] = records.as_slice() else {
        return std::ptr::null_mut();
    };
    let link = previous.base.cast_mut().cast::<*mut u8>();
    if crate::kernel32::memory::inaccessible(link as usize, std::mem::size_of::<*mut u8>(), true)
        .is_some()
    {
        return std::ptr::null_mut();
    }
    link.write_unaligned(std::ptr::null_mut());
    last.base.cast_mut()
}

pub unsafe extern "win64" fn DnsExtractRecordsFromMessage_UTF8(
    buffer: *const u8,
    len: WORD,
    result: *mut *mut u8,
) -> LONG {
    extract_message_records_impl(buffer, len, DNS_CHARSET_UTF8, result)
}

pub unsafe extern "win64" fn DnsExtractRecordsFromMessage_W(
    buffer: *const u8,
    len: WORD,
    result: *mut *mut u8,
) -> LONG {
    extract_message_records_impl(buffer, len, DNS_CHARSET_UNICODE, result)
}

unsafe fn write_wire_question(
    buffer: *mut u8,
    size: *mut DWORD,
    name: LPCSTR,
    wide: bool,
    qtype: WORD,
    xid: WORD,
    recurse: BOOL,
) -> BOOL {
    use crate::kernel32::memory::{inaccessible, read_terminated_text};
    if size.is_null()
        || name.is_null()
        || inaccessible(size as usize, std::mem::size_of::<DWORD>(), false).is_some()
        || inaccessible(size as usize, std::mem::size_of::<DWORD>(), true).is_some()
    {
        return FALSE;
    }
    let limit = DNS_MAX_NAME_LENGTH + 1;
    let Ok(text) = read_terminated_text(name as usize, wide, limit) else {
        return FALSE;
    };
    let Some(pkt) = encode_wire_question(&text, qtype, xid, recurse != FALSE) else {
        return FALSE;
    };
    let cap = size.read_unaligned() as usize;
    size.write_unaligned(pkt.len() as DWORD);
    if buffer.is_null() || cap < pkt.len() {
        crate::teb::set_last_error(ERROR_MORE_DATA);
        return FALSE;
    }
    if inaccessible(buffer as usize, pkt.len(), true).is_some() {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(pkt.as_ptr(), buffer, pkt.len());
    TRUE
}

pub unsafe extern "win64" fn DnsWriteQuestionToBuffer_UTF8(
    buffer: *mut u8,
    size: *mut DWORD,
    name: LPCSTR,
    qtype: WORD,
    xid: WORD,
    recurse: BOOL,
) -> BOOL {
    write_wire_question(buffer, size, name, false, qtype, xid, recurse)
}

pub unsafe extern "win64" fn DnsWriteQuestionToBuffer_W(
    buffer: *mut u8,
    size: *mut DWORD,
    name: LPCWSTR,
    qtype: WORD,
    xid: WORD,
    recurse: BOOL,
) -> BOOL {
    write_wire_question(buffer, size, name.cast(), true, qtype, xid, recurse)
}

pub unsafe extern "win64" fn DnsQuery_UTF8(
    name: LPCSTR,
    qtype: WORD,
    options: DWORD,
    _servers: LPVOID,
    result: *mut *mut u8,
    _reserved: *mut LPVOID,
) -> LONG {
    if name.is_null() || result.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    std::ptr::write_unaligned(result, std::ptr::null_mut());
    let name_str = read_ansi_z(name, DEFAULT_MAX_STR_LEN);

    // Literal IP address fast-paths.
    if qtype == DNS_TYPE_A {
        if let Ok(v4) = name_str.parse::<Ipv4Addr>() {
            let rec = create_a_record(
                &name_str,
                u32::from_ne_bytes(v4.octets()),
                DEFAULT_TTL_LITERAL,
                DNS_CHARSET_UTF8,
                0x20,
            );
            if rec.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            std::ptr::write_unaligned(result, rec);
            return ERROR_SUCCESS as LONG;
        }
    } else if qtype == DNS_TYPE_AAAA {
        if let Ok(v6) = name_str.parse::<Ipv6Addr>() {
            let rec = create_aaaa_record(
                &name_str,
                v6.octets(),
                DEFAULT_TTL_LITERAL,
                DNS_CHARSET_UTF8,
                0x20,
            );
            if rec.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            std::ptr::write_unaligned(result, rec);
            return ERROR_SUCCESS as LONG;
        }
    }

    let units: Vec<u16> = name_str.encode_utf16().collect();
    let vstatus = dns_validate_name_units(&units, DNS_NAME_DOMAIN);
    if vstatus != ERROR_SUCCESS as LONG && vstatus != DNS_ERROR_NON_RFC_NAME {
        return vstatus;
    }

    let bypass_cache = (options & DNS_QUERY_BYPASS_CACHE) != 0;
    let wire_only = (options & DNS_QUERY_WIRE_ONLY) != 0;
    let no_hosts = (options & DNS_QUERY_NO_HOSTS_FILE) != 0;
    let no_wire = (options & DNS_QUERY_NO_WIRE_QUERY) != 0;

    if !wire_only {
        if let Some(recs) = local::query_local_records(&name_str, qtype) {
            if !bypass_cache {
                cache_store(0, &name_str, qtype, recs);
            }
            std::ptr::write_unaligned(result, recs);
            return ERROR_SUCCESS as LONG;
        }
    }

    if !wire_only && name_str.trim_end_matches('.').eq_ignore_ascii_case(&crate::config::app_config().computer_name) {
        let mut head = std::ptr::null_mut();
        let mut tail = std::ptr::null_mut();
        for (ip, _) in super::iphlpapi::local_addresses() {
            let record = match ip {
                std::net::IpAddr::V4(addr) if matches!(qtype, DNS_TYPE_A | DNS_TYPE_ANY) =>
                    create_a_record(&name_str, u32::from_ne_bytes(addr.octets()), DEFAULT_TTL_LITERAL, DNS_CHARSET_UTF8, 0),
                std::net::IpAddr::V6(addr) if matches!(qtype, DNS_TYPE_AAAA | DNS_TYPE_ANY) =>
                    create_aaaa_record(&name_str, addr.octets(), DEFAULT_TTL_LITERAL, DNS_CHARSET_UTF8, 0),
                _ => continue,
            };
            if record.is_null() {
                DnsRecordListFree(head, DNS_FREE_RECORD_LIST);
                return ERROR_NOT_ENOUGH_MEMORY as LONG;
            }
            append_record(&mut head, &mut tail, record);
        }
        if head.is_null() { return DNS_INFO_NO_RECORDS; }
        result.write_unaligned(head);
        return ERROR_SUCCESS as LONG;
    }

    // 1. /etc/hosts lookup for A / AAAA / CNAME.
    if !wire_only && !no_hosts && matches!(qtype, DNS_TYPE_A | DNS_TYPE_AAAA | DNS_TYPE_CNAME) {
        if !bypass_cache {
            if let Some(cached) = cache_lookup(0, &name_str, qtype) {
                std::ptr::write_unaligned(result, cached);
                return ERROR_SUCCESS as LONG;
            }
        }
        if let Ok(recs) = query_etc_hosts(&name_str, qtype) {
            cache_store(0, &name_str, qtype, recs);
            std::ptr::write_unaligned(result, recs);
            return ERROR_SUCCESS as LONG;
        }
    }

    // 2. Resolver cache lookup.
    if !bypass_cache {
        if let Some(cached) = cache_lookup(1, &name_str, qtype) {
            std::ptr::write_unaligned(result, cached);
            return ERROR_SUCCESS as LONG;
        }
    }

    // 3. A / AAAA / ANY via POSIX getaddrinfo (unless WIRE_ONLY or NO_WIRE_QUERY).
    if !wire_only && !no_wire && matches!(qtype, DNS_TYPE_A | DNS_TYPE_AAAA | DNS_TYPE_ANY) {
        match query_via_getaddrinfo(&name_str, qtype) {
            Ok(recs) => {
                cache_store(1, &name_str, qtype, recs);
                std::ptr::write_unaligned(result, recs);
                return ERROR_SUCCESS as LONG;
            }
            Err(status) => {
                if qtype != DNS_TYPE_ANY || no_wire {
                    return status;
                }
            }
        }
    }

    // 4. Wire DNS query via Darwin libresolv for SRV / TXT / MX / NS / SOA / PTR / CNAME / WIRE_ONLY.
    if no_wire {
        return DNS_INFO_NO_RECORDS;
    }
    match query_via_wire_libresolv(&name_str, qtype) {
        Ok(recs) => {
            cache_store(1, &name_str, qtype, recs);
            std::ptr::write_unaligned(result, recs);
            ERROR_SUCCESS as LONG
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn DnsQuery_W(
    name: LPCWSTR,
    qtype: WORD,
    options: DWORD,
    servers: LPVOID,
    result: *mut *mut u8,
    reserved: *mut LPVOID,
) -> LONG {
    if name.is_null() || result.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    std::ptr::write_unaligned(result, std::ptr::null_mut());
    let name_str = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let Ok(c_name) = CString::new(name_str) else {
        return ERROR_INVALID_NAME as LONG;
    };
    let mut res_utf8: *mut u8 = std::ptr::null_mut();
    let status = DnsQuery_UTF8(
        c_name.as_ptr() as LPCSTR,
        qtype,
        options,
        servers,
        &mut res_utf8,
        reserved,
    );
    if status != ERROR_SUCCESS as LONG {
        return status;
    }
    let res_w = DnsRecordSetCopyEx(res_utf8, DNS_CHARSET_UTF8, DNS_CHARSET_UNICODE);
    DnsRecordListFree(res_utf8, DNS_FREE_RECORD_LIST);
    if res_w.is_null() && !res_utf8.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY as LONG;
    }
    std::ptr::write_unaligned(result, res_w);
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn DnsQuery_A(
    name: LPCSTR,
    qtype: WORD,
    options: DWORD,
    servers: LPVOID,
    result: *mut *mut u8,
    reserved: *mut LPVOID,
) -> LONG {
    if name.is_null() || result.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    std::ptr::write_unaligned(result, std::ptr::null_mut());
    let mut res_utf8: *mut u8 = std::ptr::null_mut();
    let status = DnsQuery_UTF8(name, qtype, options, servers, &mut res_utf8, reserved);
    if status != ERROR_SUCCESS as LONG {
        return status;
    }
    let res_a = DnsRecordSetCopyEx(res_utf8, DNS_CHARSET_UTF8, DNS_CHARSET_ANSI);
    DnsRecordListFree(res_utf8, DNS_FREE_RECORD_LIST);
    if res_a.is_null() && !res_utf8.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY as LONG;
    }
    std::ptr::write_unaligned(result, res_a);
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn DnsQueryEx(
    request: *const DnsQueryRequest,
    result: *mut DnsQueryResult,
    _cancel: LPVOID,
) -> LONG {
    if request.is_null() || result.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let req = std::ptr::read_unaligned(request);
    if req.version != DNS_QUERY_REQUEST_VERSION1 || req.query_name.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let mut records: *mut u8 = std::ptr::null_mut();
    let status = DnsQuery_W(
        req.query_name,
        req.query_type,
        req.query_options as DWORD,
        req.p_dns_server_list,
        &mut records,
        std::ptr::null_mut(),
    );
    std::ptr::write_unaligned(
        result,
        DnsQueryResult {
            version: DNS_QUERY_RESULTS_VERSION1,
            query_status: status,
            query_options: req.query_options,
            p_query_records: records,
            reserved: std::ptr::null_mut(),
        },
    );
    // Completed synchronously: completion callback must NOT be invoked unless
    // DNS_REQUEST_PENDING is returned (per Microsoft Docs).
    status
}

pub unsafe extern "win64" fn DnsCancelQuery(cancel: LPVOID) -> LONG {
    if cancel.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_SUCCESS as LONG
}

unsafe fn write_config_str_w(s: &str, buffer: LPVOID, len: *mut DWORD) -> LONG {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let needed_bytes = (units.len() * 2) as DWORD;
    let avail = std::ptr::read_unaligned(len);
    std::ptr::write_unaligned(len, needed_bytes);
    if buffer.is_null() {
        return ERROR_SUCCESS as LONG;
    }
    if avail < needed_bytes {
        return ERROR_MORE_DATA as LONG;
    }
    write_wide_z(buffer as *mut u16, units.len(), s);
    ERROR_SUCCESS as LONG
}

unsafe fn write_config_str_a(s: &str, buffer: LPVOID, len: *mut DWORD) -> LONG {
    let needed = (s.len() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(len);
    std::ptr::write_unaligned(len, needed);
    if buffer.is_null() {
        return ERROR_SUCCESS as LONG;
    }
    if avail < needed {
        return ERROR_MORE_DATA as LONG;
    }
    write_ansi_z(buffer as *mut u8, needed as usize, s);
    ERROR_SUCCESS as LONG
}

unsafe fn write_dns_addr_array(
    cfg: &ResolvConfig,
    family_filter: u16,
    buffer: LPVOID,
    len: *mut DWORD,
) -> LONG {
    let mut entries: Vec<DnsAddr> = Vec::new();
    if family_filter == WIN_AF_UNSPEC || family_filter == WIN_AF_INET {
        for &ip4 in &cfg.servers_v4 {
            let mut a = DnsAddr { max_sa: [0; 32], user_dword: [0; 8] };
            a.max_sa[0..2].copy_from_slice(&WIN_AF_INET.to_le_bytes());
            a.max_sa[4..8].copy_from_slice(&ip4);
            a.user_dword[0] = 16; // sizeof(SOCKADDR_IN)
            entries.push(a);
        }
    }
    if family_filter == WIN_AF_UNSPEC || family_filter == WIN_AF_INET6 {
        for &ip6 in &cfg.servers_v6 {
            let mut a = DnsAddr { max_sa: [0; 32], user_dword: [0; 8] };
            a.max_sa[0..2].copy_from_slice(&WIN_AF_INET6.to_le_bytes());
            a.max_sa[8..24].copy_from_slice(&ip6);
            a.user_dword[0] = 28; // sizeof(SOCKADDR_IN6)
            entries.push(a);
        }
    }
    if entries.is_empty() {
        return DNS_ERROR_NO_DNS_SERVERS;
    }
    let needed = (std::mem::size_of::<DnsAddrArrayHeader>()
        + entries.len() * std::mem::size_of::<DnsAddr>()) as DWORD;
    let avail = std::ptr::read_unaligned(len);
    std::ptr::write_unaligned(len, needed);
    if buffer.is_null() {
        return ERROR_SUCCESS as LONG;
    }
    if avail < needed {
        return ERROR_MORE_DATA as LONG;
    }
    let dst = buffer as *mut u8;
    std::ptr::write_bytes(dst, 0, needed as usize);
    let hdr = DnsAddrArrayHeader {
        max_count: entries.len() as u32,
        addr_count: entries.len() as u32,
        tag: 0,
        family: family_filter,
        word_reserved: 0,
        flags: 0,
        match_flag: 0,
        reserved1: 0,
        reserved2: 0,
    };
    std::ptr::write_unaligned(dst as *mut DnsAddrArrayHeader, hdr);
    let arr = dst.add(std::mem::size_of::<DnsAddrArrayHeader>()) as *mut DnsAddr;
    for (i, e) in entries.iter().enumerate() {
        std::ptr::write_unaligned(arr.add(i), *e);
    }
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn DnsQueryConfig(
    config: u32,
    _flag: DWORD,
    adapter: LPCWSTR,
    _reserved: LPVOID,
    buffer: LPVOID,
    len: *mut DWORD,
) -> LONG {
    if len.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    if matches!(config, policy107::DNS_CONFIG_PRIMARY_HOST_NAME_REGISTRATION_ENABLED
        | policy107::DNS_CONFIG_ADAPTER_HOST_NAME_REGISTRATION_ENABLED
        | policy107::DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT)
    {
        return policy107::query_config_dword(config, adapter, buffer, len);
    }
    let (short_host, fqdn, domain) = host_short_and_fqdn();
    match config {
        DNS_CONFIG_HOST_NAME_W => write_config_str_w(&short_host, buffer, len),
        DNS_CONFIG_HOST_NAME_A | DNS_CONFIG_HOST_NAME_UTF8 => {
            write_config_str_a(&short_host, buffer, len)
        }
        DNS_CONFIG_FULL_HOST_NAME_W => write_config_str_w(&fqdn, buffer, len),
        DNS_CONFIG_FULL_HOST_NAME_A | DNS_CONFIG_FULL_HOST_NAME_UTF8 => {
            write_config_str_a(&fqdn, buffer, len)
        }
        DNS_CONFIG_PRIMARY_DOMAIN_NAME_W => write_config_str_w(&domain, buffer, len),
        DNS_CONFIG_PRIMARY_DOMAIN_NAME_A | DNS_CONFIG_PRIMARY_DOMAIN_NAME_UTF8 => {
            write_config_str_a(&domain, buffer, len)
        }
        DNS_CONFIG_DNS_SERVER_LIST => {
            let cfg = parse_resolv_conf();
            if cfg.servers_v4.is_empty() {
                return DNS_ERROR_NO_DNS_SERVERS;
            }
            let needed = (4 + cfg.servers_v4.len() * 4) as DWORD;
            let avail = std::ptr::read_unaligned(len);
            std::ptr::write_unaligned(len, needed);
            if buffer.is_null() {
                return ERROR_SUCCESS as LONG;
            }
            if avail < needed {
                return ERROR_MORE_DATA as LONG;
            }
            let out = buffer as *mut u32;
            std::ptr::write_unaligned(out, cfg.servers_v4.len() as u32);
            for (i, &ip) in cfg.servers_v4.iter().enumerate() {
                std::ptr::write_unaligned(out.add(1 + i), u32::from_ne_bytes(ip));
            }
            ERROR_SUCCESS as LONG
        }
        DNS_CONFIG_DNS_SERVERS_UNSPEC => {
            write_dns_addr_array(&parse_resolv_conf(), WIN_AF_UNSPEC, buffer, len)
        }
        DNS_CONFIG_DNS_SERVERS_IPV4 => {
            write_dns_addr_array(&parse_resolv_conf(), WIN_AF_INET, buffer, len)
        }
        DNS_CONFIG_DNS_SERVERS_IPV6 => {
            write_dns_addr_array(&parse_resolv_conf(), WIN_AF_INET6, buffer, len)
        }
        DNS_CONFIG_SEARCH_LIST => {
            let cfg = parse_resolv_conf();
            let mut units: Vec<u16> = Vec::new();
            for s in &cfg.search {
                units.extend(s.encode_utf16());
                units.push(0);
            }
            units.push(0);
            let needed = (units.len() * 2) as DWORD;
            let avail = std::ptr::read_unaligned(len);
            std::ptr::write_unaligned(len, needed);
            if buffer.is_null() {
                return ERROR_SUCCESS as LONG;
            }
            if avail < needed {
                return ERROR_MORE_DATA as LONG;
            }
            let dst = buffer as *mut u16;
            for (i, &u) in units.iter().enumerate() {
                std::ptr::write_unaligned(dst.add(i), u);
            }
            ERROR_SUCCESS as LONG
        }
        _ => ERROR_INVALID_PARAMETER as LONG,
    }
}

pub unsafe extern "win64" fn DnsModifyRecordsInSet_A(
    add: LPVOID,
    delete: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    local::modify_records_in_set(
        add,
        delete,
        options,
        context,
        servers,
        reserved,
        DNS_CHARSET_ANSI,
    )
}

pub unsafe extern "win64" fn DnsModifyRecordsInSet_UTF8(
    add: LPVOID,
    delete: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    local::modify_records_in_set(
        add,
        delete,
        options,
        context,
        servers,
        reserved,
        DNS_CHARSET_UTF8,
    )
}

pub unsafe extern "win64" fn DnsModifyRecordsInSet_W(
    add: LPVOID,
    delete: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    local::modify_records_in_set(
        add,
        delete,
        options,
        context,
        servers,
        reserved,
        DNS_CHARSET_UNICODE,
    )
}

pub unsafe extern "win64" fn DnsReplaceRecordSetA(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    local::replace_record_set(set, options, context, servers, reserved, DNS_CHARSET_ANSI)
}

pub unsafe extern "win64" fn DnsReplaceRecordSetUTF8(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    local::replace_record_set(set, options, context, servers, reserved, DNS_CHARSET_UTF8)
}

pub unsafe extern "win64" fn DnsReplaceRecordSetW(
    set: LPVOID,
    options: DWORD,
    context: HANDLE,
    servers: LPVOID,
    reserved: LPVOID,
) -> LONG {
    local::replace_record_set(
        set,
        options,
        context,
        servers,
        reserved,
        DNS_CHARSET_UNICODE,
    )
}

// Service-instance ownership follows Wine 12.0-rc2 dlls/dnsapi/main.c
// (Copyright 2006 Matthew Kehrer and Hans Leidekker, LGPL-2.1-or-later)
// and include/windns.h. Keep UTF-16 code units intact, including unpaired
// surrogates. Copying bytes also supports odd addresses in guest buffers.
unsafe fn service_address<T: Copy>(source: *const T) -> Result<*mut T, u32> {
    if source.is_null() {
        return Ok(std::ptr::null_mut());
    }
    let bytes = std::mem::size_of::<T>();
    if crate::kernel32::memory::inaccessible(source as usize, bytes, false).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let dest = crate::heap::alloc(bytes, false).cast::<T>();
    if dest.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    dest.write_unaligned(source.read_unaligned());
    Ok(dest)
}

unsafe fn service_name(source: LPCWSTR) -> Result<LPWSTR, u32> {
    if source.is_null() {
        return Ok(std::ptr::null_mut());
    }
    let bytes = crate::kernel32::memory::read_terminated_bytes::<2>(
        source as usize, DEFAULT_MAX_STR_LEN,
    ).map_err(|status| match status {
        ERROR_NOT_ENOUGH_MEMORY => status,
        _ => ERROR_INVALID_PARAMETER,
    })?;
    let size = bytes.len().checked_add(2).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let dest = crate::heap::alloc(size, false).cast::<u8>();
    if dest.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
    dest.add(bytes.len()).cast::<u16>().write_unaligned(0);
    Ok(dest.cast())
}

pub unsafe extern "win64" fn DnsServiceConstructInstance(
    name: LPCWSTR,
    host: LPCWSTR,
    ip4: *const u32,
    ip6: *const [u32; 4],
    port: WORD,
    priority: WORD,
    weight: WORD,
    count: DWORD,
    keys: *const LPCWSTR,
    values: *const LPCWSTR,
) -> *mut DnsServiceInstance {
    if count != 0 && (keys.is_null() || values.is_null()) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let inst = alloc_heap_zero(std::mem::size_of::<DnsServiceInstance>()).cast::<DnsServiceInstance>();
    if inst.is_null() {
        crate::teb::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }
    let mut val = inst.read_unaligned();
    val.w_port = port;
    val.w_priority = priority;
    val.w_weight = weight;
    let result = (|| -> Result<(), u32> {
        val.psz_instance_name = service_name(name)?;
        val.psz_host_name = service_name(host)?;
        val.ip4_address = service_address(ip4)?;
        val.ip6_address = service_address(ip6)?;
        if count != 0 {
            let bytes = (count as usize).checked_mul(std::mem::size_of::<LPWSTR>())
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
            if crate::kernel32::memory::inaccessible(keys as usize, bytes, false).is_some()
                || crate::kernel32::memory::inaccessible(values as usize, bytes, false).is_some()
            {
                return Err(ERROR_INVALID_PARAMETER);
            }
            val.keys = alloc_heap_zero(bytes).cast();
            val.values = alloc_heap_zero(bytes).cast();
            if val.keys.is_null() || val.values.is_null() {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            for i in 0..count as usize {
                // The arrays are zeroed. On failure, free exactly the slots
                // visited so far, including a partially copied key/value pair.
                val.dw_property_count += 1;
                val.keys.add(i).write_unaligned(service_name(keys.add(i).read_unaligned())?);
                val.values.add(i).write_unaligned(service_name(values.add(i).read_unaligned())?);
            }
        }
        Ok(())
    })();
    inst.write_unaligned(val);
    if let Err(status) = result {
        DnsServiceFreeInstance(inst);
        crate::teb::set_last_error(status);
        return std::ptr::null_mut();
    }
    inst
}

pub unsafe extern "win64" fn DnsServiceCopyInstance(original: *const DnsServiceInstance) -> *mut DnsServiceInstance {
    if original.is_null()
        || crate::kernel32::memory::inaccessible(
            original as usize, std::mem::size_of::<DnsServiceInstance>(), false,
        ).is_some()
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let src = original.read_unaligned();
    let copy = DnsServiceConstructInstance(
        src.psz_instance_name, src.psz_host_name, src.ip4_address, src.ip6_address,
        src.w_port, src.w_priority, src.w_weight, src.dw_property_count,
        src.keys.cast(), src.values.cast(),
    );
    if !copy.is_null() {
        std::ptr::addr_of_mut!((*copy).dw_interface_index).write_unaligned(src.dw_interface_index);
    }
    copy
}

pub unsafe extern "win64" fn DnsServiceFreeInstance(instance: *mut DnsServiceInstance) {
    if instance.is_null() {
        return;
    }
    let val = std::ptr::read_unaligned(instance);
    crate::heap::free(val.psz_instance_name as LPVOID);
    crate::heap::free(val.psz_host_name as LPVOID);
    crate::heap::free(val.ip4_address as LPVOID);
    crate::heap::free(val.ip6_address as LPVOID);
    for i in 0..val.dw_property_count as usize {
        if !val.keys.is_null() {
            crate::heap::free(std::ptr::read_unaligned(val.keys.add(i)) as LPVOID);
        }
        if !val.values.is_null() {
            crate::heap::free(std::ptr::read_unaligned(val.values.add(i)) as LPVOID);
        }
    }
    crate::heap::free(val.keys as LPVOID);
    crate::heap::free(val.values as LPVOID);
    crate::heap::free(instance as LPVOID);
}

pub unsafe extern "win64" fn DnsServiceBrowse(request: LPVOID, _cancel: LPVOID) -> LONG {
    if request.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_CALL_NOT_IMPLEMENTED as LONG
}

pub unsafe extern "win64" fn DnsServiceBrowseCancel(_cancel: LPVOID) -> LONG {
    ERROR_CALL_NOT_IMPLEMENTED as LONG
}

pub unsafe extern "win64" fn DnsServiceRegister(request: LPVOID, _cancel: LPVOID) -> LONG {
    if request.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_CALL_NOT_IMPLEMENTED as LONG
}

pub unsafe extern "win64" fn DnsServiceDeRegister(request: LPVOID, _cancel: LPVOID) -> LONG {
    if request.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_CALL_NOT_IMPLEMENTED as LONG
}

pub unsafe extern "win64" fn DnsServiceRegisterCancel(_cancel: LPVOID) -> LONG {
    ERROR_CALL_NOT_IMPLEMENTED as LONG
}

pub unsafe extern "win64" fn DnsServiceResolve(request: LPVOID, _cancel: LPVOID) -> LONG {
    if request.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_CALL_NOT_IMPLEMENTED as LONG
}

pub unsafe extern "win64" fn DnsServiceResolveCancel(_cancel: LPVOID) -> LONG {
    ERROR_CALL_NOT_IMPLEMENTED as LONG
}

pub unsafe extern "win64" fn DnsStartMulticastQuery(request: LPVOID, handle: LPVOID) -> LONG {
    if request.is_null() || handle.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_NOT_SUPPORTED as LONG
}

pub unsafe extern "win64" fn DnsStopMulticastQuery(handle: LPVOID) -> LONG {
    if handle.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    ERROR_SUCCESS as LONG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolver_clock_uses_whole_guest_seconds_since_1970() {
        type Seconds = unsafe extern "win64" fn() -> DWORD;
        let _: Seconds = GetCurrentTimeInSeconds;
        let entry = crate::lookup("dnsapi.dll", "GetCurrentTimeInSeconds").unwrap();
        let f: Seconds = unsafe { std::mem::transmute(entry) };
        let epoch = crate::types::EPOCH_DIFF_100NS;
        assert_eq!(unix_secs(epoch - 1), 0);
        assert_eq!(unix_secs(epoch + 9_999_999), 0);
        assert_eq!(unix_secs(epoch + 10_000_000), 1);
        assert_eq!(unix_secs(crate::types::unix_to_filetime(1_700_000_000, 999_999_900)), 1_700_000_000);
        let before = now_unix_secs();
        let reported = unsafe { f() };
        let after = now_unix_secs();
        assert!((before.min(after)..=before.max(after)).contains(&u64::from(reported)));
    }

    #[test]
    fn dns_config_and_local_records_use_the_configured_guest_name() {
        unsafe {
            let computer = crate::config::app_config().computer_name;
            let mut size = 512;
            let mut buf = [0u8; 512];
            assert_eq!(DnsQueryConfig(DNS_CONFIG_FULL_HOST_NAME_UTF8, 0, std::ptr::null(),
                std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size), 0);
            assert_eq!(crate::strings::from_ansi(buf.as_ptr()), computer);
            let mut records = std::ptr::null_mut();
            assert_eq!(DnsQuery_UTF8(buf.as_ptr(), DNS_TYPE_A, DNS_QUERY_NO_WIRE_QUERY,
                std::ptr::null_mut(), &mut records, std::ptr::null_mut()), 0);
            let mut rec = records;
            let mut loopback = false;
            while !rec.is_null() {
                let hdr = rd_hdr(rec);
                assert_eq!(hdr.w_type, DNS_TYPE_A);
                assert_eq!(crate::strings::from_ansi(hdr.p_name), computer);
                loopback |= rec.add(DNS_RECORD_HEADER_SIZE).cast::<[u8; 4]>().read_unaligned() == [127, 0, 0, 1];
                rec = hdr.p_next;
            }
            DnsRecordListFree(records, DNS_FREE_RECORD_LIST);
            assert!(loopback);
        }
    }

    #[test]
    fn service_instance_copy_owns_names_addresses_and_property_pairs() {
        unsafe {
            use std::ptr::null;
            assert!(DnsServiceCopyInstance(null()).is_null());
            assert!(DnsServiceConstructInstance(null(), null(), null(), null(), 0, 0, 0,
                1, null(), null()).is_null());
            let invalid = usize::MAX as *const LPCWSTR;
            assert!(DnsServiceConstructInstance(null(), null(), null(), null(), 0, 0, 0,
                u32::MAX, invalid, invalid).is_null());
            let name = crate::strings::to_wide_z("example._demo._tcp.local");
            let host = crate::strings::to_wide_z("host.local");
            let ipv4 = u32::from_ne_bytes([192, 0, 2, 42]);
            let ipv6 = [1u32, 2, 3, 4];
            let mut odd = [0u8; 5];
            let key = odd.as_mut_ptr().add(1).cast::<u16>();
            key.write_unaligned(0xd800);
            let value = crate::strings::to_wide_z("one");
            let keys = [key as LPCWSTR, host.as_ptr()];
            let values = [value.as_ptr(), null()];
            let src = DnsServiceConstructInstance(name.as_ptr(), host.as_ptr(), &ipv4, &ipv6,
                123, 12, 9, 2, keys.as_ptr(), values.as_ptr());
            assert!(!src.is_null());
            std::ptr::addr_of_mut!((*src).dw_interface_index).write_unaligned(27);
            let mut bytes = [0u8; std::mem::size_of::<DnsServiceInstance>() + 1];
            let odd_src = bytes.as_mut_ptr().add(1).cast::<DnsServiceInstance>();
            let original = src.read_unaligned();
            odd_src.write_unaligned(original);
            let copy = DnsServiceCopyInstance(odd_src);
            assert!(!copy.is_null());
            let dst = copy.read_unaligned();
            assert_ne!(dst.psz_instance_name, original.psz_instance_name);
            assert_ne!(dst.ip4_address, original.ip4_address);
            assert_ne!(dst.keys, original.keys);
            assert_ne!(dst.values.read_unaligned(), original.values.read_unaligned());
            DnsServiceFreeInstance(src);
            assert_eq!(dst.dw_interface_index, 27);
            assert_eq!((dst.w_port, dst.w_priority, dst.w_weight), (123, 12, 9));
            assert_eq!(dst.ip4_address.read_unaligned(), ipv4);
            assert_eq!(dst.ip6_address.read_unaligned(), ipv6);
            assert_eq!(crate::strings::from_wide(dst.psz_instance_name), "example._demo._tcp.local");
            assert_eq!(crate::strings::from_wide(dst.psz_host_name), "host.local");
            assert_eq!(dst.dw_property_count, 2);
            assert_eq!(dst.keys.read_unaligned().read_unaligned(), 0xd800);
            assert_eq!(crate::strings::from_wide(dst.values.read_unaligned()), "one");
            assert!(dst.values.add(1).read_unaligned().is_null());
            DnsServiceFreeInstance(copy);
        }
    }

    use crate::strings::to_wide_z;

    #[test]
    fn service_construction_rejects_unreadable_inputs_and_partial_property_pairs() {
        use std::ptr::null;
        unsafe {
            let denied = 1usize as LPCWSTR;
            let host = crate::strings::to_wide_z("fixture.test");
            let keys = [host.as_ptr(), host.as_ptr()];
            let values = [host.as_ptr(), denied];
            assert!(DnsServiceCopyInstance(denied.cast()).is_null());
            assert!(DnsServiceConstructInstance(
                denied, null(), null(), null(), 0, 0, 0, 0, null(), null(),
            ).is_null());
            assert!(DnsServiceConstructInstance(
                null(), host.as_ptr(), denied.cast(), null(), 0, 0, 0, 0, null(), null(),
            ).is_null());
            assert!(DnsServiceConstructInstance(
                null(), null(), null(), denied.cast(), 0, 0, 0, 0, null(), null(),
            ).is_null());
            assert!(DnsServiceConstructInstance(
                null(), host.as_ptr(), null(), null(), 10, 0, 0, 2, keys.as_ptr(), values.as_ptr(),
            ).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn name_checks_preserve_unpaired_units_and_fold_non_ascii_ordinally() {
        unsafe {
            let mixed = to_wide_z("Ångström.Example.");
            let lower = to_wide_z("ångström.example");
            assert_eq!(DnsNameCompare_W(mixed.as_ptr(), lower.as_ptr()), TRUE);
            let mut odd = [0u8; 7];
            let hi = odd.as_mut_ptr().add(1).cast::<u16>();
            hi.write_unaligned(0xd800);
            hi.add(1).write_unaligned(b'.' as u16);
            assert_eq!(DnsNameCompare_W(hi, [0xd801, 0].as_ptr()), FALSE);
            assert_eq!(DnsNameCompare_W(hi, [0xd800, 0].as_ptr()), TRUE);
            assert_eq!(DnsValidateName_W(hi, DNS_NAME_HOSTNAME_FULL), DNS_ERROR_NON_RFC_NAME);
            assert_eq!(DnsNameCompare_A(1usize as LPCSTR, b"x\0".as_ptr()), FALSE);
            assert_eq!(DnsNameCompare_W(hi, 1usize as LPCWSTR), FALSE);
            assert_eq!(DnsValidateName_W(1usize as LPCWSTR, DNS_NAME_DOMAIN), ERROR_INVALID_NAME as LONG);
            assert_eq!(DnsValidateName_UTF8(1usize as LPCSTR, DNS_NAME_DOMAIN), ERROR_INVALID_NAME as LONG);
        }
    }

    #[test]
    fn domain_limit_counts_wire_labels_including_the_root() {
        let label = "a".repeat(63);
        let last = "b".repeat(61);
        let full = format!("{label}.{label}.{label}.{last}");
        for (suffix, expected) in [
            ("", ERROR_SUCCESS),
            (".", ERROR_SUCCESS),
            ("y", ERROR_INVALID_NAME),
            ("yz", ERROR_INVALID_NAME),
        ] {
            let text = format!("{full}{suffix}");
            let wide = to_wide_z(&text);
            let narrow = format!("{text}\0");
            unsafe {
                assert_eq!(DnsValidateName_W(wide.as_ptr(), DNS_NAME_DOMAIN), expected as LONG);
                assert_eq!(DnsValidateName_UTF8(narrow.as_ptr(), DNS_NAME_HOSTNAME_FULL), expected as LONG);
            }
            assert_eq!(encode_wire_question(&text, DNS_TYPE_A, 0, false).is_some(), expected == 0);
        }
    }

    #[test]
    fn reject_cyclic_record_sets_bad_links_and_unbounded_txt_counts() {
        use std::ptr::null_mut;
        let mut first = [0u8; DNS_RECORD_MIN_SIZE + 1];
        let mut second = [0u8; DNS_RECORD_MIN_SIZE + 1];
        unsafe {
            let a = first.as_mut_ptr().add(1);
            let b = second.as_mut_ptr().add(1);
            let inaccessible = 1usize as *mut u8;
            let mut header = DnsRecordHeader {
                p_next: b,
                p_name: b"fixture.test\0".as_ptr().cast_mut(),
                w_type: DNS_TYPE_A,
                w_data_length: 4,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: 60,
                dw_reserved: 0,
            };
            wr_hdr(a, header);
            for invalid in [a, b, inaccessible] {
                header.p_next = invalid;
                wr_hdr(b, header);
                let mut diff = a;
                assert!(DnsRecordSetCopyEx(a, DNS_CHARSET_UTF8, DNS_CHARSET_ANSI).is_null());
                assert_eq!(DnsRecordSetCompare(a, a, &mut diff, null_mut()), FALSE);
                assert!(diff.is_null());
                assert!(DnsRecordSetDetach(a).is_null());
                assert_eq!(rd_hdr(a).p_next, b);
                assert_eq!(rd_hdr(b).p_next, invalid);
            }
            header.p_next = null_mut();
            header.w_type = DNS_TYPE_TEXT;
            header.w_data_length = 16;
            wr_hdr(b, header);
            for count in [2, u32::MAX] {
                wr_data_u32(b, 0, count);
                assert_eq!(DnsRecordCompare(b, b), FALSE);
                assert!(DnsRecordCopyEx(b, DNS_CHARSET_UTF8, DNS_CHARSET_UNICODE).is_null());
            }
            wr_data_u32(b, 0, 1);
            wr_data_ptr(b, 8, inaccessible);
            assert_eq!(DnsRecordCompare(b, b), FALSE);
            assert!(DnsRecordSetCopyEx(a, DNS_CHARSET_UTF8, DNS_CHARSET_UNICODE).is_null());
            header.w_type = DNS_TYPE_SRV;
            header.w_data_length = 4;
            wr_hdr(b, header);
            assert!(DnsRecordCopyEx(b, DNS_CHARSET_UTF8, DNS_CHARSET_ANSI).is_null());
            assert_eq!(DnsRecordCompare(inaccessible, a), FALSE);
            assert_eq!(DnsRecordSetCompare(a, b, inaccessible.cast(), null_mut()), FALSE);
        }
    }

    #[test]
    fn record_set_differences_own_both_names_and_preserve_unaligned_outputs() {
        let mut one = [0u8; DNS_RECORD_MIN_SIZE + 1];
        let mut two = [0u8; DNS_RECORD_MIN_SIZE + 1];
        let mut slots = [0x5au8; 18];
        unsafe {
            let a = one.as_mut_ptr().add(1);
            let b = two.as_mut_ptr().add(1);
            let left = slots.as_mut_ptr().add(1).cast::<*mut u8>();
            let right = left.add(1);
            let header = DnsRecordHeader {
                p_next: std::ptr::null_mut(),
                p_name: b"fixture.test\0".as_ptr().cast_mut(),
                w_type: DNS_TYPE_A,
                w_data_length: 4,
                flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                dw_ttl: 1,
                dw_reserved: 0,
            };
            wr_hdr(a, header);
            wr_hdr(b, DnsRecordHeader { dw_ttl: 2, ..header });
            wr_data_u32(a, 0, 0x010200c0);
            wr_data_u32(b, 0, 0x010200c0);
            assert_eq!(DnsRecordSetCompare(a, b, left, right), TRUE);
            assert!(left.read_unaligned().is_null() && right.read_unaligned().is_null());
            wr_data_u32(b, 0, 0x020200c0);
            assert_eq!(DnsRecordSetCompare(a, b, left, right), FALSE);
            for (slot, src) in [(left, a), (right, b)] {
                let record = slot.read_unaligned();
                assert!(!record.is_null());
                assert_ne!(record, src);
                assert_ne!(rd_hdr(record).p_name, header.p_name);
                assert_eq!(DnsRecordCompare(record, src), TRUE);
                DnsRecordListFree(record, DNS_FREE_RECORD_LIST);
            }
            assert_eq!((slots[0], slots[17]), (0x5a, 0x5a));
        }
    }

    #[test]
    fn name_compare_and_validate_match_wine() {
        unsafe {
            assert_eq!(DnsNameCompare_A(std::ptr::null(), std::ptr::null()), TRUE);
            assert_eq!(DnsNameCompare_A(b"\0".as_ptr(), std::ptr::null()), FALSE);
            assert_eq!(DnsNameCompare_A(b".\0".as_ptr(), b"\0".as_ptr()), TRUE);
            assert_eq!(DnsNameCompare_A(b"a.b.\0".as_ptr(), b"A.B\0".as_ptr()), TRUE);
            assert_eq!(DnsNameCompare_A(b"a.b..\0".as_ptr(), b"A.B.\0".as_ptr()), TRUE);
            assert_eq!(DnsNameCompare_A(b"a.b\0".as_ptr(), b"b.a\0".as_ptr()), FALSE);

            let w1 = to_wide_z("Example.COM.");
            let w2 = to_wide_z("example.com");
            assert_eq!(DnsNameCompare_W(w1.as_ptr(), w2.as_ptr()), TRUE);

            let cases: &[(&[u8], u32, LONG)] = &[
                (b"\0", DNS_NAME_DOMAIN, ERROR_INVALID_NAME as LONG),
                (b".\0", DNS_NAME_DOMAIN, ERROR_SUCCESS as LONG),
                (b"..\0", DNS_NAME_DOMAIN, ERROR_INVALID_NAME as LONG),
                (b".a\0", DNS_NAME_DOMAIN, ERROR_INVALID_NAME as LONG),
                (b"a.\0", DNS_NAME_DOMAIN, ERROR_SUCCESS as LONG),
                (b"a.?\0", DNS_NAME_DOMAIN, DNS_ERROR_INVALID_NAME_CHAR),
                (b"a._b\0", DNS_NAME_DOMAIN, DNS_ERROR_NON_RFC_NAME),
                (b"a.b\0", DNS_NAME_DOMAIN, ERROR_SUCCESS as LONG),
                (b"c.d\0", DNS_NAME_DOMAIN_LABEL, ERROR_INVALID_NAME as LONG),
                (b"_c\0", DNS_NAME_DOMAIN_LABEL, DNS_ERROR_NON_RFC_NAME),
                (b"*\0", DNS_NAME_WILDCARD, ERROR_SUCCESS as LONG),
                (b"*.j\0", DNS_NAME_WILDCARD, ERROR_SUCCESS as LONG),
                (b"*j\0", DNS_NAME_WILDCARD, DNS_ERROR_INVALID_NAME_CHAR),
                (b"i.*\0", DNS_NAME_WILDCARD, ERROR_INVALID_NAME as LONG),
                (b"_k.l\0", DNS_NAME_SRV_RECORD, ERROR_SUCCESS as LONG),
                (b"_\0", DNS_NAME_SRV_RECORD, DNS_ERROR_NON_RFC_NAME),
                (b"k._l\0", DNS_NAME_SRV_RECORD, ERROR_INVALID_NAME as LONG),
            ];
            for &(name, fmt, expected) in cases {
                assert_eq!(DnsValidateName_A(name.as_ptr(), fmt), expected);
                assert_eq!(DnsValidateName_UTF8(name.as_ptr(), fmt), expected);
            }
            assert_eq!(DnsValidateName_W(std::ptr::null(), DNS_NAME_DOMAIN), ERROR_INVALID_NAME as LONG);
        }
    }

    #[test]
    fn question_buffers_handle_odd_addresses_and_keep_short_output_intact() {
        let mut name = [0u8; 23];
        for (index, unit) in "a.test.".encode_utf16().enumerate() {
            name[1 + index * 2..3 + index * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let mut length = [0x5a; 6];
        let mut wide = [0xa5; 32];
        let mut utf8 = [0xa5; 32];
        unsafe {
            let size = length.as_mut_ptr().add(1).cast::<u32>();
            let input = name.as_ptr().add(1).cast::<u16>();
            let out = wide.as_mut_ptr().add(1);
            size.write_unaligned(23);
            assert_eq!(
                DnsWriteQuestionToBuffer_W(out, size, input, DNS_TYPE_AAAA, 7, TRUE),
                FALSE
            );
            assert_eq!(size.read_unaligned(), 24);
            assert_eq!(wide, [0xa5; 32]);
            assert_eq!(
                DnsWriteQuestionToBuffer_W(out, size, input, DNS_TYPE_AAAA, 7, TRUE),
                TRUE
            );
            assert_eq!(
                DnsWriteQuestionToBuffer_UTF8(
                    utf8.as_mut_ptr().add(1),
                    size,
                    b"a.test\0".as_ptr(),
                    DNS_TYPE_AAAA,
                    7,
                    TRUE
                ),
                TRUE
            );
            assert_eq!(wide, utf8);
            assert_eq!(&wide[13..25], b"\x01a\x04test\0\0\x1c\0\x01");
            assert_eq!(
                (wide[0], wide[25], length[0], length[5]),
                (0xa5, 0xa5, 0x5a, 0x5a)
            );
            assert_eq!(
                DnsWriteQuestionToBuffer_W(out, size, 1usize as *const u16, DNS_TYPE_A, 7, FALSE),
                FALSE
            );
            assert_eq!(
                DnsExtractRecordsFromMessage_W(out, 24, 1usize as *mut *mut u8),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                DnsExtractRecordsFromMessage_W(1usize as *const u8, 24, &mut std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );
        }
    }

    #[test]
    fn wire_record_boundaries_cover_compression_and_expanded_metadata() {
        // CNAME's RDATA omits the terminating NUL. The next answer's root
        // name must not be consumed to complete the malformed CNAME.
        let message = [
            0, 0, 0x80, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 5, 0, 1, 0, 0, 0, 1, 0, 2, 1, b'a', 0, 0,
            1, 0, 1, 0, 0, 0, 1, 0, 4, 192, 0, 2, 42,
        ];
        let mut txt = vec![
            0, 0, 0x80, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 16, 0, 1, 0, 0, 0, 1, 0x20, 0,
        ];
        txt.resize(txt.len() + 8192, 0);
        unsafe {
            let sentinel = 1usize as *mut u8;
            let mut out = sentinel;
            for input in [&message[..], &txt[..]] {
                assert_eq!(
                    DnsExtractRecordsFromMessage_UTF8(
                        input.as_ptr(),
                        input.len() as WORD,
                        &mut out
                    ),
                    DNS_ERROR_BAD_PACKET
                );
                assert_eq!(out, sentinel);
            }
        }
        let valid = [
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(61),
        ]
        .join(".");
        assert!(encode_wire_question(&valid, DNS_TYPE_A, 1, true).is_some());
        assert!(encode_wire_question(&(valid + "e"), DNS_TYPE_A, 1, true).is_none());
    }

    #[test]
    fn extract_wire_records_a_srv_txt_mx_aaaa_key() {
        // Wine test vectors: A, SRV, CNAME, MX, AAAA, KEY, TXT.
        let msg_a: &[u8] = &[
            0x12, 0x34, 0x81, 0x80, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'o', b'r', b'g', 0x00, 0x00, 0x01, 0x00, 0x01,
            0xc0, 0x0c, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x01, 0x2c, 0x00, 0x04, 192, 0, 2, 42,
        ];
        let msg_srv: &[u8] = &[
            0x12, 0x34, 0x81, 0x80, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
            5, b'_', b'l', b'd', b'a', b'p', 4, b'_', b't', b'c', b'p', 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'o', b'r', b'g', 0x00,
            0x00, 0x21, 0x00, 0x01,
            0xc0, 0x0c, 0x00, 0x21, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c,
            0x00, 0x16, 0x00, 0x0a, 0x00, 0x14, 0x01, 0x85,
            2, b'd', b'c', 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'o', b'r', b'g', 0x00,
        ];
        let msg_types: &[u8] = &[
            0x12, 0x34, 0x81, 0x80, 0x01, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x03, b'o', b'r', b'g', 0x00, 0x00, 0x01, 0x00, 0x01,
            // CNAME -> a.b
            0xc0, 0x0c, 0x00, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x05, 0x01, b'a', 0x01, b'b', 0x00,
            // MX pref=0x0304 -> c.d
            0xc0, 0x0c, 0x00, 0x0f, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x07, 0x03, 0x04, 0x01, b'c', 0x01, b'd', 0x00,
            // AAAA
            0xc0, 0x0c, 0x00, 0x1c, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x10,
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0,
            // TXT (3 strings: "zy", "", "XY")
            0x01, b't', 0x01, b'x', 0x00, 0x00, 0x10, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x07,
            0x02, b'z', b'y', 0x00, 0x02, b'X', b'Y',
        ];
        let msg_loop: &[u8] = &[
            0x12, 0x34, 0x81, 0x80, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xc0, 0x0c, 0x00, 0x01, 0x00, 0x01,
            0xc0, 0x0c, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x04, 1, 2, 3, 4,
        ];

        unsafe {
            let mut rec: *mut u8 = std::ptr::null_mut();
            assert_eq!(DnsExtractRecordsFromMessage_UTF8(msg_a.as_ptr(), msg_a.len() as WORD, &mut rec), 0);
            assert!(!rec.is_null());
            let h = rd_hdr(rec);
            assert_eq!(h.w_type, DNS_TYPE_A);
            assert_eq!(h.dw_ttl, 300);
            assert_eq!(read_ansi_z(h.p_name, 256), "example.org");
            assert_eq!(rd_data_u32(rec, 0), u32::from_ne_bytes([192, 0, 2, 42]));
            DnsRecordListFree(rec, DNS_FREE_RECORD_LIST);

            // SRV in UTF-16
            let mut rec_w: *mut u8 = std::ptr::null_mut();
            assert_eq!(DnsExtractRecordsFromMessage_W(msg_srv.as_ptr(), msg_srv.len() as WORD, &mut rec_w), 0);
            let h = rd_hdr(rec_w);
            assert_eq!(h.w_type, DNS_TYPE_SRV);
            assert_eq!(h.w_data_length, 16 + 2 * 15);
            let copy = DnsRecordCopyEx(rec_w, DNS_CHARSET_UNICODE, DNS_CHARSET_UTF8);
            assert!(!copy.is_null());
            assert_eq!(rd_hdr(copy).w_data_length, 16);
            assert_ne!(rd_data_ptr(copy, 0), rd_data_ptr(rec_w, 0));
            assert_eq!(read_ansi_z(rd_data_ptr(copy, 0), 64), "dc.example.org");
            assert_eq!(DnsRecordSetCompare(rec_w, copy, std::ptr::null_mut(), std::ptr::null_mut()), TRUE);
            DnsRecordListFree(copy, DNS_FREE_RECORD_LIST);
            assert_eq!(read_wide_z(h.p_name as *const u16, 256), "_ldap._tcp.example.org");
            assert_eq!(read_wide_z(rd_data_ptr(rec_w, 0) as *const u16, 256), "dc.example.org");
            assert_eq!(rd_data_u16(rec_w, 8), 10);
            assert_eq!(rd_data_u16(rec_w, 10), 20);
            assert_eq!(rd_data_u16(rec_w, 12), 389);
            DnsRecordListFree(rec_w, DNS_FREE_RECORD_LIST);

            // Multi-type packet + copy + compare + detach
            let mut multi: *mut u8 = std::ptr::null_mut();
            assert_eq!(DnsExtractRecordsFromMessage_UTF8(msg_types.as_ptr(), msg_types.len() as WORD, &mut multi), 0);
            assert_eq!(rd_hdr(multi).w_data_length, 12);
            assert_eq!(rd_hdr(rd_hdr(multi).p_next).w_data_length, 20);
            let copied_w = DnsRecordSetCopyEx(multi, DNS_CHARSET_UTF8, DNS_CHARSET_UNICODE);
            assert!(!copied_w.is_null());
            let mut d1: *mut u8 = std::ptr::null_mut();
            let mut d2: *mut u8 = std::ptr::null_mut();
            assert_eq!(DnsRecordSetCompare(multi, copied_w, &mut d1, &mut d2), TRUE);
            assert!(d1.is_null() && d2.is_null());

            // Verify TXT strings in copied Unicode list
            let mut cur = copied_w;
            let mut found_txt = false;
            while !cur.is_null() {
                let ch = rd_hdr(cur);
                if ch.w_type == DNS_TYPE_TEXT {
                    found_txt = true;
                    assert_eq!(rd_data_u32(cur, 0), 3);
                    assert_eq!(read_wide_z(rd_data_ptr(cur, 8) as *const u16, 64), "zy");
                    assert_eq!(read_wide_z(rd_data_ptr(cur, 16) as *const u16, 64), "");
                    assert_eq!(read_wide_z(rd_data_ptr(cur, 24) as *const u16, 64), "XY");
                }
                cur = ch.p_next;
            }
            assert!(found_txt);

            let detached = DnsRecordSetDetach(copied_w);
            assert!(!detached.is_null());
            assert_eq!(rd_hdr(detached).w_type, DNS_TYPE_TEXT);
            DnsRecordListFree(detached, DNS_FREE_RECORD_LIST);
            DnsRecordListFree(copied_w, DNS_FREE_RECORD_LIST);
            DnsRecordListFree(multi, DNS_FREE_RECORD_LIST);

            // Compression pointer loop must return DNS_ERROR_BAD_PACKET
            let mut bad: *mut u8 = std::ptr::null_mut();
            assert_eq!(DnsExtractRecordsFromMessage_UTF8(msg_loop.as_ptr(), msg_loop.len() as WORD, &mut bad), DNS_ERROR_BAD_PACKET);
        }
    }

    #[test]
    fn query_literals_localhost_ex_and_cache_table() {
        unsafe {
            DnsFlushResolverCache();

            // Literal IPv4 and IPv6
            let mut rec_a: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                DnsQuery_A(b"127.0.0.1\0".as_ptr(), DNS_TYPE_A, DNS_QUERY_STANDARD, std::ptr::null_mut(), &mut rec_a, std::ptr::null_mut()),
                0
            );
            assert_eq!(rd_data_u32(rec_a, 0), u32::from_ne_bytes([127, 0, 0, 1]));
            DnsFree(rec_a as LPVOID, DNS_FREE_RECORD_LIST);

            let mut rec_aaaa: *mut u8 = std::ptr::null_mut();
            let ip6_w = to_wide_z("::1");
            assert_eq!(
                DnsQuery_W(ip6_w.as_ptr(), DNS_TYPE_AAAA, DNS_QUERY_STANDARD, std::ptr::null_mut(), &mut rec_aaaa, std::ptr::null_mut()),
                0
            );
            assert_eq!(rd_hdr(rec_aaaa).w_type, DNS_TYPE_AAAA);
            assert_eq!(rd_data_u8(rec_aaaa, 15), 1);
            DnsRecordListFree(rec_aaaa, DNS_FREE_RECORD_LIST);

            // Real localhost resolution via DnsQueryEx -> populates resolver cache
            let local_w = to_wide_z("localhost");
            let req = DnsQueryRequest {
                version: DNS_QUERY_REQUEST_VERSION1,
                query_name: local_w.as_ptr(),
                query_type: DNS_TYPE_A,
                query_options: DNS_QUERY_STANDARD as u64,
                p_dns_server_list: std::ptr::null_mut(),
                interface_index: 0,
                p_query_completion_callback: std::ptr::null(),
                p_query_context: std::ptr::null_mut(),
            };
            let mut res = std::mem::zeroed::<DnsQueryResult>();
            assert_eq!(DnsQueryEx(&req, &mut res, std::ptr::null_mut()), 0);
            assert_eq!(res.version, DNS_QUERY_RESULTS_VERSION1);
            assert_eq!(res.query_status, 0);
            assert!(!res.p_query_records.is_null());
            assert_eq!(rd_data_u32(res.p_query_records, 0), u32::from_ne_bytes([127, 0, 0, 1]));
            DnsRecordListFree(res.p_query_records, DNS_FREE_RECORD_LIST);

            // Cache table must now contain localhost
            let mut table: *mut DnsCacheEntry = std::ptr::null_mut();
            assert_eq!(DnsGetCacheDataTable(&mut table), TRUE);
            assert!(!table.is_null());
            let mut seen_local = false;
            let mut e = table;
            while !e.is_null() {
                let ev = std::ptr::read_unaligned(e);
                if read_wide_z(ev.name, 256).eq_ignore_ascii_case("localhost") {
                    seen_local = true;
                }
                e = ev.next;
            }
            assert!(seen_local);
            DnsFree(table as LPVOID, DNS_FREE_FLAT);

            assert_eq!(DnsFlushResolverCacheEntry_W(local_w.as_ptr()), TRUE);
            assert_eq!(DnsFlushResolverCacheEntry_A(std::ptr::null()), FALSE);

            // DnsWriteQuestionToBuffer round-trip with DnsExtractRecordsFromMessage
            let mut qbuf = [0u8; 128];
            let mut qlen = qbuf.len() as DWORD;
            assert_eq!(
                DnsWriteQuestionToBuffer_UTF8(qbuf.as_mut_ptr(), &mut qlen, b"example.com\0".as_ptr(), DNS_TYPE_A, 0x4242, TRUE),
                TRUE
            );
            let mut qrecs: *mut u8 = 0x1usize as *mut u8;
            assert_eq!(DnsExtractRecordsFromMessage_UTF8(qbuf.as_ptr(), qlen as WORD, &mut qrecs), 0);
            assert!(qrecs.is_null());

            // DnsQueryConfig hostname + DnsServiceConstructInstance/FreeInstance
            let mut hlen: DWORD = 0;
            assert_eq!(DnsQueryConfig(DNS_CONFIG_HOST_NAME_W, 0, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), &mut hlen), 0);
            assert!(hlen >= 4);
            let mut hbuf = vec![0u8; hlen as usize];
            assert_eq!(DnsQueryConfig(DNS_CONFIG_HOST_NAME_W, 0, std::ptr::null(), std::ptr::null_mut(), hbuf.as_mut_ptr() as LPVOID, &mut hlen), 0);
            assert!(!read_wide_z(hbuf.as_ptr() as *const u16, 256).is_empty());

            let ip4 = u32::from_ne_bytes([10, 0, 0, 1]);
            let inst = DnsServiceConstructInstance(
                local_w.as_ptr(),
                local_w.as_ptr(),
                &ip4,
                std::ptr::null(),
                8080,
                1,
                2,
                0,
                std::ptr::null(),
                std::ptr::null(),
            );
            assert!(!inst.is_null());
            assert_eq!(std::ptr::read_unaligned(inst).w_port, 8080);
            DnsServiceFreeInstance(inst);
        }
    }

    #[test]
    fn validate_63_char_labels_after_dot_and_compare_malformed_records_safely() {
        unsafe {
            // 63-char label before and after dot must be accepted; 64-char rejected.
            let lbl63 = "a".repeat(63);
            let lbl64 = "b".repeat(64);
            let ok_first = format!("{lbl63}.com\0");
            let ok_second = format!("x.{lbl63}.com\0");
            let bad_second = format!("x.{lbl64}.com\0");
            assert_eq!(DnsValidateName_A(ok_first.as_ptr(), DNS_NAME_DOMAIN), ERROR_SUCCESS as LONG);
            assert_eq!(DnsValidateName_A(ok_second.as_ptr(), DNS_NAME_DOMAIN), ERROR_SUCCESS as LONG);
            assert_eq!(DnsValidateName_A(bad_second.as_ptr(), DNS_NAME_DOMAIN), ERROR_INVALID_NAME as LONG);

            // Helper building a raw record buffer with caller-controlled w_data_length.
            let name = b"bad.test\0";
            let make_raw = |rtype: WORD, w_data_length: WORD, extra_cap: usize| -> Vec<u8> {
                let mut buf = vec![0u8; DNS_RECORD_HEADER_SIZE + extra_cap];
                wr_hdr(
                    buf.as_mut_ptr(),
                    DnsRecordHeader {
                        p_next: std::ptr::null_mut(),
                        p_name: name.as_ptr() as *mut u8,
                        w_type: rtype,
                        w_data_length,
                        flags: make_flags(DNS_SECTION_ANSWER, 0, DNS_CHARSET_UTF8, 0, 0),
                        dw_ttl: 60,
                        dw_reserved: 0,
                    },
                );
                buf
            };

            // DNS_TYPE_NULL with inner dwByteCount > w_data_length - 4 returns FALSE safely
            let mut r_null = make_raw(DNS_TYPE_NULL, 4, 8);
            wr_data_u32(r_null.as_mut_ptr(), 0, 1024);
            assert_eq!(DnsRecordCompare(r_null.as_ptr(), r_null.as_ptr()), FALSE);

            // DNS_TYPE_OPT / KEY / SIG with oversized inner lengths return FALSE safely
            let mut r_opt = make_raw(DNS_TYPE_OPT, 4, 8);
            wr_data_u16(r_opt.as_mut_ptr(), 0, 500);
            assert_eq!(DnsRecordCompare(r_opt.as_ptr(), r_opt.as_ptr()), FALSE);

            let mut r_key = make_raw(DNS_TYPE_KEY, 8, 16);
            wr_data_u16(r_key.as_mut_ptr(), 4, 500);
            assert_eq!(DnsRecordCompare(r_key.as_ptr(), r_key.as_ptr()), FALSE);

            let mut r_sig = make_raw(DNS_TYPE_SIG, 32, 40);
            wr_data_u16(r_sig.as_mut_ptr(), 18, 500);
            assert_eq!(DnsRecordCompare(r_sig.as_ptr(), r_sig.as_ptr()), FALSE);

            // DNS_TYPE_ATMA / LOC with truncated w_data_length return FALSE safely
            let r_atma = make_raw(DNS_TYPE_ATMA, 4, 4);
            assert_eq!(DnsRecordCompare(r_atma.as_ptr(), r_atma.as_ptr()), FALSE);
            let r_loc = make_raw(DNS_TYPE_LOC, 4, 4);
            assert_eq!(DnsRecordCompare(r_loc.as_ptr(), r_loc.as_ptr()), FALSE);

            // DNS_TYPE_TKEY / TSIG with non-zero length and null pointers return FALSE safely
            let mut r_tkey = make_raw(DNS_TYPE_TKEY, 56, 64);
            wr_data_u16(r_tkey.as_mut_ptr(), 44, 16); // wKeyLength = 16, pKey = NULL
            assert_eq!(DnsRecordCompare(r_tkey.as_ptr(), r_tkey.as_ptr()), FALSE);

            let mut r_tsig = make_raw(DNS_TYPE_TSIG, 56, 64);
            wr_data_u16(r_tsig.as_mut_ptr(), 46, 16); // wSigLength = 16, pSignature = NULL
            assert_eq!(DnsRecordCompare(r_tsig.as_ptr(), r_tsig.as_ptr()), FALSE);
        }
    }
}
