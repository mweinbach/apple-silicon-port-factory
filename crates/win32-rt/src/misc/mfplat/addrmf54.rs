//! Retail x64 `mfplat.dll` guest-local sockaddr and adapter address helpers,
//! corroborated via read-only `llvm-objdump` against Microsoft x64 `mfplat.dll`
//! (`ImageBase 0x180000000`, Win10 RTM `ts=0x559f3bb6` and Win10/11 `ts=0xc5c4b3ab`).
//!
//! Exports implemented here:
//! - `MFCompareSockaddrAddresses` (`0x47ee0` / `0xc5800`)
//! - `MFGetSockaddrFromNumericName` (`0x48ab0` / `0xc6680`)
//! - `MFGetNumericNameFromSockaddr` (`0x487e0` / `0xc6320`)
//! - `MFSetSockaddrAny` (`0x48cf0` / `0xc6930`)
//! - `MFGetAdaptersAddresses` (`0x4ca40` / `0xcb160`, helper `0xcaf64`)
//! - `MFFreeAdaptersAddresses` (`0x4ca20` / `0xcb140`)
//!
//! All helpers operate strictly locally (no DNS queries, no sockets, no
//! outbound network traffic).

use std::collections::HashSet;
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::ptr::null_mut;
use std::str::FromStr;
use std::sync::{LazyLock, Mutex};

use crate::kernel32::memory::{
    inaccessible, read_terminated_text, GetProcessHeap, HeapAlloc, HeapFree,
};
use crate::misc::iphlpapi::GetAdaptersAddresses;
use crate::misc::mferror::MF_E_PLATFORM_NOT_INITIALIZED;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK};

use super::{startup_ref_count, STRSAFE_E_INSUFFICIENT_BUFFER};

const AF_UNSPEC: u32 = 0;
const AF_INET: u16 = 2;
const AF_ATM: u16 = 0x16;
const AF_INET6: u16 = 0x17;

const SOCKADDR_IN_ADDR_END: usize = 8;
const SOCKADDR_IN_SIZE: usize = 16;
const SOCKADDR_IN6_ADDR_END: usize = 24;
const SOCKADDR_IN6_SIZE: usize = 28;

const MIN_ADDRESS_CCH: u32 = 0x80; // 128 WCHARs (verified at 0x1800c6463 / 0x1800c6482)
const MIN_PORT_CCH: u32 = 0x14; // 20 WCHARs (verified at 0x1800c6474 / 0x1800c649e)
const MAX_NUMERIC_NAME_CHARS: usize = 256;

const ERROR_SUCCESS: u32 = 0;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const WSAEAFNOSUPPORT: u32 = 10047;
const WSAHOST_NOT_FOUND: u32 = 11001;

// GAA_FLAG_SKIP_ANYCAST (0x02) | GAA_FLAG_SKIP_MULTICAST (0x04) | GAA_FLAG_SKIP_DNS_SERVER (0x08)
// Verified at 0x1800cb05e (`lea edx, [r8 + 0xe]`).
const MF_GAA_FLAGS: u32 = 0x0000_000E;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
const MAX_ADAPTERS_RETRIES: usize = 4;
const MAX_ADAPTERS_BYTES: usize = 16 * 1024 * 1024;

static ADAPTER_ALLOCS: LazyLock<Mutex<HashSet<usize>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) <= 0 {
        code as HRESULT
    } else {
        ((code & 0xFFFF) | 0x8007_0000) as HRESULT
    }
}

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_none()
}

#[inline]
fn writable_bytes(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, true).is_none()
}

#[inline]
unsafe fn write_ascii_as_wide_z(dst: *mut u16, s: &str) -> u32 {
    for (idx, b) in s.bytes().enumerate() {
        dst.add(idx).write_unaligned(u16::from(b));
    }
    dst.add(s.len()).write_unaligned(0u16);
    (s.len() + 1) as u32
}

