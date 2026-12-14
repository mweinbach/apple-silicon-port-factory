//! Historical `dnsapi.dll` legacy IP address info list export replacing Wine 12
//! stub `DnsGetIpAddressInfoList` in `db/wine12_exports.tsv`.
//!
//! # Static historical ABI evidence (Microsoft Symbol Server)
//! Verified read-only via `llvm-objdump -p`, `llvm-objdump -d --no-show-raw-insn
//! --print-imm-hex`, and CodeView PDB OMAP symbol maps against Microsoft retail
//! Windows XP SP3 `dnsapi.dll` references (modern Windows 7+ and Server 2003
//! removed these legacy exports):
//! - Windows XP SP3 `5.1.2600.6089`:
//!   - `dnsapi.dll`: MSDL key `4D6F3AFD27000` (`Machine=0x014c`,
//!     `TimeDateStamp=0x4D6F3AFD`, `SizeOfImage=0x27000`, `ImageBase=0x76f20000`,
//!     SHA-256 `c1d22c133c2bc7f0d7eee5bc39bfdc60d21fc8f5cd086302ab6781917552b022`)
//!   - Matching RSDS `dnsapi.pdb`: `GUID=244A6D008BFB40ACAB9C6AED7104E4FE`,
//!     `Age=2` (MSDL key `244A6D008BFB40ACAB9C6AED7104E4FE2`, SHA-256
//!     `f27634772dd42e14a92ebd7c6f8dc405e34d418952cb6aeb7f8f5248459537c1`)
//! - Cross-checked against Windows XP SP3 `5.1.2600.5625` (`dnsapi.dll` MSDL key
//!   `485BED1227000`, SHA-256
//!   `5c54e2fb10c5ec1d90c63bea183389affa5da8c52e6bc7484def099e7a05e85a`; matching
//!   RSDS `dnsapi.pdb` `8ECFCEE0D6814F54A2EEBA1F19DCE7412`, SHA-256
//!   `c8e5ac210dffdc3e11be8f884de0f5535771f9068cef9a7159479477f7fade7e`), Windows
//!   XP SP2 `dnsapi.pdb` (`A799ADC315524318B409040F33C17AA22`, SHA-256
//!   `93a82f7901cbdbab8f1bde74893580d3d63dda1e8e896d2d6ffb41b2547ca204`), and
//!   Windows 7 SP1 x64 `6.1.7601.17514` (`dnsapi.dll` MSDL key `4CE7C5F25b000`,
//!   SHA-256 `77e0d2b2356e71f9be52fa479c9dde17c453c198bb49cd4a97f2309628d82e3b`).
//!
//! ## Verified export
//! - `DnsGetIpAddressInfoList` (XP SP3 `5.1.2600.6089` ordinal `#49`, RVA
//!   `0x15e80`; XP SP3 `5.1.2600.5625` ordinal `#49`, RVA `0x15c90`; PDB
//!   `_DnsGetIpAddressInfoList@4`):
//!   `DWORD WINAPI DnsGetIpAddressInfoList(PDNS_ADDRESS_INFO *ppAddressInfoList)`.
//!   - Element layout (`DNS_ADDRESS_INFO`, 8 bytes; confirmed by `shll $0x3` at
//!     `0x76f35ec9` and `Dns_GetIpAddresses` at `0x76f2a9e3` / `0x76f2a9eb`):
//!     `{ IP4_ADDRESS ipAddress; IP4_ADDRESS subnetMask; }`, two network-byte-order
//!     `DWORD`s.
//!   - Fallback path (`_Dns_GetIpAddresses@8` at `0x76f2a891`, capped at 256
//!     entries via `pushl $0x100` at `0x76f35ea6`) queries local IPv4 adapters
//!     through `_IpHelp_GetAdaptersInfo@4` (`0x76f27900` -> `iphlpapi!GetAdaptersInfo`),
//!     parses each adapter's `IP_ADDR_STRING` list via `_IpHelp_ParseIpAddressString@16`
//!     (`0x76f27962`), skips `0.0.0.0` (`0`) and `255.255.255.255` / invalid
//!     (`u32::MAX`) addresses, reverses each adapter's parsed `(ip, mask)` vector
//!     (`_Dns_ReverseOrderOfIpArray@4` at `0x76f2e711`), and emits entries in two
//!     passes: primary (`index 0`) from every adapter first (`0x76f2a9ca`), then
//!     secondary (`index 1..`) from every adapter (`0x76f2a9ff`).
//!   - Allocates `count * 8` bytes via the DNS heap (`_Dns_AllocZero@4`, freed by
//!     callers via `DnsFree(ptr, DNS_FREE_FLAT)`), writes the pointer (or `NULL`
//!     when `count == 0` / allocation fails) into `*ppAddressInfoList`, preserves
//!     `LastError` on success, and returns `count`.
//!   - Checked guest pointer guard: returns `0` with `ERROR_INVALID_PARAMETER` if
//!     `ppAddressInfoList` is null or not writable.
//!
//! ## Withheld stubs (left unwired as preserved Wine 12 stubs)
//! - Windows 2000-only (`5.0.2195`) legacy exports absent from Windows XP SP2/SP3
//!   (`5.1.2600`), Windows Server 2003 (`5.2.3790`), Windows 7+ (`6.1+`), and
//!   Windows SDK `windns.h` (Windows 2000 binaries/symbols are not hosted on MSDL):
//!   - Legacy GetHostName: `DnsGetHostName_A`, `DnsGetHostName_UTF8`, `DnsGetHostName_W`
//!   - Legacy Domain: `DnsGetPrimaryDomainName_UTF8`, `DnsGetPrimaryDomainName_W`
//!     (`DnsGetPrimaryDomainName_A` is already implemented in `addr54.rs`)
//!   - Legacy IP: `DnsGetIpAddressList`
//!   - Legacy registration settings: `DnsDisableAdapterDomainNameRegistration`,
//!     `DnsEnableAdapterDomainNameRegistration`,
//!     `DnsIsAdapterDomainNameRegistrationEnabled`,
//!     `DnsDisableDynamicRegistration`, `DnsEnableDynamicRegistration`,
//!     `DnsIsDynamicRegistrationEnabled`, `DnsDisableBNodeResolverThread`,
//!     `DnsEnableBNodeResolverThread`, `DnsGetMaxNumberOfAddressesToRegister`,
//!     `DnsSetMaxNumberOfAddressesToRegister`
//!   - Legacy name compare: `DnsRelationalCompare_UTF8`, `DnsRelationalCompare_W`
//!     (also noted withheld in `retail.rs`)
//! - `DnsGetLastServerUpdateIP`: not exported in Windows XP SP3 (`5.1.2600.6089` /
//!   `5.1.2600.5625`), Windows Server 2003 (`5.2.3790`), or Windows 7+; exists
//!   only as an internal non-exported XP PDB symbol (`_DnsGetLastServerUpdateIP@0`,
//!   RVA `0x188f4`) reading `_g_LastDNSServerUpdated` (`0x76f42f1c`), which is
//!   only written after a live wire RFC 2136 dynamic-update server exchange and
//!   would be an inert constant-zero provider offline.

