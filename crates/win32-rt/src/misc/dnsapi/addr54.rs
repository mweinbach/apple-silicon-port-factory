//! Offline guest-data `dnsapi.dll` domain-name, primary-domain registry,
//! IPv6 literal formatting/parsing, and `DNS_RECORD` builder exports:
//! `DnsGetDomainName`, `DnsGetPrimaryDomainName_A`, `DnsIpv6AddressToString`,
//! `DnsIpv6StringToAddress`, `DnsRecordBuild_W`, and `DnsRecordBuild_UTF8`.
//!
//! Static Win64 ABI and behavior evidence verified read-only via `llvm-objdump`
//! against both Microsoft x64 `dnsapi.dll` references (`reference-w41rv_wh` and
//! `reference-lesy_roc`) and Wine 12 `include/windns.h`:
//! - `DnsGetDomainName` (`w41rv_wh` ord 108 RVA `0x94440`; `lesy_roc` ord 55
//!   RVA `0x3c330`): `PSTR WINAPI DnsGetDomainName(PCSTR pszName)`. Scans for
//!   the first `'.'` (`0x2e`) and returns a pointer immediately past it iff
//!   the following byte is non-NUL, else `NULL`, without modifying `LastError`.
//! - `DnsGetPrimaryDomainName_A` (`w41rv_wh` ord 117 RVA `0x8d130`; `lesy_roc`
//!   ord 59 RVA `0x3c380`): `LPSTR WINAPI DnsGetPrimaryDomainName_A(void)`.
//!   Tail-calls `DnsQueryConfigAllocEx(DNS_CONFIG_PRIMARY_DOMAIN_NAME_A=1,
//!   NULL, 0)` -> `Reg_GetPrimaryDomainName` (`0x18002194c`, table `0x1800d5220`,
//!   paths `0x1800e0e20` / `0x1800e1400`): checks guest registry
//!   `HKLM\Software\Policies\Microsoft\Windows NT\DNSClient\PrimaryDomainName`,
//!   `HKLM\Software\Policies\Microsoft\System\DNSClient\PrimaryDNSSuffix`, and
//!   `HKLM\System\CurrentControlSet\Services\Tcpip\Parameters\Domain` (written
//!   by guest `SetComputerNameExW(ComputerName[Physical]DnsDomain, ...)`).
//!   Returns a DNS-heap-allocated ANSI string (freed via `DnsFree(p,
//!   DNS_FREE_FLAT)`) when non-empty, or `NULL` with `LastError =
//!   ERROR_OUTOFMEMORY` (`14`, matching `0x1800218a0`) when absent/empty.
//! - `DnsIpv6AddressToString` (`w41rv_wh` ord 134 RVA `0x944a0`; `lesy_roc`
//!   ord 64 RVA `0x3c3a0`): `PSTR WINAPI DnsIpv6AddressToString(PSTR pszString,
//!   const IP6_ADDRESS *pIp6Addr)`. Swaps args and tail-jumps to
//!   `ntdll!RtlIpv6AddressToStringA(pIp6Addr, pszString)`, returning a pointer
//!   to the terminating NUL.
//! - `DnsIpv6StringToAddress` (`w41rv_wh` ord 135 RVA `0x944c0` -> `0xaf0cc` ->
//!   `0x8cc80`; `lesy_roc` ord 65 RVA `0x3c3c0` -> `0x6501c`): `BOOL WINAPI
//!   DnsIpv6StringToAddress(PIP6_ADDRESS pIp6Addr, PCSTR pszString, DWORD
//!   dwStringLength)`. When `dwStringLength != 0`, copies up to 64 bytes into
//!   a 65-byte NUL-terminated buffer (`0x41`); delegates to
//!   `ntdll!RtlIpv6StringToAddressA` and returns `TRUE` iff `STATUS_SUCCESS`
//!   and `*terminator == 0`.
//! - `DnsRecordBuild_UTF8` (`w41rv_wh` ord 173 RVA `0x94630` -> `0xb4994`,
//!   table `0x1800d5ed0`; `lesy_roc` ord 98 RVA `0x3c4e0` -> `0x6ff08`) and
//!   `DnsRecordBuild_W` (`w41rv_wh` ord 174 RVA `0x94640` -> `0xb4b48`, table
//!   `0x1800d5d00`; `lesy_roc` ord 99 RVA `0x3c4f0` -> `0x70108`):
//!   `PDNS_RECORD WINAPI DnsRecordBuild_{UTF8,W}(PDNS_RRSET pRRSet,
//!   PC{,W}STR pszOwner, WORD wType, BOOL fAdd, UCHAR Section, INT Argc,
//!   P{,W}CHAR *Argv)`. Allocates via DNS heap, handles `Argc == 0` empty
//!   records for any `wType`, borrows `pszOwner` and string `Argv[i]` pointers,
//!   sets `Flags = (Section & 3) | ((fAdd == 0) << 2) | charset` (`0x08` for
//!   `_W`, `0x18` for `_UTF8` in both retail references), appends to `pRRSet`
//!   when non-null, and sets `ERROR_INVALID_DATA` (`13`) or
//!   `DNS_ERROR_INVALID_TYPE` (`9551`) on failure.
//!
//! Scope and limitations:
//! - Strictly offline and guest-local: zero resolver network or host `/etc/*`
//!   access.
//! - `DnsGetDnsServerList` (`w41rv_wh` ord 107 RVA `0x94410`; `lesy_roc` ord 54
//!   RVA `0x3c300`) queries host/OS resolver adapter DNS server lists without
//!   guest input data and is withheld under the no-resolver-network constraint.
//! - `DnsRecordBuild_{W,UTF8}` supports `Argc == 0` (any type) plus the
//!   verified record builders (`A`, `AAAA`, `NS`/`MD`/`MF`/`CNAME`/`MB`/`MG`/
//!   `MR`/`PTR`/`DNAME`, `SOA`, `MINFO`/`RP`, `MX`/`AFSDB`/`RT`, `HINFO`/`TXT`/
//!   `X25`/`ISDN`, `SRV`, `NAPTR`, `DS`, `WINS`, `WINSR`); unsupported exotic
//!   types return `NULL` with `DNS_ERROR_INVALID_TYPE` (`9551`).