fn parse_ipv6_with_scope(text: &str) -> Option<(Ipv6Addr, u32)> {
    match text.split_once('%') {
        Some((ip_part, scope_part)) => {
            if scope_part.is_empty() || !scope_part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let ip = Ipv6Addr::from_str(ip_part).ok()?;
            let scope_id = scope_part.parse::<u32>().ok()?;
            Some((ip, scope_id))
        }
        None => Some((Ipv6Addr::from_str(text).ok()?, 0)),
    }
}

unsafe fn write_sockaddr_v4(dst: *mut u8, ip: Ipv4Addr) -> HRESULT {
    if !writable_bytes(dst, SOCKADDR_IN_SIZE) {
        return E_POINTER;
    }
    let mut raw = [0u8; SOCKADDR_IN_SIZE];
    raw[0..2].copy_from_slice(&AF_INET.to_le_bytes());
    raw[4..8].copy_from_slice(&ip.octets());
    std::ptr::copy_nonoverlapping(raw.as_ptr(), dst, SOCKADDR_IN_SIZE);
    S_OK
}

unsafe fn write_sockaddr_v6(dst: *mut u8, ip: Ipv6Addr, scope_id: u32) -> HRESULT {
    if !writable_bytes(dst, SOCKADDR_IN6_SIZE) {
        return E_POINTER;
    }
    let mut raw = [0u8; SOCKADDR_IN6_SIZE];
    raw[0..2].copy_from_slice(&AF_INET6.to_le_bytes());
    raw[8..24].copy_from_slice(&ip.octets());
    raw[24..28].copy_from_slice(&scope_id.to_le_bytes());
    std::ptr::copy_nonoverlapping(raw.as_ptr(), dst, SOCKADDR_IN6_SIZE);
    S_OK
}

/// Retail `mfplat.dll` `0x1800c5800` / `0x180047ee0`:
/// `HRESULT MFCompareSockaddrAddresses(const SOCKADDR *pAddr1, const SOCKADDR *pAddr2)`.
///
/// Requires `MFStartup`. Compares only the IP address bytes (`sin_addr` for
/// `AF_INET`, `sin6_addr` for `AF_INET6`), ignoring port, flow info, and scope
/// ID. Returns `S_OK` if equal, `S_FALSE` for mismatch, NULL, or unsupported
/// address families.
pub unsafe extern "win64" fn MFCompareSockaddrAddresses(
    addr1: *const u8,
    addr2: *const u8,
) -> HRESULT {
    if startup_ref_count() == 0 {
        return MF_E_PLATFORM_NOT_INITIALIZED;
    }
    if addr1.is_null() || addr2.is_null() {
        return S_FALSE;
    }
    if !readable(addr1, 2) || !readable(addr2, 2) {
        return E_POINTER;
    }
    let fam1 = addr1.cast::<u16>().read_unaligned();
    let fam2 = addr2.cast::<u16>().read_unaligned();
    if fam1 != fam2 {
        return S_FALSE;
    }
    match fam1 {
        AF_INET => {
            if !readable(addr1, SOCKADDR_IN_ADDR_END) || !readable(addr2, SOCKADDR_IN_ADDR_END) {
                return E_POINTER;
            }
            let ip1 = addr1.add(4).cast::<[u8; 4]>().read_unaligned();
            let ip2 = addr2.add(4).cast::<[u8; 4]>().read_unaligned();
            if ip1 == ip2 { S_OK } else { S_FALSE }
        }
        AF_INET6 => {
            if !readable(addr1, SOCKADDR_IN6_ADDR_END) || !readable(addr2, SOCKADDR_IN6_ADDR_END) {
                return E_POINTER;
            }
            let ip1 = addr1.add(8).cast::<[u8; 16]>().read_unaligned();
            let ip2 = addr2.add(8).cast::<[u8; 16]>().read_unaligned();
            if ip1 == ip2 { S_OK } else { S_FALSE }
        }
        _ => S_FALSE,
    }
}