use super::{alloc_heap_zero, DWORD, LPVOID};
use crate::kernel32::memory::inaccessible;
use crate::misc::iphlpapi::GetAdaptersInfo;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::str::FromStr;

const ERROR_BUFFER_OVERFLOW: u32 = 111;

// Win64 `IP_ADAPTER_INFO` / `IP_ADDR_STRING` offsets matching `crate::misc::iphlpapi`.
const IP_ADAPTER_INFO_SIZE: usize = 704;
const IP_ADAPTER_INFO_IP_ADDR_LIST_OFFSET: usize = 0x1B8;
const IP_ADDR_STRING_SIZE: usize = 48;
const IP_ADDR_STRING_IP_OFFSET: usize = 0x08;
const IP_ADDR_STRING_MASK_OFFSET: usize = 0x18;
const IP_ADDR_STRING_FIELD_LEN: usize = 16;

// Retail XP SP3 `DnsGetIpAddressInfoList` stack buffer holds 256 8-byte entries (`0x100`).
const MAX_DNS_ADDRESS_INFO_ENTRIES: usize = 256;
const MAX_ADAPTERS_BUF_BYTES: usize = 16 * 1024 * 1024;
const MAX_ADAPTER_NODES: usize = 1024;
const MAX_ADDRS_PER_ADAPTER: usize = 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DnsAddressInfo {
    ip_address: DWORD,
    subnet_mask: DWORD,
}