use super::*;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::string::WideCharToMultiByte;
use crate::ntdll::{
    RtlIpv4StringToAddressA, RtlIpv4StringToAddressW, RtlIpv6AddressToStringExA,
    RtlIpv6StringToAddressA, RtlIpv6StringToAddressW,
};
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use std::ptr::{null, null_mut};

const HKEY_LOCAL_MACHINE_VAL: usize = 0x8000_0002;
const KEY_READ_ACCESS: u32 = 0x0002_0019;
const REG_SZ_TYPE: u32 = 1;
const REG_EXPAND_SZ_TYPE: u32 = 2;
const CP_ACP: u32 = 0;

const MAX_DOMAIN_REG_BYTES: u32 = 4096;
const MAX_IPV6_LEN_ARG: usize = 64; // retail stack buffer is 0x41 (65) bytes incl. NUL
const MAX_IPV6_Z_SCAN: usize = 256;
const MAX_BUILD_ARGC: usize = 8190; // keeps TXT ((argc + 1) * 8) within u16

const DNS_ERROR_INVALID_TYPE: DWORD = 9551; // 0x254F

const DNS_TYPE_NAPTR: WORD = 0x0023;
const DNS_TYPE_DNAME: WORD = 0x0027;
const DNS_TYPE_DS: WORD = 0x002b;

const FLAGS_CHARSET_WIDE: DWORD = 0x08;
const FLAGS_CHARSET_UTF8_RETAIL: DWORD = 0x18;

const POLICY_NT_DNSCLIENT_KEY: &str = r"Software\Policies\Microsoft\Windows NT\DNSClient";
const POLICY_SYS_DNSCLIENT_KEY: &str = r"Software\Policies\Microsoft\System\DNSClient";
const TCPIP_PARAMS_KEY: &str = r"System\CurrentControlSet\Services\Tcpip\Parameters";

// ---------------------------------------------------------------------------
// 1. DnsGetDomainName
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsGetDomainName(psz_name: LPCSTR) -> *mut u8 {
    if psz_name.is_null() {
        return null_mut();
    }
    let Ok(bytes) = read_terminated_bytes::<1>(psz_name as usize, DEFAULT_MAX_STR_LEN) else {
        return null_mut();
    };
    let Some(dot_idx) = bytes.iter().position(|&b| b == b'.') else {
        return null_mut();
    };
    if dot_idx + 1 >= bytes.len() {
        return null_mut();
    }
    psz_name.add(dot_idx + 1) as *mut u8
}

// ---------------------------------------------------------------------------
// 2. DnsGetPrimaryDomainName_A
// ---------------------------------------------------------------------------

unsafe fn read_guest_reg_nonempty_sz(subkey: &str, value_name: &str) -> Option<Vec<u16>> {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        sub_w.as_ptr(),
        0,
        KEY_READ_ACCESS,
        &mut hkey,
    );
    if rc != ERROR_SUCCESS {
        return None;
    }

    let val_w = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut cb: u32 = 0;
    let q1 = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut cb,
    );
    if q1 != ERROR_SUCCESS
        || !matches!(ty, REG_SZ_TYPE | REG_EXPAND_SZ_TYPE)
        || cb < 2
        || cb > MAX_DOMAIN_REG_BYTES
    {
        RegCloseKey(hkey);
        return None;
    }

    let mut buf = vec![0u8; cb as usize];
    let mut cb2 = cb;
    let q2 = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb2,
    );
    RegCloseKey(hkey);
    if q2 != ERROR_SUCCESS || !matches!(ty, REG_SZ_TYPE | REG_EXPAND_SZ_TYPE) {
        return None;
    }
    let valid_bytes = (cb2 as usize).min(buf.len());
    let mut units = Vec::with_capacity(valid_bytes / 2);
    for chunk in buf[..valid_bytes].chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    if units.is_empty() {
        None
    } else {
        Some(units)
    }
}

