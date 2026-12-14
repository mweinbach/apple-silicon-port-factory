//! Historical Windows 2000 (`5.0.2195`) `dnsapi.dll` exports replacing 12
//! Wine 12 stubs in `db/wine12_exports.tsv`:
//! `DnsGetHostName_A`, `DnsGetHostName_UTF8`, `DnsGetHostName_W`,
//! `DnsGetPrimaryDomainName_UTF8`, `DnsGetPrimaryDomainName_W`,
//! `DnsGetNetworkInformation`, `DnsFreeNetworkInformation`,
//! `DnsGetSearchInformation`, `DnsFreeSearchInformation`,
//! `DnsFreeAdapterInformation`, `DnsGetIpAddressList`, and
//! `DnsGetDnsServerList`.
//!
//! # Static historical ABI evidence (Microsoft Update Catalog + MSDL)
//! Verified read-only via `llvm-objdump -d --no-show-raw-insn --print-imm-hex`
//! and CodeView MSF 2.0 PDB symbol parsing against two independent official
//! Microsoft Windows 2000 SP4 `dnsapi.dll` builds and their matching MSDL
//! `.dbg`/`.pdb` symbols (Windows XP `5.1+` removed 11 of these 12 exports;
//! `DnsGetDnsServerList` is additionally cross-checked against Windows 7 SP1
//! x64):
//! - Windows 2000 SP4 `5.0.2195.7280` (KB951748 v2, official Microsoft Update
//!   Catalog `windows2000-kb951748-v2-x86-enu`, package SHA-256
//!   `82354517f8c21cd626719032cd3753236969794067658821b88df503c934f8c3`):
//!   - `dnsapi.dll`: `Machine=0x014c`, `TimeDateStamp=0x49EC2B84`,
//!     `SizeOfImage=0x25000`, `ImageBase=0x77980000`, MSDL key `49EC2B8425000`,
//!     SHA-256 `80ac63f7d2af2ee4203389add6fc4ef3785ee627a31353afc7db9666d4976070`
//!   - Matching MSDL `dnsapi.dbg` (`49EC2B8425000`, SHA-256
//!     `c2ce4b5a5a3998d0fb04fc8b157e61215bb7456f7701d894e1a3dc314d94462a`) ->
//!     NB10 `dnsapi.pdb` (`Sig=0x3F635230`, `Age=32`, MSDL key `3F63523020`,
//!     SHA-256 `85d74241bcee84f6657830286d60328c55594b42b4bfe1925f06b4e14a17b61d`)
//! - Windows 2000 SP4 `5.0.2195.7151` (KB945553, official Microsoft Update
//!   Catalog `windows2000-kb945553-x86-enu`, package SHA-256
//!   `a67ecdcac7f83aa06e5a04ecf4de3bdb829e0aa4dd748d9a15d91829820349cc`):
//!   - `dnsapi.dll`: `Machine=0x014c`, `TimeDateStamp=0x47B59279`,
//!     `SizeOfImage=0x24000`, `ImageBase=0x77980000`, MSDL key `47B5927924000`,
//!     SHA-256 `28095bb316d897dda74e8ca10ca9a807b5ad40368bbde048c127c79f3d10c34c`
//!   - Matching MSDL `dnsapi.dbg` (`47B5927924000`, SHA-256
//!     `fcbb4efdba28ee3b333948391f9973334c0021120eef0e980bf8adb8b1b3bc21`) ->
//!     NB10 `dnsapi.pdb` (`Sig=0x3F635230`, `Age=22`, MSDL key `3F63523016`,
//!     SHA-256 `a016a7bd204d2a833ee74101f38557573c4d3efadd2a81c69209c9b4f8736142`)
//! - Windows 7 SP1 x64 `6.1.7601.17514` (`dnsapi.dll` MSDL key `4CE7C5F25b000`,
//!   SHA-256 `77e0d2b2356e71f9be52fa479c9dde17c453c198bb49cd4a97f2309628d82e3b`):
//!   confirms `DnsGetDnsServerList` (ord `#45`, RVA `0x28980`) retains the
//!   exact Win64 `DWORD WINAPI DnsGetDnsServerList(PIP4_ARRAY *ppDnsServerList)`
//!   contract.
//!
//! ## Verified exports and contracts (KB951748 / KB945553 RVAs)
//! - `DnsGetHostName_UTF8` (`#55`, `0x0c8c8` / `0x0c898`, `_DnsGetHostName_UTF8@0`),
//!   `DnsGetHostName_A` (`#54`, `0x0c956` / `0x0c926`, `_DnsGetHostName_A@0`),
//!   `DnsGetHostName_W` (`#56`, `0x0c980` / `0x0c950`, `_DnsGetHostName_W@0`):
//!   `PSTR/PWSTR WINAPI DnsGetHostName_{UTF8,A,W}(void)`. Reads guest registry
//!   `HKLM\System\CurrentControlSet\Services\Tcpip\Parameters\Hostname` (falling
//!   back to the configured local guest `app_config().computer_name` when the
//!   registry value has not yet been written, never exposing the host OS name)
//!   and returns a DNS-heap allocation freed via `DnsFree(ptr, DNS_FREE_FLAT)`.
//! - `DnsGetPrimaryDomainName_UTF8` (`#61`, `0x0c9d1` / `0x0c9a1`,
//!   `_DnsGetPrimaryDomainName_UTF8@0`),
//!   `DnsGetPrimaryDomainName_W` (`#62`, `0x0cb00` / `0x0cad0`,
//!   `_DnsGetPrimaryDomainName_W@0`):
//!   `PSTR/PWSTR WINAPI DnsGetPrimaryDomainName_{UTF8,W}(void)`. Matches
//!   `addr54.rs::DnsGetPrimaryDomainName_A` and Win2000 policy/Tcpip registry
//!   precedence (`Policies\...\Windows NT\DNSClient\PrimaryDomainName`,
//!   `Policies\...\System\DNSClient\PrimaryDNSSuffix`, `Tcpip\Parameters\Domain`),
//!   returning a DNS-heap allocation (freed via `DnsFree(ptr, DNS_FREE_FLAT)`)
//!   or `NULL` with `LastError = ERROR_OUTOFMEMORY` when absent/empty.
//! - `DnsGetIpAddressList` (`#4`, `0x10f58` / `0x10eec`, `@DnsGetIpAddressList@4`):
//!   `DWORD WINAPI DnsGetIpAddressList(PIP4_ARRAY *ppIpAddressList)`. Enumerates
//!   local IPv4 adapter addresses via `iphlpapi!GetAdaptersInfo` in Win2000
//!   `_Dns_GetIpAddressesNT@8` two-pass order (reversing each adapter's list,
//!   primary from each adapter then secondaries, skipping `0.0.0.0` and
//!   `255.255.255.255`, capped at `0x2710`), allocates a flat `IP4_ARRAY` on
//!   the DNS heap (`DnsFree(ptr, DNS_FREE_FLAT)`), writes it (or `NULL` if
//!   empty) to `*ppIpAddressList`, preserves `LastError`, and returns the count.
//! - `DnsGetDnsServerList` (`#1`, `0x111f3` / `0x11187`, `@DnsGetDnsServerList@4`;
//!   Win7 x64 `#45`, `0x28980`):
//!   `DWORD WINAPI DnsGetDnsServerList(PIP4_ARRAY *ppDnsServerList)`. Flattens
//!   all active adapters' IPv4 DNS servers (from guest registry
//!   `Interfaces\<AdapterName>\{NameServer,DhcpNameServer}` or local
//!   `iphlpapi!GetPerAdapterInfo`) into a flat DNS-heap `IP4_ARRAY` (freed via
//!   `DnsFree(ptr, DNS_FREE_FLAT)`), writes it (or `NULL` if empty) to
//!   `*ppDnsServerList`, preserves `LastError`, and returns the count.
//! - `DnsGetNetworkInformation` (`#59`, `0x0d638` / `0x0d608`,
//!   `_DnsGetNetworkInformation@0`),
//!   `DnsFreeNetworkInformation` (`#50`, `0x0d718` / `0x0d72e`,
//!   `_DnsFreeNetworkInformation@4`),
//!   `DnsGetSearchInformation` (`#63`, `0x0d6b2` / `0x0d682`,
//!   `_DnsGetSearchInformation@0`),
//!   `DnsFreeSearchInformation` (`#51`, `0x0d6d6` / `0x0d6ec`,
//!   `_DnsFreeSearchInformation@4`),
//!   `DnsFreeAdapterInformation` (`#49`, `0x140dd` / `0x0d6a6`,
//!   `_Dns_FreeAdapterInfo@4` / `_DnsFreeAdapterInformation@4`):
//!   Builds and frees the Windows 2000 `DNS_NETWORK_INFORMATION`,
//!   `DNS_SEARCH_INFORMATION`, and `DNS_ADAPTER_INFORMATION` graphs from local
//!   guest networking (`iphlpapi!GetAdaptersInfo`, `iphlpapi!GetPerAdapterInfo`,
//!   and guest registry `Tcpip\Parameters`). Returns `NULL` with
//!   `LastError = DNS_ERROR_NO_DNS_SERVERS` (`9852` / `0x267c`) when zero
//!   adapters have configured DNS servers.
//!
//! Strictly local guest networking: zero wire DNS packets, zero external
//! connections, and zero host configuration mutations.