const _: () = {
    assert!(std::mem::size_of::<DnsAddressInfo>() == 8);
    assert!(std::mem::offset_of!(DnsAddressInfo, ip_address) == 0);
    assert!(std::mem::offset_of!(DnsAddressInfo, subnet_mask) == 4);
};

fn parse_ipv4_nbo(raw: &[u8]) -> Option<DWORD> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let text = std::str::from_utf8(&raw[..end]).ok()?;
    let addr = Ipv4Addr::from_str(text).ok()?;
    Some(u32::from_ne_bytes(addr.octets()))
}

/// Parses a Win64 `GetAdaptersInfo` buffer into per-adapter `(ip, mask)` lists,
/// filtering `0.0.0.0` and `255.255.255.255` / invalid IP strings and reversing
/// each adapter's list to match XP SP3 `_IpHelp_ParseIpAddressString@16(..., TRUE)`.
unsafe fn extract_adapter_pairs(buf: &[u8]) -> Vec<Vec<DnsAddressInfo>> {
    if buf.len() < IP_ADAPTER_INFO_SIZE {
        return Vec::new();
    }
    let base = buf.as_ptr() as usize;
    let Some(end) = base.checked_add(buf.len()) else {
        return Vec::new();
    };

    let mut per_adapter = Vec::new();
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
        let mut pairs = Vec::new();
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
            std::ptr::copy_nonoverlapping(
                (addr_cur + IP_ADDR_STRING_IP_OFFSET) as *const u8,
                ip_raw.as_mut_ptr(),
                IP_ADDR_STRING_FIELD_LEN,
            );
            std::ptr::copy_nonoverlapping(
                (addr_cur + IP_ADDR_STRING_MASK_OFFSET) as *const u8,
                mask_raw.as_mut_ptr(),
                IP_ADDR_STRING_FIELD_LEN,
            );

            if let Some(ip) = parse_ipv4_nbo(&ip_raw) {
                if ip != 0 && ip != u32::MAX {
                    let mask = parse_ipv4_nbo(&mask_raw).unwrap_or(u32::MAX);
                    pairs.push(DnsAddressInfo {
                        ip_address: ip,
                        subnet_mask: mask,
                    });
                }
            }

            if next_addr == 0 {
                break;
            }
            addr_cur = next_addr;
        }

        if !pairs.is_empty() {
            // Retail `_Dns_GetIpAddresses@8` passes `fReverseOrder = TRUE` to
            // `_IpHelp_ParseIpAddressString@16` (`_Dns_ReverseOrderOfIpArray@4`).
            pairs.reverse();
            per_adapter.push(pairs);
        }

        if next_adapter == 0 {
            break;
        }
        cur = next_adapter;
    }

    per_adapter
}

/// Flattens per-adapter `(ip, mask)` lists in XP SP3 `_Dns_GetIpAddresses@8`
/// two-pass order: primary (`index 0`) from each adapter first, then secondary
/// (`index 1..`) from each adapter, capped at `max_entries`.
fn flatten_address_info(
    per_adapter: &[Vec<DnsAddressInfo>],
    max_entries: usize,
) -> Vec<DnsAddressInfo> {
    let mut out = Vec::new();
    for adapter in per_adapter {
        if out.len() >= max_entries {
            return out;
        }
        if let Some(&first) = adapter.first() {
            out.push(first);
        }
    }
    for adapter in per_adapter {
        for &entry in adapter.iter().skip(1) {
            if out.len() >= max_entries {
                return out;
            }
            out.push(entry);
        }
    }
    out
}