/// Retail `mfplat.dll` `0x1800c6930` / `0x180048cf0`:
/// `HRESULT MFSetSockaddrAny(UINT32 uAddressFamily, SOCKADDR *pAddr)`.
///
/// Requires `MFStartup`. Initializes `pAddr` to the wildcard ("any") address:
/// - `AF_INET`: sets `sin_family = AF_INET`, `sin_port = 0`, `sin_addr = 0.0.0.0` (8 bytes).
/// - `AF_INET6`: zeroes all 28 bytes of `SOCKADDR_IN6` with `sin6_family = AF_INET6`.
/// - `AF_UNSPEC` or NULL `pAddr`: returns `E_INVALIDARG`.
/// - Other families: returns `HRESULT_FROM_WIN32(WSAEAFNOSUPPORT)`.
pub unsafe extern "win64" fn MFSetSockaddrAny(address_family: u32, addr: *mut u8) -> HRESULT {
    if startup_ref_count() == 0 {
        return MF_E_PLATFORM_NOT_INITIALIZED;
    }
    if addr.is_null() {
        return E_INVALIDARG;
    }
    if address_family == u32::from(AF_INET) {
        if !writable_bytes(addr, SOCKADDR_IN_ADDR_END) {
            return E_POINTER;
        }
        addr.cast::<u64>().write_unaligned(u64::from(AF_INET));
        return S_OK;
    }
    if address_family == u32::from(AF_INET6) {
        return write_sockaddr_v6(addr, Ipv6Addr::UNSPECIFIED, 0);
    }
    if address_family == AF_UNSPEC {
        return E_INVALIDARG;
    }
    hresult_from_win32(WSAEAFNOSUPPORT)
}

/// Retail `mfplat.dll` `0x1800c6680` / `0x180048ab0`:
/// `HRESULT MFGetSockaddrFromNumericName(UINT32 uAddressFamily, LPCWSTR pwszName, SOCKADDR *pAddr)`.
///
/// Requires `MFStartup`. Parses a numeric IPv4 or IPv6 literal (stripping
/// optional `[...]` brackets, matching `0x1800c679a`) strictly locally with
/// `AI_NUMERICHOST` semantics (no DNS resolution). Rejects `AF_ATM` (`0x16`)
/// and NULL pointers with `E_INVALIDARG`.
pub unsafe extern "win64" fn MFGetSockaddrFromNumericName(
    address_family: u32,
    name: *const u16,
    addr: *mut u8,
) -> HRESULT {
    if startup_ref_count() == 0 {
        return MF_E_PLATFORM_NOT_INITIALIZED;
    }
    if addr.is_null() || name.is_null() || address_family == u32::from(AF_ATM) {
        return E_INVALIDARG;
    }
    let raw = match read_terminated_text(name as usize, true, MAX_NUMERIC_NAME_CHARS) {
        Ok(text) => text,
        Err(ERROR_INSUFFICIENT_BUFFER) => return hresult_from_win32(WSAHOST_NOT_FOUND),
        Err(_) => return E_POINTER,
    };
    if address_family != AF_UNSPEC
        && address_family != u32::from(AF_INET)
        && address_family != u32::from(AF_INET6)
    {
        return hresult_from_win32(WSAEAFNOSUPPORT);
    }
    let candidate = if raw.len() >= 3 && raw.starts_with('[') && raw.ends_with(']') {
        &raw[1..raw.len() - 1]
    } else {
        raw.as_str()
    };
    if address_family == u32::from(AF_INET) {
        return match Ipv4Addr::from_str(candidate) {
            Ok(ip) => write_sockaddr_v4(addr, ip),
            Err(_) => hresult_from_win32(WSAHOST_NOT_FOUND),
        };
    }
    if address_family == u32::from(AF_INET6) {
        return match parse_ipv6_with_scope(candidate) {
            Some((ip, scope_id)) => write_sockaddr_v6(addr, ip, scope_id),
            None => hresult_from_win32(WSAHOST_NOT_FOUND),
        };
    }
    // AF_UNSPEC: try IPv4, then IPv6 (with optional numeric %scope_id).
    if let Ok(ip) = Ipv4Addr::from_str(candidate) {
        return write_sockaddr_v4(addr, ip);
    }
    if let Some((ip, scope_id)) = parse_ipv6_with_scope(candidate) {
        return write_sockaddr_v6(addr, ip, scope_id);
    }
    hresult_from_win32(WSAHOST_NOT_FOUND)
}