use super::{alloc_heap_zero, DNS_ERROR_NO_DNS_SERVERS, DWORD, HANDLE, LPVOID};
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::string::WideCharToMultiByte;
use crate::misc::iphlpapi::{GetAdaptersInfo, GetPerAdapterInfo};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_OUTOFMEMORY, ERROR_SUCCESS};
use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::ptr::{copy_nonoverlapping, null, null_mut, read_unaligned, write_unaligned};
use std::str::FromStr;

const HKEY_LOCAL_MACHINE_VAL: usize = 0x8000_0002;
const KEY_READ_ACCESS: u32 = 0x0002_0019;
const REG_SZ_TYPE: u32 = 1;
const REG_EXPAND_SZ_TYPE: u32 = 2;
const REG_DWORD_TYPE: u32 = 4;
const CP_ACP: u32 = 0;

const ERROR_BUFFER_OVERFLOW: u32 = 111;

const POLICY_NT_DNSCLIENT_KEY: &str = r"Software\Policies\Microsoft\Windows NT\DNSClient";
const POLICY_SYS_DNSCLIENT_KEY: &str = r"Software\Policies\Microsoft\System\DNSClient";
const TCPIP_PARAMS_KEY: &str = r"System\CurrentControlSet\Services\Tcpip\Parameters";
const TCPIP_INTERFACES_PREFIX: &str =
    r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\";

// Win64 `IP_ADAPTER_INFO` / `IP_PER_ADAPTER_INFO` / `IP_ADDR_STRING` offsets
// matching `crate::misc::iphlpapi`.
const IP_ADAPTER_INFO_SIZE: usize = 704;
const IP_ADAPTER_INFO_NAME_OFFSET: usize = 0x00C;
const IP_ADAPTER_INFO_NAME_LEN: usize = 260;
const IP_ADAPTER_INFO_INDEX_OFFSET: usize = 0x1A0;
const IP_ADAPTER_INFO_DHCP_OFFSET: usize = 0x1A8;
const IP_ADAPTER_INFO_IP_ADDR_LIST_OFFSET: usize = 0x1B8;

const IP_PER_ADAPTER_INFO_SIZE: usize = 64;
const IP_PER_ADAPTER_INFO_AUTOCONFIG_ENABLED_OFFSET: usize = 0x00;
const IP_PER_ADAPTER_INFO_AUTOCONFIG_ACTIVE_OFFSET: usize = 0x04;
const IP_PER_ADAPTER_INFO_DNS_LIST_OFFSET: usize = 0x10;

const IP_ADDR_STRING_SIZE: usize = 48;
const IP_ADDR_STRING_IP_OFFSET: usize = 0x08;
const IP_ADDR_STRING_MASK_OFFSET: usize = 0x18;
const IP_ADDR_STRING_FIELD_LEN: usize = 16;

// Win2000 `DNS_ADAPTER_INFORMATION::dwInfoFlags` bitmasks verified in
// `_Dns_GetNetworkInfo@12` (`0x77992dcc..0x77992ea2`).
const DNS_ADAPTER_FLAG_AUTOCONFIG: DWORD = 0x0000_0004;
const DNS_ADAPTER_FLAG_DHCP: DWORD = 0x0000_0008;
const DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME: DWORD = 0x0000_0010;
const DNS_ADAPTER_FLAG_DYNAMIC_UPDATE: DWORD = 0x0000_0020;

// Bounded sizes matching retail caps and defensive guest-I/O limits.
const MAX_REG_STR_BYTES: u32 = 8192;
const MAX_ADAPTERS_BUF_BYTES: usize = 16 * 1024 * 1024;
const MAX_PER_ADAPTER_BUF_BYTES: usize = 1024 * 1024;
const MAX_ADAPTER_NODES: usize = 1024;
const MAX_ADDRS_PER_ADAPTER: usize = 1024;
const MAX_SERVERS_PER_ADAPTER: usize = 256;
const MAX_IP_LIST_ENTRIES: usize = 0x2710; // 10000 (`_Dns_GetLocalIpAddressArray@0`)
const MAX_SEARCH_LIST_ENTRIES: usize = 0x32; // 50 (`_Dns_GetDnsSearchList@16`)