unsafe fn query_local_address_info() -> Vec<DnsAddressInfo> {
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
            let per_adapter = extract_adapter_pairs(&buf);
            return flatten_address_info(&per_adapter, MAX_DNS_ADDRESS_INFO_ENTRIES);
        }
        if rc == ERROR_BUFFER_OVERFLOW && size > 0 && (size as usize) <= MAX_ADAPTERS_BUF_BYTES {
            buf.resize(size as usize, 0);
            continue;
        }
        return Vec::new();
    }

    Vec::new()
}

/// `DWORD WINAPI DnsGetIpAddressInfoList(PDNS_ADDRESS_INFO *ppAddressInfoList)`
///
/// Enumerates local IPv4 `(ipAddress, subnetMask)` pairs through the runtime's
/// `iphlpapi!GetAdaptersInfo`, allocates a flat DNS-heap array (freed via
/// `DnsFree(ptr, DNS_FREE_FLAT)`), writes the pointer to `*ppAddressInfoList`,
/// and returns the element count.
pub unsafe extern "win64" fn DnsGetIpAddressInfoList(pp_address_info_list: *mut LPVOID) -> DWORD {
    if pp_address_info_list.is_null()
        || inaccessible(
            pp_address_info_list as usize,
            std::mem::size_of::<LPVOID>(),
            true,
        )
        .is_some()
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }

    let saved_err = last_error();
    let entries = query_local_address_info();
    if entries.is_empty() {
        write_unaligned(pp_address_info_list, null_mut());
        set_last_error(saved_err);
        return 0;
    }

    let Some(byte_len) = entries.len().checked_mul(std::mem::size_of::<DnsAddressInfo>()) else {
        write_unaligned(pp_address_info_list, null_mut());
        set_last_error(saved_err);
        return 0;
    };

    let out = alloc_heap_zero(byte_len);
    if out.is_null() {
        write_unaligned(pp_address_info_list, null_mut());
        set_last_error(saved_err);
        return 0;
    }

    let dst = out.cast::<DnsAddressInfo>();
    for (i, &entry) in entries.iter().enumerate() {
        write_unaligned(dst.add(i), entry);
    }
    write_unaligned(pp_address_info_list, out.cast::<c_void>());
    set_last_error(saved_err);
    entries.len() as DWORD
}

#[cfg(test)]
mod tests {
    use super::super::{DnsFree, DNS_FREE_FLAT};
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    fn ip_nbo(a: u8, b: u8, c: u8, d: u8) -> DWORD {
        u32::from_ne_bytes([a, b, c, d])
    }

    fn write_cstr_field(dst: &mut [u8], s: &str) {
        let bytes = s.as_bytes();
        let n = bytes.len().min(dst.len().saturating_sub(1));
        dst[..n].copy_from_slice(&bytes[..n]);
        dst[n] = 0;
    }