/// Retail `mfplat.dll` `0x1800c6320` / `0x1800487e0`:
/// `HRESULT MFGetNumericNameFromSockaddr(const SOCKADDR *pAddr, LPWSTR pwszAddress,
/// DWORD *pcchAddress, LPWSTR pwszPort, DWORD *pcchPort)`.
///
/// Requires `MFStartup`. Formats numeric IPv4/IPv6 host strings (and optional
/// decimal port strings) strictly locally with `NI_NUMERICHOST | NI_NUMERICSERV`
/// semantics. Supports size query (`pwszAddress == NULL` -> `*pcchAddress = 128`,
/// and `*pcchPort = 20` when `pwszPort == NULL && pcchPort != NULL`).
pub unsafe extern "win64" fn MFGetNumericNameFromSockaddr(
    addr: *const u8,
    address_buf: *mut u16,
    address_len: *mut u32,
    port_buf: *mut u16,
    port_len: *mut u32,
) -> HRESULT {
    if startup_ref_count() == 0 {
        return MF_E_PLATFORM_NOT_INITIALIZED;
    }
    if addr.is_null() || address_len.is_null() || (!port_buf.is_null() && port_len.is_null()) {
        return E_INVALIDARG;
    }
    if !writable(address_len) || (!port_len.is_null() && !writable(port_len)) {
        return E_POINTER;
    }
    if address_buf.is_null() {
        address_len.write_unaligned(MIN_ADDRESS_CCH);
        if port_buf.is_null() && !port_len.is_null() {
            port_len.write_unaligned(MIN_PORT_CCH);
        }
        return S_OK;
    }
    let addr_cap = address_len.read_unaligned();
    if addr_cap < MIN_ADDRESS_CCH {
        address_len.write_unaligned(MIN_ADDRESS_CCH);
        return STRSAFE_E_INSUFFICIENT_BUFFER;
    }
    if !port_len.is_null() {
        let port_cap = port_len.read_unaligned();
        if port_cap < MIN_PORT_CCH {
            port_len.write_unaligned(MIN_PORT_CCH);
            return STRSAFE_E_INSUFFICIENT_BUFFER;
        }
    }
    if !readable(addr, 2)
        || !writable_bytes(address_buf.cast::<u8>(), (MIN_ADDRESS_CCH as usize) * 2)
        || (!port_buf.is_null()
            && !writable_bytes(port_buf.cast::<u8>(), (MIN_PORT_CCH as usize) * 2))
    {
        return E_POINTER;
    }

    let fam = addr.cast::<u16>().read_unaligned();
    match fam {
        AF_INET => {
            if !readable(addr, SOCKADDR_IN_ADDR_END) {
                return E_POINTER;
            }
            let port = u16::from_be_bytes(addr.add(2).cast::<[u8; 2]>().read_unaligned());
            let ip = Ipv4Addr::from(addr.add(4).cast::<[u8; 4]>().read_unaligned());
            let host_str = ip.to_string();
            let written_host = write_ascii_as_wide_z(address_buf, &host_str);
            address_len.write_unaligned(written_host);
            if !port_buf.is_null() {
                let port_str = port.to_string();
                let written_port = write_ascii_as_wide_z(port_buf, &port_str);
                port_len.write_unaligned(written_port);
            }
            S_OK
        }
        AF_ATM => E_INVALIDARG,
        AF_INET6 => {
            if !readable(addr, SOCKADDR_IN6_SIZE) {
                return E_POINTER;
            }
            let port = u16::from_be_bytes(addr.add(2).cast::<[u8; 2]>().read_unaligned());
            let ip = Ipv6Addr::from(addr.add(8).cast::<[u8; 16]>().read_unaligned());
            let scope_id = u32::from_le_bytes(addr.add(24).cast::<[u8; 4]>().read_unaligned());
            let host_str = if scope_id != 0 {
                format!("{ip}%{scope_id}")
            } else {
                ip.to_string()
            };
            let written_host = write_ascii_as_wide_z(address_buf, &host_str);
            address_len.write_unaligned(written_host);
            if !port_buf.is_null() {
                let port_str = port.to_string();
                let written_port = write_ascii_as_wide_z(port_buf, &port_str);
                port_len.write_unaligned(written_port);
            }
            S_OK
        }
        _ => {
            address_buf.write_unaligned(0u16);
            if !port_buf.is_null() {
                port_buf.write_unaligned(0u16);
            }
            hresult_from_win32(WSAEAFNOSUPPORT)
        }
    }
}