// ---------------------------------------------------------------------------
// Win64 projection of the Windows 2000 pointer arrays (x86 references)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
struct DnsServerInformation {
    ip_address: DWORD,
    priority: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct DnsAdapterInformationHeader {
    psz_adapter_name: *mut u8,
    psz_domain: *mut u8,
    p_ip_addresses: LPVOID,
    p_ip_subnet_masks: LPVOID,
    dw_info_flags: DWORD,
    c_server_count: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct DnsSearchInformationHeader {
    psz_primary_domain_name: *mut u8,
    c_name_count: DWORD,
    _pad: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct DnsNetworkInformationHeader {
    p_search_information: LPVOID,
    c_adapter_count: DWORD,
    _pad: DWORD,
}

const DNS_SERVER_INFO_SIZE: usize = std::mem::size_of::<DnsServerInformation>();
const DNS_ADAPTER_INFO_HEADER_SIZE: usize = std::mem::size_of::<DnsAdapterInformationHeader>();
const DNS_SEARCH_INFO_HEADER_SIZE: usize = std::mem::size_of::<DnsSearchInformationHeader>();
const DNS_NETWORK_INFO_HEADER_SIZE: usize = std::mem::size_of::<DnsNetworkInformationHeader>();

const _: () = {
    assert!(DNS_SERVER_INFO_SIZE == 8);
    assert!(std::mem::offset_of!(DnsServerInformation, ip_address) == 0x00);
    assert!(std::mem::offset_of!(DnsServerInformation, priority) == 0x04);

    assert!(DNS_ADAPTER_INFO_HEADER_SIZE == 0x28);
    assert!(std::mem::offset_of!(DnsAdapterInformationHeader, psz_adapter_name) == 0x00);
    assert!(std::mem::offset_of!(DnsAdapterInformationHeader, psz_domain) == 0x08);
    assert!(std::mem::offset_of!(DnsAdapterInformationHeader, p_ip_addresses) == 0x10);
    assert!(std::mem::offset_of!(DnsAdapterInformationHeader, p_ip_subnet_masks) == 0x18);
    assert!(std::mem::offset_of!(DnsAdapterInformationHeader, dw_info_flags) == 0x20);
    assert!(std::mem::offset_of!(DnsAdapterInformationHeader, c_server_count) == 0x24);

    assert!(DNS_SEARCH_INFO_HEADER_SIZE == 0x10);
    assert!(std::mem::offset_of!(DnsSearchInformationHeader, psz_primary_domain_name) == 0x00);
    assert!(std::mem::offset_of!(DnsSearchInformationHeader, c_name_count) == 0x08);

    assert!(DNS_NETWORK_INFO_HEADER_SIZE == 0x10);
    assert!(std::mem::offset_of!(DnsNetworkInformationHeader, p_search_information) == 0x00);
    assert!(std::mem::offset_of!(DnsNetworkInformationHeader, c_adapter_count) == 0x08);
};

// ---------------------------------------------------------------------------
// Guest registry helpers (strictly guest-local HKLM)
// ---------------------------------------------------------------------------

/// Reads a `REG_SZ` / `REG_EXPAND_SZ` value from guest `HKLM`, returning
/// `Some(units)` (excluding NUL) if the value exists, or `None` if absent/error.
unsafe fn read_guest_reg_sz(subkey: &str, value_name: &str) -> Option<Vec<u16>> {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        sub_w.as_ptr(),
        0,
        KEY_READ_ACCESS,
        &mut hkey,
    ) != ERROR_SUCCESS
    {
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
        || cb > MAX_REG_STR_BYTES
    {
        RegCloseKey(hkey);
        return None;
    }
    if cb < 2 {
        RegCloseKey(hkey);
        return Some(Vec::new());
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
    Some(units)
}

unsafe fn read_guest_reg_nonempty_sz(subkey: &str, value_name: &str) -> Option<Vec<u16>> {
    let units = read_guest_reg_sz(subkey, value_name)?;
    if units.is_empty() {
        None
    } else {
        Some(units)
    }
}

unsafe fn read_guest_reg_dword(subkey: &str, value_name: &str) -> Option<u32> {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        sub_w.as_ptr(),
        0,
        KEY_READ_ACCESS,
        &mut hkey,
    ) != ERROR_SUCCESS
    {
        return None;
    }

    let val_w = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut raw = [0u8; 4];
    let mut cb: u32 = 4;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    RegCloseKey(hkey);
    if rc == ERROR_SUCCESS && ty == REG_DWORD_TYPE && cb == 4 {
        Some(u32::from_le_bytes(raw))
    } else {
        None
    }
}

unsafe fn read_primary_domain_units() -> Option<Vec<u16>> {
    read_guest_reg_nonempty_sz(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName")
        .or_else(|| read_guest_reg_nonempty_sz(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix"))
        .or_else(|| read_guest_reg_nonempty_sz(TCPIP_PARAMS_KEY, "Domain"))
}

unsafe fn read_hostname_units() -> Option<Vec<u16>> {
    if let Some(units) = read_guest_reg_sz(TCPIP_PARAMS_KEY, "Hostname") {
        return Some(units);
    }
    let fallback = crate::config::app_config().computer_name;
    if fallback.is_empty() {
        None
    } else {
        Some(fallback.encode_utf16().collect())
    }
}

// ---------------------------------------------------------------------------
// DNS-heap string and IP4_ARRAY allocators (owned by caller; freed via DnsFree)
// ---------------------------------------------------------------------------

unsafe fn alloc_utf8_str(text: &str) -> *mut u8 {
    let bytes = text.as_bytes();
    let Some(alloc_len) = bytes.len().checked_add(1) else {
        return null_mut();
    };
    let out = alloc_heap_zero(alloc_len);
    if out.is_null() {
        return null_mut();
    }
    if !bytes.is_empty() {
        copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    }
    write_unaligned(out.add(bytes.len()), 0u8);
    out
}

unsafe fn alloc_wide_units(units: &[u16]) -> *mut u16 {
    let Some(alloc_bytes) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return null_mut();
    };
    let out = alloc_heap_zero(alloc_bytes).cast::<u16>();
    if out.is_null() {
        return null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        write_unaligned(out.add(i), u);
    }
    write_unaligned(out.add(units.len()), 0u16);
    out
}

unsafe fn alloc_ansi_from_units(units: &[u16]) -> *mut u8 {
    if units.is_empty() {
        return alloc_heap_zero(1);
    }
    let Ok(src_len) = i32::try_from(units.len()) else {
        return null_mut();
    };
    let needed = WideCharToMultiByte(
        CP_ACP,
        0,
        units.as_ptr(),
        src_len,
        null_mut(),
        0,
        null(),
        null_mut(),
    );
    if needed <= 0 {
        return null_mut();
    }
    let alloc_len = (needed as usize) + 1;
    let out = alloc_heap_zero(alloc_len);
    if out.is_null() {
        return null_mut();
    }
    let written = WideCharToMultiByte(
        CP_ACP,
        0,
        units.as_ptr(),
        src_len,
        out,
        needed,
        null(),
        null_mut(),
    );
    if written <= 0 || (written as usize) >= alloc_len {
        crate::heap::free(out.cast::<c_void>());
        return null_mut();
    }
    write_unaligned(out.add(written as usize), 0u8);
    out
}

unsafe fn alloc_ip4_array(ips: &[DWORD]) -> LPVOID {
    let Some(byte_len) = ips.len().checked_mul(4).and_then(|n| n.checked_add(4)) else {
        return null_mut();
    };
    let out = alloc_heap_zero(byte_len);
    if out.is_null() {
        return null_mut();
    }
    write_unaligned(out.cast::<u32>(), ips.len() as u32);
    let arr = out.add(4).cast::<u32>();
    for (i, &ip) in ips.iter().enumerate() {
        write_unaligned(arr.add(i), ip);
    }
    out.cast::<c_void>()
}

// ---------------------------------------------------------------------------
// 1. DnsGetHostName_{UTF8,A,W} & DnsGetPrimaryDomainName_{UTF8,W}
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsGetHostName_UTF8() -> *mut u8 {
    let saved = last_error();
    let Some(units) = read_hostname_units() else {
        set_last_error(saved);
        return null_mut();
    };
    let text = String::from_utf16_lossy(&units);
    let out = alloc_utf8_str(&text);
    set_last_error(saved);
    out
}

pub unsafe extern "win64" fn DnsGetHostName_A() -> *mut u8 {
    let saved = last_error();
    let Some(units) = read_hostname_units() else {
        set_last_error(saved);
        return null_mut();
    };
    let out = alloc_ansi_from_units(&units);
    set_last_error(saved);
    out
}

pub unsafe extern "win64" fn DnsGetHostName_W() -> *mut u16 {
    let saved = last_error();
    let Some(units) = read_hostname_units() else {
        set_last_error(saved);
        return null_mut();
    };
    let out = alloc_wide_units(&units);
    set_last_error(saved);
    out
}

pub unsafe extern "win64" fn DnsGetPrimaryDomainName_UTF8() -> *mut u8 {
    let saved = last_error();
    let Some(units) = read_primary_domain_units() else {
        set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    };
    let text = String::from_utf16_lossy(&units);
    let out = alloc_utf8_str(&text);
    if out.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
    } else {
        set_last_error(saved);
    }
    out
}

pub unsafe extern "win64" fn DnsGetPrimaryDomainName_W() -> *mut u16 {
    let saved = last_error();
    let Some(units) = read_primary_domain_units() else {
        set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    };
    let out = alloc_wide_units(&units);
    if out.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
    } else {
        set_last_error(saved);
    }
    out
}

// ---------------------------------------------------------------------------
// Local adapter, IPv4, DNS server, and search-list collection (guest-local)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedAdapterRecord {
    name: String,
    index: u32,
    dhcp_enabled: bool,
    ips: Vec<DWORD>,
    masks: Vec<DWORD>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalAdapterDnsConfig {
    name: String,
    domain: Option<String>,
    ips: Vec<DWORD>,
    masks: Vec<DWORD>,
    flags: DWORD,
    servers: Vec<DWORD>,
}

fn parse_ipv4_nbo(raw: &[u8]) -> Option<DWORD> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let text = std::str::from_utf8(&raw[..end]).ok()?.trim();
    let addr = Ipv4Addr::from_str(text).ok()?;
    Some(u32::from_ne_bytes(addr.octets()))
}

fn parse_ipv4_list_str(text: &str, max_entries: usize) -> Vec<DWORD> {
    let mut out = Vec::new();
    for tok in text.split([' ', '\t', ',', ';']) {
        if out.len() >= max_entries {
            break;
        }
        let trimmed = tok.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(addr) = Ipv4Addr::from_str(trimmed) {
            let ip = u32::from_ne_bytes(addr.octets());
            if ip != 0 && ip != u32::MAX {
                out.push(ip);
            }
        }
    }
    out
}

fn cstr_from_field(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

/// Parses a Win64 `GetAdaptersInfo` buffer into bounded per-adapter records,
/// filtering `0.0.0.0` / `255.255.255.255` and reversing each adapter's
/// `(ip, mask)` vector to match Win2000 `_parseIpAddressString@16(..., TRUE)`.
unsafe fn extract_adapter_records(buf: &[u8]) -> Vec<ParsedAdapterRecord> {
    if buf.len() < IP_ADAPTER_INFO_SIZE {
        return Vec::new();
    }
    let base = buf.as_ptr() as usize;
    let Some(end) = base.checked_add(buf.len()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut cur = base;
    for _ in 0..MAX_ADAPTER_NODES {
        if cur < base {
            break;
        }
        let Some(node_end) = cur.checked_add(IP_ADAPTER_INFO_SIZE) else {
            break;
        };
        if node_end > end {
            break;
        }

        let next_adapter = read_unaligned(cur as *const usize);
        let mut name_raw = [0u8; IP_ADAPTER_INFO_NAME_LEN];
        copy_nonoverlapping(
            (cur + IP_ADAPTER_INFO_NAME_OFFSET) as *const u8,
            name_raw.as_mut_ptr(),
            IP_ADAPTER_INFO_NAME_LEN,
        );
        let index = read_unaligned((cur + IP_ADAPTER_INFO_INDEX_OFFSET) as *const u32);
        let dhcp_enabled = read_unaligned((cur + IP_ADAPTER_INFO_DHCP_OFFSET) as *const u32) != 0;

        let mut ips = Vec::new();
        let mut masks = Vec::new();
        let mut addr_cur = cur + IP_ADAPTER_INFO_IP_ADDR_LIST_OFFSET;
        for _ in 0..MAX_ADDRS_PER_ADAPTER {
            if addr_cur < base {
                break;
            }
            let Some(addr_end) = addr_cur.checked_add(IP_ADDR_STRING_SIZE) else {
                break;
            };
            if addr_end > end {
                break;
            }
            let next_addr = read_unaligned(addr_cur as *const usize);
            let mut ip_raw = [0u8; IP_ADDR_STRING_FIELD_LEN];
            let mut mask_raw = [0u8; IP_ADDR_STRING_FIELD_LEN];
            copy_nonoverlapping(
                (addr_cur + IP_ADDR_STRING_IP_OFFSET) as *const u8,
                ip_raw.as_mut_ptr(),
                IP_ADDR_STRING_FIELD_LEN,
            );
            copy_nonoverlapping(
                (addr_cur + IP_ADDR_STRING_MASK_OFFSET) as *const u8,
                mask_raw.as_mut_ptr(),
                IP_ADDR_STRING_FIELD_LEN,
            );
            if let Some(ip) = parse_ipv4_nbo(&ip_raw) {
                if ip != 0 && ip != u32::MAX {
                    let mask = parse_ipv4_nbo(&mask_raw).unwrap_or(u32::MAX);
                    ips.push(ip);
                    masks.push(mask);
                }
            }
            if next_addr == 0 {
                break;
            }
            addr_cur = next_addr;
        }

        ips.reverse();
        masks.reverse();
        out.push(ParsedAdapterRecord {
            name: cstr_from_field(&name_raw),
            index,
            dhcp_enabled,
            ips,
            masks,
        });

        if next_adapter == 0 {
            break;
        }
        cur = next_adapter;
    }

    out
}

unsafe fn query_adapters_info_records() -> Vec<ParsedAdapterRecord> {
    let mut size: u32 = 0;
    let mut buf: Vec<u8> = Vec::new();

    for _ in 0..4 {
        let ptr = if buf.is_empty() {
            null_mut()
        } else {
            buf.as_mut_ptr().cast::<c_void>()
        };
        let rc = GetAdaptersInfo(ptr, &mut size);
        if rc == ERROR_SUCCESS {
            return extract_adapter_records(&buf);
        }
        if rc == ERROR_BUFFER_OVERFLOW && size > 0 && (size as usize) <= MAX_ADAPTERS_BUF_BYTES {
            buf.resize(size as usize, 0);
            continue;
        }
        return Vec::new();
    }

    Vec::new()
}

/// Parses Win64 `IP_PER_ADAPTER_INFO` returning `(autoconfig_active, dns_servers)`.
unsafe fn parse_per_adapter_info(buf: &[u8]) -> (bool, Vec<DWORD>) {
    if buf.len() < IP_PER_ADAPTER_INFO_SIZE {
        return (false, Vec::new());
    }
    let base = buf.as_ptr() as usize;
    let Some(end) = base.checked_add(buf.len()) else {
        return (false, Vec::new());
    };

    let auto_en =
        read_unaligned((base + IP_PER_ADAPTER_INFO_AUTOCONFIG_ENABLED_OFFSET) as *const u32);
    let auto_act =
        read_unaligned((base + IP_PER_ADAPTER_INFO_AUTOCONFIG_ACTIVE_OFFSET) as *const u32);
    let autoconfig = auto_en != 0 && auto_act != 0;

    let mut servers = Vec::new();
    let mut cur = base + IP_PER_ADAPTER_INFO_DNS_LIST_OFFSET;
    for _ in 0..MAX_SERVERS_PER_ADAPTER {
        if cur < base {
            break;
        }
        let Some(node_end) = cur.checked_add(IP_ADDR_STRING_SIZE) else {
            break;
        };
        if node_end > end {
            break;
        }
        let next_ptr = read_unaligned(cur as *const usize);
        let mut ip_raw = [0u8; IP_ADDR_STRING_FIELD_LEN];
        copy_nonoverlapping(
            (cur + IP_ADDR_STRING_IP_OFFSET) as *const u8,
            ip_raw.as_mut_ptr(),
            IP_ADDR_STRING_FIELD_LEN,
        );
        if let Some(ip) = parse_ipv4_nbo(&ip_raw) {
            if ip != 0 && ip != u32::MAX {
                servers.push(ip);
            }
        }
        if next_ptr == 0 {
            break;
        }
        cur = next_ptr;
    }

    (autoconfig, servers)
}

unsafe fn query_per_adapter_info(index: u32) -> (bool, Vec<DWORD>) {
    let mut size: u32 = 0;
    let mut buf: Vec<u8> = Vec::new();

    for _ in 0..4 {
        let ptr = if buf.is_empty() {
            null_mut()
        } else {
            buf.as_mut_ptr()
        };
        let rc = GetPerAdapterInfo(index, ptr, &mut size);
        if rc == ERROR_SUCCESS {
            return parse_per_adapter_info(&buf);
        }
        if rc == ERROR_BUFFER_OVERFLOW && size > 0 && (size as usize) <= MAX_PER_ADAPTER_BUF_BYTES {
            buf.resize(size as usize, 0);
            continue;
        }
        return (false, Vec::new());
    }

    (false, Vec::new())
}

/// Flattens per-adapter IPv4 lists in Win2000 `_Dns_GetIpAddressesNT@8`
/// two-pass order: primary (`index 0`) from each adapter first, then secondary
/// (`index 1..`) from each adapter, capped at `max_entries`.
fn flatten_adapter_ips(records: &[ParsedAdapterRecord], max_entries: usize) -> Vec<DWORD> {
    let mut out = Vec::new();
    for rec in records {
        if out.len() >= max_entries {
            return out;
        }
        if let Some(&first) = rec.ips.first() {
            out.push(first);
        }
    }
    for rec in records {
        for &ip in rec.ips.iter().skip(1) {
            if out.len() >= max_entries {
                return out;
            }
            out.push(ip);
        }
    }
    out
}

/// Parses Win2000 `Tcpip\Parameters\SearchList` (`_parseSearchList@12`,
/// `0x77992427`): splits on space/tab/comma, strips a single trailing `'.'`,
/// drops empty tokens, and caps at 50 entries.
fn parse_search_list_reg(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in text.split([' ', '\t', ',']) {
        if out.len() >= MAX_SEARCH_LIST_ENTRIES {
            break;
        }
        let cleaned = tok.strip_suffix('.').unwrap_or(tok);
        if !cleaned.is_empty() {
            out.push(cleaned.to_string());
        }
    }
    out
}

fn dns_name_eq_ci(a: &str, b: &str) -> bool {
    a.trim_end_matches('.')
        .eq_ignore_ascii_case(b.trim_end_matches('.'))
}

/// Counts domain labels matching Win2000 `@Dns_GetDomainSuffixLevel_A@4`
/// (`0x77999f9c`): `"a.b.c"` -> `3`, `"a.b."` -> `2`, `"single"` -> `1`.
fn domain_suffix_level(name: &str) -> u32 {
    let mut level = 1u32;
    let bytes = name.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'.' {
            if i + 1 >= bytes.len() {
                break;
            }
            level = level.saturating_add(1);
        }
        i += 1;
    }
    level
}

/// Builds the search-list entries matching Win2000 `_Dns_GetDnsSearchList@16`
/// (`0x7799260c`):
/// 1. Explicit `SearchList` registry value, if non-empty.
/// 2. Otherwise: primary domain, then unique per-adapter domains, then primary
///    domain parent devolution down to `devolution_level` (>= 2) when enabled.
fn build_search_entries(
    explicit_search_list: Option<&str>,
    primary_domain: Option<&str>,
    adapter_domains: &[Option<&str>],
    use_devolution: bool,
    devolution_level: u32,
) -> Vec<String> {
    if let Some(raw) = explicit_search_list {
        let parsed = parse_search_list_reg(raw);
        if !parsed.is_empty() {
            return parsed;
        }
    }

    let mut names: Vec<String> = Vec::new();
    if let Some(pd) = primary_domain {
        if !pd.is_empty() {
            names.push(pd.to_string());
        }
    }

    for dom_opt in adapter_domains {
        let Some(dom) = dom_opt else {
            continue;
        };
        if dom.is_empty() || names.len() >= MAX_SEARCH_LIST_ENTRIES {
            continue;
        }
        if !names.iter().any(|existing| dns_name_eq_ci(existing, dom)) {
            names.push((*dom).to_string());
        }
    }

    if let Some(pd) = primary_domain {
        if use_devolution && devolution_level >= 2 && !pd.is_empty() {
            let mut level = domain_suffix_level(pd);
            let mut cur = pd;
            while level > devolution_level && names.len() < MAX_SEARCH_LIST_ENTRIES {
                let Some(dot) = cur.find('.') else {
                    break;
                };
                if dot + 1 >= cur.len() {
                    break;
                }
                cur = &cur[dot + 1..];
                level -= 1;
                if !names.iter().any(|existing| dns_name_eq_ci(existing, cur)) {
                    names.push(cur.to_string());
                }
            }
        }
    }

    names
}

unsafe fn collect_local_adapters_with_dns() -> Vec<LocalAdapterDnsConfig> {
    let adapters = query_adapters_info_records();
    let mut active = Vec::new();

    for rec in adapters {
        let mut flags: DWORD = 0;
        let mut adapter_domain: Option<String> = None;
        let mut reg_servers: Vec<DWORD> = Vec::new();

        if !rec.name.is_empty() {
            let if_key = format!("{TCPIP_INTERFACES_PREFIX}{}", rec.name);
            let disable_adapter_dom =
                read_guest_reg_dword(&if_key, "DisableAdapterDomainName").unwrap_or(0) != 0;
            let disable_dyn_update =
                read_guest_reg_dword(&if_key, "DisableDynamicUpdate").unwrap_or(0) != 0;

            if !disable_adapter_dom {
                adapter_domain = read_guest_reg_nonempty_sz(&if_key, "Domain")
                    .or_else(|| read_guest_reg_nonempty_sz(&if_key, "DhcpDomain"))
                    .map(|u| String::from_utf16_lossy(&u));
                if read_guest_reg_dword(&if_key, "EnableAdapterDomainNameRegistration").unwrap_or(0)
                    != 0
                {
                    flags |= DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME;
                }
            }
            if !disable_dyn_update {
                flags |= DNS_ADAPTER_FLAG_DYNAMIC_UPDATE;
            }

            if let Some(ns_units) = read_guest_reg_nonempty_sz(&if_key, "NameServer")
                .or_else(|| read_guest_reg_nonempty_sz(&if_key, "DhcpNameServer"))
            {
                let ns_text = String::from_utf16_lossy(&ns_units);
                reg_servers = parse_ipv4_list_str(&ns_text, MAX_SERVERS_PER_ADAPTER);
            }
        } else {
            flags |= DNS_ADAPTER_FLAG_DYNAMIC_UPDATE;
        }

        if rec.dhcp_enabled {
            flags |= DNS_ADAPTER_FLAG_DHCP;
        }

        let (autoconfig, per_adapter_servers) = query_per_adapter_info(rec.index);
        if autoconfig {
            flags |= DNS_ADAPTER_FLAG_AUTOCONFIG;
        }

        let servers = if !reg_servers.is_empty() {
            reg_servers
        } else {
            per_adapter_servers
        };

        // Matches Win2000 `_Dns_ConvertIpArrayToAdapterInfo@16` (`0x77993f9f`):
        // adapters without any DNS servers are omitted from the network info.
        if servers.is_empty() {
            continue;
        }

        active.push(LocalAdapterDnsConfig {
            name: rec.name,
            domain: adapter_domain,
            ips: rec.ips,
            masks: rec.masks,
            flags,
            servers,
        });
    }

    active
}

// The structured results have dedicated destructors. Keep each header and
// its variable-sized payload in one stable allocation. Never use a writable
// guest count or string pointer to decide which memory to release.
#[derive(PartialEq, Eq)]
enum Kind {
    Adapter,
    Search,
    Network,
}

struct Info {
    kind: Kind,
    words: Vec<u64>,
    // Only the network owns other individually releasable nodes.
    children: Vec<(usize, usize)>, // (pointer slot in words, original address)
    parent: Option<usize>,
}

static RESULTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<usize, Info>>> =
    std::sync::LazyLock::new(Default::default);

impl Info {
    fn new(kind: Kind, bytes: usize) -> Result<Self, ()> {
        let len = bytes.div_ceil(8);
        let mut words = Vec::new();
        words.try_reserve_exact(len).map_err(|_| ())?;
        words.resize(len, 0);
        Ok(Self {
            kind,
            words,
            children: Vec::new(),
            parent: None,
        })
    }

    fn publish(mut self) -> LPVOID {
        let ptr = self.words.as_mut_ptr().cast();
        RESULTS.lock().unwrap().insert(ptr as usize, self);
        ptr
    }

    fn attach(&mut self, slot: usize, mut child: Info) {
        let addr = child.words.as_mut_ptr() as usize;
        child.parent = Some(self.words.as_mut_ptr() as usize);
        self.words[slot] = addr as u64;
        self.children.push((slot, addr));
        RESULTS.lock().unwrap().insert(addr, child);
    }
}

fn release(ptr: LPVOID, kind: Kind) {
    let addr = ptr as usize;
    let mut results = RESULTS.lock().unwrap();
    if !results.get(&addr).is_some_and(|v| v.kind == kind) {
        return;
    }
    let node = results.remove(&addr).unwrap();
    for (slot, child) in node.children {
        let Some(entry) = results.get_mut(&child) else {
            continue;
        };
        if entry.parent != Some(addr) {
            continue; // already released, then recycled for a different result
        }
        if node.words[slot] == 0 {
            entry.parent = None; // explicitly detached by the caller
        } else {
            results.remove(&child);
        }
    }
}

unsafe fn pack_text(cursor: &mut *mut u8, text: Option<&str>) -> *mut u8 {
    let Some(text) = text else { return null_mut() };
    let start = *cursor;
    copy_nonoverlapping(text.as_ptr(), start, text.len());
    *cursor = start.add(text.len() + 1); // zeroed terminator
    start
}

unsafe fn build_search_information_for_adapters(
    adapters: &[LocalAdapterDnsConfig],
) -> Result<Option<Info>, ()> {
    let primary_domain = read_primary_domain_units().map(|u| String::from_utf16_lossy(&u));
    let explicit_search = read_guest_reg_nonempty_sz(TCPIP_PARAMS_KEY, "SearchList")
        .map(|u| String::from_utf16_lossy(&u));
    let use_devolution =
        read_guest_reg_dword(TCPIP_PARAMS_KEY, "UseDomainNameDevolution").unwrap_or(1) != 0;
    let devolution_level = read_guest_reg_dword(TCPIP_PARAMS_KEY, "DomainNameDevolutionLevel")
        .filter(|&v| v != 0)
        .unwrap_or(2);

    let adapter_domains: Vec<Option<&str>> = adapters.iter().map(|a| a.domain.as_deref()).collect();
    let names = build_search_entries(
        explicit_search.as_deref(),
        primary_domain.as_deref(),
        &adapter_domains,
        use_devolution,
        devolution_level,
    );

    // Matches Win2000 `_CreateSearchInformation@8` (`0x7798d4be..0x7798d4cd`).
    if primary_domain.is_none() && names.is_empty() {
        return Ok(None);
    }
    let mut size = DNS_SEARCH_INFO_HEADER_SIZE + names.len() * 8;
    for text in primary_domain.iter().chain(&names) {
        size = size.checked_add(text.len() + 1).ok_or(())?;
    }
    let mut node = Info::new(Kind::Search, size)?;
    let raw = node.words.as_mut_ptr().cast::<u8>();
    let arr = raw.add(DNS_SEARCH_INFO_HEADER_SIZE).cast::<*mut u8>();
    let mut cursor = arr.add(names.len()).cast();
    write_unaligned(
        raw.cast(),
        DnsSearchInformationHeader {
            psz_primary_domain_name: pack_text(&mut cursor, primary_domain.as_deref()),
            c_name_count: names.len() as DWORD,
            _pad: 0,
        },
    );
    for (i, name) in names.iter().enumerate() {
        write_unaligned(arr.add(i), pack_text(&mut cursor, Some(name)));
    }
    Ok(Some(node))
}

unsafe fn pack_ips(cursor: &mut *mut u8, ips: &[DWORD]) -> LPVOID {
    if ips.is_empty() {
        return null_mut();
    }
    let start = *cursor;
    write_unaligned(start.cast(), ips.len() as u32);
    let bytes = std::mem::size_of_val(ips);
    copy_nonoverlapping(ips.as_ptr().cast::<u8>(), start.add(4), bytes);
    *cursor = start.add(4 + bytes);
    start.cast()
}

unsafe fn build_adapter_information(cfg: &LocalAdapterDnsConfig) -> Result<Info, ()> {
    let name = (!cfg.name.is_empty()).then_some(cfg.name.as_str());
    let domain = cfg.domain.as_deref();
    // All three arrays and both strings are bounded by the adapter parser.
    let header = DNS_ADAPTER_INFO_HEADER_SIZE + cfg.servers.len() * DNS_SERVER_INFO_SIZE;
    let size = header
        + 4 * (cfg.ips.len() + cfg.masks.len() + 2)
        + name.map_or(0, |s| s.len() + 1)
        + domain.map_or(0, |s| s.len() + 1);
    let mut node = Info::new(Kind::Adapter, size)?;
    let raw = node.words.as_mut_ptr().cast::<u8>();
    let mut cursor = raw.add(header);
    let ips = pack_ips(&mut cursor, &cfg.ips);
    let masks = pack_ips(&mut cursor, &cfg.masks);
    write_unaligned(
        raw.cast(),
        DnsAdapterInformationHeader {
            psz_adapter_name: pack_text(&mut cursor, name),
            psz_domain: pack_text(&mut cursor, domain),
            p_ip_addresses: ips,
            p_ip_subnet_masks: masks,
            dw_info_flags: cfg.flags,
            c_server_count: cfg.servers.len() as DWORD,
        },
    );
    let dst = raw
        .add(DNS_ADAPTER_INFO_HEADER_SIZE)
        .cast::<DnsServerInformation>();
    for (i, &ip_address) in cfg.servers.iter().enumerate() {
        write_unaligned(
            dst.add(i),
            DnsServerInformation {
                ip_address,
                priority: 0,
            },
        );
    }
    Ok(node)
}

// ---------------------------------------------------------------------------
// 2. DnsGetIpAddressList & DnsGetDnsServerList
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsGetIpAddressList(pp_ip_address_list: *mut LPVOID) -> DWORD {
    if pp_ip_address_list.is_null()
        || inaccessible(
            pp_ip_address_list as usize,
            std::mem::size_of::<LPVOID>(),
            true,
        )
        .is_some()
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }

    let saved = last_error();
    let records = query_adapters_info_records();
    let ips = flatten_adapter_ips(&records, MAX_IP_LIST_ENTRIES);
    if ips.is_empty() {
        write_unaligned(pp_ip_address_list, null_mut());
        set_last_error(saved);
        return 0;
    }

    let out = alloc_ip4_array(&ips);
    if out.is_null() {
        write_unaligned(pp_ip_address_list, null_mut());
        set_last_error(saved);
        return 0;
    }

    write_unaligned(pp_ip_address_list, out);
    set_last_error(saved);
    ips.len() as DWORD
}

pub unsafe extern "win64" fn DnsGetDnsServerList(pp_dns_server_list: *mut LPVOID) -> DWORD {
    if pp_dns_server_list.is_null()
        || inaccessible(
            pp_dns_server_list as usize,
            std::mem::size_of::<LPVOID>(),
            true,
        )
        .is_some()
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }

    write_unaligned(pp_dns_server_list, null_mut());
    let saved = last_error();
    let adapters = collect_local_adapters_with_dns();
    let mut servers = Vec::new();
    for a in &adapters {
        for &ip in &a.servers {
            if servers.len() >= MAX_IP_LIST_ENTRIES {
                break;
            }
            servers.push(ip);
        }
    }

    if servers.is_empty() {
        set_last_error(saved);
        return 0;
    }

    let out = alloc_ip4_array(&servers);
    if out.is_null() {
        set_last_error(saved);
        return 0;
    }

    write_unaligned(pp_dns_server_list, out);
    set_last_error(saved);
    servers.len() as DWORD
}

// ---------------------------------------------------------------------------
// 3. DnsGetNetworkInformation, DnsGetSearchInformation, and matching frees
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsGetNetworkInformation() -> LPVOID {
    let saved = last_error();
    let adapters = collect_local_adapters_with_dns();
    if adapters.is_empty() {
        set_last_error(DNS_ERROR_NO_DNS_SERVERS as u32);
        return null_mut();
    }

    let result = (|| -> Result<Info, ()> {
        let mut network = Info::new(
            Kind::Network,
            DNS_NETWORK_INFO_HEADER_SIZE + adapters.len() * 8,
        )?;
        let search = build_search_information_for_adapters(&adapters)?;
        let entries = adapters
            .iter()
            .map(|a| build_adapter_information(a))
            .collect::<Result<Vec<_>, _>>()?;
        network.words[1] = entries.len() as u64;
        if let Some(node) = search {
            network.attach(0, node);
        }
        for (i, node) in entries.into_iter().enumerate() {
            network.attach(2 + i, node);
        }
        Ok(network)
    })();
    match result {
        Ok(network) => {
            let ptr = network.publish();
            set_last_error(saved);
            ptr
        }
        Err(()) => {
            set_last_error(ERROR_OUTOFMEMORY);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn DnsGetSearchInformation() -> LPVOID {
    let saved = last_error();
    let adapters = collect_local_adapters_with_dns();
    if adapters.is_empty() {
        set_last_error(DNS_ERROR_NO_DNS_SERVERS as u32);
        return null_mut();
    }
    let Ok(search) = build_search_information_for_adapters(&adapters) else {
        set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    };
    let out = search.map_or(null_mut(), Info::publish);
    set_last_error(saved);
    out
}

pub unsafe extern "win64" fn DnsFreeAdapterInformation(ptr: LPVOID) {
    release(ptr, Kind::Adapter);
}

pub unsafe extern "win64" fn DnsFreeSearchInformation(ptr: LPVOID) {
    release(ptr, Kind::Search);
}

pub unsafe extern "win64" fn DnsFreeNetworkInformation(ptr: LPVOID) {
    release(ptr, Kind::Network);
}

#[cfg(test)]
mod tests {
    use super::super::{DnsFree, DNS_FREE_FLAT};
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use std::ffi::CStr;

    const KEY_WRITE_ACCESS: u32 = 0x0002_0006;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    fn ip_nbo(a: u8, b: u8, c: u8, d: u8) -> DWORD {
        u32::from_ne_bytes([a, b, c, d])
    }

    unsafe fn set_reg_sz(subkey: &str, name: &str, value: &str) {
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
        let val_w = to_wide_z(name);
        let data_w = to_wide_z(value);
        let bytes: Vec<u8> = data_w.iter().flat_map(|u| u.to_le_bytes()).collect();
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

    unsafe fn set_reg_dword(subkey: &str, name: &str, value: u32) {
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
        let val_w = to_wide_z(name);
        let bytes = value.to_le_bytes();
        assert_eq!(
            RegSetValueExW(hkey, val_w.as_ptr(), 0, REG_DWORD_TYPE, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn del_reg_val(subkey: &str, name: &str) {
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
            let val_w = to_wide_z(name);
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    unsafe fn read_wide_z_string(ptr: *const u16) -> String {
        let mut units = Vec::new();
        let mut i = 0usize;
        while i < 1024 {
            let u = read_unaligned(ptr.add(i));
            if u == 0 {
                break;
            }
            units.push(u);
            i += 1;
        }
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn search_list_parsing_and_devolution_match_win2000() {
        assert_eq!(
            parse_search_list_reg("  corp.example.,  lab.example\tdev.test. , "),
            vec!["corp.example", "lab.example", "dev.test"]
        );
        assert_eq!(domain_suffix_level("host.dept.corp.example"), 4);
        assert_eq!(domain_suffix_level("corp.example."), 2);
        assert_eq!(domain_suffix_level("single"), 1);

        // Explicit SearchList suppresses primary/adapter/devolution synthesis.
        assert_eq!(
            build_search_entries(
                Some("explicit1.test,explicit2.test."),
                Some("a.b.c.example"),
                &[Some("nic.example")],
                true,
                2,
            ),
            vec!["explicit1.test", "explicit2.test"]
        );

        // Fallback order: primary, deduplicated adapter domains, then parent devolution.
        assert_eq!(
            build_search_entries(
                None,
                Some("sub.dept.corp.example"),
                &[Some("SUB.DEPT.CORP.EXAMPLE."), Some("nic.example")],
                true,
                2,
            ),
            vec![
                "sub.dept.corp.example",
                "nic.example",
                "dept.corp.example",
                "corp.example",
            ]
        );

        // Devolution disabled leaves only primary + adapter domains.
        assert_eq!(
            build_search_entries(
                None,
                Some("sub.dept.corp.example"),
                &[Some("nic.example")],
                false,
                2,
            ),
            vec!["sub.dept.corp.example", "nic.example"]
        );
    }

    #[test]
    fn network_release_ignores_substituted_pointers_and_honors_detach() {
        let mut net = Info::new(Kind::Network, 32).unwrap();
        net.attach(2, Info::new(Kind::Adapter, 40).unwrap());
        net.attach(3, Info::new(Kind::Adapter, 40).unwrap());
        let owned = net.words[2] as usize;
        let detached = net.words[3] as usize;
        let foreign = Info::new(Kind::Search, 16).unwrap();
        let foreign = foreign.publish() as usize;
        let root = net.publish();
        unsafe {
            root.cast::<u64>().add(1).write_unaligned(u64::MAX);
            root.cast::<u64>().add(2).write_unaligned(foreign as u64);
            root.cast::<u64>().add(3).write_unaligned(0);
            DnsFreeSearchInformation(root);
            DnsFreeNetworkInformation(root);
            let results = RESULTS.lock().unwrap();
            assert!(!results.contains_key(&owned));
            assert!(results.contains_key(&foreign));
            assert_eq!(results[&detached].parent, None);
            drop(results);
            DnsFreeAdapterInformation(detached as LPVOID);
            DnsFreeSearchInformation(foreign as LPVOID);
        }
    }

    #[test]
    fn hostname_and_primary_domain_exports_honor_guest_registry_and_dns_free() {
        unsafe {
            del_reg_val(TCPIP_PARAMS_KEY, "Hostname");
            del_reg_val(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName");
            del_reg_val(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix");
            del_reg_val(TCPIP_PARAMS_KEY, "Domain");

            let sentinel_err = 0x1122_3344u32;

            // Default Hostname falls back to guest app_config().computer_name.
            let default_host = crate::config::app_config().computer_name;
            set_last_error(sentinel_err);
            let h_u8 = DnsGetHostName_UTF8();
            let h_a = DnsGetHostName_A();
            let h_w = DnsGetHostName_W();
            assert_eq!(last_error(), sentinel_err);
            assert!(!h_u8.is_null() && !h_a.is_null() && !h_w.is_null());
            assert_eq!(CStr::from_ptr(h_u8.cast()).to_str().unwrap(), default_host);
            assert_eq!(CStr::from_ptr(h_a.cast()).to_str().unwrap(), default_host);
            assert_eq!(read_wide_z_string(h_w), default_host);
            DnsFree(h_u8.cast(), DNS_FREE_FLAT);
            DnsFree(h_a.cast(), DNS_FREE_FLAT);
            DnsFree(h_w.cast(), DNS_FREE_FLAT);

            // Explicit guest Tcpip\Parameters\Hostname overrides all three encodings.
            set_reg_sz(TCPIP_PARAMS_KEY, "Hostname", "win2k-node");
            set_last_error(sentinel_err);
            let h2_u8 = DnsGetHostName_UTF8();
            let h2_a = DnsGetHostName_A();
            let h2_w = DnsGetHostName_W();
            assert_eq!(last_error(), sentinel_err);
            assert_eq!(CStr::from_ptr(h2_u8.cast()).to_str().unwrap(), "win2k-node");
            assert_eq!(CStr::from_ptr(h2_a.cast()).to_str().unwrap(), "win2k-node");
            assert_eq!(read_wide_z_string(h2_w), "win2k-node");
            DnsFree(h2_u8.cast(), DNS_FREE_FLAT);
            DnsFree(h2_a.cast(), DNS_FREE_FLAT);
            DnsFree(h2_w.cast(), DNS_FREE_FLAT);

            // Primary domain absent -> NULL + ERROR_OUTOFMEMORY.
            set_last_error(0);
            assert!(DnsGetPrimaryDomainName_UTF8().is_null());
            assert_eq!(last_error(), ERROR_OUTOFMEMORY);
            set_last_error(0);
            assert!(DnsGetPrimaryDomainName_W().is_null());
            assert_eq!(last_error(), ERROR_OUTOFMEMORY);

            // Tcpip\Parameters\Domain -> Policy System\DNSClient -> Policy Windows NT\DNSClient.
            set_reg_sz(TCPIP_PARAMS_KEY, "Domain", "tcpip.example");
            set_last_error(sentinel_err);
            let d1_u8 = DnsGetPrimaryDomainName_UTF8();
            let d1_w = DnsGetPrimaryDomainName_W();
            assert_eq!(last_error(), sentinel_err);
            assert_eq!(
                CStr::from_ptr(d1_u8.cast()).to_str().unwrap(),
                "tcpip.example"
            );
            assert_eq!(read_wide_z_string(d1_w), "tcpip.example");
            DnsFree(d1_u8.cast(), DNS_FREE_FLAT);
            DnsFree(d1_w.cast(), DNS_FREE_FLAT);

            set_reg_sz(
                POLICY_SYS_DNSCLIENT_KEY,
                "PrimaryDNSSuffix",
                "syspol.example",
            );
            let d2_u8 = DnsGetPrimaryDomainName_UTF8();
            let d2_w = DnsGetPrimaryDomainName_W();
            assert_eq!(
                CStr::from_ptr(d2_u8.cast()).to_str().unwrap(),
                "syspol.example"
            );
            assert_eq!(read_wide_z_string(d2_w), "syspol.example");
            DnsFree(d2_u8.cast(), DNS_FREE_FLAT);
            DnsFree(d2_w.cast(), DNS_FREE_FLAT);

            set_reg_sz(
                POLICY_NT_DNSCLIENT_KEY,
                "PrimaryDomainName",
                "ntpol.example",
            );
            let d3_u8 = DnsGetPrimaryDomainName_UTF8();
            let d3_w = DnsGetPrimaryDomainName_W();
            assert_eq!(
                CStr::from_ptr(d3_u8.cast()).to_str().unwrap(),
                "ntpol.example"
            );
            assert_eq!(read_wide_z_string(d3_w), "ntpol.example");
            DnsFree(d3_u8.cast(), DNS_FREE_FLAT);
            DnsFree(d3_w.cast(), DNS_FREE_FLAT);

            del_reg_val(TCPIP_PARAMS_KEY, "Hostname");
            del_reg_val(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName");
            del_reg_val(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix");
            del_reg_val(TCPIP_PARAMS_KEY, "Domain");
        }
    }

    #[test]
    fn ip_list_server_list_network_and_search_info_and_frees() {
        unsafe {
            // Pointer guards for DnsGetIpAddressList and DnsGetDnsServerList.
            set_last_error(0);
            assert_eq!(DnsGetIpAddressList(null_mut()), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(DnsGetIpAddressList(0x1000usize as *mut LPVOID), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(DnsGetDnsServerList(null_mut()), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(DnsGetDnsServerList(0x1000usize as *mut LPVOID), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Read-only output page must be rejected without writing.
            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let sentinel_ptr = 0xDEAD_BEEF_CAFE_BABEusize as LPVOID;
            write_unaligned(page.cast::<LPVOID>(), sentinel_ptr);
            let mut old_prot: u32 = 0;
            assert_ne!(VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), 0);

            set_last_error(0);
            assert_eq!(DnsGetIpAddressList(page.cast::<LPVOID>()), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(read_unaligned(page.cast::<LPVOID>()), sentinel_ptr);

            set_last_error(0);
            assert_eq!(DnsGetDnsServerList(page.cast::<LPVOID>()), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(read_unaligned(page.cast::<LPVOID>()), sentinel_ptr);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            // Safe NULL and invalid pointer handling on free functions.
            let sentinel_err = 0x55AA_7788u32;
            set_last_error(sentinel_err);
            DnsFreeAdapterInformation(null_mut());
            DnsFreeAdapterInformation(0x1000usize as LPVOID);
            DnsFreeSearchInformation(null_mut());
            DnsFreeSearchInformation(0x1000usize as LPVOID);
            DnsFreeNetworkInformation(null_mut());
            DnsFreeNetworkInformation(0x1000usize as LPVOID);
            assert_eq!(last_error(), sentinel_err);

            // DnsGetIpAddressList positive path (aligned + 1-byte unaligned).
            let records = query_adapters_info_records();
            let expected_ips = flatten_adapter_ips(&records, MAX_IP_LIST_ENTRIES);
            let mut raw_slot = [0xCCu8; 16];
            let unaligned_out = raw_slot.as_mut_ptr().add(1).cast::<LPVOID>();
            set_last_error(sentinel_err);
            let ip_count = DnsGetIpAddressList(unaligned_out);
            assert_eq!(last_error(), sentinel_err);
            assert_eq!(ip_count as usize, expected_ips.len());
            assert_eq!((raw_slot[0], raw_slot[9]), (0xCC, 0xCC));
            let ip_arr = read_unaligned(unaligned_out);
            if ip_count == 0 {
                assert!(ip_arr.is_null());
            } else {
                assert!(!ip_arr.is_null());
                assert_eq!(read_unaligned(ip_arr.cast::<u32>()), ip_count);
                for (i, &exp) in expected_ips.iter().enumerate() {
                    assert_eq!(
                        read_unaligned((ip_arr as *const u8).add(4 + i * 4).cast::<u32>()),
                        exp
                    );
                }
                DnsFree(ip_arr, DNS_FREE_FLAT);
            }

            // Configure deterministic guest registry DNS settings on the first
            // local adapter (if any) so DnsGetNetworkInformation,
            // DnsGetSearchInformation, and DnsGetDnsServerList exercise full
            // positive paths even offline.
            if let Some(first) = records.first() {
                let if_key = format!("{TCPIP_INTERFACES_PREFIX}{}", first.name);
                del_reg_val(POLICY_NT_DNSCLIENT_KEY, "PrimaryDomainName");
                del_reg_val(POLICY_SYS_DNSCLIENT_KEY, "PrimaryDNSSuffix");
                del_reg_val(TCPIP_PARAMS_KEY, "SearchList");
                set_reg_sz(TCPIP_PARAMS_KEY, "Domain", "sub.corp.example");
                set_reg_dword(TCPIP_PARAMS_KEY, "UseDomainNameDevolution", 1);
                set_reg_dword(TCPIP_PARAMS_KEY, "DomainNameDevolutionLevel", 2);
                set_reg_sz(&if_key, "NameServer", "192.0.2.53,198.51.100.53");
                set_reg_sz(&if_key, "Domain", "nic.example");
                set_reg_dword(&if_key, "EnableAdapterDomainNameRegistration", 1);
                set_reg_dword(&if_key, "DisableDynamicUpdate", 0);

                // DnsGetDnsServerList (unaligned output slot)
                let mut srv_slot = [0xAAu8; 16];
                let unaligned_srv = srv_slot.as_mut_ptr().add(1).cast::<LPVOID>();
                set_last_error(sentinel_err);
                let srv_count = DnsGetDnsServerList(unaligned_srv);
                assert_eq!(last_error(), sentinel_err);
                assert!(srv_count >= 2);
                assert_eq!((srv_slot[0], srv_slot[9]), (0xAA, 0xAA));
                let srv_arr = read_unaligned(unaligned_srv);
                assert!(!srv_arr.is_null());
                assert_eq!(read_unaligned(srv_arr.cast::<u32>()), srv_count);
                assert_eq!(
                    read_unaligned((srv_arr as *const u8).add(4).cast::<u32>()),
                    ip_nbo(192, 0, 2, 53)
                );
                assert_eq!(
                    read_unaligned((srv_arr as *const u8).add(8).cast::<u32>()),
                    ip_nbo(198, 51, 100, 53)
                );
                DnsFree(srv_arr, DNS_FREE_FLAT);

                // DnsGetSearchInformation + DnsFreeSearchInformation
                set_last_error(sentinel_err);
                let search = DnsGetSearchInformation();
                assert_eq!(last_error(), sentinel_err);
                assert!(!search.is_null());
                let shdr = read_unaligned(search.cast::<DnsSearchInformationHeader>());
                assert!(!shdr.psz_primary_domain_name.is_null());
                assert_eq!(
                    CStr::from_ptr(shdr.psz_primary_domain_name.cast())
                        .to_str()
                        .unwrap(),
                    "sub.corp.example"
                );
                assert!(shdr.c_name_count >= 3);
                let sarr = (search as *const u8)
                    .add(DNS_SEARCH_INFO_HEADER_SIZE)
                    .cast::<*mut u8>();
                assert_eq!(
                    CStr::from_ptr(read_unaligned(sarr.add(0)).cast())
                        .to_str()
                        .unwrap(),
                    "sub.corp.example"
                );
                assert_eq!(
                    CStr::from_ptr(read_unaligned(sarr.add(1)).cast())
                        .to_str()
                        .unwrap(),
                    "nic.example"
                );
                assert_eq!(
                    CStr::from_ptr(read_unaligned(sarr.add(2)).cast())
                        .to_str()
                        .unwrap(),
                    "corp.example"
                );
                DnsFreeSearchInformation(search);

                // DnsGetNetworkInformation + DnsFreeNetworkInformation
                set_last_error(sentinel_err);
                let net = DnsGetNetworkInformation();
                assert_eq!(last_error(), sentinel_err);
                assert!(!net.is_null());
                let nhdr = read_unaligned(net.cast::<DnsNetworkInformationHeader>());
                assert!(!nhdr.p_search_information.is_null());
                assert!(nhdr.c_adapter_count >= 1);
                let first_adapter = read_unaligned(
                    (net as *const u8)
                        .add(DNS_NETWORK_INFO_HEADER_SIZE)
                        .cast::<LPVOID>(),
                );
                assert!(!first_adapter.is_null());
                let ahdr = read_unaligned(first_adapter.cast::<DnsAdapterInformationHeader>());
                assert!(!ahdr.psz_adapter_name.is_null());
                assert_eq!(
                    CStr::from_ptr(ahdr.psz_adapter_name.cast())
                        .to_str()
                        .unwrap(),
                    first.name
                );
                assert!(!ahdr.psz_domain.is_null());
                assert_eq!(
                    CStr::from_ptr(ahdr.psz_domain.cast()).to_str().unwrap(),
                    "nic.example"
                );
                assert_eq!(
                    ahdr.dw_info_flags
                        & (DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME
                            | DNS_ADAPTER_FLAG_DYNAMIC_UPDATE),
                    DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME | DNS_ADAPTER_FLAG_DYNAMIC_UPDATE
                );
                assert_eq!(ahdr.c_server_count, 2);
                let s0 = read_unaligned(
                    (first_adapter as *const u8)
                        .add(DNS_ADAPTER_INFO_HEADER_SIZE)
                        .cast::<DnsServerInformation>(),
                );
                let s1 = read_unaligned(
                    (first_adapter as *const u8)
                        .add(DNS_ADAPTER_INFO_HEADER_SIZE + DNS_SERVER_INFO_SIZE)
                        .cast::<DnsServerInformation>(),
                );
                assert_eq!(s0.ip_address, ip_nbo(192, 0, 2, 53));
                assert_eq!(s0.priority, 0);
                assert_eq!(s1.ip_address, ip_nbo(198, 51, 100, 53));
                assert_eq!(s1.priority, 0);
                DnsFreeNetworkInformation(net);

                // Explicit SearchList overrides primary/adapter/devolution list,
                // and DisableAdapterDomainName/DisableDynamicUpdate clear flags.
                set_reg_sz(TCPIP_PARAMS_KEY, "SearchList", "alpha.test.,beta.test");
                set_reg_dword(&if_key, "DisableAdapterDomainName", 1);
                set_reg_dword(&if_key, "DisableDynamicUpdate", 1);

                let search2 = DnsGetSearchInformation();
                assert!(!search2.is_null());
                let shdr2 = read_unaligned(search2.cast::<DnsSearchInformationHeader>());
                assert_eq!(shdr2.c_name_count, 2);
                let sarr2 = (search2 as *const u8)
                    .add(DNS_SEARCH_INFO_HEADER_SIZE)
                    .cast::<*mut u8>();
                assert_eq!(
                    CStr::from_ptr(read_unaligned(sarr2.add(0)).cast())
                        .to_str()
                        .unwrap(),
                    "alpha.test"
                );
                assert_eq!(
                    CStr::from_ptr(read_unaligned(sarr2.add(1)).cast())
                        .to_str()
                        .unwrap(),
                    "beta.test"
                );
                DnsFreeSearchInformation(search2);

                let net2 = DnsGetNetworkInformation();
                assert!(!net2.is_null());
                let first_adapter2 = read_unaligned(
                    (net2 as *const u8)
                        .add(DNS_NETWORK_INFO_HEADER_SIZE)
                        .cast::<LPVOID>(),
                );
                assert!(!first_adapter2.is_null());
                let ahdr2 = read_unaligned(first_adapter2.cast::<DnsAdapterInformationHeader>());
                assert!(ahdr2.psz_domain.is_null());
                assert_eq!(
                    ahdr2.dw_info_flags
                        & (DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME
                            | DNS_ADAPTER_FLAG_DYNAMIC_UPDATE),
                    0
                );
                DnsFreeNetworkInformation(net2);

                // Exercise standalone DnsFreeAdapterInformation on a freshly built
                // adapter copy.
                let standalone = build_adapter_information(&LocalAdapterDnsConfig {
                    name: "standalone-nic".to_string(),
                    domain: Some("standalone.test".to_string()),
                    ips: vec![ip_nbo(192, 0, 2, 10)],
                    masks: vec![ip_nbo(255, 255, 255, 0)],
                    flags: DNS_ADAPTER_FLAG_DYNAMIC_UPDATE,
                    servers: vec![ip_nbo(192, 0, 2, 53)],
                })
                .unwrap()
                .publish();
                assert!(!standalone.is_null());
                DnsFreeAdapterInformation(standalone);

                // Clean up guest registry state.
                del_reg_val(TCPIP_PARAMS_KEY, "SearchList");
                del_reg_val(TCPIP_PARAMS_KEY, "Domain");
                del_reg_val(TCPIP_PARAMS_KEY, "UseDomainNameDevolution");
                del_reg_val(TCPIP_PARAMS_KEY, "DomainNameDevolutionLevel");
                del_reg_val(&if_key, "NameServer");
                del_reg_val(&if_key, "Domain");
                del_reg_val(&if_key, "DisableAdapterDomainName");
                del_reg_val(&if_key, "EnableAdapterDomainNameRegistration");
                del_reg_val(&if_key, "DisableDynamicUpdate");
            }
        }
    }
}