    #[test]
    fn parse_ipv4_nbo_and_two_pass_ordering() {
        assert_eq!(parse_ipv4_nbo(b"10.20.30.40\0"), Some(ip_nbo(10, 20, 30, 40)));
        assert_eq!(parse_ipv4_nbo(b"0.0.0.0\0"), Some(0));
        assert_eq!(parse_ipv4_nbo(b"255.255.255.255\0"), Some(u32::MAX));
        assert_eq!(parse_ipv4_nbo(b"not-an-ip\0"), None);
        assert_eq!(parse_ipv4_nbo(b"\0"), None);

        // Two synthetic Win64 IP_ADAPTER_INFO records with multi-IP lists + filtered entries.
        let total = 2 * IP_ADAPTER_INFO_SIZE + 4 * IP_ADDR_STRING_SIZE;
        let mut buf = vec![0u8; total];
        let base = buf.as_ptr() as usize;

        let a0 = 0usize;
        let a1 = IP_ADAPTER_INFO_SIZE;
        let extra0 = 2 * IP_ADAPTER_INFO_SIZE;
        let extra1 = extra0 + IP_ADDR_STRING_SIZE;
        let extra2 = extra1 + IP_ADDR_STRING_SIZE;
        let extra3 = extra2 + IP_ADDR_STRING_SIZE;

        // Adapter 0 -> Adapter 1
        buf[a0..a0 + 8].copy_from_slice(&(base + a1).to_le_bytes());
        // Adapter 0 IP list: 0.0.0.0 (skipped) -> 10.0.0.1/255.255.255.0 -> 10.0.0.2/255.255.255.255
        let a0_ip = a0 + IP_ADAPTER_INFO_IP_ADDR_LIST_OFFSET;
        buf[a0_ip..a0_ip + 8].copy_from_slice(&(base + extra0).to_le_bytes());
        write_cstr_field(&mut buf[a0_ip + IP_ADDR_STRING_IP_OFFSET..a0_ip + IP_ADDR_STRING_IP_OFFSET + 16], "0.0.0.0");
        write_cstr_field(&mut buf[a0_ip + IP_ADDR_STRING_MASK_OFFSET..a0_ip + IP_ADDR_STRING_MASK_OFFSET + 16], "0.0.0.0");

        buf[extra0..extra0 + 8].copy_from_slice(&(base + extra1).to_le_bytes());
        write_cstr_field(&mut buf[extra0 + IP_ADDR_STRING_IP_OFFSET..extra0 + IP_ADDR_STRING_IP_OFFSET + 16], "10.0.0.1");
        write_cstr_field(&mut buf[extra0 + IP_ADDR_STRING_MASK_OFFSET..extra0 + IP_ADDR_STRING_MASK_OFFSET + 16], "255.255.255.0");

        write_cstr_field(&mut buf[extra1 + IP_ADDR_STRING_IP_OFFSET..extra1 + IP_ADDR_STRING_IP_OFFSET + 16], "10.0.0.2");
        write_cstr_field(&mut buf[extra1 + IP_ADDR_STRING_MASK_OFFSET..extra1 + IP_ADDR_STRING_MASK_OFFSET + 16], "255.255.255.255");

        // Adapter 1 IP list: 192.168.1.5/255.255.0.0 -> 255.255.255.255 (skipped) -> 192.168.1.6/255.255.255.0
        let a1_ip = a1 + IP_ADAPTER_INFO_IP_ADDR_LIST_OFFSET;
        buf[a1_ip..a1_ip + 8].copy_from_slice(&(base + extra2).to_le_bytes());
        write_cstr_field(&mut buf[a1_ip + IP_ADDR_STRING_IP_OFFSET..a1_ip + IP_ADDR_STRING_IP_OFFSET + 16], "192.168.1.5");
        write_cstr_field(&mut buf[a1_ip + IP_ADDR_STRING_MASK_OFFSET..a1_ip + IP_ADDR_STRING_MASK_OFFSET + 16], "255.255.0.0");

        buf[extra2..extra2 + 8].copy_from_slice(&(base + extra3).to_le_bytes());
        write_cstr_field(&mut buf[extra2 + IP_ADDR_STRING_IP_OFFSET..extra2 + IP_ADDR_STRING_IP_OFFSET + 16], "255.255.255.255");
        write_cstr_field(&mut buf[extra2 + IP_ADDR_STRING_MASK_OFFSET..extra2 + IP_ADDR_STRING_MASK_OFFSET + 16], "255.255.255.255");

        write_cstr_field(&mut buf[extra3 + IP_ADDR_STRING_IP_OFFSET..extra3 + IP_ADDR_STRING_IP_OFFSET + 16], "192.168.1.6");
        write_cstr_field(&mut buf[extra3 + IP_ADDR_STRING_MASK_OFFSET..extra3 + IP_ADDR_STRING_MASK_OFFSET + 16], "255.255.255.0");

        let per_adapter = unsafe { extract_adapter_pairs(&buf) };
        assert_eq!(per_adapter.len(), 2);
        // Reversed per adapter: adapter 0 = [10.0.0.2, 10.0.0.1], adapter 1 = [192.168.1.6, 192.168.1.5]
        let flat = flatten_address_info(&per_adapter, MAX_DNS_ADDRESS_INFO_ENTRIES);
        assert_eq!(
            flat,
            vec![
                DnsAddressInfo { ip_address: ip_nbo(10, 0, 0, 2), subnet_mask: ip_nbo(255, 255, 255, 255) },
                DnsAddressInfo { ip_address: ip_nbo(192, 168, 1, 6), subnet_mask: ip_nbo(255, 255, 255, 0) },
                DnsAddressInfo { ip_address: ip_nbo(10, 0, 0, 1), subnet_mask: ip_nbo(255, 255, 255, 0) },
                DnsAddressInfo { ip_address: ip_nbo(192, 168, 1, 5), subnet_mask: ip_nbo(255, 255, 0, 0) },
            ]
        );

        // Cap enforcement at max_entries.
        let capped = flatten_address_info(&per_adapter, 3);
        assert_eq!(capped.len(), 3);
        assert_eq!(capped[2].ip_address, ip_nbo(10, 0, 0, 1));
    }