pub unsafe extern "win64" fn DnsGetPrimaryDomainName_A() -> *mut u8 {
    let units = read_guest_reg_nonempty_sz(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName")
        .or_else(|| read_guest_reg_nonempty_sz(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix"))
        .or_else(|| read_guest_reg_nonempty_sz(TCPIP_PARAMS_KEY, "Domain"));

    let Some(units) = units else {
        set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    };

    let needed = WideCharToMultiByte(
        CP_ACP,
        0,
        units.as_ptr(),
        units.len() as i32,
        null_mut(),
        0,
        null(),
        null_mut(),
    );
    if needed <= 0 {
        set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    }

    let alloc_len = (needed as usize) + 1;
    let out = alloc_heap_zero(alloc_len);
    if out.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    }

    let written = WideCharToMultiByte(
        CP_ACP,
        0,
        units.as_ptr(),
        units.len() as i32,
        out,
        needed,
        null(),
        null_mut(),
    );
    if written <= 0 || (written as usize) >= alloc_len {
        crate::heap::free(out as LPVOID);
        set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    }
    std::ptr::write_unaligned(out.add(written as usize), 0u8);
    out
}

// ---------------------------------------------------------------------------
// 3. DnsIpv6AddressToString & DnsIpv6StringToAddress
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsIpv6AddressToString(
    psz_string: *mut u8,
    p_ip6_addr: *const [u8; 16],
) -> *mut u8 {
    if psz_string.is_null()
        || p_ip6_addr.is_null()
        || inaccessible(p_ip6_addr as usize, 16, false).is_some()
    {
        return null_mut();
    }
    let addr = std::ptr::read_unaligned(p_ip6_addr);
    let mut local = [0u8; 46];
    let mut count: u32 = local.len() as u32;
    let status = RtlIpv6AddressToStringExA(&addr, 0, 0, local.as_mut_ptr(), &mut count);
    if status != 0 || count == 0 || (count as usize) > local.len() {
        return null_mut();
    }
    let n = count as usize;
    if inaccessible(psz_string as usize, n, true).is_some() {
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(local.as_ptr(), psz_string, n);
    psz_string.add(n - 1)
}

pub unsafe extern "win64" fn DnsIpv6StringToAddress(
    p_ip6_addr: *mut [u8; 16],
    psz_string: LPCSTR,
    dw_string_length: DWORD,
) -> BOOL {
    if p_ip6_addr.is_null()
        || psz_string.is_null()
        || inaccessible(p_ip6_addr as usize, 16, true).is_some()
    {
        return FALSE;
    }

    let buf: Vec<u8> = if dw_string_length != 0 {
        let len = dw_string_length as usize;
        if len > MAX_IPV6_LEN_ARG {
            set_last_error(ERROR_MORE_DATA);
            return FALSE;
        }
        if inaccessible(psz_string as usize, len, false).is_some() {
            return FALSE;
        }
        let mut v = vec![0u8; len + 1];
        std::ptr::copy_nonoverlapping(psz_string, v.as_mut_ptr(), len);
        v
    } else {
        let Ok(mut v) = read_terminated_bytes::<1>(psz_string as usize, MAX_IPV6_Z_SCAN) else {
            return FALSE;
        };
        v.push(0);
        v
    };

    if buf.first().copied().unwrap_or(0) == 0 {
        return FALSE;
    }

    let mut term: *const u8 = null();
    let mut out = [0u8; 16];
    let status = RtlIpv6StringToAddressA(buf.as_ptr(), &mut term, &mut out);
    if status != 0 || term.is_null() || *term != 0 {
        return FALSE;
    }
    std::ptr::write_unaligned(p_ip6_addr, out);
    TRUE
}

// ---------------------------------------------------------------------------
// 4. DnsRecordBuild_UTF8 & DnsRecordBuild_W
// ---------------------------------------------------------------------------

enum ArgText {
    Utf8(Vec<u8>), // includes NUL terminator
    Wide(Vec<u16>), // includes NUL terminator
}

impl ArgText {
    fn as_ascii_bytes(&self) -> Vec<u8> {
        match self {
            ArgText::Utf8(b) => b[..b.len().saturating_sub(1)].to_vec(),
            ArgText::Wide(w) => w[..w.len().saturating_sub(1)]
                .iter()
                .map(|&u| if u <= 0x7f { u as u8 } else { 0xff })
                .collect(),
        }
    }

    unsafe fn parse_ipv4(&self) -> Option<[u8; 4]> {
        let mut out = [0u8; 4];
        match self {
            ArgText::Utf8(b) => {
                if b.first().copied().unwrap_or(0) == 0 {
                    return None;
                }
                let mut term: *const u8 = null();
                let st = RtlIpv4StringToAddressA(b.as_ptr(), 1, &mut term, &mut out);
                if st == 0 && !term.is_null() && *term == 0 {
                    Some(out)
                } else {
                    None
                }
            }
            ArgText::Wide(w) => {
                if w.first().copied().unwrap_or(0) == 0 {
                    return None;
                }
                let mut term: *const u16 = null();
                let st = RtlIpv4StringToAddressW(w.as_ptr(), 1, &mut term, &mut out);
                if st == 0 && !term.is_null() && *term == 0 {
                    Some(out)
                } else {
                    None
                }
            }
        }
    }

    unsafe fn parse_ipv6(&self) -> Option<[u8; 16]> {
        let mut out = [0u8; 16];
        match self {
            ArgText::Utf8(b) => {
                if b.first().copied().unwrap_or(0) == 0 {
                    return None;
                }
                let mut term: *const u8 = null();
                let st = RtlIpv6StringToAddressA(b.as_ptr(), &mut term, &mut out);
                if st == 0 && !term.is_null() && *term == 0 {
                    Some(out)
                } else {
                    None
                }
            }
            ArgText::Wide(w) => {
                if w.first().copied().unwrap_or(0) == 0 {
                    return None;
                }
                let mut term: *const u16 = null();
                let st = RtlIpv6StringToAddressW(w.as_ptr(), &mut term, &mut out);
                if st == 0 && !term.is_null() && *term == 0 {
                    Some(out)
                } else {
                    None
                }
            }
        }
    }

    /// Mirrors Win32 `strtoul` / `wcstoul` (32-bit unsigned long, saturation on overflow).
    fn parse_c_ulong(&self, base: u32) -> u32 {
        let bytes = self.as_ascii_bytes();
        let mut i = 0usize;
        while i < bytes.len()
            && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
        {
            i += 1;
        }
        let mut neg = false;
        if i < bytes.len() {
            if bytes[i] == b'-' {
                neg = true;
                i += 1;
            } else if bytes[i] == b'+' {
                i += 1;
            }
        }
        let radix = if base == 0 {
            if i + 1 < bytes.len() && bytes[i] == b'0' && matches!(bytes[i + 1], b'x' | b'X') {
                i += 2;
                16u32
            } else if i < bytes.len() && bytes[i] == b'0' {
                8u32
            } else {
                10u32
            }
        } else {
            if base == 16
                && i + 1 < bytes.len()
                && bytes[i] == b'0'
                && matches!(bytes[i + 1], b'x' | b'X')
            {
                i += 2;
            }
            base
        };

        let mut acc: u64 = 0;
        let mut overflow = false;
        while i < bytes.len() {
            let d = match bytes[i] {
                b'0'..=b'9' => (bytes[i] - b'0') as u32,
                b'a'..=b'z' => (bytes[i] - b'a' + 10) as u32,
                b'A'..=b'Z' => (bytes[i] - b'A' + 10) as u32,
                _ => break,
            };
            if d >= radix {
                break;
            }
            acc = acc.saturating_mul(radix as u64).saturating_add(d as u64);
            if acc > u32::MAX as u64 {
                overflow = true;
            }
            i += 1;
        }
        if overflow {
            u32::MAX
        } else if neg {
            (acc as u32).wrapping_neg()
        } else {
            acc as u32
        }
    }

    fn decode_hex_bytes(&self) -> Option<Vec<u8>> {
        let bytes = self.as_ascii_bytes();
        let mut out = Vec::with_capacity((bytes.len() + 1) / 2);
        let mut high = true;
        let mut cur = 0u8;
        for &b in &bytes {
            let nibble = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return None,
            };
            if high {
                cur = nibble << 4;
                high = false;
            } else {
                out.push(cur | nibble);
                high = true;
            }
        }
        if !high {
            out.push(cur);
        }
        Some(out)
    }
}

struct GuestArg {
    ptr: *mut u8,
    text: ArgText,
}

unsafe fn read_guest_arg(ptr: *const u8, wide: bool) -> Option<GuestArg> {
    if ptr.is_null() {
        return None;
    }
    let text = if wide {
        let raw = read_terminated_bytes::<2>(ptr as usize, DEFAULT_MAX_STR_LEN).ok()?;
        let mut units = Vec::with_capacity(raw.len() / 2 + 1);
        for chunk in raw.chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        units.push(0);
        ArgText::Wide(units)
    } else {
        let mut raw = read_terminated_bytes::<1>(ptr as usize, DEFAULT_MAX_STR_LEN).ok()?;
        raw.push(0);
        ArgText::Utf8(raw)
    };
    Some(GuestArg {
        ptr: ptr as *mut u8,
        text,
    })
}

unsafe fn alloc_built_record(data_capacity: usize, data_len: WORD) -> Result<*mut u8, DWORD> {
    let rec = alloc_record_raw(data_capacity);
    if rec.is_null() {
        return Err(ERROR_OUTOFMEMORY);
    }
    wr_hdr(
        rec,
        DnsRecordHeader {
            p_next: null_mut(),
            p_name: null_mut(),
            w_type: 0,
            w_data_length: data_len,
            flags: 0,
            dw_ttl: 0,
            dw_reserved: 0,
        },
    );
    Ok(rec)
}

unsafe fn build_record_rdata(w_type: WORD, args: &[GuestArg]) -> Result<*mut u8, DWORD> {
    match w_type {
        DNS_TYPE_A => {
            if args.len() != 1 {
                return Err(ERROR_INVALID_DATA);
            }
            let ip4 = args[0].text.parse_ipv4().ok_or(ERROR_INVALID_DATA)?;
            let rec = alloc_built_record(4, 4)?;
            std::ptr::copy_nonoverlapping(ip4.as_ptr(), rec.add(DNS_RECORD_HEADER_SIZE), 4);
            Ok(rec)
        }
        DNS_TYPE_AAAA => {
            if args.len() != 1 {
                return Err(ERROR_INVALID_DATA);
            }
            let ip6 = args[0].text.parse_ipv6().ok_or(ERROR_INVALID_DATA)?;
            let rec = alloc_built_record(16, 16)?;
            std::ptr::copy_nonoverlapping(ip6.as_ptr(), rec.add(DNS_RECORD_HEADER_SIZE), 16);
            Ok(rec)
        }
        DNS_TYPE_NS
        | DNS_TYPE_MD
        | DNS_TYPE_MF
        | DNS_TYPE_CNAME
        | DNS_TYPE_MB
        | DNS_TYPE_MG
        | DNS_TYPE_MR
        | DNS_TYPE_PTR
        | DNS_TYPE_DNAME => {
            if args.len() != 1 {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(8, 8)?;
            wr_data_ptr(rec, 0, args[0].ptr);
            Ok(rec)
        }
        DNS_TYPE_MINFO | DNS_TYPE_RP => {
            if args.len() != 2 {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(16, 16)?;
            wr_data_ptr(rec, 0, args[0].ptr);
            wr_data_ptr(rec, 8, args[1].ptr);
            Ok(rec)
        }
        DNS_TYPE_MX | DNS_TYPE_AFSDB | DNS_TYPE_RT => {
            if args.len() != 2 {
                return Err(ERROR_INVALID_DATA);
            }
            let pref = args[0].text.parse_c_ulong(10).min(u16::MAX as u32) as u16;
            let rec = alloc_built_record(16, 16)?;
            wr_data_ptr(rec, 0, args[1].ptr);
            wr_data_u16(rec, 8, pref);
            Ok(rec)
        }
        DNS_TYPE_HINFO | DNS_TYPE_TEXT | DNS_TYPE_X25 | DNS_TYPE_ISDN => {
            let Some(data_len) = args.len().checked_add(1).and_then(|n| n.checked_mul(8)) else {
                return Err(ERROR_INVALID_DATA);
            };
            if data_len > u16::MAX as usize {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(data_len, data_len as WORD)?;
            wr_data_u32(rec, 0, args.len() as u32);
            for (i, arg) in args.iter().enumerate() {
                wr_data_ptr(rec, 8 + i * 8, arg.ptr);
            }
            Ok(rec)
        }
        DNS_TYPE_SOA => {
            if args.len() != 7 {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(40, 40)?;
            wr_data_ptr(rec, 0, args[0].ptr);
            wr_data_ptr(rec, 8, args[1].ptr);
            for k in 0..5 {
                wr_data_u32(rec, 16 + k * 4, args[2 + k].text.parse_c_ulong(10));
            }
            Ok(rec)
        }
        DNS_TYPE_SRV => {
            if args.len() != 4 {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(16, 16)?;
            wr_data_ptr(rec, 0, args[3].ptr);
            for k in 0..3 {
                let v = args[k].text.parse_c_ulong(10).min(u16::MAX as u32) as u16;
                wr_data_u16(rec, 8 + k * 2, v);
            }
            Ok(rec)
        }
        DNS_TYPE_NAPTR => {
            if args.len() != 6 {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(40, 40)?;
            let order = args[0].text.parse_c_ulong(10).min(u16::MAX as u32) as u16;
            let pref = args[1].text.parse_c_ulong(10).min(u16::MAX as u32) as u16;
            wr_data_u16(rec, 0, order);
            wr_data_u16(rec, 2, pref);
            wr_data_ptr(rec, 8, args[2].ptr);
            wr_data_ptr(rec, 16, args[3].ptr);
            wr_data_ptr(rec, 24, args[4].ptr);
            wr_data_ptr(rec, 32, args[5].ptr);
            Ok(rec)
        }
        DNS_TYPE_DS => {
            if args.len() != 4 {
                return Err(ERROR_INVALID_DATA);
            }
            let key_tag = args[0].text.parse_c_ulong(0) as u16;
            let algorithm = args[1].text.parse_c_ulong(10) as u8;
            let digest_type = args[2].text.parse_c_ulong(10) as u8;
            let digest = args[3].text.decode_hex_bytes().ok_or(ERROR_INVALID_DATA)?;
            let Some(alloc_cap) = digest.len().checked_add(8) else {
                return Err(ERROR_INVALID_DATA);
            };
            let Some(w_data_len) = digest.len().checked_add(4) else {
                return Err(ERROR_INVALID_DATA);
            };
            if alloc_cap > u16::MAX as usize || w_data_len > u16::MAX as usize {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(alloc_cap, w_data_len as WORD)?;
            wr_data_u16(rec, 0, key_tag);
            std::ptr::write_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + 2), algorithm);
            std::ptr::write_unaligned(rec.add(DNS_RECORD_HEADER_SIZE + 3), digest_type);
            wr_data_u16(rec, 4, digest.len() as u16);
            if !digest.is_empty() {
                std::ptr::copy_nonoverlapping(
                    digest.as_ptr(),
                    rec.add(DNS_RECORD_HEADER_SIZE + 8),
                    digest.len(),
                );
            }
            Ok(rec)
        }
        DNS_TYPE_WINS => {
            if args.len() < 4 {
                return Err(ERROR_INVALID_DATA);
            }
            let server_count = args.len() - 3;
            let Some(data_len) = server_count.checked_add(4).and_then(|n| n.checked_mul(4)) else {
                return Err(ERROR_INVALID_DATA);
            };
            if data_len > u16::MAX as usize {
                return Err(ERROR_INVALID_DATA);
            }
            let mut ips = Vec::with_capacity(server_count);
            for arg in &args[3..] {
                ips.push(arg.text.parse_ipv4().ok_or(ERROR_INVALID_DATA)?);
            }
            let rec = alloc_built_record(data_len, data_len as WORD)?;
            for k in 0..3 {
                wr_data_u32(rec, k * 4, args[k].text.parse_c_ulong(10));
            }
            wr_data_u32(rec, 12, server_count as u32);
            for (i, ip4) in ips.iter().enumerate() {
                std::ptr::copy_nonoverlapping(
                    ip4.as_ptr(),
                    rec.add(DNS_RECORD_HEADER_SIZE + 16 + i * 4),
                    4,
                );
            }
            Ok(rec)
        }
        DNS_TYPE_WINSR => {
            if args.len() != 4 {
                return Err(ERROR_INVALID_DATA);
            }
            let rec = alloc_built_record(24, 24)?;
            for k in 0..3 {
                wr_data_u32(rec, k * 4, args[k].text.parse_c_ulong(10));
            }
            wr_data_ptr(rec, 16, args[3].ptr);
            Ok(rec)
        }
        _ => Err(DNS_ERROR_INVALID_TYPE),
    }
}

unsafe fn dns_record_build_impl(
    p_rr_set: *mut u8,
    psz_owner: *const u8,
    w_type: WORD,
    f_add: BOOL,
    section: u8,
    argc: i32,
    argv: *const *const u8,
    wide: bool,
) -> *mut u8 {
    if psz_owner.is_null() {
        set_last_error(ERROR_INVALID_DATA);
        return null_mut();
    }
    let owner_ok = if wide {
        read_terminated_bytes::<2>(psz_owner as usize, DEFAULT_MAX_STR_LEN).is_ok()
    } else {
        read_terminated_bytes::<1>(psz_owner as usize, DEFAULT_MAX_STR_LEN).is_ok()
    };
    if !owner_ok {
        set_last_error(ERROR_INVALID_DATA);
        return null_mut();
    }

    let rrset_last_slot: Option<*mut *mut u8> = if p_rr_set.is_null() {
        None
    } else {
        if inaccessible(p_rr_set as usize, 16, true).is_some() {
            set_last_error(ERROR_INVALID_DATA);
            return null_mut();
        }
        let last_ptr = std::ptr::read_unaligned((p_rr_set as *const *mut u8).add(1));
        if last_ptr.is_null() || inaccessible(last_ptr as usize, 8, true).is_some() {
            set_last_error(ERROR_INVALID_DATA);
            return null_mut();
        }
        Some(last_ptr as *mut *mut u8)
    };

    if argc < 0 {
        set_last_error(ERROR_INVALID_DATA);
        return null_mut();
    }

    let rec = if argc == 0 {
        match alloc_built_record(0, 0) {
            Ok(r) => r,
            Err(code) => {
                set_last_error(code);
                return null_mut();
            }
        }
    } else {
        let count = argc as usize;
        if count > MAX_BUILD_ARGC || argv.is_null() {
            set_last_error(ERROR_INVALID_DATA);
            return null_mut();
        }
        let Some(argv_bytes) = count.checked_mul(std::mem::size_of::<usize>()) else {
            set_last_error(ERROR_INVALID_DATA);
            return null_mut();
        };
        if inaccessible(argv as usize, argv_bytes, false).is_some() {
            set_last_error(ERROR_INVALID_DATA);
            return null_mut();
        }
        let mut args = Vec::with_capacity(count);
        for i in 0..count {
            let elem = std::ptr::read_unaligned(argv.add(i));
            let Some(arg) = read_guest_arg(elem, wide) else {
                set_last_error(ERROR_INVALID_DATA);
                return null_mut();
            };
            args.push(arg);
        }
        match build_record_rdata(w_type, &args) {
            Ok(r) => r,
            Err(code) => {
                set_last_error(code);
                return null_mut();
            }
        }
    };

    let mut hdr = rd_hdr(rec);
    hdr.p_name = psz_owner as *mut u8;
    hdr.w_type = w_type;
    let delete_bit: DWORD = if f_add == 0 { 0x04 } else { 0 };
    let charset_bits: DWORD = if wide {
        FLAGS_CHARSET_WIDE
    } else {
        FLAGS_CHARSET_UTF8_RETAIL
    };
    hdr.flags = ((section as DWORD) & 0x03) | delete_bit | charset_bits;
    wr_hdr(rec, hdr);

    if let Some(last_slot) = rrset_last_slot {
        std::ptr::write_unaligned(last_slot, rec);
        std::ptr::write_unaligned((p_rr_set as *mut *mut u8).add(1), rec);
    }

    rec
}

pub unsafe extern "win64" fn DnsRecordBuild_UTF8(
    p_rr_set: *mut u8,
    psz_owner: LPCSTR,
    w_type: WORD,
    f_add: BOOL,
    section: u8,
    argc: i32,
    argv: *const LPCSTR,
) -> *mut u8 {
    dns_record_build_impl(p_rr_set, psz_owner, w_type, f_add, section, argc, argv, false)
}

pub unsafe extern "win64" fn DnsRecordBuild_W(
    p_rr_set: *mut u8,
    psz_owner: LPCWSTR,
    w_type: WORD,
    f_add: BOOL,
    section: u8,
    argc: i32,
    argv: *const LPCWSTR,
) -> *mut u8 {
    dns_record_build_impl(
        p_rr_set,
        psz_owner.cast::<u8>(),
        w_type,
        f_add,
        section,
        argc,
        argv.cast::<*const u8>(),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::teb::last_error;
    use std::ffi::CStr;

    const KEY_WRITE_ACCESS: u32 = 0x0002_0006;

    unsafe fn set_reg_sz(subkey: &str, value_name: &str, text: &str) {
        let sub_w = to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE_VAL as HANDLE,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let val_w = to_wide_z(value_name);
        let bytes: Vec<u8> = to_wide_z(text)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_SZ_TYPE,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn del_reg_val(subkey: &str, value_name: &str) {
        let sub_w = to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE_VAL as HANDLE,
            sub_w.as_ptr(),
            0,
            KEY_WRITE_ACCESS,
            &mut hkey,
        ) == ERROR_SUCCESS
        {
            let val_w = to_wide_z(value_name);
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    #[test]
    fn dns_get_domain_name_boundaries_and_guards() {
        unsafe {
            set_last_error(0x55aa_1234);

            let fqdn = b"host.sub.example.com\0";
            let dom = DnsGetDomainName(fqdn.as_ptr());
            assert_eq!(dom, fqdn.as_ptr().add(5) as *mut u8);
            assert_eq!(CStr::from_ptr(dom.cast()).to_str().unwrap(), "sub.example.com");

            let trailing = b"host.example.\0";
            let dom2 = DnsGetDomainName(trailing.as_ptr());
            assert_eq!(CStr::from_ptr(dom2.cast()).to_str().unwrap(), "example.");

            let leading_dot = b".root.local\0";
            let dom3 = DnsGetDomainName(leading_dot.as_ptr());
            assert_eq!(CStr::from_ptr(dom3.cast()).to_str().unwrap(), "root.local");

            let double_dot = b"..\0";
            let dom4 = DnsGetDomainName(double_dot.as_ptr());
            assert_eq!(CStr::from_ptr(dom4.cast()).to_str().unwrap(), ".");

            assert!(DnsGetDomainName(b"host.\0".as_ptr()).is_null());
            assert!(DnsGetDomainName(b".\0".as_ptr()).is_null());
            assert!(DnsGetDomainName(b"singlelabel\0".as_ptr()).is_null());
            assert!(DnsGetDomainName(b"\0".as_ptr()).is_null());
            assert!(DnsGetDomainName(null()).is_null());
            assert!(DnsGetDomainName(0x1000usize as LPCSTR).is_null());
            assert_eq!(last_error(), 0x55aa_1234);
        }
    }

    #[test]
    fn dns_primary_domain_name_guest_registry_precedence() {
        unsafe {
            // Clean slate before test.
            del_reg_val(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName");
            del_reg_val(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix");
            del_reg_val(TCPIP_PARAMS_KEY, "Domain");

            set_last_error(0);
            assert!(DnsGetPrimaryDomainName_A().is_null());
            assert_eq!(last_error(), ERROR_OUTOFMEMORY);

            // Empty Domain value also returns NULL.
            set_reg_sz(TCPIP_PARAMS_KEY, "Domain", "");
            assert!(DnsGetPrimaryDomainName_A().is_null());

            // Tcpip\Parameters\Domain returns allocated ANSI string.
            set_reg_sz(TCPIP_PARAMS_KEY, "Domain", "corp.example");
            let p1 = DnsGetPrimaryDomainName_A();
            assert!(!p1.is_null());
            assert_eq!(CStr::from_ptr(p1.cast()).to_str().unwrap(), "corp.example");
            DnsFree(p1.cast(), DNS_FREE_FLAT);

            // System\DNSClient\PrimaryDNSSuffix overrides Tcpip\Parameters\Domain.
            set_reg_sz(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix", "policy.example");
            let p2 = DnsGetPrimaryDomainName_A();
            assert!(!p2.is_null());
            assert_eq!(CStr::from_ptr(p2.cast()).to_str().unwrap(), "policy.example");
            DnsFree(p2.cast(), DNS_FREE_FLAT);

            // Windows NT\DNSClient\PrimaryDomainName takes highest precedence.
            set_reg_sz(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName", "nt.example");
            let p3 = DnsGetPrimaryDomainName_A();
            assert!(!p3.is_null());
            assert_eq!(CStr::from_ptr(p3.cast()).to_str().unwrap(), "nt.example");
            DnsFree(p3.cast(), DNS_FREE_FLAT);

            // Restore guest registry state.
            del_reg_val(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName");
            del_reg_val(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix");
            del_reg_val(TCPIP_PARAMS_KEY, "Domain");
        }
    }

    #[test]
    fn dns_ipv6_address_string_roundtrip_and_unaligned_io() {
        unsafe {
            let ip_bytes: [u8; 16] = [
                0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2a,
            ];
            let mut raw_in = [0xAAu8; 18];
            raw_in[1..17].copy_from_slice(&ip_bytes);

            let mut raw_out = [0x55u8; 64];
            let end = DnsIpv6AddressToString(
                raw_out.as_mut_ptr().add(1),
                raw_in.as_ptr().add(1).cast::<[u8; 16]>(),
            );
            assert!(!end.is_null());
            assert_eq!(raw_out[0], 0x55);
            assert_eq!(*end, 0);
            assert_eq!(
                CStr::from_ptr(raw_out.as_ptr().add(1).cast()).to_str().unwrap(),
                "2001:db8::2a"
            );
            assert_eq!(end.offset_from(raw_out.as_ptr().add(1)), 12);

            // Parse back with dwStringLength == 0 into odd-aligned output.
            let mut parsed_raw = [0xCCu8; 18];
            assert_eq!(
                DnsIpv6StringToAddress(
                    parsed_raw.as_mut_ptr().add(1).cast::<[u8; 16]>(),
                    raw_out.as_ptr().add(1),
                    0,
                ),
                TRUE
            );
            assert_eq!(parsed_raw[0], 0xCC);
            assert_eq!(parsed_raw[17], 0xCC);
            assert_eq!(&parsed_raw[1..17], &ip_bytes);

            // Explicit dwStringLength slices prefix before trailing garbage.
            let prefixed = b"::ffff:192.0.2.55trailing";
            let mut mapped = [0u8; 16];
            assert_eq!(DnsIpv6StringToAddress(&mut mapped, prefixed.as_ptr(), 17), TRUE);
            assert_eq!(
                mapped,
                [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 192, 0, 2, 55]
            );

            // Reject full string with trailing garbage, length > 64, empty, invalid, null/unmapped.
            let sentinel = [0x99u8; 16];
            let mut untouched = sentinel;
            assert_eq!(DnsIpv6StringToAddress(&mut untouched, prefixed.as_ptr(), 0), FALSE);
            assert_eq!(DnsIpv6StringToAddress(&mut untouched, b"\0".as_ptr(), 0), FALSE);
            assert_eq!(DnsIpv6StringToAddress(&mut untouched, b"not-ipv6\0".as_ptr(), 0), FALSE);
            set_last_error(0);
            assert_eq!(DnsIpv6StringToAddress(&mut untouched, b"::1\0".as_ptr(), 65), FALSE);
            assert_eq!(last_error(), ERROR_MORE_DATA);
            assert_eq!(DnsIpv6StringToAddress(null_mut(), b"::1\0".as_ptr(), 0), FALSE);
            assert_eq!(DnsIpv6StringToAddress(&mut untouched, null(), 0), FALSE);
            assert_eq!(
                DnsIpv6StringToAddress(0x1000usize as *mut [u8; 16], b"::1\0".as_ptr(), 0),
                FALSE
            );
            assert_eq!(
                DnsIpv6StringToAddress(&mut untouched, 0x1000usize as LPCSTR, 0),
                FALSE
            );
            assert_eq!(untouched, sentinel);

            assert!(DnsIpv6AddressToString(null_mut(), &ip_bytes).is_null());
            assert!(DnsIpv6AddressToString(raw_out.as_mut_ptr(), null()).is_null());
            assert!(DnsIpv6AddressToString(0x1000usize as *mut u8, &ip_bytes).is_null());
            assert!(DnsIpv6AddressToString(
                raw_out.as_mut_ptr(),
                0x1000usize as *const [u8; 16]
            )
            .is_null());
        }
    }

    #[test]
    fn dns_record_build_utf8_and_w_rrset_and_types() {
        unsafe {
            #[repr(C)]
            struct DnsRrSet {
                first: *mut u8,
                last: *mut u8,
            }

            let mut rrset = DnsRrSet {
                first: null_mut(),
                last: null_mut(),
            };
            rrset.last = (&mut rrset.first as *mut *mut u8).cast::<u8>();

            let owner = b"svc.example.test\0";
            let ip_arg = b"198.51.100.7\0";
            let argv_a = [ip_arg.as_ptr()];
            let rec_a = DnsRecordBuild_UTF8(
                (&mut rrset as *mut DnsRrSet).cast::<u8>(),
                owner.as_ptr(),
                DNS_TYPE_A,
                TRUE,
                DNS_SECTION_ANSWER as u8,
                1,
                argv_a.as_ptr(),
            );
            assert!(!rec_a.is_null());
            let hdr_a = rd_hdr(rec_a);
            assert_eq!(hdr_a.p_name, owner.as_ptr() as *mut u8);
            assert_eq!(hdr_a.w_type, DNS_TYPE_A);
            assert_eq!(hdr_a.w_data_length, 4);
            assert_eq!(hdr_a.flags, (DNS_SECTION_ANSWER as DWORD) | FLAGS_CHARSET_UTF8_RETAIL);
            let mut ip_got = [0u8; 4];
            std::ptr::copy_nonoverlapping(rec_a.add(DNS_RECORD_HEADER_SIZE), ip_got.as_mut_ptr(), 4);
            assert_eq!(ip_got, [198, 51, 100, 7]);
            assert_eq!(rrset.first, rec_a);
            assert_eq!(rrset.last, rec_a);

            // Second record appended via RRSet: empty delete record (fAdd=FALSE, Argc=0).
            let rec_del = DnsRecordBuild_UTF8(
                (&mut rrset as *mut DnsRrSet).cast::<u8>(),
                owner.as_ptr(),
                DNS_TYPE_AAAA,
                FALSE,
                DNS_SECTION_AUTHORITY as u8,
                0,
                null(),
            );
            assert!(!rec_del.is_null());
            assert_eq!(rd_hdr(rec_a).p_next, rec_del);
            assert_eq!(rrset.last, rec_del);
            let hdr_del = rd_hdr(rec_del);
            assert_eq!(hdr_del.w_data_length, 0);
            assert_eq!(
                hdr_del.flags,
                (DNS_SECTION_AUTHORITY as DWORD) | 0x04 | FLAGS_CHARSET_UTF8_RETAIL
            );

            DnsFree(rec_a.cast(), DNS_FREE_FLAT);
            DnsFree(rec_del.cast(), DNS_FREE_FLAT);

            // Odd-aligned RRSet and odd-aligned Argv for TXT + MX + SOA + DS + WINS + WINSR.
            let mut rr_raw = [0xAAu8; 18];
            let rr_ptr = rr_raw.as_mut_ptr().add(1);
            std::ptr::write_unaligned(rr_ptr.cast::<*mut u8>(), null_mut());
            std::ptr::write_unaligned(rr_ptr.add(8).cast::<*mut u8>(), rr_ptr);

            let txt1 = b"v=spf1\0";
            let txt2 = b"-all\0";
            let mut argv_raw = [0xBBu8; 18];
            std::ptr::write_unaligned(argv_raw.as_mut_ptr().add(1).cast::<LPCSTR>(), txt1.as_ptr());
            std::ptr::write_unaligned(argv_raw.as_mut_ptr().add(9).cast::<LPCSTR>(), txt2.as_ptr());
            let rec_txt = DnsRecordBuild_UTF8(
                rr_ptr,
                owner.as_ptr(),
                DNS_TYPE_TEXT,
                TRUE,
                DNS_SECTION_ANSWER as u8,
                2,
                argv_raw.as_ptr().add(1).cast::<LPCSTR>(),
            );
            assert!(!rec_txt.is_null());
            assert_eq!(rd_hdr(rec_txt).w_data_length, 24);
            assert_eq!(rd_data_u32(rec_txt, 0), 2);
            assert_eq!(rd_data_ptr(rec_txt, 8), txt1.as_ptr() as *mut u8);
            assert_eq!(rd_data_ptr(rec_txt, 16), txt2.as_ptr() as *mut u8);
            assert_eq!(std::ptr::read_unaligned(rr_ptr.cast::<*mut u8>()), rec_txt);
            assert_eq!(rr_raw[0], 0xAA);
            assert_eq!(rr_raw[17], 0xAA);
            DnsFree(rec_txt.cast(), DNS_FREE_FLAT);

            // DS record with hex tag + hex digest.
            let ds_tag = b"0x1234\0";
            let ds_alg = b"13\0";
            let ds_dt = b"2\0";
            let ds_hex = b"01aBff\0";
            let argv_ds = [ds_tag.as_ptr(), ds_alg.as_ptr(), ds_dt.as_ptr(), ds_hex.as_ptr()];
            let rec_ds = DnsRecordBuild_UTF8(
                null_mut(),
                owner.as_ptr(),
                DNS_TYPE_DS,
                TRUE,
                DNS_SECTION_ANSWER as u8,
                4,
                argv_ds.as_ptr(),
            );
            assert!(!rec_ds.is_null());
            assert_eq!(rd_hdr(rec_ds).w_data_length, 7);
            assert_eq!(rd_data_u16(rec_ds, 0), 0x1234);
            assert_eq!(rd_data_u8(rec_ds, 2), 13);
            assert_eq!(rd_data_u8(rec_ds, 3), 2);
            assert_eq!(rd_data_u16(rec_ds, 4), 3);
            assert_eq!(rd_data_u8(rec_ds, 8), 0x01);
            assert_eq!(rd_data_u8(rec_ds, 9), 0xab);
            assert_eq!(rd_data_u8(rec_ds, 10), 0xff);
            DnsFree(rec_ds.cast(), DNS_FREE_FLAT);

            // Wide SRV + AAAA checks.
            let owner_w = to_wide_z("_http._tcp.example.test");
            let p_w = to_wide_z("10");
            let w_w = to_wide_z("70000"); // clamps to 0xFFFF
            let port_w = to_wide_z("443");
            let tgt_w = to_wide_z("web.example.test");
            let argv_srv = [p_w.as_ptr(), w_w.as_ptr(), port_w.as_ptr(), tgt_w.as_ptr()];
            let rec_srv = DnsRecordBuild_W(
                null_mut(),
                owner_w.as_ptr(),
                DNS_TYPE_SRV,
                TRUE,
                DNS_SECTION_ADDITIONAL as u8,
                4,
                argv_srv.as_ptr(),
            );
            assert!(!rec_srv.is_null());
            let hdr_srv = rd_hdr(rec_srv);
            assert_eq!(hdr_srv.w_type, DNS_TYPE_SRV);
            assert_eq!(hdr_srv.w_data_length, 16);
            assert_eq!(
                hdr_srv.flags,
                (DNS_SECTION_ADDITIONAL as DWORD) | FLAGS_CHARSET_WIDE
            );
            assert_eq!(rd_data_ptr(rec_srv, 0), tgt_w.as_ptr() as *mut u8);
            assert_eq!(rd_data_u16(rec_srv, 8), 10);
            assert_eq!(rd_data_u16(rec_srv, 10), 0xffff);
            assert_eq!(rd_data_u16(rec_srv, 12), 443);
            DnsFree(rec_srv.cast(), DNS_FREE_FLAT);

            let v6_w = to_wide_z("2001:db8::9");
            let argv_v6 = [v6_w.as_ptr()];
            let rec_v6 = DnsRecordBuild_W(
                null_mut(),
                owner_w.as_ptr(),
                DNS_TYPE_AAAA,
                TRUE,
                DNS_SECTION_ANSWER as u8,
                1,
                argv_v6.as_ptr(),
            );
            assert!(!rec_v6.is_null());
            assert_eq!(rd_hdr(rec_v6).w_data_length, 16);
            let mut v6_got = [0u8; 16];
            std::ptr::copy_nonoverlapping(rec_v6.add(DNS_RECORD_HEADER_SIZE), v6_got.as_mut_ptr(), 16);
            assert_eq!(
                v6_got,
                [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9]
            );
            DnsFree(rec_v6.cast(), DNS_FREE_FLAT);

            // Unsupported type sets DNS_ERROR_INVALID_TYPE (9551).
            set_last_error(0);
            assert!(DnsRecordBuild_UTF8(
                null_mut(),
                owner.as_ptr(),
                0x1234,
                TRUE,
                1,
                1,
                argv_a.as_ptr(),
            )
            .is_null());
            assert_eq!(last_error(), DNS_ERROR_INVALID_TYPE);

            // Null owner / wrong argc / bad IP set ERROR_INVALID_DATA (13).
            set_last_error(0);
            assert!(DnsRecordBuild_W(null_mut(), null(), DNS_TYPE_A, TRUE, 1, 0, null()).is_null());
            assert_eq!(last_error(), ERROR_INVALID_DATA);

            let bad_ip = to_wide_z("999.1.2.3");
            let argv_bad = [bad_ip.as_ptr()];
            set_last_error(0);
            assert!(DnsRecordBuild_W(
                null_mut(),
                owner_w.as_ptr(),
                DNS_TYPE_A,
                TRUE,
                1,
                1,
                argv_bad.as_ptr(),
            )
            .is_null());
            assert_eq!(last_error(), ERROR_INVALID_DATA);
        }
    }
}