/// Retail `mfplat.dll` `0x1800cb160` / `0x18004ca40` (helper `0x1800caf64`):
/// `HRESULT MFGetAdaptersAddresses(ULONG Family, PIP_ADAPTER_ADDRESSES *ppAddresses)`.
///
/// Does not require `MFStartup`. Delegates to local `iphlpapi::GetAdaptersAddresses`
/// with flags `0x0E` (`GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST |
/// GAA_FLAG_SKIP_DNS_SERVER`), allocating a caller-freed buffer released via
/// [`MFFreeAdaptersAddresses`].
pub unsafe extern "win64" fn MFGetAdaptersAddresses(
    family: u32,
    addresses: *mut *mut c_void,
) -> HRESULT {
    if addresses.is_null() {
        return E_INVALIDARG;
    }
    if !writable(addresses) {
        return E_POINTER;
    }
    addresses.write_unaligned(null_mut());

    let heap = GetProcessHeap();
    let mut size: u32 = 0;
    let mut buf: *mut c_void = null_mut();
    let mut status: u32 = ERROR_BUFFER_OVERFLOW;

    for _ in 0..MAX_ADAPTERS_RETRIES {
        status = GetAdaptersAddresses(family, MF_GAA_FLAGS, null_mut(), buf, &mut size);
        if status == ERROR_SUCCESS {
            addresses.write_unaligned(buf);
            if !buf.is_null() {
                ADAPTER_ALLOCS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(buf as usize);
            }
            return S_OK;
        }
        if status != ERROR_BUFFER_OVERFLOW && status != ERROR_INSUFFICIENT_BUFFER {
            break;
        }
        if !buf.is_null() {
            HeapFree(heap, 0, buf);
            buf = null_mut();
        }
        if size == 0 || (size as usize) > MAX_ADAPTERS_BYTES {
            break;
        }
        buf = HeapAlloc(heap, HEAP_ZERO_MEMORY, size as usize);
        if buf.is_null() {
            return E_OUTOFMEMORY;
        }
    }

    if !buf.is_null() {
        HeapFree(heap, 0, buf);
    }
    addresses.write_unaligned(null_mut());
    hresult_from_win32(status)
}