    #[test]
    fn get_ip_address_info_list_matches_iphlpapi_and_guards_pointers() {
        unsafe {
            // Negative paths: NULL and unmapped pointers.
            set_last_error(0);
            assert_eq!(DnsGetIpAddressInfoList(null_mut()), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(DnsGetIpAddressInfoList(0x1000usize as *mut LPVOID), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Negative path: read-only output page must be rejected without writing.
            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let sentinel_ptr = 0xDEAD_BEEF_CAFE_BABEusize as LPVOID;
            write_unaligned(page.cast::<LPVOID>(), sentinel_ptr);
            let mut old_prot: u32 = 0;
            assert_ne!(VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), 0);
            set_last_error(0);
            assert_eq!(DnsGetIpAddressInfoList(page.cast::<LPVOID>()), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(read_unaligned(page.cast::<LPVOID>()), sentinel_ptr);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            // Positive path: aligned output pointer, LastError preserved, matches GetAdaptersInfo.
            let expected = query_local_address_info();
            let sentinel_err = 0x1357_2468u32;
            set_last_error(sentinel_err);
            let mut list_ptr: LPVOID = 0x5555_5555usize as LPVOID;
            let count = DnsGetIpAddressInfoList(&mut list_ptr);
            assert_eq!(last_error(), sentinel_err);
            assert_eq!(count as usize, expected.len());
            if count == 0 {
                assert!(list_ptr.is_null());
            } else {
                assert!(!list_ptr.is_null());
                let entries = list_ptr.cast::<DnsAddressInfo>();
                for (i, &exp) in expected.iter().enumerate() {
                    let got = read_unaligned(entries.add(i));
                    assert_eq!(got, exp);
                    assert_ne!(got.ip_address, 0);
                    assert_ne!(got.ip_address, u32::MAX);
                }
                DnsFree(list_ptr, DNS_FREE_FLAT);
            }

            // Positive path: 1-byte unaligned output slot.
            let mut raw = [0xCCu8; 16];
            set_last_error(sentinel_err);
            let unaligned_out = raw.as_mut_ptr().add(1).cast::<LPVOID>();
            let count2 = DnsGetIpAddressInfoList(unaligned_out);
            assert_eq!(last_error(), sentinel_err);
            assert_eq!(count2, count);
            assert_eq!(raw[0], 0xCC);
            assert_eq!(raw[9], 0xCC);
            let list_ptr2 = read_unaligned(unaligned_out);
            if count2 == 0 {
                assert!(list_ptr2.is_null());
            } else {
                assert!(!list_ptr2.is_null());
                let entries2 = list_ptr2.cast::<DnsAddressInfo>();
                for (i, &exp) in expected.iter().enumerate() {
                    assert_eq!(read_unaligned(entries2.add(i)), exp);
                }
                DnsFree(list_ptr2, DNS_FREE_FLAT);
            }
        }
    }
}