/// Retail `mfplat.dll` `0x1800cb140` / `0x18004ca20`:
/// `HRESULT MFFreeAdaptersAddresses(PIP_ADAPTER_ADDRESSES pAddresses)`.
///
/// Frees a buffer previously returned by [`MFGetAdaptersAddresses`]. `NULL` is
/// a safe no-op returning `S_OK`.
pub unsafe extern "win64" fn MFFreeAdaptersAddresses(addresses: *mut c_void) -> HRESULT {
    if addresses.is_null() {
        return S_OK;
    }
    let owned = ADAPTER_ALLOCS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(addresses as usize));
    if owned {
        HeapFree(GetProcessHeap(), 0, addresses);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::mfplat::{MFShutdown, MFStartup, MFSTARTUP_FULL, MF_VERSION};

    struct MfGuard;

    impl MfGuard {
        fn enter() -> Self {
            assert_eq!(unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }, S_OK);
            Self
        }
    }

    impl Drop for MfGuard {
        fn drop(&mut self) {
            assert_eq!(unsafe { MFShutdown() }, S_OK);
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn decode_wide_z(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    #[test]
    fn uninitialized_platform_guards_sockaddr_but_not_adapters() {
        if startup_ref_count() == 0 {
            let mut sa = [0u8; SOCKADDR_IN6_SIZE];
            let mut addr_buf = [0u16; MIN_ADDRESS_CCH as usize];
            let mut addr_len = MIN_ADDRESS_CCH;
            let name = wide_z("127.0.0.1");
            unsafe {
                assert_eq!(
                    MFCompareSockaddrAddresses(sa.as_ptr(), sa.as_ptr()),
                    MF_E_PLATFORM_NOT_INITIALIZED
                );
                assert_eq!(
                    MFSetSockaddrAny(u32::from(AF_INET), sa.as_mut_ptr()),
                    MF_E_PLATFORM_NOT_INITIALIZED
                );
                assert_eq!(
                    MFGetSockaddrFromNumericName(
                        u32::from(AF_INET),
                        name.as_ptr(),
                        sa.as_mut_ptr()
                    ),
                    MF_E_PLATFORM_NOT_INITIALIZED
                );
                assert_eq!(
                    MFGetNumericNameFromSockaddr(
                        sa.as_ptr(),
                        addr_buf.as_mut_ptr(),
                        &mut addr_len,
                        null_mut(),
                        null_mut()
                    ),
                    MF_E_PLATFORM_NOT_INITIALIZED
                );
            }
        }
        let mut list: *mut c_void = null_mut();
        unsafe {
            assert_eq!(MFGetAdaptersAddresses(AF_UNSPEC, &mut list), S_OK);
            assert!(!list.is_null());
            assert_eq!(MFFreeAdaptersAddresses(list), S_OK);
            assert_eq!(MFFreeAdaptersAddresses(null_mut()), S_OK);
        }
    }

    #[test]
    fn set_sockaddr_any_and_compare_addresses() {
        let _guard = MfGuard::enter();
        unsafe {
            let mut v4 = [0xAAu8; SOCKADDR_IN_SIZE];
            assert_eq!(MFSetSockaddrAny(u32::from(AF_INET), v4.as_mut_ptr()), S_OK);
            assert_eq!(u16::from_le_bytes([v4[0], v4[1]]), AF_INET);
            assert_eq!(&v4[2..8], &[0u8; 6]);
            // Retail writes 8 bytes for AF_INET; trailing sin_zero is untouched.
            assert_eq!(&v4[8..16], &[0xAAu8; 8]);

            let mut v6 = [0xBBu8; SOCKADDR_IN6_SIZE];
            assert_eq!(MFSetSockaddrAny(u32::from(AF_INET6), v6.as_mut_ptr()), S_OK);
            assert_eq!(u16::from_le_bytes([v6[0], v6[1]]), AF_INET6);
            assert_eq!(&v6[2..28], &[0u8; 26]);

            assert_eq!(MFSetSockaddrAny(AF_UNSPEC, v4.as_mut_ptr()), E_INVALIDARG);
            assert_eq!(MFSetSockaddrAny(u32::from(AF_INET), null_mut()), E_INVALIDARG);
            assert_eq!(
                MFSetSockaddrAny(99, v4.as_mut_ptr()),
                hresult_from_win32(WSAEAFNOSUPPORT)
            );

            // Compare ignores ports on IPv4 and ports/flowinfo/scope on IPv6.
            let mut a4 = [0u8; SOCKADDR_IN_SIZE];
            a4[0..2].copy_from_slice(&AF_INET.to_le_bytes());
            a4[2..4].copy_from_slice(&80u16.to_be_bytes());
            a4[4..8].copy_from_slice(&[127, 0, 0, 1]);
            let mut b4 = a4;
            b4[2..4].copy_from_slice(&443u16.to_be_bytes());
            assert_eq!(MFCompareSockaddrAddresses(a4.as_ptr(), b4.as_ptr()), S_OK);
            b4[7] = 2;
            assert_eq!(MFCompareSockaddrAddresses(a4.as_ptr(), b4.as_ptr()), S_FALSE);

            let mut a6 = [0u8; SOCKADDR_IN6_SIZE];
            a6[0..2].copy_from_slice(&AF_INET6.to_le_bytes());
            a6[2..4].copy_from_slice(&8080u16.to_be_bytes());
            a6[4..8].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            a6[8..24].copy_from_slice(&Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1).octets());
            a6[24..28].copy_from_slice(&5u32.to_le_bytes());
            let mut b6 = a6;
            b6[2..4].copy_from_slice(&9090u16.to_be_bytes());
            b6[4..8].copy_from_slice(&0u32.to_le_bytes());
            b6[24..28].copy_from_slice(&9u32.to_le_bytes());
            assert_eq!(MFCompareSockaddrAddresses(a6.as_ptr(), b6.as_ptr()), S_OK);
            b6[23] = 2;
            assert_eq!(MFCompareSockaddrAddresses(a6.as_ptr(), b6.as_ptr()), S_FALSE);
            assert_eq!(MFCompareSockaddrAddresses(a4.as_ptr(), a6.as_ptr()), S_FALSE);
            assert_eq!(
                MFCompareSockaddrAddresses(std::ptr::null(), a4.as_ptr()),
                S_FALSE
            );
            assert_eq!(
                MFCompareSockaddrAddresses(a4.as_ptr(), std::ptr::null()),
                S_FALSE
            );
        }
    }

    #[test]
    fn numeric_name_round_trip_and_validation() {
        let _guard = MfGuard::enter();
        unsafe {
            // Unaligned destination buffer at +1 byte offset.
            let mut raw_buf = [0u8; SOCKADDR_IN6_SIZE + 3];
            let sa_ptr = raw_buf.as_mut_ptr().add(1);

            let v4_name = wide_z("192.0.2.42");
            assert_eq!(
                MFGetSockaddrFromNumericName(u32::from(AF_INET), v4_name.as_ptr(), sa_ptr),
                S_OK
            );
            assert_eq!(sa_ptr.cast::<u16>().read_unaligned(), AF_INET);
            assert_eq!(
                sa_ptr.add(4).cast::<[u8; 4]>().read_unaligned(),
                [192, 0, 2, 42]
            );
            // Stamp port 8080 (network byte order) and format back.
            sa_ptr
                .add(2)
                .cast::<[u8; 2]>()
                .write_unaligned(8080u16.to_be_bytes());

            let mut host_len = 0u32;
            let mut port_len = 0u32;
            assert_eq!(
                MFGetNumericNameFromSockaddr(
                    sa_ptr,
                    null_mut(),
                    &mut host_len,
                    null_mut(),
                    &mut port_len
                ),
                S_OK
            );
            assert_eq!(host_len, MIN_ADDRESS_CCH);
            assert_eq!(port_len, MIN_PORT_CCH);

            let mut host_buf = [0u16; MIN_ADDRESS_CCH as usize];
            let mut port_buf = [0u16; MIN_PORT_CCH as usize];
            let mut small = 10u32;
            assert_eq!(
                MFGetNumericNameFromSockaddr(
                    sa_ptr,
                    host_buf.as_mut_ptr(),
                    &mut small,
                    port_buf.as_mut_ptr(),
                    &mut port_len
                ),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(small, MIN_ADDRESS_CCH);

            assert_eq!(
                MFGetNumericNameFromSockaddr(
                    sa_ptr,
                    host_buf.as_mut_ptr(),
                    &mut host_len,
                    port_buf.as_mut_ptr(),
                    &mut port_len
                ),
                S_OK
            );
            assert_eq!(decode_wide_z(&host_buf), "192.0.2.42");
            assert_eq!(host_len, 11);
            assert_eq!(decode_wide_z(&port_buf), "8080");
            assert_eq!(port_len, 5);

            // Bracketed IPv6 with numeric scope ID via AF_UNSPEC.
            let v6_name = wide_z("[fe80::1%5]");
            assert_eq!(
                MFGetSockaddrFromNumericName(AF_UNSPEC, v6_name.as_ptr(), sa_ptr),
                S_OK
            );
            assert_eq!(sa_ptr.cast::<u16>().read_unaligned(), AF_INET6);
            assert_eq!(sa_ptr.add(24).cast::<u32>().read_unaligned(), 5);
            host_len = MIN_ADDRESS_CCH;
            port_len = MIN_PORT_CCH;
            assert_eq!(
                MFGetNumericNameFromSockaddr(
                    sa_ptr,
                    host_buf.as_mut_ptr(),
                    &mut host_len,
                    port_buf.as_mut_ptr(),
                    &mut port_len
                ),
                S_OK
            );
            assert_eq!(decode_wide_z(&host_buf), "fe80::1%5");
            assert_eq!(host_len, 10);
            assert_eq!(decode_wide_z(&port_buf), "0");
            assert_eq!(port_len, 2);

            // Reject non-numeric hostnames and AF_ATM without networking.
            let host = wide_z("localhost");
            assert_eq!(
                MFGetSockaddrFromNumericName(AF_UNSPEC, host.as_ptr(), sa_ptr),
                hresult_from_win32(WSAHOST_NOT_FOUND)
            );
            assert_eq!(
                MFGetSockaddrFromNumericName(u32::from(AF_ATM), v4_name.as_ptr(), sa_ptr),
                E_INVALIDARG
            );
            assert_eq!(
                MFGetSockaddrFromNumericName(u32::from(AF_INET6), v4_name.as_ptr(), sa_ptr),
                hresult_from_win32(WSAHOST_NOT_FOUND)
            );
        }
    }

    #[test]
    fn adapters_addresses_enumerate_and_free() {
        let _guard = MfGuard::enter();
        unsafe {
            assert_eq!(MFGetAdaptersAddresses(AF_UNSPEC, null_mut()), E_INVALIDARG);

            let mut list: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(MFGetAdaptersAddresses(999, &mut list), E_INVALIDARG);
            assert!(list.is_null());

            assert_eq!(MFGetAdaptersAddresses(u32::from(AF_INET), &mut list), S_OK);
            assert!(!list.is_null());
            let base = list.cast::<u8>();
            let len = base.cast::<u32>().read_unaligned();
            assert!(len >= 0x100);
            // Flags 0x0E skip anycast (+0x20), multicast (+0x28), and DNS (+0x30).
            assert_eq!(base.add(0x20).cast::<usize>().read_unaligned(), 0);
            assert_eq!(base.add(0x28).cast::<usize>().read_unaligned(), 0);
            assert_eq!(base.add(0x30).cast::<usize>().read_unaligned(), 0);

            let unicast = base.add(0x18).cast::<*const u8>().read_unaligned();
            assert!(!unicast.is_null());
            let sa = unicast.add(0x10).cast::<*const u8>().read_unaligned();
            assert!(!sa.is_null());
            assert_eq!(sa.cast::<u16>().read_unaligned(), AF_INET);
            assert_eq!(MFCompareSockaddrAddresses(sa, sa), S_OK);

            assert_eq!(MFFreeAdaptersAddresses(list), S_OK);
            // Double-free of tracked pointer is a safe no-op.
            assert_eq!(MFFreeAdaptersAddresses(list), S_OK);
        }
    }
}
