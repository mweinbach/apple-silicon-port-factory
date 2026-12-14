//! Retail x64 `mfplat.dll` host-name resolution and loopback socket exports.
//!
//! Statically corroborated via read-only `llvm-objdump` and exact CodeView RSDS
//! PDB symbol mapping (`OMAP_FROM_SRC`) against two Microsoft x64 `mfplat.dll`
//! reference images (`ImageBase 0x180000000`):
//! - Windows 10 RTM (`10.0.10240.16384`, MSDL `559F3BB610c000`, SHA-256
//!   `5cf99258e449ed2ddc3df3c1cf802b645aac8a074cec440119054c2ff630e86b`; RSDS
//!   `MFPLAT.pdb` `149CB7B3339D4CACB118ACA870D09BE61`, SHA-256
//!   `aa2c2b2f68cc88b1fac60397b98dd7c8fe61a7f31c1ff781c1e4543fbb8ad19e`)
//! - Windows 10/11 (`ts=0xc5c4b3ab`, MSDL `C5C4B3AB206000`, SHA-256
//!   `afd12c9908cbc9166839f207c5a9027c67a0ace885e64574624483d19a4a0d7f`; RSDS
//!   `MFPLAT.pdb` `A91CDF0B5B2CEB7B964255A75908F3951`, SHA-256
//!   `0c307679bb5cc9fe1438b942215be2c2e3784bdf2a22e235cc6390e3aa0c9570`)
//!
//! Exports implemented here:
//! - `MFBeginGetHostByName` (ord `#23`, RVA `0x47cd0` / `0xc54d0`;
//!   `CDNSEntry::ResolveDNSName` `0x47a38` / `0xc51e8`,
//!   `CDNSEntry::SetAddrInfo` `0x47b8c` / `0xc5344`)
//! - `MFEndGetHostByName` (ord `#107`/`#131`, RVA `0x486c0` / `0xc6160`)
//! - `MFCreateSocket` (ord `#79`/`#100`, RVA `0x47f70` / `0xc5890`;
//!   `CSocketNT::CreateInstance` `0x4d2d4` / `0xcc24c`,
//!   `ISocket` 21-slot vtable `0x0be2d8` / `0x1b0fa8`)
//! - `MFCreateSocketListener` (ord `#80`/`#101`, RVA `0x4a960` / `0xc8d30`;
//!   `CSocketListener::CreateInstance` `0x4a0d8` / `0xc8088`,
//!   `ISocketListener` 8-slot vtable `0x0bb620` / `0x1b0b28`)
//! - `MFCreateUdpSockets` (ord `#91`/`#114`, RVA `0x48050` / `0xc5a90`;
//!   `CSocketPortRangeIterator::GetNext` `0x4798c`)
//!
//! Security boundary:
//! - `MFBeginGetHostByName` / `MFEndGetHostByName` resolve strictly guest-local
//!   names (`NULL`/empty, `localhost`, the guest's computer name, and numeric
//!   IPv4/IPv6 literals) with zero external DNS or network traffic.
//! - All socket creation, binding, connect, sendto, accept, and multicast
//!   operations are backed by `ws2_32` and strictly limited to loopback
//!   endpoints (`127.0.0.0/8`, `::1`, or IPv4-mapped loopback).

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr::null_mut;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable, ComObj, ComPtr,
    Guid, IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::kernel32::process::GetLastError;
use crate::kernel32::sysinfo::GetComputerNameExW;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mferror::MF_E_PLATFORM_NOT_INITIALIZED;
use crate::misc::rtworkq::{active_generation, mf_sockets_active};
use crate::misc::ws2_32::{self, WinPollFd};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};

use super::async_work::{
    async_extension, capture_io_result, create_async_result, invoke_at_priority, put_work_item,
    WorkerApartment,
};
use super::{
    E_HANDLE, IID_IMFAsyncCallback, MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MF_E_INVALIDREQUEST,
    MF_E_SHUTDOWN, STRSAFE_E_INSUFFICIENT_BUFFER,
};

// ============================================================================
// Constants & Verified Retail IIDs / Error Codes
// ============================================================================

/// `IID_IMFNetChannel` (`{a990f0fa-60bb-454b-a3bc-b4fb11054697}`), verified at
/// Win11 `mfplat.dll` RVA `0x1c61a0` in `CSocket::QueryInterface` (`0xcec40`).
const IID_IMF_NET_CHANNEL: Guid = guid("a990f0fa-60bb-454b-a3bc-b4fb11054697");

const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;
const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const IPPROTO_IP: i32 = 0;
const IPPROTO_TCP: i32 = 6;
const IPPROTO_UDP: i32 = 17;

const SOL_SOCKET: i32 = 0xFFFF;
const SO_REUSEADDR: i32 = 0x0004;
const SO_EXCLUSIVEADDRUSE: i32 = !SO_REUSEADDR; // -5
const SO_KEEPALIVE: i32 = 0x0008;
const SO_SNDBUF: i32 = 0x1001;
const SO_RCVBUF: i32 = 0x1002;
const SO_ERROR: i32 = 0x1007;
const SO_TYPE: i32 = 0x1008;
const SO_MAX_MSG_SIZE: i32 = 0x2003;
const TCP_NODELAY: i32 = 1;
const IP_TOS: i32 = 3;
const IP_MULTICAST_IF: i32 = 9;
const IP_MULTICAST_TTL: i32 = 10;
const IP_MULTICAST_LOOP: i32 = 11;
const IP_ADD_MEMBERSHIP: i32 = 12;
const IP_DROP_MEMBERSHIP: i32 = 13;

const FIONBIO: i32 = 0x8004_667Eu32 as i32;
const WSA_FLAG_OVERLAPPED: u32 = 0x0000_0001;
const INVALID_SOCKET: usize = usize::MAX;
const SOCKET_ERROR: i32 = -1;
const SD_BOTH: i32 = 2;

const WIN_POLLERR: i16 = 0x0001;
const WIN_POLLHUP: i16 = 0x0002;
const WIN_POLLNVAL: i16 = 0x0004;
const WIN_POLLWRNORM: i16 = 0x0010;
const WIN_POLLRDNORM: i16 = 0x0100;

const SOCKADDR_IN_SIZE: usize = 16;
const SOCKADDR_IN6_SIZE: usize = 28;
const SOCKADDR_STORAGE_SIZE: usize = 128;
const MFNETIOBUFFER_SIZE: usize = 16;
const PORT_RANGE_SIZE: usize = 8;

const MAX_HOST_NAME_CHARS: usize = 256;
const MAX_IO_BYTES: usize = 16 * 1024 * 1024;
const MAX_IO_BUFFERS: u32 = 4096;
const MAX_PORT_RANGES: u32 = 1024;
const MAX_UDP_PORT_ATTEMPTS: usize = 4096;
const MAX_PENDING_SOCKET_IOS: usize = 256;
const MAX_PENDING_IO_BYTES: usize = 64 * 1024 * 1024;
const MAX_UDP_RECV_ALLOC: usize = 65_536;
const POLL_SLICE_MS: i32 = 10;

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const WSA_OPERATION_ABORTED: u32 = 995;
const WSAEINTR: u32 = 10004;
const WSAEACCES: u32 = 10013;
const WSAEINVAL: u32 = 10022;
const WSAEWOULDBLOCK: u32 = 10035;
const WSAENOTSOCK: u32 = 10038;
const WSAEPROTONOSUPPORT: u32 = 10043;
const WSAEOPNOTSUPP: u32 = 10045;
const WSAEADDRINUSE: u32 = 10048;
const WSAENOTCONN: u32 = 10057;
const WSAHOST_NOT_FOUND: u32 = 11001;

/// `MF_E_NET_UDP_BLOCKED` / `NS_E_...` (`0xC00D4268`), verified in retail
/// `MFCreateUdpSockets` (`0x484eb`, `0x48509`, `0x485d3`).
const MF_E_NET_UDP_BLOCKED: HRESULT = 0xC00D_4268u32 as HRESULT;
/// `MF_E_NET_EOF` / peer graceful close (`0xC00D426A`), verified in retail
/// `CSocket::_EndReceive` (`0x50255` / `0xcef05`).
const MF_E_NET_EOF: HRESULT = 0xC00D_426Au32 as HRESULT;
/// NAT mapping failure code (`0xC00D2EF9`), verified in retail
/// `MFCreateUdpSockets` (`0x484e1`, `0x485a5`).
const MF_E_NET_NAT_FAILED: HRESULT = 0xC00D_2EF9u32 as HRESULT;

const HR_WSAEADDRINUSE: HRESULT = (0x8007_0000u32 | (WSAEADDRINUSE & 0xFFFF)) as HRESULT;

static NEXT_OBJECT_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_SOCKET_IOS: AtomicUsize = AtomicUsize::new(0);
static PENDING_SOCKET_IO_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Live registries for genuine `ComObj<MfSocket>` and `ComObj<MfSocketListener>`
/// instances, preventing forged `this` pointers, cross-type COM confusion,
/// and concurrent `Release` use-after-free.
static LIVE_SOCKETS: LazyLock<Mutex<HashMap<usize, Arc<SocketInner>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LIVE_LISTENERS: LazyLock<Mutex<HashMap<usize, Arc<ListenerInner>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// ============================================================================
// Platform Gate, Checked Guest Memory, Callback Validation & Sockaddr Helpers
// ============================================================================

#[inline]
fn ensure_socket_platform_started() -> Result<u64, HRESULT> {
    if !mf_sockets_active() {
        return Err(MF_E_PLATFORM_NOT_INITIALIZED);
    }
    active_generation().ok_or(MF_E_SHUTDOWN)
}

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) <= 0 {
        code as HRESULT
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

#[inline]
fn readable_bytes(ptr: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    let addr = ptr as usize;
    let len = std::mem::size_of::<T>();
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, true).is_none()
}

#[inline]
fn writable_bytes(ptr: *mut u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, true).is_none()
}

unsafe fn is_own_non_callback_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_SOCKETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&addr)
        || LIVE_LISTENERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&addr)
        || async_extension(obj).is_some()
    {
        return true;
    }
    if readable_bytes(obj.cast::<u8>(), std::mem::size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == socket_vtable().as_ptr() || vt == listener_vtable().as_ptr() {
            return true;
        }
    }
    false
}

unsafe fn validate_async_callback(callback: *mut c_void) -> Result<(), HRESULT> {
    if callback.is_null() {
        return Err(E_INVALIDARG);
    }
    // Validate AddRef (1), Release (2), GetParameters (3), and Invoke (4).
    for slot in [1usize, 2, 3, 4] {
        validated_com_method(callback, slot)?;
    }
    if is_own_non_callback_object(callback) {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

unsafe fn validate_optional_unknown(obj: *mut c_void) -> Result<(), HRESULT> {
    if obj.is_null() {
        return Ok(());
    }
    validated_com_method(obj, 1)?;
    validated_com_method(obj, 2)?;
    Ok(())
}

unsafe fn validate_nat_manager(nat_mgr: *mut c_void) -> Result<[usize; 3], HRESULT> {
    if nat_mgr.is_null() {
        return Err(E_INVALIDARG);
    }
    let is_enabled = validated_com_method(nat_mgr, 0)?;
    let create_mapping = validated_com_method(nat_mgr, 1)?;
    let delete_mapping = validated_com_method(nat_mgr, 2)?;
    if is_own_non_callback_object(nat_mgr) {
        return Err(E_INVALIDARG);
    }
    if readable_bytes(nat_mgr.cast::<u8>(), std::mem::size_of::<usize>())
        && nat_mgr.cast::<*const usize>().read_unaligned() == host_task_vtable().as_ptr()
    {
        return Err(E_INVALIDARG);
    }
    Ok([is_enabled, create_mapping, delete_mapping])
}

#[derive(Clone, Copy)]
struct ParsedSockaddr {
    family: u16,
    port: u16,
    ip: IpAddr,
    len: usize,
    raw: [u8; SOCKADDR_STORAGE_SIZE],
}

impl ParsedSockaddr {
    fn is_loopback(&self) -> bool {
        self.ip.to_canonical().is_loopback()
    }

    fn same_endpoint(&self, other: &Self) -> bool {
        self.family == other.family && self.ip == other.ip && self.port == other.port
    }
}

fn parse_sockaddr_storage(storage: &[u8; SOCKADDR_STORAGE_SIZE]) -> Result<ParsedSockaddr, HRESULT> {
    let family = u16::from_le_bytes([storage[0], storage[1]]);
    let mut raw = [0u8; SOCKADDR_STORAGE_SIZE];
    match family {
        AF_INET => {
            raw[..SOCKADDR_IN_SIZE].copy_from_slice(&storage[..SOCKADDR_IN_SIZE]);
            let port = u16::from_be_bytes([raw[2], raw[3]]);
            let ip = IpAddr::V4(Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7]));
            Ok(ParsedSockaddr {
                family,
                port,
                ip,
                len: SOCKADDR_IN_SIZE,
                raw,
            })
        }
        AF_INET6 => {
            raw[..SOCKADDR_IN6_SIZE].copy_from_slice(&storage[..SOCKADDR_IN6_SIZE]);
            let port = u16::from_be_bytes([raw[2], raw[3]]);
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&raw[8..24]);
            let ip = IpAddr::V6(Ipv6Addr::from(octets));
            Ok(ParsedSockaddr {
                family,
                port,
                ip,
                len: SOCKADDR_IN6_SIZE,
                raw,
            })
        }
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn read_sockaddr(ptr: *const u8) -> Result<ParsedSockaddr, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    if !readable_bytes(ptr, 2) {
        return Err(E_POINTER);
    }
    let family = ptr.cast::<u16>().read_unaligned();
    let mut storage = [0u8; SOCKADDR_STORAGE_SIZE];
    match family {
        AF_INET => {
            if !readable_bytes(ptr, SOCKADDR_IN_SIZE) {
                return Err(E_POINTER);
            }
            std::ptr::copy_nonoverlapping(ptr, storage.as_mut_ptr(), SOCKADDR_IN_SIZE);
            parse_sockaddr_storage(&storage)
        }
        AF_INET6 => {
            if !readable_bytes(ptr, SOCKADDR_IN6_SIZE) {
                return Err(E_POINTER);
            }
            std::ptr::copy_nonoverlapping(ptr, storage.as_mut_ptr(), SOCKADDR_IN6_SIZE);
            parse_sockaddr_storage(&storage)
        }
        _ => Err(E_INVALIDARG),
    }
}

fn make_sockaddr_v4(ip: Ipv4Addr, port: u16) -> [u8; SOCKADDR_STORAGE_SIZE] {
    let mut raw = [0u8; SOCKADDR_STORAGE_SIZE];
    raw[0..2].copy_from_slice(&AF_INET.to_le_bytes());
    raw[2..4].copy_from_slice(&port.to_be_bytes());
    raw[4..8].copy_from_slice(&ip.octets());
    raw
}

fn make_sockaddr_v6(ip: Ipv6Addr, port: u16, scope_id: u32) -> [u8; SOCKADDR_STORAGE_SIZE] {
    let mut raw = [0u8; SOCKADDR_STORAGE_SIZE];
    raw[0..2].copy_from_slice(&AF_INET6.to_le_bytes());
    raw[2..4].copy_from_slice(&port.to_be_bytes());
    raw[8..24].copy_from_slice(&ip.octets());
    raw[24..28].copy_from_slice(&scope_id.to_le_bytes());
    raw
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

/// Balanced `WSAStartup`/`WSACleanup` token owned by each live `ISocket` or
/// `ISocketListener` so `ws2_32` stays initialized while any MF socket exists
/// without leaking Winsock startup counts after cleanup.
struct WsaGuard;

impl WsaGuard {
    unsafe fn acquire() -> Result<Self, HRESULT> {
        let mut wsa_data = [0u8; 408];
        let rc = ws2_32::WSAStartup(0x0202, wsa_data.as_mut_ptr());
        if rc != 0 {
            return Err(hresult_from_win32(rc as u32));
        }
        Ok(Self)
    }
}

impl Drop for WsaGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ws2_32::WSACleanup();
        }
    }
}

/// Global concurrency and staged-buffer byte budget for in-flight async socket I/O.
struct PendingIoPermit {
    bytes: usize,
}

impl PendingIoPermit {
    fn acquire(bytes: usize) -> Result<Self, HRESULT> {
        if bytes > MAX_PENDING_IO_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        PENDING_SOCKET_IOS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                (cur < MAX_PENDING_SOCKET_IOS).then_some(cur + 1)
            })
            .map_err(|_| E_OUTOFMEMORY)?;
        if bytes > 0 {
            let reserved = PENDING_SOCKET_IO_BYTES.fetch_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |cur| cur.checked_add(bytes).filter(|&next| next <= MAX_PENDING_IO_BYTES),
            );
            if reserved.is_err() {
                PENDING_SOCKET_IOS.fetch_sub(1, Ordering::AcqRel);
                return Err(E_OUTOFMEMORY);
            }
        }
        Ok(Self { bytes })
    }
}

impl Drop for PendingIoPermit {
    fn drop(&mut self) {
        if self.bytes > 0 {
            PENDING_SOCKET_IO_BYTES.fetch_sub(self.bytes, Ordering::AcqRel);
        }
        PENDING_SOCKET_IOS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Worker-thread Winsock blocking hook that immediately cancels any unexpected
/// blocking wait inside `ws2_32` (for example if the guest switched the socket
/// to blocking mode via `ISocket::SetOptions(0x32, &1, 4)` or
/// `ioctlsocket(GetSocket(), FIONBIO, &0)`), returning control to our
/// cancellable `wait_socket_ready` loop.
unsafe extern "win64" fn cancel_unexpected_blocking_hook() -> BOOL {
    let _ = ws2_32::WSACancelBlockingCall();
    0
}

fn blocking_hook_va() -> usize {
    static HOOK: OnceLock<[usize; 1]> = OnceLock::new();
    HOOK.get_or_init(|| register_vtable([cancel_unexpected_blocking_hook as *const () as usize]))[0]
}

struct WorkerBlockingGuard(bool);

impl WorkerBlockingGuard {
    unsafe fn install() -> Self {
        let prev = ws2_32::WSASetBlockingHook(blocking_hook_va());
        Self(prev != 0)
    }
}

impl Drop for WorkerBlockingGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                let _ = ws2_32::WSAUnhookBlockingHook();
            }
        }
    }
}

fn spawn_socket_worker(body: impl FnOnce() + Send + 'static) -> Result<(), HRESULT> {
    let wrapped: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || {
        let _apartment = WorkerApartment::enter();
        body();
        0
    });
    crate::thread::spawn(wrapped, 256 * 1024, false, false)
        .map(|_| ())
        .map_err(|_| E_OUTOFMEMORY)
}

unsafe fn wsa_last_hr() -> HRESULT {
    let code = ws2_32::WSAGetLastError() as u32;
    if code == 0 {
        E_FAIL
    } else {
        hresult_from_win32(code)
    }
}

unsafe fn publish_and_invoke(
    result: *mut c_void,
    callback_addr: usize,
    status: HRESULT,
    bytes: u32,
    generation: u64,
) -> HRESULT {
    if active_generation() != Some(generation) {
        return MF_E_SHUTDOWN;
    }
    // Re-validate the guest callback vtable right before dispatch so a guest
    // that mutated its vtable after Begin* cannot redirect execution.
    if validate_async_callback(callback_addr as *mut c_void).is_err() {
        return E_POINTER;
    }
    // Update both hrStatusResult (+0x30) and dwBytesTransferred (+0x34)
    // atomically through AsyncResultObj's own header fields, scoped strictly
    // to the initiating MF platform generation.
    if let Some(pinned) = capture_io_result((result as usize).wrapping_add(8), status, bytes) {
        let hr = invoke_at_priority(pinned.as_ptr(), 0, Some(generation));
        drop(pinned);
        hr
    } else {
        E_INVALIDARG
    }
}

// ============================================================================
// MFBeginGetHostByName / MFEndGetHostByName (Guest-Local Async Resolution)
// ============================================================================

struct HostByNameOp {
    /// Immutable once resolved on the MF work-queue thread. The boxed slice of
    /// 128-byte `SOCKADDR_STORAGE` records lives inside `AsyncResultObj`'s
    /// private extension and is freed when `pResult->Release()` drops it.
    outcome: OnceLock<Result<Box<[[u8; SOCKADDR_STORAGE_SIZE]]>, HRESULT>>,
}

struct HostByNameTask {
    result: ComPtr,
    callback_addr: usize,
    hostname: String,
    generation: u64,
}

unsafe fn query_guest_computer_name(fmt: u32) -> Result<String, HRESULT> {
    let mut buf = [0u16; MAX_HOST_NAME_CHARS];
    let mut len = (buf.len() - 1) as u32;
    if GetComputerNameExW(fmt, buf.as_mut_ptr(), &mut len) == 0 {
        return Err(hresult_from_win32(GetLastError()));
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    Ok(String::from_utf16_lossy(slice))
}

unsafe fn is_guest_computer_name(candidate: &str) -> bool {
    // ComputerNameNetBIOS (0), ComputerNameDnsHostname (1), ComputerNameDnsFullyQualified (3)
    for fmt in [0u32, 1, 3] {
        if let Ok(local) = query_guest_computer_name(fmt) {
            if !local.is_empty() && candidate.eq_ignore_ascii_case(&local) {
                return true;
            }
        }
    }
    false
}

/// Strictly guest-local name resolution (zero external DNS or network I/O).
unsafe fn resolve_guest_local_host(hostname: &str) -> Result<Box<[[u8; SOCKADDR_STORAGE_SIZE]]>, HRESULT> {
    let trimmed = hostname.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed.eq_ignore_ascii_case("localhost.")
        || trimmed.eq_ignore_ascii_case("localhost.localdomain")
        || trimmed.eq_ignore_ascii_case("ip6-localhost")
        || trimmed.eq_ignore_ascii_case("ip6-loopback")
        || is_guest_computer_name(trimmed)
    {
        return Ok(vec![
            make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0),
            make_sockaddr_v6(Ipv6Addr::LOCALHOST, 0, 0),
        ]
        .into_boxed_slice());
    }

    // Numeric IPv4 literal (no brackets).
    if let Ok(ipv4) = Ipv4Addr::from_str(trimmed) {
        return Ok(vec![make_sockaddr_v4(ipv4, 0)].into_boxed_slice());
    }

    // Numeric IPv6 literal (with optional [...] brackets and %scope_id).
    let v6_candidate = if trimmed.len() >= 3 && trimmed.starts_with('[') && trimmed.ends_with(']') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    if let Some((ipv6, scope_id)) = parse_ipv6_with_scope(v6_candidate) {
        return Ok(vec![make_sockaddr_v6(ipv6, 0, scope_id)].into_boxed_slice());
    }

    Err(hresult_from_win32(WSAHOST_NOT_FOUND))
}

unsafe extern "win64" fn host_task_qi(
    this: *mut ComObj<HostByNameTask>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn host_task_get_params(
    _this: *mut ComObj<HostByNameTask>,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn host_task_invoke(
    this: *mut ComObj<HostByNameTask>,
    _work_result: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let task = ComObj::inner(this);
    if active_generation() != Some(task.generation) {
        return MF_E_SHUTDOWN;
    }
    let result = task.result.as_ptr();
    let Some(op) = async_extension(result).and_then(|e| e.get()?.downcast_ref::<HostByNameOp>())
    else {
        return E_INVALIDARG;
    };
    let resolved = resolve_guest_local_host(&task.hostname);
    let status = match &resolved {
        Ok(addrs) if !addrs.is_empty() => S_OK,
        Ok(_) => E_FAIL,
        Err(hr) => *hr,
    };
    let _ = op.outcome.set(resolved);
    publish_and_invoke(result, task.callback_addr, status, 0, task.generation)
}

fn host_task_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            host_task_qi as *const () as usize,
            com_add_ref::<HostByNameTask> as *const () as usize,
            com_release::<HostByNameTask> as *const () as usize,
            host_task_get_params as *const () as usize,
            host_task_invoke as *const () as usize,
        ])
    })
}

/// Retail `mfplat.dll` `0x180047cd0` / `0x1800c54d0`:
/// `HRESULT MFBeginGetHostByName(LPCWSTR pwszName, IMFAsyncCallback *pCallback,
/// IUnknown *pUnkState)`.
///
/// Requires `MFStartup`. Resolves guest-local host names asynchronously on
/// `MFASYNC_CALLBACK_QUEUE_MULTITHREADED` (`5`) and invokes `pCallback` with a
/// private `IMFAsyncResult` whose lifetime owns the resolved `SOCKADDR_STORAGE`
/// array returned by `MFEndGetHostByName`.
pub unsafe extern "win64" fn MFBeginGetHostByName(
    name: *const u16,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let generation = match ensure_socket_platform_started() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if let Err(hr) = validate_async_callback(callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(state) {
        return hr;
    }

    let hostname = if name.is_null() {
        match query_guest_computer_name(1 /* ComputerNameDnsHostname */) {
            Ok(local) => local,
            Err(hr) => return hr,
        }
    } else {
        match read_terminated_text(name as usize, true, MAX_HOST_NAME_CHARS) {
            Ok(text) => text,
            Err(ERROR_INSUFFICIENT_BUFFER) => return hresult_from_win32(WSAHOST_NOT_FOUND),
            Err(_) => return E_POINTER,
        }
    };

    let mut raw_result: *mut c_void = null_mut();
    let hr = create_async_result(null_mut(), callback, state, &mut raw_result);
    if hr < 0 {
        return hr;
    }
    let Some(result) = ComPtr::from_raw(raw_result) else {
        return E_FAIL;
    };
    let Some(ext) = async_extension(result.as_ptr()) else {
        return E_FAIL;
    };
    if ext
        .set(Box::new(HostByNameOp {
            outcome: OnceLock::new(),
        }))
        .is_err()
    {
        return E_FAIL;
    }

    let task = ComObj::new(
        host_task_vtable().as_ptr(),
        HostByNameTask {
            result,
            callback_addr: callback as usize,
            hostname,
            generation,
        },
    );
    let hr = put_work_item(
        MFASYNC_CALLBACK_QUEUE_MULTITHREADED,
        task.cast(),
        null_mut(),
    );
    ComObj::release(task);
    hr
}

/// Retail `mfplat.dll` `0x1800486c0` / `0x1800c6160`:
/// `HRESULT MFEndGetHostByName(IMFAsyncResult *pResult, SOCKADDR_STORAGE **ppAddrs,
/// DWORD *pcAddrs)`.
///
/// Requires `MFStartup` and a genuine `MFBeginGetHostByName` async result.
/// Returns a pointer to the `SOCKADDR_STORAGE` array owned by `pResult` (valid
/// until `pResult` is released).
pub unsafe extern "win64" fn MFEndGetHostByName(
    result: *mut c_void,
    out_addrs: *mut *mut c_void,
    out_count: *mut u32,
) -> HRESULT {
    if let Err(hr) = ensure_socket_platform_started() {
        return hr;
    }
    if result.is_null() || out_addrs.is_null() || out_count.is_null() {
        return E_INVALIDARG;
    }
    if !writable(out_addrs) || !writable(out_count) {
        return E_POINTER;
    }
    if spans_overlap(
        out_addrs as usize,
        std::mem::size_of::<*mut c_void>(),
        out_count as usize,
        std::mem::size_of::<u32>(),
    ) {
        return E_INVALIDARG;
    }
    out_addrs.write_unaligned(null_mut());
    out_count.write_unaligned(0);

    let Some(op) = async_extension(result).and_then(|e| e.get()?.downcast_ref::<HostByNameOp>())
    else {
        return E_INVALIDARG;
    };
    // Pin our genuine native AsyncResultObj across reads in case another
    // thread releases the guest's reference concurrently.
    let Some(_pin) = ComPtr::retain(result) else {
        return E_INVALIDARG;
    };
    let Some(outcome) = op.outcome.get() else {
        return MF_E_INVALIDREQUEST;
    };

    let result_status = com_call_slot(result, 4, 0, 0, 0);
    if result_status < 0 {
        return result_status;
    }
    match outcome {
        Ok(addrs) if !addrs.is_empty() => {
            out_addrs.write_unaligned(addrs.as_ptr() as *mut c_void);
            out_count.write_unaligned(addrs.len() as u32);
            S_OK
        }
        Ok(_) => E_FAIL,
        Err(hr) => *hr,
    }
}

// ============================================================================
// ISocket (CSocket / CSocketNT 21-slot COM vtable) & MFCreateSocket
// ============================================================================

#[derive(Copy, Clone, PartialEq, Eq)]
enum SocketOpKind {
    Connect,
    Send,
    MultipleSend,
    MultipleSendTo,
    Receive,
    ReceiveFrom,
}

enum SocketOpPhase {
    Pending,
    Ready { status: HRESULT, bytes: u32 },
    Consumed,
}

struct SocketOp {
    socket_id: u64,
    kind: SocketOpKind,
    callback_addr: usize,
    phase: Mutex<SocketOpPhase>,
}

struct SocketState {
    sock: usize,
    closed: bool,
    externally_closed: bool,
    active_ops: usize,
}

struct SocketInner {
    id: u64,
    protocol: i32,
    sock_type: i32,
    flags: u32,
    bound_local: ParsedSockaddr,
    closed: AtomicBool,
    state: Mutex<SocketState>,
    close_cv: Condvar,
    _wsa: WsaGuard,
}

struct SocketIoPin {
    inner: Arc<SocketInner>,
    sock: usize,
}

impl Drop for SocketIoPin {
    fn drop(&mut self) {
        let to_close = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_ops = st.active_ops.saturating_sub(1);
            if st.active_ops == 0 {
                self.inner.close_cv.notify_all();
                if st.closed && !st.externally_closed && st.sock != INVALID_SOCKET {
                    let s = st.sock;
                    st.sock = INVALID_SOCKET;
                    Some(s)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(sock) = to_close {
            unsafe {
                let _ = ws2_32::shutdown(sock, SD_BOTH);
                let _ = ws2_32::closesocket(sock);
            }
        }
    }
}

impl SocketInner {
    fn pin(self: &Arc<Self>) -> Result<SocketIoPin, HRESULT> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed || st.externally_closed || st.sock == INVALID_SOCKET {
            return Err(E_HANDLE);
        }
        st.active_ops += 1;
        Ok(SocketIoPin {
            inner: Arc::clone(self),
            sock: st.sock,
        })
    }

    fn pin_for_async(self: &Arc<Self>) -> Result<SocketIoPin, HRESULT> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.externally_closed || st.sock == INVALID_SOCKET {
            return Err(if st.closed && !st.externally_closed {
                hresult_from_win32(WSA_OPERATION_ABORTED)
            } else {
                E_HANDLE
            });
        }
        if st.closed {
            return Err(hresult_from_win32(WSA_OPERATION_ABORTED));
        }
        st.active_ops += 1;
        Ok(SocketIoPin {
            inner: Arc::clone(self),
            sock: st.sock,
        })
    }

    fn mark_externally_closed(&self) {
        self.closed.store(true, Ordering::Release);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        st.externally_closed = true;
        if st.active_ops == 0 {
            st.sock = INVALID_SOCKET;
        }
        self.close_cv.notify_all();
    }

    /// Verify that the underlying Winsock handle is still live (not closed by
    /// guest `closesocket`), has the expected socket type, remains bound to
    /// our immutable loopback endpoint (catching `DisconnectEx(TF_REUSE_SOCKET)`
    /// or rebind), and—if connected—targets only a loopback peer.
    unsafe fn verify_live_loopback(
        &self,
        sock: usize,
        check_peer_if_connected: bool,
    ) -> Result<ParsedSockaddr, HRESULT> {
        let mut ty = 0i32;
        let mut ty_len = 4i32;
        if ws2_32::getsockopt(
            sock,
            SOL_SOCKET,
            SO_TYPE,
            (&mut ty as *mut i32).cast::<u8>(),
            &mut ty_len,
        ) == SOCKET_ERROR
        {
            let err = ws2_32::WSAGetLastError() as u32;
            if err == WSAENOTSOCK {
                self.mark_externally_closed();
                return Err(E_HANDLE);
            }
            return Err(hresult_from_win32(err));
        }
        if ty != self.sock_type {
            return Err(E_HANDLE);
        }

        let local_storage = match query_bound_storage(sock, false) {
            Ok(s) => s,
            Err(hr) => {
                let err = ws2_32::WSAGetLastError() as u32;
                if err == WSAENOTSOCK {
                    self.mark_externally_closed();
                    return Err(E_HANDLE);
                }
                if err == WSAEINVAL {
                    return Err(E_HANDLE);
                }
                return Err(hr);
            }
        };
        let actual_local = parse_sockaddr_storage(&local_storage)?;
        if !actual_local.is_loopback() {
            return Err(hresult_from_win32(WSAEACCES));
        }
        if !actual_local.same_endpoint(&self.bound_local) {
            return Err(E_HANDLE);
        }

        if check_peer_if_connected {
            let mut peer_storage = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut peer_len = SOCKADDR_STORAGE_SIZE as i32;
            if ws2_32::getpeername(sock, peer_storage.as_mut_ptr(), &mut peer_len) == 0 {
                let peer = parse_sockaddr_storage(&peer_storage)?;
                if !peer.is_loopback() {
                    return Err(hresult_from_win32(WSAEACCES));
                }
            } else {
                let err = ws2_32::WSAGetLastError() as u32;
                if err == WSAENOTSOCK {
                    self.mark_externally_closed();
                    return Err(E_HANDLE);
                }
            }
        }

        Ok(actual_local)
    }

    fn close_now(&self) {
        self.closed.store(true, Ordering::Release);
        let shutdown_sock = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            if !st.externally_closed && st.sock != INVALID_SOCKET && st.active_ops > 0 {
                Some(st.sock)
            } else {
                None
            }
        };
        if let Some(sock) = shutdown_sock {
            unsafe {
                let _ = ws2_32::shutdown(sock, SD_BOTH);
            }
        }
        // Wait for any in-flight socket I/O pins (bounded by POLL_SLICE_MS;
        // pins are never held across guest callbacks) so closesocket never
        // races an active poll/recv/send or post-Close guest buffer write.
        let to_close = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while st.active_ops > 0 {
                st = self.close_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            let s = st.sock;
            st.sock = INVALID_SOCKET;
            if st.externally_closed || s == INVALID_SOCKET {
                None
            } else {
                Some(s)
            }
        };
        if let Some(sock) = to_close {
            unsafe {
                let _ = ws2_32::shutdown(sock, SD_BOTH);
                let _ = ws2_32::closesocket(sock);
            }
        }
    }
}

impl Drop for SocketInner {
    fn drop(&mut self) {
        self.close_now();
    }
}

struct MfSocket {
    _inner: Arc<SocketInner>,
}

fn lookup_live_socket(this: *mut ComObj<MfSocket>) -> Option<Arc<SocketInner>> {
    if this.is_null() || !this.is_aligned() {
        return None;
    }
    LIVE_SOCKETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(this as usize))
        .cloned()
}

unsafe fn query_bound_storage(sock: usize, peer: bool) -> Result<[u8; SOCKADDR_STORAGE_SIZE], HRESULT> {
    let mut storage = [0u8; SOCKADDR_STORAGE_SIZE];
    let mut len = SOCKADDR_STORAGE_SIZE as i32;
    let rc = if peer {
        ws2_32::getpeername(sock, storage.as_mut_ptr(), &mut len)
    } else {
        ws2_32::getsockname(sock, storage.as_mut_ptr(), &mut len)
    };
    if rc == SOCKET_ERROR {
        return Err(wsa_last_hr());
    }
    Ok(storage)
}

unsafe fn create_mf_socket_from_existing(
    sock: usize,
    protocol: i32,
    sock_type: i32,
    flags: u32,
    bound_local: ParsedSockaddr,
    wsa: WsaGuard,
) -> Result<*mut c_void, HRESULT> {
    let inner = Arc::new(SocketInner {
        id: NEXT_OBJECT_ID.fetch_add(1, Ordering::Relaxed),
        protocol,
        sock_type,
        flags,
        bound_local,
        closed: AtomicBool::new(false),
        state: Mutex::new(SocketState {
            sock,
            closed: false,
            externally_closed: false,
            active_ops: 0,
        }),
        close_cv: Condvar::new(),
        _wsa: wsa,
    });
    let obj = ComObj::new(
        socket_vtable().as_ptr(),
        MfSocket {
            _inner: Arc::clone(&inner),
        },
    );
    {
        let mut live = LIVE_SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
        if live.try_reserve(1).is_err() {
            drop(live);
            ComObj::release(obj);
            return Err(E_OUTOFMEMORY);
        }
        live.insert(obj as usize, inner);
    }
    Ok(obj.cast())
}

unsafe fn wait_socket_ready(
    sock: usize,
    events: i16,
    closed: &AtomicBool,
    generation: u64,
) -> Result<i16, HRESULT> {
    loop {
        if closed.load(Ordering::Acquire) {
            return Err(hresult_from_win32(WSA_OPERATION_ABORTED));
        }
        if active_generation() != Some(generation) {
            return Err(MF_E_SHUTDOWN);
        }
        let mut pfd = WinPollFd {
            fd: sock,
            events,
            revents: 0,
        };
        let rc = ws2_32::WSAPoll(&mut pfd, 1, POLL_SLICE_MS);
        if rc > 0 {
            if (pfd.revents & WIN_POLLNVAL) != 0 {
                return Err(if closed.load(Ordering::Acquire) {
                    hresult_from_win32(WSA_OPERATION_ABORTED)
                } else {
                    E_HANDLE
                });
            }
            return Ok(pfd.revents);
        }
        if rc == SOCKET_ERROR {
            if closed.load(Ordering::Acquire) {
                return Err(hresult_from_win32(WSA_OPERATION_ABORTED));
            }
            let err = ws2_32::WSAGetLastError() as u32;
            if err == WSAEINTR {
                continue;
            }
            if err == WSAENOTSOCK {
                return Err(E_HANDLE);
            }
            return Err(hresult_from_win32(err));
        }
    }
}

unsafe fn create_socket_op_result(
    socket_id: u64,
    kind: SocketOpKind,
    callback: *mut c_void,
    state: *mut c_void,
) -> Result<ComPtr, HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let hr = create_async_result(null_mut(), callback, state, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    let result = ComPtr::from_raw(raw).ok_or(E_FAIL)?;
    let ext = async_extension(result.as_ptr()).ok_or(E_FAIL)?;
    if ext
        .set(Box::new(SocketOp {
            socket_id,
            kind,
            callback_addr: callback as usize,
            phase: Mutex::new(SocketOpPhase::Pending),
        }))
        .is_err()
    {
        return Err(E_FAIL);
    }
    Ok(result)
}

unsafe fn finish_socket_op(result: &ComPtr, status: HRESULT, bytes: u32, generation: u64) {
    let callback_addr = if let Some(op) =
        async_extension(result.as_ptr()).and_then(|e| e.get()?.downcast_ref::<SocketOp>())
    {
        let mut phase = op.phase.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*phase, SocketOpPhase::Pending) {
            *phase = SocketOpPhase::Ready { status, bytes };
        }
        op.callback_addr
    } else {
        return;
    };
    let _ = publish_and_invoke(result.as_ptr(), callback_addr, status, bytes, generation);
}

unsafe fn take_socket_op(
    socket_id: u64,
    expected_kind: SocketOpKind,
    result: *mut c_void,
) -> Result<(HRESULT, u32), HRESULT> {
    if result.is_null() {
        return Err(E_INVALIDARG);
    }
    let Some(op) = async_extension(result).and_then(|e| e.get()?.downcast_ref::<SocketOp>()) else {
        return Err(E_INVALIDARG);
    };
    let Some(_pin) = ComPtr::retain(result) else {
        return Err(E_INVALIDARG);
    };
    if op.socket_id != socket_id || op.kind != expected_kind {
        return Err(E_INVALIDARG);
    }
    let mut phase = op.phase.lock().unwrap_or_else(|e| e.into_inner());
    match *phase {
        SocketOpPhase::Ready { status, bytes } => {
            *phase = SocketOpPhase::Consumed;
            Ok((status, bytes))
        }
        SocketOpPhase::Pending | SocketOpPhase::Consumed => Err(MF_E_INVALIDREQUEST),
    }
}

unsafe fn gather_io_buffers(
    buffers: *const u8,
    count: u32,
) -> Result<Vec<u8>, HRESULT> {
    if buffers.is_null() || count == 0 || count > MAX_IO_BUFFERS {
        return Err(E_INVALIDARG);
    }
    let table_bytes = (count as usize)
        .checked_mul(MFNETIOBUFFER_SIZE)
        .ok_or(E_INVALIDARG)?;
    if !readable_bytes(buffers, table_bytes) {
        return Err(E_POINTER);
    }
    let mut total = 0usize;
    let mut spans = Vec::with_capacity(count as usize);
    for idx in 0..(count as usize) {
        let entry = buffers.add(idx * MFNETIOBUFFER_SIZE);
        let data_ptr = entry.cast::<*const u8>().read_unaligned();
        let data_len = entry.add(8).cast::<u32>().read_unaligned() as usize;
        if data_len > 0 && data_ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        if !readable_bytes(data_ptr, data_len) {
            return Err(E_POINTER);
        }
        total = total.checked_add(data_len).ok_or(E_INVALIDARG)?;
        if total > MAX_IO_BYTES {
            return Err(E_INVALIDARG);
        }
        spans.push((data_ptr, data_len));
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(total).is_err() {
        return Err(E_OUTOFMEMORY);
    }
    for (data_ptr, data_len) in spans {
        if data_len > 0 {
            out.extend_from_slice(std::slice::from_raw_parts(data_ptr, data_len));
        }
    }
    Ok(out)
}

unsafe fn spawn_socket_send(
    inner: Arc<SocketInner>,
    kind: SocketOpKind,
    payload: Vec<u8>,
    remote: Option<ParsedSockaddr>,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(generation) = active_generation() else {
        return MF_E_SHUTDOWN;
    };
    {
        let pin = match inner.pin() {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if let Err(hr) = inner.verify_live_loopback(pin.sock, remote.is_none()) {
            return hr;
        }
    }
    if let Err(hr) = validate_async_callback(callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(state) {
        return hr;
    }
    let permit = match PendingIoPermit::acquire(payload.len()) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let result = match create_socket_op_result(inner.id, kind, callback, state) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if let Err(hr) = spawn_socket_worker(move || {
        let _permit = permit;
        let (status, bytes) = {
            let _blocking = WorkerBlockingGuard::install();
            run_socket_send(&inner, &payload, remote, generation)
        };
        drop(payload);
        finish_socket_op(&result, status, bytes, generation);
        drop(result);
        drop(inner);
    }) {
        return hr;
    }
    S_OK
}

unsafe fn run_socket_send(
    inner: &Arc<SocketInner>,
    payload: &[u8],
    remote: Option<ParsedSockaddr>,
    generation: u64,
) -> (HRESULT, u32) {
    let pin = match inner.pin_for_async() {
        Ok(p) => p,
        Err(hr) => return (hr, 0),
    };
    let sock = pin.sock;
    if let Err(hr) = inner.verify_live_loopback(sock, remote.is_none()) {
        return (hr, 0);
    }

    if let Some(dest) = remote {
        if !dest.is_loopback() {
            return (hresult_from_win32(WSAEACCES), 0);
        }
        // Datagram sendto (loopback-verified by caller and re-verified here).
        loop {
            if let Err(hr) = wait_socket_ready(sock, WIN_POLLWRNORM, &inner.closed, generation) {
                if hr == E_HANDLE && !inner.closed.load(Ordering::Acquire) {
                    inner.mark_externally_closed();
                }
                return (hr, 0);
            }
            if let Err(hr) = inner.verify_live_loopback(sock, false) {
                return (hr, 0);
            }
            let rc = ws2_32::sendto(
                sock,
                payload.as_ptr(),
                payload.len() as i32,
                0,
                dest.raw.as_ptr(),
                dest.len as i32,
            );
            if rc >= 0 {
                return (S_OK, rc as u32);
            }
            let err = ws2_32::WSAGetLastError() as u32;
            if err == WSAEWOULDBLOCK || err == WSAEINTR {
                continue;
            }
            if err == WSAENOTSOCK {
                inner.mark_externally_closed();
                return (E_HANDLE, 0);
            }
            if inner.closed.load(Ordering::Acquire) {
                return (hresult_from_win32(WSA_OPERATION_ABORTED), 0);
            }
            return (hresult_from_win32(err), 0);
        }
    }

    if payload.is_empty() {
        return (S_OK, 0);
    }

    let mut sent = 0usize;
    while sent < payload.len() {
        if let Err(hr) = wait_socket_ready(sock, WIN_POLLWRNORM, &inner.closed, generation) {
            if hr == E_HANDLE && !inner.closed.load(Ordering::Acquire) {
                inner.mark_externally_closed();
            }
            return (hr, sent as u32);
        }
        if let Err(hr) = inner.verify_live_loopback(sock, true) {
            return (hr, sent as u32);
        }
        let chunk = &payload[sent..];
        let rc = ws2_32::send(sock, chunk.as_ptr(), chunk.len() as i32, 0);
        if rc >= 0 {
            sent += rc as usize;
            if inner.protocol == IPPROTO_UDP || rc == 0 {
                break;
            }
            continue;
        }
        let err = ws2_32::WSAGetLastError() as u32;
        if err == WSAEWOULDBLOCK || err == WSAEINTR {
            continue;
        }
        if err == WSAENOTSOCK {
            inner.mark_externally_closed();
            return (E_HANDLE, sent as u32);
        }
        if inner.closed.load(Ordering::Acquire) {
            return (hresult_from_win32(WSA_OPERATION_ABORTED), sent as u32);
        }
        return (hresult_from_win32(err), sent as u32);
    }
    (S_OK, sent as u32)
}

unsafe fn spawn_socket_recv(
    inner: Arc<SocketInner>,
    kind: SocketOpKind,
    buf: *mut u8,
    cb_buf: u32,
    remote_out: *mut u8,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(generation) = active_generation() else {
        return MF_E_SHUTDOWN;
    };
    {
        let pin = match inner.pin() {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if let Err(hr) = inner.verify_live_loopback(pin.sock, remote_out.is_null()) {
            return hr;
        }
    }
    let len = cb_buf as usize;
    if buf.is_null() || len == 0 || len > MAX_IO_BYTES {
        return E_INVALIDARG;
    }
    if !writable_bytes(buf, len) {
        return E_POINTER;
    }
    if !remote_out.is_null() {
        if !writable_bytes(remote_out, SOCKADDR_STORAGE_SIZE) {
            return E_POINTER;
        }
        if spans_overlap(buf as usize, len, remote_out as usize, SOCKADDR_STORAGE_SIZE) {
            return E_INVALIDARG;
        }
    }
    if let Err(hr) = validate_async_callback(callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(state) {
        return hr;
    }
    let alloc_len = if inner.protocol == IPPROTO_UDP {
        len.min(MAX_UDP_RECV_ALLOC)
    } else {
        len
    };
    let permit = match PendingIoPermit::acquire(alloc_len) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let result = match create_socket_op_result(inner.id, kind, callback, state) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let buf_addr = buf as usize;
    let remote_addr = remote_out as usize;
    if let Err(hr) = spawn_socket_worker(move || {
        let _permit = permit;
        let (status, bytes) = {
            let _blocking = WorkerBlockingGuard::install();
            run_socket_recv(&inner, buf_addr, alloc_len, remote_addr, generation)
        };
        finish_socket_op(&result, status, bytes, generation);
        drop(result);
        drop(inner);
    }) {
        return hr;
    }
    S_OK
}

unsafe fn run_socket_recv(
    inner: &Arc<SocketInner>,
    buf_addr: usize,
    len: usize,
    remote_out_addr: usize,
    generation: u64,
) -> (HRESULT, u32) {
    let pin = match inner.pin_for_async() {
        Ok(p) => p,
        Err(hr) => return (hr, 0),
    };
    let sock = pin.sock;
    if let Err(hr) = inner.verify_live_loopback(sock, inner.protocol == IPPROTO_TCP || remote_out_addr == 0) {
        return (hr, 0);
    }
    let mut tmp = Vec::new();
    if tmp.try_reserve_exact(len).is_err() {
        return (E_OUTOFMEMORY, 0);
    }
    tmp.resize(len, 0u8);

    loop {
        if let Err(hr) = wait_socket_ready(sock, WIN_POLLRDNORM, &inner.closed, generation) {
            if hr == E_HANDLE && !inner.closed.load(Ordering::Acquire) {
                inner.mark_externally_closed();
            }
            return (hr, 0);
        }
        if let Err(hr) =
            inner.verify_live_loopback(sock, inner.protocol == IPPROTO_TCP || remote_out_addr == 0)
        {
            return (hr, 0);
        }
        let mut from_raw = [0u8; SOCKADDR_STORAGE_SIZE];
        let mut from_len = SOCKADDR_STORAGE_SIZE as i32;
        let rc = if remote_out_addr != 0 {
            ws2_32::recvfrom(
                sock,
                tmp.as_mut_ptr(),
                len as i32,
                0,
                from_raw.as_mut_ptr(),
                &mut from_len,
            )
        } else {
            ws2_32::recv(sock, tmp.as_mut_ptr(), len as i32, 0)
        };
        if rc >= 0 {
            if inner.closed.load(Ordering::Acquire) {
                return (hresult_from_win32(WSA_OPERATION_ABORTED), 0);
            }
            if active_generation() != Some(generation) {
                return (MF_E_SHUTDOWN, 0);
            }
            if remote_out_addr != 0 && from_len > 0 {
                match parse_sockaddr_storage(&from_raw) {
                    Ok(from) if from.is_loopback() => {}
                    _ => return (hresult_from_win32(WSAEACCES), 0),
                }
            }
            let n = (rc as usize).min(len);
            let dst = buf_addr as *mut u8;
            if n > 0 {
                if !writable_bytes(dst, n) {
                    return (E_POINTER, 0);
                }
                std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, n);
            }
            if remote_out_addr != 0 {
                let rdst = remote_out_addr as *mut u8;
                if !writable_bytes(rdst, SOCKADDR_STORAGE_SIZE) {
                    return (E_POINTER, 0);
                }
                std::ptr::copy_nonoverlapping(from_raw.as_ptr(), rdst, SOCKADDR_STORAGE_SIZE);
            }
            return (S_OK, n as u32);
        }
        let err = ws2_32::WSAGetLastError() as u32;
        if err == WSAEWOULDBLOCK || err == WSAEINTR {
            continue;
        }
        if err == WSAENOTSOCK {
            inner.mark_externally_closed();
            return (E_HANDLE, 0);
        }
        if inner.closed.load(Ordering::Acquire) {
            return (hresult_from_win32(WSA_OPERATION_ABORTED), 0);
        }
        return (hresult_from_win32(err), 0);
    }
}

unsafe extern "win64" fn sock_qi(
    this: *mut ComObj<MfSocket>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !writable(ppv) {
        return E_POINTER;
    }
    if riid.is_null() || !readable_bytes(riid.cast(), std::mem::size_of::<Guid>()) {
        ppv.write_unaligned(null_mut());
        return E_POINTER;
    }
    let target = riid.read_unaligned();
    ppv.write_unaligned(null_mut());
    if this.is_null() || !this.is_aligned() {
        return E_INVALIDARG;
    }
    let live = LIVE_SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains_key(&(this as usize)) {
        return E_INVALIDARG;
    }
    if target == IID_IUnknown || target == IID_IMF_NET_CHANNEL {
        if (*this)
            .refs
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
                if r > 0 {
                    r.checked_add(1)
                } else {
                    None
                }
            })
            .is_err()
        {
            return E_OUTOFMEMORY;
        }
        drop(live);
        ppv.write_unaligned(this.cast());
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn sock_add_ref(this: *mut ComObj<MfSocket>) -> u32 {
    if this.is_null() || !this.is_aligned() {
        return 0;
    }
    let live = LIVE_SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains_key(&(this as usize)) {
        return 0;
    }
    match (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
            if r > 0 {
                r.checked_add(1)
            } else {
                None
            }
        }) {
        Ok(prev) => prev + 1,
        Err(cur) => cur,
    }
}

unsafe extern "win64" fn sock_release(this: *mut ComObj<MfSocket>) -> u32 {
    if this.is_null() || !this.is_aligned() {
        return 0;
    }
    let removed = {
        let mut live = LIVE_SOCKETS.lock().unwrap_or_else(|e| e.into_inner());
        if !live.contains_key(&(this as usize)) {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            live.remove(&(this as usize))
        } else {
            return prev - 1;
        }
    };
    drop(Box::from_raw(this));
    drop(removed);
    0
}

unsafe extern "win64" fn sock_begin_send(
    this: *mut ComObj<MfSocket>,
    buf: *const u8,
    cb_buf: u32,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    let len = cb_buf as usize;
    if (len > 0 && buf.is_null()) || len > MAX_IO_BYTES {
        return E_INVALIDARG;
    }
    if !readable_bytes(buf, len) {
        return E_POINTER;
    }
    let mut payload = Vec::new();
    if payload.try_reserve_exact(len).is_err() {
        return E_OUTOFMEMORY;
    }
    if len > 0 {
        payload.extend_from_slice(std::slice::from_raw_parts(buf, len));
    }
    spawn_socket_send(inner, SocketOpKind::Send, payload, None, callback, state)
}

unsafe fn sock_end_send_kind(
    this: *mut ComObj<MfSocket>,
    kind: SocketOpKind,
    result: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    match take_socket_op(inner.id, kind, result) {
        Ok((status, _)) => status,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sock_end_send(
    this: *mut ComObj<MfSocket>,
    result: *mut c_void,
) -> HRESULT {
    sock_end_send_kind(this, SocketOpKind::Send, result)
}

unsafe extern "win64" fn sock_begin_multiple_send(
    this: *mut ComObj<MfSocket>,
    buffers: *const u8,
    count: u32,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    let payload = match gather_io_buffers(buffers, count) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    spawn_socket_send(
        inner,
        SocketOpKind::MultipleSend,
        payload,
        None,
        callback,
        state,
    )
}

unsafe extern "win64" fn sock_end_multiple_send(
    this: *mut ComObj<MfSocket>,
    result: *mut c_void,
) -> HRESULT {
    sock_end_send_kind(this, SocketOpKind::MultipleSend, result)
}

unsafe extern "win64" fn sock_begin_receive(
    this: *mut ComObj<MfSocket>,
    buf: *mut u8,
    cb_buf: u32,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    spawn_socket_recv(
        inner,
        SocketOpKind::Receive,
        buf,
        cb_buf,
        null_mut(),
        callback,
        state,
    )
}

unsafe fn sock_end_receive_kind(
    this: *mut ComObj<MfSocket>,
    kind: SocketOpKind,
    result: *mut c_void,
    out_bytes: *mut u32,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    if out_bytes.is_null() {
        return E_INVALIDARG;
    }
    if !writable(out_bytes) {
        return E_POINTER;
    }
    match take_socket_op(inner.id, kind, result) {
        Ok((status, bytes)) => {
            if status < 0 {
                status
            } else if inner.protocol == IPPROTO_TCP && bytes == 0 {
                MF_E_NET_EOF
            } else {
                out_bytes.write_unaligned(bytes);
                S_OK
            }
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sock_end_receive(
    this: *mut ComObj<MfSocket>,
    result: *mut c_void,
    out_bytes: *mut u32,
) -> HRESULT {
    sock_end_receive_kind(this, SocketOpKind::Receive, result, out_bytes)
}

unsafe extern "win64" fn sock_close(this: *mut ComObj<MfSocket>) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    inner.close_now();
    S_OK
}

unsafe extern "win64" fn sock_get_options(
    this: *mut ComObj<MfSocket>,
    option: u32,
    value: *mut u8,
    value_len: *mut u32,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    if value.is_null() || value_len.is_null() {
        return E_INVALIDARG;
    }
    if !writable(value_len) {
        return E_POINTER;
    }
    let cap = value_len.read_unaligned();

    match option {
        0 => {
            if cap < 4 {
                value_len.write_unaligned(4);
                return STRSAFE_E_INSUFFICIENT_BUFFER;
            }
            if !writable_bytes(value, 4) {
                return E_POINTER;
            }
            if spans_overlap(value as usize, 4, value_len as usize, 4) {
                return E_INVALIDARG;
            }
            let pin = match inner.pin() {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            if let Err(hr) = inner.verify_live_loopback(pin.sock, false) {
                return hr;
            }
            let is_tcp: u32 = u32::from(inner.protocol == IPPROTO_TCP);
            value.cast::<u32>().write_unaligned(is_tcp);
            value_len.write_unaligned(4);
            S_OK
        }
        1 | 0x34 | 0x36 => {
            if cap < 4 {
                value_len.write_unaligned(4);
                return STRSAFE_E_INSUFFICIENT_BUFFER;
            }
            if !writable_bytes(value, 4) {
                return E_POINTER;
            }
            if spans_overlap(value as usize, 4, value_len as usize, 4) {
                return E_INVALIDARG;
            }
            let pin = match inner.pin() {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            if let Err(hr) = inner.verify_live_loopback(pin.sock, false) {
                return hr;
            }
            let (level, optname) = match option {
                1 => (IPPROTO_IP, IP_TOS),
                0x34 => (SOL_SOCKET, SO_MAX_MSG_SIZE),
                _ => (SOL_SOCKET, SO_SNDBUF),
            };
            let mut opt_val = 0u32;
            let mut opt_len = 4i32;
            let rc = ws2_32::getsockopt(
                pin.sock,
                level,
                optname,
                (&mut opt_val as *mut u32).cast::<u8>(),
                &mut opt_len,
            );
            if rc == SOCKET_ERROR {
                return wsa_last_hr();
            }
            value.cast::<u32>().write_unaligned(opt_val);
            value_len.write_unaligned(4);
            S_OK
        }
        0x65 => {
            if cap < SOCKADDR_STORAGE_SIZE as u32 {
                value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
                return STRSAFE_E_INSUFFICIENT_BUFFER;
            }
            if !writable_bytes(value, SOCKADDR_STORAGE_SIZE) {
                return E_POINTER;
            }
            if spans_overlap(value as usize, SOCKADDR_STORAGE_SIZE, value_len as usize, 4) {
                return E_INVALIDARG;
            }
            let pin = match inner.pin() {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            let actual = match inner.verify_live_loopback(pin.sock, false) {
                Ok(a) => a,
                Err(hr) => return hr,
            };
            std::ptr::copy_nonoverlapping(actual.raw.as_ptr(), value, SOCKADDR_STORAGE_SIZE);
            value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
            S_OK
        }
        0x66 => {
            if cap < SOCKADDR_STORAGE_SIZE as u32 {
                value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
                return STRSAFE_E_INSUFFICIENT_BUFFER;
            }
            if !writable_bytes(value, SOCKADDR_STORAGE_SIZE) {
                return E_POINTER;
            }
            if spans_overlap(value as usize, SOCKADDR_STORAGE_SIZE, value_len as usize, 4) {
                return E_INVALIDARG;
            }
            let pin = match inner.pin() {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            if let Err(hr) = inner.verify_live_loopback(pin.sock, true) {
                return hr;
            }
            let storage = match query_bound_storage(pin.sock, true) {
                Ok(s) => s,
                Err(hr) => return hr,
            };
            let peer = match parse_sockaddr_storage(&storage) {
                Ok(p) if p.is_loopback() => p,
                _ => return hresult_from_win32(WSAEACCES),
            };
            std::ptr::copy_nonoverlapping(peer.raw.as_ptr(), value, SOCKADDR_STORAGE_SIZE);
            value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
            S_OK
        }
        _ => hresult_from_win32(ERROR_NOT_SUPPORTED),
    }
}

unsafe extern "win64" fn sock_set_options(
    this: *mut ComObj<MfSocket>,
    option: u32,
    value: *const u8,
    value_len: u32,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    if value.is_null() {
        return E_INVALIDARG;
    }
    let pin = match inner.pin() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if let Err(hr) = inner.verify_live_loopback(pin.sock, false) {
        return hr;
    }
    let sock = pin.sock;

    if option < 0x64 {
        if value_len != 4 {
            return E_INVALIDARG;
        }
        if !readable_bytes(value, 4) {
            return E_POINTER;
        }
        let v = value.cast::<u32>().read_unaligned();
        match option {
            1 => {
                let rc = ws2_32::setsockopt(
                    sock,
                    IPPROTO_IP,
                    IP_TOS,
                    (&v as *const u32).cast::<u8>(),
                    4,
                );
                if rc == SOCKET_ERROR {
                    return wsa_last_hr();
                }
                S_OK
            }
            0x32 => {
                // Retail CSocket::SetOptions(0x32) (0ae0bf): FIONBIO = (val == 0 ? 1 : 0).
                // Async worker threads install WorkerBlockingGuard so switching to
                // blocking mode here can never hang pending MF socket I/O.
                let mut nb = u32::from(v == 0);
                if ws2_32::ioctlsocket(sock, FIONBIO, &mut nb) == SOCKET_ERROR {
                    return wsa_last_hr();
                }
                S_OK
            }
            0x33 => {
                let rc = ws2_32::setsockopt(
                    sock,
                    SOL_SOCKET,
                    SO_RCVBUF,
                    (&v as *const u32).cast::<u8>(),
                    4,
                );
                if rc == SOCKET_ERROR {
                    return wsa_last_hr();
                }
                S_OK
            }
            0x34 => hresult_from_win32(ERROR_NOT_SUPPORTED),
            0x35 => {
                let rc = ws2_32::setsockopt(
                    sock,
                    IPPROTO_TCP,
                    TCP_NODELAY,
                    (&v as *const u32).cast::<u8>(),
                    4,
                );
                if rc == SOCKET_ERROR {
                    return wsa_last_hr();
                }
                S_OK
            }
            0x36 => {
                let rc = ws2_32::setsockopt(
                    sock,
                    SOL_SOCKET,
                    SO_SNDBUF,
                    (&v as *const u32).cast::<u8>(),
                    4,
                );
                if rc == SOCKET_ERROR {
                    return wsa_last_hr();
                }
                S_OK
            }
            _ => E_INVALIDARG,
        }
    } else if option == 0x64 {
        if value_len != 8 {
            return E_INVALIDARG;
        }
        if !readable_bytes(value, 8) {
            return E_POINTER;
        }
        let onoff = u32::from(value.cast::<u32>().read_unaligned() != 0);
        let rc = ws2_32::setsockopt(
            sock,
            SOL_SOCKET,
            SO_KEEPALIVE,
            (&onoff as *const u32).cast::<u8>(),
            4,
        );
        if rc == SOCKET_ERROR {
            return wsa_last_hr();
        }
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn sock_begin_connect(
    this: *mut ComObj<MfSocket>,
    remote_addr: *const u8,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    let Some(generation) = active_generation() else {
        return MF_E_SHUTDOWN;
    };
    {
        let pin = match inner.pin() {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if let Err(hr) = inner.verify_live_loopback(pin.sock, false) {
            return hr;
        }
    }
    let remote = match read_sockaddr(remote_addr) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if !remote.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }
    if let Err(hr) = validate_async_callback(callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(state) {
        return hr;
    }
    let permit = match PendingIoPermit::acquire(0) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let result = match create_socket_op_result(inner.id, SocketOpKind::Connect, callback, state) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if let Err(hr) = spawn_socket_worker(move || {
        let _permit = permit;
        let status = {
            let _blocking = WorkerBlockingGuard::install();
            run_socket_connect(&inner, remote, generation)
        };
        finish_socket_op(&result, status, 0, generation);
        drop(result);
        drop(inner);
    }) {
        return hr;
    }
    S_OK
}

unsafe fn run_socket_connect(
    inner: &Arc<SocketInner>,
    remote: ParsedSockaddr,
    generation: u64,
) -> HRESULT {
    let pin = match inner.pin_for_async() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let sock = pin.sock;
    if let Err(hr) = inner.verify_live_loopback(sock, false) {
        return hr;
    }
    if !remote.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }
    // Retail CSocketNT::BeginConnect (04d1a6): UDP receive-only flag (0x8)
    // completes without connecting the socket.
    if inner.protocol == IPPROTO_UDP && (inner.flags & 0x8) != 0 {
        return S_OK;
    }
    let rc = ws2_32::connect(sock, remote.raw.as_ptr(), remote.len as i32);
    if rc == 0 {
        return inner.verify_live_loopback(sock, true).map(|_| S_OK).unwrap_or_else(|hr| hr);
    }
    let err = ws2_32::WSAGetLastError() as u32;
    if err == WSAENOTSOCK {
        inner.mark_externally_closed();
        return E_HANDLE;
    }
    if err != WSAEWOULDBLOCK && err != WSAEINTR {
        if inner.closed.load(Ordering::Acquire) {
            return hresult_from_win32(WSA_OPERATION_ABORTED);
        }
        return hresult_from_win32(err);
    }
    match wait_socket_ready(sock, WIN_POLLWRNORM, &inner.closed, generation) {
        Ok(revents) => {
            let mut so_err = 0i32;
            let mut so_len = 4i32;
            let grc = ws2_32::getsockopt(
                sock,
                SOL_SOCKET,
                SO_ERROR,
                (&mut so_err as *mut i32).cast::<u8>(),
                &mut so_len,
            );
            if grc == SOCKET_ERROR {
                let gerr = ws2_32::WSAGetLastError() as u32;
                if gerr == WSAENOTSOCK {
                    inner.mark_externally_closed();
                    return E_HANDLE;
                }
                return hresult_from_win32(gerr);
            }
            if so_err != 0 {
                return hresult_from_win32(so_err as u32);
            }
            if (revents & (WIN_POLLERR | WIN_POLLHUP)) != 0 && (revents & WIN_POLLWRNORM) == 0 {
                return hresult_from_win32(WSAENOTCONN);
            }
            inner.verify_live_loopback(sock, true).map(|_| S_OK).unwrap_or_else(|hr| hr)
        }
        Err(hr) => {
            if hr == E_HANDLE && !inner.closed.load(Ordering::Acquire) {
                inner.mark_externally_closed();
            }
            hr
        }
    }
}

unsafe extern "win64" fn sock_end_connect(
    this: *mut ComObj<MfSocket>,
    result: *mut c_void,
) -> HRESULT {
    sock_end_send_kind(this, SocketOpKind::Connect, result)
}

unsafe extern "win64" fn sock_join(
    this: *mut ComObj<MfSocket>,
    group_addr: *const u8,
    source_addr: *const u8,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    let pin = match inner.pin() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let local = match inner.verify_live_loopback(pin.sock, false) {
        Ok(a) => a,
        Err(hr) => return hr,
    };
    let sock = pin.sock;
    let group = match read_sockaddr(group_addr) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !source_addr.is_null() {
        if let Err(hr) = read_sockaddr(source_addr) {
            return hr;
        }
        return hresult_from_win32(WSAEOPNOTSUPP);
    }
    if inner.protocol != IPPROTO_UDP {
        return hresult_from_win32(WSAEOPNOTSUPP);
    }
    let (IpAddr::V4(group_v4), IpAddr::V4(local_v4)) = (group.ip, local.ip) else {
        return hresult_from_win32(WSAEOPNOTSUPP);
    };
    if !group_v4.is_multicast() {
        return hresult_from_win32(WSAEINVAL);
    }
    if !local_v4.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }
    // Restrict multicast strictly to host-local loopback (`lo0`, TTL=0, loop=1).
    let lo = local_v4.octets();
    if ws2_32::setsockopt(sock, IPPROTO_IP, IP_MULTICAST_IF, lo.as_ptr(), 4) == SOCKET_ERROR {
        return wsa_last_hr();
    }
    let ttl_zero = 0u32;
    if ws2_32::setsockopt(
        sock,
        IPPROTO_IP,
        IP_MULTICAST_TTL,
        (&ttl_zero as *const u32).cast::<u8>(),
        4,
    ) == SOCKET_ERROR
    {
        return wsa_last_hr();
    }
    let loop_en = 1u32;
    if ws2_32::setsockopt(
        sock,
        IPPROTO_IP,
        IP_MULTICAST_LOOP,
        (&loop_en as *const u32).cast::<u8>(),
        4,
    ) == SOCKET_ERROR
    {
        return wsa_last_hr();
    }
    let mut mreq = [0u8; 8];
    mreq[0..4].copy_from_slice(&group_v4.octets());
    mreq[4..8].copy_from_slice(&lo);
    let rc = ws2_32::setsockopt(sock, IPPROTO_IP, IP_ADD_MEMBERSHIP, mreq.as_ptr(), 8);
    if rc == SOCKET_ERROR {
        return wsa_last_hr();
    }
    S_OK
}

unsafe extern "win64" fn sock_leave(
    this: *mut ComObj<MfSocket>,
    group_addr: *const u8,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    let pin = match inner.pin() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let local = match inner.verify_live_loopback(pin.sock, false) {
        Ok(a) => a,
        Err(hr) => return hr,
    };
    let sock = pin.sock;
    let group = match read_sockaddr(group_addr) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if inner.protocol != IPPROTO_UDP {
        return hresult_from_win32(WSAEOPNOTSUPP);
    }
    let (IpAddr::V4(group_v4), IpAddr::V4(local_v4)) = (group.ip, local.ip) else {
        return hresult_from_win32(WSAEOPNOTSUPP);
    };
    if !group_v4.is_multicast() {
        return hresult_from_win32(WSAEINVAL);
    }
    if !local_v4.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }
    let mut mreq = [0u8; 8];
    mreq[0..4].copy_from_slice(&group_v4.octets());
    mreq[4..8].copy_from_slice(&local_v4.octets());
    let rc = ws2_32::setsockopt(sock, IPPROTO_IP, IP_DROP_MEMBERSHIP, mreq.as_ptr(), 8);
    if rc == SOCKET_ERROR {
        return wsa_last_hr();
    }
    S_OK
}

unsafe extern "win64" fn sock_begin_multiple_send_to(
    this: *mut ComObj<MfSocket>,
    buffers: *const u8,
    count: u32,
    remote_addr: *const u8,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    let remote = match read_sockaddr(remote_addr) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if !remote.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }
    let payload = match gather_io_buffers(buffers, count) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    spawn_socket_send(
        inner,
        SocketOpKind::MultipleSendTo,
        payload,
        Some(remote),
        callback,
        state,
    )
}

unsafe extern "win64" fn sock_end_multiple_send_to(
    this: *mut ComObj<MfSocket>,
    result: *mut c_void,
) -> HRESULT {
    sock_end_send_kind(this, SocketOpKind::MultipleSendTo, result)
}

unsafe extern "win64" fn sock_begin_receive_from(
    this: *mut ComObj<MfSocket>,
    buf: *mut u8,
    cb_buf: u32,
    remote_addr: *mut u8,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_socket(this) else {
        return E_INVALIDARG;
    };
    spawn_socket_recv(
        inner,
        SocketOpKind::ReceiveFrom,
        buf,
        cb_buf,
        remote_addr,
        callback,
        state,
    )
}

unsafe extern "win64" fn sock_end_receive_from(
    this: *mut ComObj<MfSocket>,
    result: *mut c_void,
    out_bytes: *mut u32,
) -> HRESULT {
    sock_end_receive_kind(this, SocketOpKind::ReceiveFrom, result, out_bytes)
}

unsafe extern "win64" fn sock_get_socket(this: *mut ComObj<MfSocket>) -> usize {
    let Some(inner) = lookup_live_socket(this) else {
        return INVALID_SOCKET;
    };
    let Ok(pin) = inner.pin() else {
        return INVALID_SOCKET;
    };
    if inner.verify_live_loopback(pin.sock, false).is_err() {
        return INVALID_SOCKET;
    }
    pin.sock
}

fn socket_vtable() -> &'static [usize; 21] {
    static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            sock_qi as *const () as usize,                      // [0] QueryInterface
            sock_add_ref as *const () as usize,                 // [1] AddRef
            sock_release as *const () as usize,                 // [2] Release
            sock_begin_send as *const () as usize,              // [3] BeginSend
            sock_end_send as *const () as usize,                // [4] EndSend
            sock_begin_multiple_send as *const () as usize,     // [5] BeginMultipleSend
            sock_end_multiple_send as *const () as usize,       // [6] EndMultipleSend
            sock_begin_receive as *const () as usize,           // [7] BeginReceive
            sock_end_receive as *const () as usize,             // [8] EndReceive
            sock_close as *const () as usize,                   // [9] Close
            sock_get_options as *const () as usize,             // [10] GetOptions
            sock_set_options as *const () as usize,             // [11] SetOptions
            sock_begin_connect as *const () as usize,           // [12] BeginConnect
            sock_end_connect as *const () as usize,             // [13] EndConnect
            sock_join as *const () as usize,                    // [14] Join
            sock_leave as *const () as usize,                   // [15] Leave
            sock_begin_multiple_send_to as *const () as usize,  // [16] BeginMultipleSendTo
            sock_end_multiple_send_to as *const () as usize,    // [17] EndMultipleSendTo
            sock_begin_receive_from as *const () as usize,      // [18] BeginReceiveFrom
            sock_end_receive_from as *const () as usize,        // [19] EndReceiveFrom
            sock_get_socket as *const () as usize,              // [20] GetSocket
        ])
    })
}

/// Retail `mfplat.dll` `0x180047f70` / `0x1800c5890`:
/// `HRESULT MFCreateSocket(int protocol, const SOCKADDR_STORAGE *pLocalAddr,
/// DWORD dwFlags, ISocket **ppSocket)`.
///
/// Requires `MFStartup`. Creates a real loopback-bound TCP or UDP `ws2_32`
/// socket wrapped in a 21-slot `ISocket` (`IMFNetChannel`) COM object.
pub unsafe extern "win64" fn MFCreateSocket(
    protocol: i32,
    local_addr: *const u8,
    flags: u32,
    out_socket: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = ensure_socket_platform_started() {
        return hr;
    }
    if local_addr.is_null() || out_socket.is_null() {
        return E_INVALIDARG;
    }
    if !writable(out_socket) {
        return E_POINTER;
    }
    out_socket.write_unaligned(null_mut());

    let local = match read_sockaddr(local_addr) {
        Ok(a) => a,
        Err(hr) => return hr,
    };
    if !local.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }

    let sock_type = match protocol {
        IPPROTO_TCP => SOCK_STREAM,
        IPPROTO_UDP => SOCK_DGRAM,
        _ => return hresult_from_win32(WSAEPROTONOSUPPORT),
    };

    let wsa = match WsaGuard::acquire() {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let sock = ws2_32::WSASocketW(
        i32::from(local.family),
        sock_type,
        protocol,
        null_mut(),
        0,
        WSA_FLAG_OVERLAPPED,
    );
    if sock == INVALID_SOCKET {
        return wsa_last_hr();
    }

    // Retail CSocket::_Init (0cf342..0cf364): SO_REUSEADDR = !((flags >> 1) & 1).
    let reuse: u32 = u32::from((flags & 0x2) == 0);
    if ws2_32::setsockopt(
        sock,
        SOL_SOCKET,
        SO_REUSEADDR,
        (&reuse as *const u32).cast::<u8>(),
        4,
    ) == SOCKET_ERROR
    {
        let hr = wsa_last_hr();
        let _ = ws2_32::closesocket(sock);
        return hr;
    }

    // Retail CSocket::_Init (0cf379..0cf3a5): UDP flag 0x4 sets SO_EXCLUSIVEADDRUSE.
    if protocol == IPPROTO_UDP && (flags & 0x4) != 0 {
        let excl: u32 = 1;
        let _ = ws2_32::setsockopt(
            sock,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&excl as *const u32).cast::<u8>(),
            4,
        );
    }

    let mut nonblocking = 1u32;
    let _ = ws2_32::ioctlsocket(sock, FIONBIO, &mut nonblocking);

    if ws2_32::bind(sock, local.raw.as_ptr(), local.len as i32) == SOCKET_ERROR {
        let hr = wsa_last_hr();
        let _ = ws2_32::closesocket(sock);
        return hr;
    }

    let bound_storage = match query_bound_storage(sock, false) {
        Ok(s) => s,
        Err(hr) => {
            let _ = ws2_32::closesocket(sock);
            return hr;
        }
    };
    let bound_local = match parse_sockaddr_storage(&bound_storage) {
        Ok(b) if b.is_loopback() && b.family == local.family => b,
        _ => {
            let _ = ws2_32::closesocket(sock);
            return hresult_from_win32(WSAEACCES);
        }
    };

    let obj = match create_mf_socket_from_existing(
        sock,
        protocol,
        sock_type,
        flags,
        bound_local,
        wsa,
    ) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    out_socket.write_unaligned(obj);
    S_OK
}

// ============================================================================
// ISocketListener (CSocketListener 8-slot COM vtable) & MFCreateSocketListener
// ============================================================================

struct AcceptedSocket {
    sock: usize,
    bound_local: ParsedSockaddr,
    wsa: Option<WsaGuard>,
}

impl Drop for AcceptedSocket {
    fn drop(&mut self) {
        if self.sock != INVALID_SOCKET {
            unsafe {
                let _ = ws2_32::shutdown(self.sock, SD_BOTH);
                let _ = ws2_32::closesocket(self.sock);
            }
            self.sock = INVALID_SOCKET;
        }
    }
}

enum AcceptPhase {
    Pending,
    Ready(Result<AcceptedSocket, HRESULT>),
    Consumed,
}

struct ListenerAcceptOp {
    listener_id: u64,
    callback_addr: usize,
    phase: Mutex<AcceptPhase>,
}

struct ListenerState {
    sock: usize,
    closed: bool,
    externally_closed: bool,
    active_ops: usize,
}

struct ListenerInner {
    id: u64,
    bound_local: ParsedSockaddr,
    listening: AtomicBool,
    closed: AtomicBool,
    state: Mutex<ListenerState>,
    close_cv: Condvar,
    _wsa: WsaGuard,
}

struct ListenerIoPin {
    inner: Arc<ListenerInner>,
    sock: usize,
}

impl Drop for ListenerIoPin {
    fn drop(&mut self) {
        let to_close = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_ops = st.active_ops.saturating_sub(1);
            if st.active_ops == 0 {
                self.inner.close_cv.notify_all();
                if st.closed && !st.externally_closed && st.sock != INVALID_SOCKET {
                    let s = st.sock;
                    st.sock = INVALID_SOCKET;
                    Some(s)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(sock) = to_close {
            unsafe {
                let _ = ws2_32::closesocket(sock);
            }
        }
    }
}

impl ListenerInner {
    fn pin(self: &Arc<Self>) -> Result<ListenerIoPin, HRESULT> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed || st.externally_closed || st.sock == INVALID_SOCKET {
            return Err(E_HANDLE);
        }
        st.active_ops += 1;
        Ok(ListenerIoPin {
            inner: Arc::clone(self),
            sock: st.sock,
        })
    }

    fn pin_for_async(self: &Arc<Self>) -> Result<ListenerIoPin, HRESULT> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.externally_closed || st.sock == INVALID_SOCKET {
            return Err(if st.closed && !st.externally_closed {
                hresult_from_win32(WSA_OPERATION_ABORTED)
            } else {
                E_HANDLE
            });
        }
        if st.closed {
            return Err(hresult_from_win32(WSA_OPERATION_ABORTED));
        }
        st.active_ops += 1;
        Ok(ListenerIoPin {
            inner: Arc::clone(self),
            sock: st.sock,
        })
    }

    fn mark_externally_closed(&self) {
        self.closed.store(true, Ordering::Release);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        st.externally_closed = true;
        if st.active_ops == 0 {
            st.sock = INVALID_SOCKET;
        }
        self.close_cv.notify_all();
    }

    unsafe fn verify_live_loopback(&self, sock: usize) -> Result<ParsedSockaddr, HRESULT> {
        let mut ty = 0i32;
        let mut ty_len = 4i32;
        if ws2_32::getsockopt(
            sock,
            SOL_SOCKET,
            SO_TYPE,
            (&mut ty as *mut i32).cast::<u8>(),
            &mut ty_len,
        ) == SOCKET_ERROR
        {
            let err = ws2_32::WSAGetLastError() as u32;
            if err == WSAENOTSOCK {
                self.mark_externally_closed();
                return Err(E_HANDLE);
            }
            return Err(hresult_from_win32(err));
        }
        if ty != SOCK_STREAM {
            return Err(E_HANDLE);
        }
        let local_storage = match query_bound_storage(sock, false) {
            Ok(s) => s,
            Err(hr) => {
                let err = ws2_32::WSAGetLastError() as u32;
                if err == WSAENOTSOCK {
                    self.mark_externally_closed();
                    return Err(E_HANDLE);
                }
                if err == WSAEINVAL {
                    return Err(E_HANDLE);
                }
                return Err(hr);
            }
        };
        let actual_local = parse_sockaddr_storage(&local_storage)?;
        if !actual_local.is_loopback() {
            return Err(hresult_from_win32(WSAEACCES));
        }
        if !actual_local.same_endpoint(&self.bound_local) {
            return Err(E_HANDLE);
        }
        Ok(actual_local)
    }

    fn close_now(&self) {
        self.closed.store(true, Ordering::Release);
        let to_close = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            while st.active_ops > 0 {
                st = self.close_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            let s = st.sock;
            st.sock = INVALID_SOCKET;
            if st.externally_closed || s == INVALID_SOCKET {
                None
            } else {
                Some(s)
            }
        };
        if let Some(sock) = to_close {
            unsafe {
                let _ = ws2_32::closesocket(sock);
            }
        }
    }
}

impl Drop for ListenerInner {
    fn drop(&mut self) {
        self.close_now();
    }
}

struct MfSocketListener {
    _inner: Arc<ListenerInner>,
}

fn lookup_live_listener(this: *mut ComObj<MfSocketListener>) -> Option<Arc<ListenerInner>> {
    if this.is_null() || !this.is_aligned() {
        return None;
    }
    LIVE_LISTENERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(this as usize))
        .cloned()
}

unsafe extern "win64" fn listener_qi(
    this: *mut ComObj<MfSocketListener>,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // Retail CSocketListener::QueryInterface (0c8750): always nulls *ppv and
    // returns E_NOINTERFACE (guarded for null/unwritable ppv and forged `this`).
    if ppv.is_null() || !writable(ppv) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if lookup_live_listener(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn listener_add_ref(this: *mut ComObj<MfSocketListener>) -> u32 {
    if this.is_null() || !this.is_aligned() {
        return 0;
    }
    let live = LIVE_LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains_key(&(this as usize)) {
        return 0;
    }
    match (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
            if r > 0 {
                r.checked_add(1)
            } else {
                None
            }
        }) {
        Ok(prev) => prev + 1,
        Err(cur) => cur,
    }
}

unsafe extern "win64" fn listener_release(this: *mut ComObj<MfSocketListener>) -> u32 {
    if this.is_null() || !this.is_aligned() {
        return 0;
    }
    let removed = {
        let mut live = LIVE_LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
        if !live.contains_key(&(this as usize)) {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            live.remove(&(this as usize))
        } else {
            return prev - 1;
        }
    };
    drop(Box::from_raw(this));
    drop(removed);
    0
}

unsafe extern "win64" fn listener_listen(
    this: *mut ComObj<MfSocketListener>,
    backlog: u32,
) -> HRESULT {
    let Some(inner) = lookup_live_listener(this) else {
        return E_INVALIDARG;
    };
    let pin = match inner.pin() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if let Err(hr) = inner.verify_live_loopback(pin.sock) {
        return hr;
    }
    let clamped_backlog = backlog.min(i32::MAX as u32) as i32;
    if ws2_32::listen(pin.sock, clamped_backlog) == SOCKET_ERROR {
        return wsa_last_hr();
    }
    inner.listening.store(true, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn listener_begin_accept(
    this: *mut ComObj<MfSocketListener>,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(inner) = lookup_live_listener(this) else {
        return E_INVALIDARG;
    };
    let Some(generation) = active_generation() else {
        return MF_E_SHUTDOWN;
    };
    {
        let pin = match inner.pin() {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if let Err(hr) = inner.verify_live_loopback(pin.sock) {
            return hr;
        }
    }
    if !inner.listening.load(Ordering::Acquire) {
        return hresult_from_win32(WSAEINVAL);
    }
    if let Err(hr) = validate_async_callback(callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(state) {
        return hr;
    }
    let permit = match PendingIoPermit::acquire(0) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let mut raw: *mut c_void = null_mut();
    let hr = create_async_result(null_mut(), callback, state, &mut raw);
    if hr < 0 {
        return hr;
    }
    let Some(result) = ComPtr::from_raw(raw) else {
        return E_FAIL;
    };
    let Some(ext) = async_extension(result.as_ptr()) else {
        return E_FAIL;
    };
    let callback_addr = callback as usize;
    if ext
        .set(Box::new(ListenerAcceptOp {
            listener_id: inner.id,
            callback_addr,
            phase: Mutex::new(AcceptPhase::Pending),
        }))
        .is_err()
    {
        return E_FAIL;
    }
    if let Err(hr) = spawn_socket_worker(move || {
        let _permit = permit;
        let outcome = {
            let _blocking = WorkerBlockingGuard::install();
            run_listener_accept(&inner, generation)
        };
        let status = match &outcome {
            Ok(_) => S_OK,
            Err(hr) => *hr,
        };
        let cb_addr = async_extension(result.as_ptr())
            .and_then(|e| e.get()?.downcast_ref::<ListenerAcceptOp>())
            .map(|op| {
                let mut phase = op.phase.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(*phase, AcceptPhase::Pending) {
                    *phase = AcceptPhase::Ready(outcome);
                }
                op.callback_addr
            });
        if let Some(cb_addr) = cb_addr {
            let _ = publish_and_invoke(result.as_ptr(), cb_addr, status, 0, generation);
        }
        drop(result);
        drop(inner);
    }) {
        return hr;
    }
    S_OK
}

unsafe fn run_listener_accept(
    inner: &Arc<ListenerInner>,
    generation: u64,
) -> Result<AcceptedSocket, HRESULT> {
    let pin = inner.pin_for_async()?;
    let listen_sock = pin.sock;
    inner.verify_live_loopback(listen_sock)?;
    loop {
        if let Err(hr) = wait_socket_ready(listen_sock, WIN_POLLRDNORM, &inner.closed, generation) {
            if hr == E_HANDLE && !inner.closed.load(Ordering::Acquire) {
                inner.mark_externally_closed();
            }
            return Err(hr);
        }
        inner.verify_live_loopback(listen_sock)?;
        let mut peer_raw = [0u8; SOCKADDR_STORAGE_SIZE];
        let mut peer_len = SOCKADDR_STORAGE_SIZE as i32;
        let accepted = ws2_32::accept(listen_sock, peer_raw.as_mut_ptr(), &mut peer_len);
        if accepted != INVALID_SOCKET {
            if !matches!(parse_sockaddr_storage(&peer_raw), Ok(p) if p.is_loopback()) {
                let _ = ws2_32::closesocket(accepted);
                return Err(hresult_from_win32(WSAEACCES));
            }
            let mut nonblocking = 1u32;
            let _ = ws2_32::ioctlsocket(accepted, FIONBIO, &mut nonblocking);
            let bound_storage = match query_bound_storage(accepted, false) {
                Ok(s) => s,
                Err(hr) => {
                    let _ = ws2_32::closesocket(accepted);
                    return Err(hr);
                }
            };
            let bound_local = match parse_sockaddr_storage(&bound_storage) {
                Ok(b) if b.is_loopback() && b.family == inner.bound_local.family => b,
                _ => {
                    let _ = ws2_32::closesocket(accepted);
                    return Err(hresult_from_win32(WSAEACCES));
                }
            };
            let wsa = match WsaGuard::acquire() {
                Ok(g) => g,
                Err(hr) => {
                    let _ = ws2_32::closesocket(accepted);
                    return Err(hr);
                }
            };
            return Ok(AcceptedSocket {
                sock: accepted,
                bound_local,
                wsa: Some(wsa),
            });
        }
        let err = ws2_32::WSAGetLastError() as u32;
        if err == WSAEWOULDBLOCK || err == WSAEINTR {
            continue;
        }
        if err == WSAENOTSOCK {
            inner.mark_externally_closed();
            return Err(E_HANDLE);
        }
        if inner.closed.load(Ordering::Acquire) {
            return Err(hresult_from_win32(WSA_OPERATION_ABORTED));
        }
        return Err(hresult_from_win32(err));
    }
}

unsafe extern "win64" fn listener_end_accept(
    this: *mut ComObj<MfSocketListener>,
    result: *mut c_void,
    out_socket: *mut *mut c_void,
) -> HRESULT {
    if out_socket.is_null() {
        return E_INVALIDARG;
    }
    if !writable(out_socket) {
        return E_POINTER;
    }
    out_socket.write_unaligned(null_mut());

    let Some(inner) = lookup_live_listener(this) else {
        return E_INVALIDARG;
    };
    if result.is_null() {
        return E_INVALIDARG;
    }
    let Some(op) = async_extension(result).and_then(|e| e.get()?.downcast_ref::<ListenerAcceptOp>())
    else {
        return E_INVALIDARG;
    };
    let Some(_pin) = ComPtr::retain(result) else {
        return E_INVALIDARG;
    };
    if op.listener_id != inner.id {
        return E_INVALIDARG;
    }

    let taken = {
        let mut phase = op.phase.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*phase, AcceptPhase::Ready(_)) {
            return MF_E_INVALIDREQUEST;
        }
        std::mem::replace(&mut *phase, AcceptPhase::Consumed)
    };

    let AcceptPhase::Ready(outcome) = taken else {
        return MF_E_INVALIDREQUEST;
    };
    if inner.closed.load(Ordering::Acquire) {
        // Dropping `outcome` cleanly closes any accepted socket.
        return E_HANDLE;
    }
    match outcome {
        Ok(mut accepted) => {
            // Re-verify the accepted socket is still alive and loopback-bound
            // before exposing it as an ISocket.
            let mut ty = 0i32;
            let mut ty_len = 4i32;
            if ws2_32::getsockopt(
                accepted.sock,
                SOL_SOCKET,
                SO_TYPE,
                (&mut ty as *mut i32).cast::<u8>(),
                &mut ty_len,
            ) == SOCKET_ERROR
                || ty != SOCK_STREAM
            {
                return E_HANDLE;
            }
            let Ok(local_storage) = query_bound_storage(accepted.sock, false) else {
                return E_HANDLE;
            };
            match parse_sockaddr_storage(&local_storage) {
                Ok(b) if b.is_loopback() && b.same_endpoint(&accepted.bound_local) => {}
                _ => return hresult_from_win32(WSAEACCES),
            }
            let mut peer_storage = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut peer_len = SOCKADDR_STORAGE_SIZE as i32;
            if ws2_32::getpeername(accepted.sock, peer_storage.as_mut_ptr(), &mut peer_len) == 0 {
                if !matches!(parse_sockaddr_storage(&peer_storage), Ok(p) if p.is_loopback()) {
                    return hresult_from_win32(WSAEACCES);
                }
            }
            let Some(wsa) = accepted.wsa.take() else {
                return E_FAIL;
            };
            let sock = accepted.sock;
            let bound_local = accepted.bound_local;
            // Transfer socket ownership out of `AcceptedSocket` before dropping it.
            accepted.sock = INVALID_SOCKET;
            drop(accepted);
            let obj = match create_mf_socket_from_existing(
                sock,
                IPPROTO_TCP,
                SOCK_STREAM,
                0,
                bound_local,
                wsa,
            ) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            out_socket.write_unaligned(obj);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn listener_close(this: *mut ComObj<MfSocketListener>) -> HRESULT {
    let Some(inner) = lookup_live_listener(this) else {
        return E_INVALIDARG;
    };
    inner.close_now();
    S_OK
}

unsafe extern "win64" fn listener_get_options(
    this: *mut ComObj<MfSocketListener>,
    option: u32,
    value: *mut u8,
    value_len: *mut u32,
) -> HRESULT {
    // Exact retail CSocketListener::GetOptions (0c8500..0c861e).
    let Some(inner) = lookup_live_listener(this) else {
        return E_INVALIDARG;
    };
    if value.is_null() || value_len.is_null() {
        return E_INVALIDARG;
    }
    if !writable(value_len) {
        return E_POINTER;
    }
    if option != 0 {
        value_len.write_unaligned(0);
        return hresult_from_win32(ERROR_NOT_SUPPORTED);
    }
    if value_len.read_unaligned() < SOCKADDR_STORAGE_SIZE as u32 {
        value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
        return STRSAFE_E_INSUFFICIENT_BUFFER;
    }
    if !writable_bytes(value, SOCKADDR_STORAGE_SIZE) {
        return E_POINTER;
    }
    if spans_overlap(value as usize, SOCKADDR_STORAGE_SIZE, value_len as usize, 4) {
        return E_INVALIDARG;
    }
    let pin = match inner.pin() {
        Ok(p) => p,
        Err(hr) => {
            value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
            return hr;
        }
    };
    let actual = match inner.verify_live_loopback(pin.sock) {
        Ok(a) => a,
        Err(hr) => {
            value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
            return hr;
        }
    };
    value_len.write_unaligned(SOCKADDR_STORAGE_SIZE as u32);
    std::ptr::copy_nonoverlapping(actual.raw.as_ptr(), value, SOCKADDR_STORAGE_SIZE);
    S_OK
}

fn listener_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            listener_qi as *const () as usize,          // [0] QueryInterface
            listener_add_ref as *const () as usize,     // [1] AddRef
            listener_release as *const () as usize,     // [2] Release
            listener_listen as *const () as usize,      // [3] Listen
            listener_begin_accept as *const () as usize,// [4] BeginAccept
            listener_end_accept as *const () as usize,  // [5] EndAccept
            listener_close as *const () as usize,       // [6] Close
            listener_get_options as *const () as usize, // [7] GetOptions
        ])
    })
}

/// Retail `mfplat.dll` `0x18004a960` / `0x1800c8d30`:
/// `HRESULT MFCreateSocketListener(int fUseSocketSvc, const SOCKADDR_STORAGE *pLocalAddr,
/// ISocketListener **ppListener)`.
///
/// Requires `MFStartup`. Creates a real loopback-bound TCP listening socket
/// wrapped in an 8-slot `ISocketListener` COM object.
pub unsafe extern "win64" fn MFCreateSocketListener(
    _use_svc: i32,
    local_addr: *const u8,
    out_listener: *mut *mut c_void,
) -> HRESULT {
    if let Err(hr) = ensure_socket_platform_started() {
        return hr;
    }
    if local_addr.is_null() || out_listener.is_null() {
        return E_INVALIDARG;
    }
    if !writable(out_listener) {
        return E_POINTER;
    }
    out_listener.write_unaligned(null_mut());

    let local = match read_sockaddr(local_addr) {
        Ok(a) => a,
        Err(hr) => return hr,
    };
    if !local.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }

    let wsa = match WsaGuard::acquire() {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let sock = ws2_32::WSASocketW(
        i32::from(local.family),
        SOCK_STREAM,
        IPPROTO_TCP,
        null_mut(),
        0,
        WSA_FLAG_OVERLAPPED,
    );
    if sock == INVALID_SOCKET {
        return wsa_last_hr();
    }

    // Retail CSocketListener::_Init (0c8a18): SO_REUSEADDR = 0.
    let reuse: u32 = 0;
    if ws2_32::setsockopt(
        sock,
        SOL_SOCKET,
        SO_REUSEADDR,
        (&reuse as *const u32).cast::<u8>(),
        4,
    ) == SOCKET_ERROR
    {
        let hr = wsa_last_hr();
        let _ = ws2_32::closesocket(sock);
        return hr;
    }

    if ws2_32::bind(sock, local.raw.as_ptr(), local.len as i32) == SOCKET_ERROR {
        let hr = wsa_last_hr();
        let _ = ws2_32::closesocket(sock);
        return hr;
    }

    let mut nonblocking = 1u32;
    let _ = ws2_32::ioctlsocket(sock, FIONBIO, &mut nonblocking);

    let bound_storage = match query_bound_storage(sock, false) {
        Ok(s) => s,
        Err(hr) => {
            let _ = ws2_32::closesocket(sock);
            return hr;
        }
    };
    let bound_local = match parse_sockaddr_storage(&bound_storage) {
        Ok(b) if b.is_loopback() && b.family == local.family => b,
        _ => {
            let _ = ws2_32::closesocket(sock);
            return hresult_from_win32(WSAEACCES);
        }
    };

    let inner = Arc::new(ListenerInner {
        id: NEXT_OBJECT_ID.fetch_add(1, Ordering::Relaxed),
        bound_local,
        listening: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        state: Mutex::new(ListenerState {
            sock,
            closed: false,
            externally_closed: false,
            active_ops: 0,
        }),
        close_cv: Condvar::new(),
        _wsa: wsa,
    });
    let obj = ComObj::new(
        listener_vtable().as_ptr(),
        MfSocketListener {
            _inner: Arc::clone(&inner),
        },
    );
    {
        let mut live = LIVE_LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
        if live.try_reserve(1).is_err() {
            drop(live);
            ComObj::release(obj);
            return E_OUTOFMEMORY;
        }
        live.insert(obj as usize, inner);
    }
    out_listener.write_unaligned(obj.cast());
    S_OK
}

// ============================================================================
// MFCreateUdpSockets (9-arg RTP/RTCP Port-Range UDP Socket Allocator)
// ============================================================================

struct PortRangeIter {
    ranges: Vec<(u32, u32)>,
    range_idx: usize,
    current_port: u32,
    started: bool,
    step: u32,
    need_pair: bool,
}

impl PortRangeIter {
    fn new(ranges: Vec<(u32, u32)>, need_pair: bool) -> Self {
        Self {
            ranges,
            range_idx: 0,
            current_port: 0,
            started: false,
            step: if need_pair { 2 } else { 1 },
            need_pair,
        }
    }

    fn next_port(&mut self) -> Option<u16> {
        loop {
            if self.range_idx >= self.ranges.len() {
                return None;
            }
            let (min_p, max_p) = self.ranges[self.range_idx];
            if !self.started {
                let mut start = min_p.max(1);
                if self.need_pair && (start & 1) != 0 {
                    start = start.saturating_add(1);
                }
                self.current_port = start;
                self.started = true;
            } else {
                self.current_port = self.current_port.saturating_add(self.step);
            }
            let capped_max = max_p.min(0xFFFF);
            let fits = if self.need_pair {
                self.current_port <= 0xFFFE && self.current_port.saturating_add(1) <= capped_max
            } else {
                self.current_port <= 0xFFFF && self.current_port <= capped_max
            };
            if fits {
                return Some(self.current_port as u16);
            }
            self.range_idx += 1;
            self.started = false;
        }
    }
}

fn set_storage_port(storage: &mut [u8; SOCKADDR_STORAGE_SIZE], port: u16) {
    let be = port.to_be_bytes();
    storage[2] = be[0];
    storage[3] = be[1];
}

unsafe fn set_sockaddr_port(addr: *mut u8, port: u16) {
    let be = port.to_be_bytes();
    addr.add(2).write_unaligned(be[0]);
    addr.add(3).write_unaligned(be[1]);
}

unsafe fn query_socket_port(sock_obj: *mut c_void) -> Result<u16, HRESULT> {
    let mut storage = [0u8; SOCKADDR_STORAGE_SIZE];
    let mut len = SOCKADDR_STORAGE_SIZE as u32;
    let hr = com_call_slot(
        sock_obj,
        10, // ISocket::GetOptions
        0x65,
        storage.as_mut_ptr() as u64,
        (&mut len as *mut u32) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    Ok(u16::from_be_bytes([storage[2], storage[3]]))
}

unsafe fn close_and_release_socket(slot: &mut Option<ComPtr>) {
    if let Some(s) = slot.take() {
        let _ = com_call_slot(s.as_ptr(), 9 /* ISocket::Close */, 0, 0, 0);
        drop(s);
    }
}

unsafe fn call_nat_create(
    nat_mgr: *mut c_void,
    generation: u64,
    local_storage: &[u8; SOCKADDR_STORAGE_SIZE],
    ext_out: &mut [u8; SOCKADDR_STORAGE_SIZE],
    cookie_out: &mut *mut c_void,
) -> Result<(), HRESULT> {
    let fns = validate_nat_manager(nat_mgr)?;
    *cookie_out = null_mut();
    ext_out.fill(0);
    let hr = crate::call_guest8(
        fns[1],
        nat_mgr as u64,
        local_storage.as_ptr() as u64,
        0,
        0,
        ext_out.as_mut_ptr() as u64,
        (cookie_out as *mut *mut c_void) as u64,
        0,
        0,
    ) as HRESULT;
    if active_generation() != Some(generation) || !mf_sockets_active() {
        return Err(MF_E_SHUTDOWN);
    }
    if hr < 0 {
        return Err(MF_E_NET_NAT_FAILED);
    }
    Ok(())
}

unsafe fn clear_saved_nat_cookies(
    nat_mgr: *mut c_void,
    saved_cookies: &mut [*mut c_void; 2],
    num_sockets: usize,
) {
    if nat_mgr.is_null() {
        return;
    }
    for cookie_slot in saved_cookies.iter_mut().take(num_sockets) {
        let cookie = *cookie_slot;
        *cookie_slot = null_mut();
        if !cookie.is_null() {
            if let Ok(fns) = validate_nat_manager(nat_mgr) {
                let _ = crate::call_guest8(
                    fns[2],
                    nat_mgr as u64,
                    cookie as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
    }
}

/// Retail `mfplat.dll` `0x180048050` / `0x1800c5a90`:
/// `HRESULT MFCreateUdpSockets(const MF_PORT_RANGE *pPortRanges, DWORD cPortRanges,
/// SOCKADDR_STORAGE *pLocalAddr, const DWORD *pdwFlags, ISocket **ppSockets,
/// DWORD cSockets, INATManager *pNatMgr, SOCKADDR_STORAGE *pExternalAddrs,
/// void **ppMappingCookies)`.
///
/// Requires `MFStartup`. Allocates 1 or 2 loopback-bound UDP `ISocket`s (an
/// even/odd consecutive port pair when `cSockets == 2`), honoring optional port
/// ranges and optional validated NAT manager callbacks.
pub unsafe extern "win64" fn MFCreateUdpSockets(
    port_ranges: *const u8,
    num_port_ranges: u32,
    local_addr: *mut u8,
    flags: *const u32,
    out_sockets: *mut *mut c_void,
    num_sockets: u32,
    nat_mgr: *mut c_void,
    ext_addrs: *mut u8,
    nat_cookies: *mut *mut c_void,
) -> HRESULT {
    let generation = match ensure_socket_platform_started() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !(num_sockets == 1 || num_sockets == 2) {
        return E_INVALIDARG;
    }
    if local_addr.is_null() || flags.is_null() || out_sockets.is_null() {
        return E_INVALIDARG;
    }
    let count = num_sockets as usize;
    let out_sockets_bytes = count * std::mem::size_of::<*mut c_void>();
    let local = match read_sockaddr(local_addr) {
        Ok(a) => a,
        Err(hr) => return hr,
    };
    if !writable_bytes(local_addr, local.len) {
        return E_POINTER;
    }
    if !local.is_loopback() {
        return hresult_from_win32(WSAEACCES);
    }
    if !readable_bytes(flags.cast::<u8>(), count * 4) {
        return E_POINTER;
    }
    if !writable_bytes(out_sockets.cast::<u8>(), out_sockets_bytes) {
        return E_POINTER;
    }
    if spans_overlap(local_addr as usize, local.len, out_sockets as usize, out_sockets_bytes) {
        return E_INVALIDARG;
    }
    let flag0 = flags.read_unaligned();
    let flag1 = if count == 2 {
        flags.add(1).read_unaligned() & !0x8
    } else {
        0
    };

    let mut parsed_ranges = Vec::new();
    if num_port_ranges > 0 {
        if port_ranges.is_null() || num_port_ranges > MAX_PORT_RANGES {
            return E_INVALIDARG;
        }
        let Some(rbytes) = (num_port_ranges as usize).checked_mul(PORT_RANGE_SIZE) else {
            return E_INVALIDARG;
        };
        if !readable_bytes(port_ranges, rbytes) {
            return E_POINTER;
        }
        for i in 0..(num_port_ranges as usize) {
            let entry = port_ranges.add(i * PORT_RANGE_SIZE);
            let min_p = entry.cast::<u32>().read_unaligned();
            let max_p = entry.add(4).cast::<u32>().read_unaligned();
            if min_p <= 0xFFFF && max_p >= 1 && min_p <= max_p {
                parsed_ranges.push((min_p.max(1), max_p.min(0xFFFF)));
            }
        }
    }

    let ext_bytes = count * SOCKADDR_STORAGE_SIZE;
    let cookies_bytes = count * std::mem::size_of::<*mut c_void>();
    let nat_enabled = if !nat_mgr.is_null() {
        if ext_addrs.is_null() || nat_cookies.is_null() {
            return E_INVALIDARG;
        }
        if !writable_bytes(ext_addrs, ext_bytes)
            || !writable_bytes(nat_cookies.cast::<u8>(), cookies_bytes)
        {
            return E_POINTER;
        }
        if spans_overlap(out_sockets as usize, out_sockets_bytes, ext_addrs as usize, ext_bytes)
            || spans_overlap(
                out_sockets as usize,
                out_sockets_bytes,
                nat_cookies as usize,
                cookies_bytes,
            )
            || spans_overlap(ext_addrs as usize, ext_bytes, nat_cookies as usize, cookies_bytes)
            || spans_overlap(local_addr as usize, local.len, ext_addrs as usize, ext_bytes)
            || spans_overlap(local_addr as usize, local.len, nat_cookies as usize, cookies_bytes)
        {
            return E_INVALIDARG;
        }
        match validate_nat_manager(nat_mgr) {
            Ok(fns) => {
                let enabled =
                    crate::call_guest8(fns[0], nat_mgr as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
                if active_generation() != Some(generation) || !mf_sockets_active() {
                    return MF_E_SHUTDOWN;
                }
                if !writable_bytes(out_sockets.cast::<u8>(), out_sockets_bytes)
                    || !writable_bytes(local_addr, local.len)
                    || (enabled != 0
                        && (!writable_bytes(ext_addrs, ext_bytes)
                            || !writable_bytes(nat_cookies.cast::<u8>(), cookies_bytes)))
                {
                    return E_POINTER;
                }
                enabled != 0
            }
            Err(hr) => return hr,
        }
    } else {
        false
    };

    for i in 0..count {
        out_sockets.add(i).write_unaligned(null_mut());
    }
    if nat_enabled {
        for i in 0..count {
            nat_cookies.add(i).write_unaligned(null_mut());
        }
    }

    // Bind exclusively from our immutable loopback stack copy so guest NAT
    // callbacks cannot mutate `local_addr` into a non-loopback endpoint.
    let mut bind_addr = local.raw;
    let mut saved_ext = [[0u8; SOCKADDR_STORAGE_SIZE]; 2];
    let mut saved_cookies: [*mut c_void; 2] = [null_mut(); 2];
    let mut sock0: Option<ComPtr> = None;
    let mut sock1: Option<ComPtr> = None;
    let mut last_port: u16 = 0;

    let mut iter = if num_port_ranges == 0 {
        set_storage_port(&mut bind_addr, 0);
        let mut raw0: *mut c_void = null_mut();
        let hr = MFCreateSocket(IPPROTO_UDP, bind_addr.as_ptr(), flag0, &mut raw0);
        if hr < 0 {
            return hr;
        }
        let s0 = match ComPtr::from_raw(raw0) {
            Some(p) => p,
            None => return E_FAIL,
        };
        let mut base_port = match query_socket_port(s0.as_ptr()) {
            Ok(p) => p as u32,
            Err(hr) => {
                let mut tmp = Some(s0);
                close_and_release_socket(&mut tmp);
                return hr;
            }
        };
        last_port = base_port as u16;
        if count == 2 && (base_port & 1) != 0 {
            let mut tmp = Some(s0);
            close_and_release_socket(&mut tmp);
            base_port = base_port.saturating_add(1);
        } else {
            sock0 = Some(s0);
        }
        let mut fallback_ranges = Vec::new();
        if base_port <= 0xFFFF {
            fallback_ranges.push((base_port.max(1), 0xFFFF));
        }
        if base_port > 49152 {
            fallback_ranges.push((49152, base_port.saturating_sub(1).min(0xFFFF)));
        } else if base_port > 0xFFFE {
            fallback_ranges.push((49152, 0xFFFF));
        }
        PortRangeIter::new(fallback_ranges, count == 2)
    } else {
        PortRangeIter::new(parsed_ranges, count == 2)
    };

    let mut attempts = 0usize;
    loop {
        if attempts >= MAX_UDP_PORT_ATTEMPTS {
            close_and_release_socket(&mut sock0);
            close_and_release_socket(&mut sock1);
            if nat_enabled {
                clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
            }
            return MF_E_NET_UDP_BLOCKED;
        }
        attempts += 1;

        if active_generation() != Some(generation) || !mf_sockets_active() {
            close_and_release_socket(&mut sock0);
            close_and_release_socket(&mut sock1);
            if nat_enabled {
                clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
            }
            return MF_E_SHUTDOWN;
        }

        let Some(port) = iter.next_port() else {
            close_and_release_socket(&mut sock0);
            close_and_release_socket(&mut sock1);
            if nat_enabled {
                clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
            }
            return MF_E_NET_UDP_BLOCKED;
        };

        if sock0.is_none() {
            set_storage_port(&mut bind_addr, port);
            last_port = port;
            if nat_enabled {
                if let Err(hr) = call_nat_create(
                    nat_mgr,
                    generation,
                    &bind_addr,
                    &mut saved_ext[0],
                    &mut saved_cookies[0],
                ) {
                    clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
                    return hr;
                }
            }
            let mut raw0: *mut c_void = null_mut();
            let hr = MFCreateSocket(IPPROTO_UDP, bind_addr.as_ptr(), flag0, &mut raw0);
            if hr < 0 {
                if nat_enabled {
                    clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
                }
                if hr == HR_WSAEADDRINUSE {
                    continue;
                }
                return MF_E_NET_UDP_BLOCKED;
            }
            sock0 = ComPtr::from_raw(raw0);
        }

        if count == 2 {
            let Some(port1) = port.checked_add(1) else {
                close_and_release_socket(&mut sock0);
                if nat_enabled {
                    clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
                }
                return MF_E_NET_UDP_BLOCKED;
            };
            set_storage_port(&mut bind_addr, port1);
            last_port = port1;
            if nat_enabled {
                if let Err(hr) = call_nat_create(
                    nat_mgr,
                    generation,
                    &bind_addr,
                    &mut saved_ext[1],
                    &mut saved_cookies[1],
                ) {
                    close_and_release_socket(&mut sock0);
                    clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
                    return hr;
                }
            }
            let mut raw1: *mut c_void = null_mut();
            let hr = MFCreateSocket(IPPROTO_UDP, bind_addr.as_ptr(), flag1, &mut raw1);
            if hr < 0 {
                close_and_release_socket(&mut sock0);
                if nat_enabled {
                    clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
                }
                if hr == HR_WSAEADDRINUSE {
                    continue;
                }
                return MF_E_NET_UDP_BLOCKED;
            }
            sock1 = ComPtr::from_raw(raw1);
        }

        // If sock0 came from ephemeral port 0 and NAT is enabled, map sock0 now
        // using its actual bound address (retail 04853d..0485aa).
        if nat_enabled && saved_cookies[0].is_null() {
            if let Some(ref s0) = sock0 {
                let mut bound0 = [0u8; SOCKADDR_STORAGE_SIZE];
                let mut len0 = SOCKADDR_STORAGE_SIZE as u32;
                let _ = com_call_slot(
                    s0.as_ptr(),
                    10,
                    0x65,
                    bound0.as_mut_ptr() as u64,
                    (&mut len0 as *mut u32) as u64,
                );
                if let Err(hr) = call_nat_create(
                    nat_mgr,
                    generation,
                    &bound0,
                    &mut saved_ext[0],
                    &mut saved_cookies[0],
                ) {
                    close_and_release_socket(&mut sock0);
                    close_and_release_socket(&mut sock1);
                    clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
                    return hr;
                }
            }
        }

        // Re-verify platform generation and caller output buffers after any
        // guest NAT callbacks before publishing results.
        if active_generation() != Some(generation) || !mf_sockets_active() {
            close_and_release_socket(&mut sock0);
            close_and_release_socket(&mut sock1);
            if nat_enabled {
                clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
            }
            return MF_E_SHUTDOWN;
        }
        if !writable_bytes(out_sockets.cast::<u8>(), out_sockets_bytes)
            || !writable_bytes(local_addr, local.len)
            || (nat_enabled
                && (!writable_bytes(ext_addrs, ext_bytes)
                    || !writable_bytes(nat_cookies.cast::<u8>(), cookies_bytes)))
        {
            close_and_release_socket(&mut sock0);
            close_and_release_socket(&mut sock1);
            if nat_enabled {
                clear_saved_nat_cookies(nat_mgr, &mut saved_cookies, count);
            }
            return E_POINTER;
        }

        set_sockaddr_port(local_addr, last_port);
        if nat_enabled {
            for i in 0..count {
                std::ptr::copy_nonoverlapping(
                    saved_ext[i].as_ptr(),
                    ext_addrs.add(i * SOCKADDR_STORAGE_SIZE),
                    SOCKADDR_STORAGE_SIZE,
                );
                nat_cookies.add(i).write_unaligned(saved_cookies[i]);
            }
        }
        if let Some(s0) = sock0.take() {
            out_sockets.write_unaligned(s0.into_raw());
        }
        if count == 2 {
            if let Some(s1) = sock1.take() {
                out_sockets.add(1).write_unaligned(s1.into_raw());
            }
        }
        return S_OK;
    }
}

// ============================================================================
// Native Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use std::sync::atomic::{AtomicI32, AtomicU32};

    use crate::com::com_call_release;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
    use crate::types::{FALSE, HANDLE, TRUE, WAIT_OBJECT_0};

    use super::super::{
        MFCreateAsyncResult, MFShutdown, MFStartup, MFSTARTUP_FULL, MF_VERSION,
    };

    fn wide_z(s: &str) -> Vec<u16> {
        let mut out: Vec<u16> = s.encode_utf16().collect();
        out.push(0);
        out
    }

    struct TestCbState {
        event: usize,
        invoked: AtomicU32,
        last_result: Mutex<Option<ComPtr>>,
        reenter_end_host: bool,
        reenter_hr: AtomicI32,
        reenter_count: AtomicU32,
    }

    unsafe extern "win64" fn cb_qi(
        this: *mut ComObj<Arc<TestCbState>>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn cb_params(
        _this: *mut ComObj<Arc<TestCbState>>,
        flags: *mut u32,
        queue: *mut u32,
    ) -> HRESULT {
        if !flags.is_null() {
            flags.write_unaligned(0);
        }
        if !queue.is_null() {
            queue.write_unaligned(MFASYNC_CALLBACK_QUEUE_MULTITHREADED);
        }
        S_OK
    }

    unsafe extern "win64" fn cb_invoke(
        this: *mut ComObj<Arc<TestCbState>>,
        result: *mut c_void,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        if st.reenter_end_host {
            let mut addrs: *mut c_void = null_mut();
            let mut count = 0u32;
            let hr = MFEndGetHostByName(result, &mut addrs, &mut count);
            st.reenter_hr.store(hr, Ordering::Release);
            st.reenter_count.store(count, Ordering::Release);
        }
        let retained = ComPtr::retain(result);
        {
            let mut slot = st.last_result.lock().unwrap_or_else(|e| e.into_inner());
            *slot = retained;
        }
        st.invoked.fetch_add(1, Ordering::AcqRel);
        let _ = SetEvent(st.event as HANDLE);
        S_OK
    }

    fn make_cb(reenter_end_host: bool) -> (ComPtr, Arc<TestCbState>, HANDLE) {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = VTBL.get_or_init(|| {
            register_vtable([
                cb_qi as *const () as usize,
                com_add_ref::<Arc<TestCbState>> as *const () as usize,
                com_release::<Arc<TestCbState>> as *const () as usize,
                cb_params as *const () as usize,
                cb_invoke as *const () as usize,
            ])
        });
        let ev = unsafe { CreateEventW(null_mut(), TRUE, FALSE, null()) };
        assert!(!ev.is_null());
        let st = Arc::new(TestCbState {
            event: ev as usize,
            invoked: AtomicU32::new(0),
            last_result: Mutex::new(None),
            reenter_end_host,
            reenter_hr: AtomicI32::new(E_FAIL),
            reenter_count: AtomicU32::new(0),
        });
        let obj = ComObj::new(vtbl.as_ptr(), Arc::clone(&st));
        let ptr = unsafe { ComPtr::from_raw(obj.cast()).unwrap() };
        (ptr, st, ev)
    }

    #[test]
    fn get_host_by_name_local_async_and_identity() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            // Reject invalid / foreign IMFAsyncResult in MFEndGetHostByName.
            let (cb_foreign, _, ev_foreign) = make_cb(false);
            let mut foreign_ar: *mut c_void = null_mut();
            assert_eq!(
                MFCreateAsyncResult(null_mut(), cb_foreign.as_ptr(), null_mut(), &mut foreign_ar),
                S_OK
            );
            let mut out_addrs: *mut c_void = null_mut();
            let mut out_count = 0u32;
            assert_eq!(
                MFEndGetHostByName(foreign_ar, &mut out_addrs, &mut out_count),
                E_INVALIDARG
            );
            com_call_release(foreign_ar);
            let _ = CloseHandle(ev_foreign);

            // Resolve "localhost" with reentrant MFEndGetHostByName inside callback.
            let (cb_lo, st_lo, ev_lo) = make_cb(true);
            let lo_w = wide_z("localhost");
            assert_eq!(
                MFBeginGetHostByName(lo_w.as_ptr(), cb_lo.as_ptr(), null_mut()),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_lo, 3000), WAIT_OBJECT_0);
            assert_eq!(st_lo.invoked.load(Ordering::Acquire), 1);
            assert_eq!(st_lo.reenter_hr.load(Ordering::Acquire), S_OK);
            assert_eq!(st_lo.reenter_count.load(Ordering::Acquire), 2);

            // Repeat MFEndGetHostByName on unaligned out-pointers while result stays alive.
            let res_lo = st_lo.last_result.lock().unwrap().take().unwrap();
            let mut unaligned = [0u8; 32];
            let p_addrs = unaligned.as_mut_ptr().add(1).cast::<*mut c_void>();
            let p_count = unaligned.as_mut_ptr().add(13).cast::<u32>();
            assert_eq!(MFEndGetHostByName(res_lo.as_ptr(), p_addrs, p_count), S_OK);
            let addrs_ptr = p_addrs.read_unaligned().cast::<u8>();
            let cnt = p_count.read_unaligned();
            assert_eq!(cnt, 2);
            assert!(!addrs_ptr.is_null());
            assert_eq!(addrs_ptr.cast::<u16>().read_unaligned(), AF_INET);
            assert_eq!(std::slice::from_raw_parts(addrs_ptr.add(4), 4), &[127, 0, 0, 1]);
            let second = addrs_ptr.add(SOCKADDR_STORAGE_SIZE);
            assert_eq!(second.cast::<u16>().read_unaligned(), AF_INET6);
            assert_eq!(second.add(23).read(), 1);
            drop(res_lo);
            let _ = CloseHandle(ev_lo);

            // Resolve NULL (local computer name) and numeric literal.
            let (cb_null, st_null, ev_null) = make_cb(false);
            assert_eq!(
                MFBeginGetHostByName(null(), cb_null.as_ptr(), null_mut()),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_null, 3000), WAIT_OBJECT_0);
            let res_null = st_null.last_result.lock().unwrap().take().unwrap();
            assert_eq!(
                MFEndGetHostByName(res_null.as_ptr(), &mut out_addrs, &mut out_count),
                S_OK
            );
            assert_eq!(out_count, 2);
            drop(res_null);
            let _ = CloseHandle(ev_null);

            // Non-local name fails with WSAHOST_NOT_FOUND without external DNS.
            let (cb_ext, st_ext, ev_ext) = make_cb(false);
            let ext_w = wide_z("never-resolve.example.invalid");
            assert_eq!(
                MFBeginGetHostByName(ext_w.as_ptr(), cb_ext.as_ptr(), null_mut()),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_ext, 3000), WAIT_OBJECT_0);
            let res_ext = st_ext.last_result.lock().unwrap().take().unwrap();
            assert_eq!(
                MFEndGetHostByName(res_ext.as_ptr(), &mut out_addrs, &mut out_count),
                hresult_from_win32(WSAHOST_NOT_FOUND)
            );
            drop(res_ext);
            let _ = CloseHandle(ev_ext);

            assert_eq!(MFShutdown(), S_OK);
        }
    }

    #[test]
    fn tcp_listener_and_socket_loopback_roundtrip() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            // Non-loopback bind must be rejected with WSAEACCES.
            let any_v4 = make_sockaddr_v4(Ipv4Addr::UNSPECIFIED, 0);
            let mut bad_sock: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSocket(IPPROTO_TCP, any_v4.as_ptr(), 0, &mut bad_sock),
                hresult_from_win32(WSAEACCES)
            );
            assert!(bad_sock.is_null());

            // Create TCP listener on 127.0.0.1:0.
            let lo_v4 = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let mut listener: *mut c_void = null_mut();
            assert_eq!(MFCreateSocketListener(0, lo_v4.as_ptr(), &mut listener), S_OK);
            assert!(!listener.is_null());

            // Query bound listener address via GetOptions(0).
            let mut bound = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut bound_len = SOCKADDR_STORAGE_SIZE as u32;
            assert_eq!(
                com_call_slot(
                    listener,
                    7,
                    0,
                    bound.as_mut_ptr() as u64,
                    (&mut bound_len as *mut u32) as u64,
                ),
                S_OK
            );
            let port = u16::from_be_bytes([bound[2], bound[3]]);
            assert_ne!(port, 0);

            assert_eq!(com_call_slot(listener, 3 /* Listen */, 4, 0, 0), S_OK);

            // Post async BeginAccept.
            let (cb_acc, st_acc, ev_acc) = make_cb(false);
            assert_eq!(
                com_call_slot(listener, 4 /* BeginAccept */, cb_acc.as_usize() as u64, 0, 0),
                S_OK
            );

            // Create TCP client socket and connect to listener.
            let mut client: *mut c_void = null_mut();
            assert_eq!(MFCreateSocket(IPPROTO_TCP, lo_v4.as_ptr(), 0, &mut client), S_OK);
            let (cb_conn, st_conn, ev_conn) = make_cb(false);
            assert_eq!(
                com_call_slot(
                    client,
                    12, // BeginConnect
                    bound.as_ptr() as u64,
                    cb_conn.as_usize() as u64,
                    0,
                ),
                S_OK
            );

            assert_eq!(WaitForSingleObject(ev_conn, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_acc, 3000), WAIT_OBJECT_0);
            let res_conn = st_conn.last_result.lock().unwrap().take().unwrap();
            let res_acc = st_acc.last_result.lock().unwrap().take().unwrap();
            assert_eq!(
                com_call_slot(client, 13 /* EndConnect */, res_conn.as_usize() as u64, 0, 0),
                S_OK
            );

            let mut server: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    listener,
                    5, // EndAccept
                    res_acc.as_usize() as u64,
                    (&mut server as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert!(!server.is_null());

            // Verify ISocket::QueryInterface (IUnknown + IMFNetChannel, reject bogus IID)
            // and ISocketListener::QueryInterface (always E_NOINTERFACE).
            let mut qi_out: *mut c_void = null_mut();
            let bogus_iid = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                com_call_slot(
                    listener,
                    0,
                    (&IID_IUnknown as *const Guid) as u64,
                    (&mut qi_out as *mut *mut c_void) as u64,
                    0,
                ),
                E_NOINTERFACE
            );
            assert!(qi_out.is_null());

            assert_eq!(
                com_call_slot(
                    client,
                    0,
                    (&IID_IMF_NET_CHANNEL as *const Guid) as u64,
                    (&mut qi_out as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(qi_out, client);
            com_call_release(qi_out);
            assert_eq!(
                com_call_slot(
                    client,
                    0,
                    (&bogus_iid as *const Guid) as u64,
                    (&mut qi_out as *mut *mut c_void) as u64,
                    0,
                ),
                E_NOINTERFACE
            );

            // Verify ISocket::GetOptions(0, 0x65, 0x66) & SetOptions(0x35 TCP_NODELAY) & GetSocket.
            let mut is_tcp = 0u32;
            let mut opt_len = 4u32;
            assert_eq!(
                com_call_slot(
                    client,
                    10,
                    0,
                    (&mut is_tcp as *mut u32) as u64,
                    (&mut opt_len as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(is_tcp, 1);
            let nodelay = 1u32;
            assert_eq!(
                com_call_slot(
                    client,
                    11,
                    0x35,
                    (&nodelay as *const u32) as u64,
                    4,
                ),
                S_OK
            );
            let client_vtbl = *(client as *const *const usize);
            let get_sock_fn: unsafe extern "win64" fn(*mut c_void) -> usize =
                std::mem::transmute(*client_vtbl.add(20));
            assert_ne!(get_sock_fn(client), INVALID_SOCKET);

            // Async send from client -> async receive on server (5-arg COM methods).
            let (cb_recv, st_recv, ev_recv) = make_cb(false);
            let mut rbuf = [0u8; 32];
            let server_vtbl = *(server as *const *const usize);
            let begin_recv_fn: unsafe extern "win64" fn(
                *mut c_void,
                *mut u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(*server_vtbl.add(7));
            assert_eq!(
                begin_recv_fn(
                    server,
                    rbuf.as_mut_ptr(),
                    rbuf.len() as u32,
                    cb_recv.as_ptr(),
                    null_mut(),
                ),
                S_OK
            );

            let (cb_send, st_send, ev_send) = make_cb(false);
            let msg = b"host115-tcp";
            let begin_send_fn: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(*client_vtbl.add(3));
            assert_eq!(
                begin_send_fn(
                    client,
                    msg.as_ptr(),
                    msg.len() as u32,
                    cb_send.as_ptr(),
                    null_mut(),
                ),
                S_OK
            );

            assert_eq!(WaitForSingleObject(ev_send, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_recv, 3000), WAIT_OBJECT_0);
            let res_send = st_send.last_result.lock().unwrap().take().unwrap();
            let res_recv = st_recv.last_result.lock().unwrap().take().unwrap();
            // Wrong-socket / wrong-kind End* rejection.
            assert_eq!(
                com_call_slot(server, 4 /* EndSend */, res_send.as_usize() as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(client, 4 /* EndSend */, res_send.as_usize() as u64, 0, 0),
                S_OK
            );
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    server,
                    8, // EndReceive
                    res_recv.as_usize() as u64,
                    (&mut got as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(got as usize, msg.len());
            assert_eq!(&rbuf[..msg.len()], msg);

            // Closing listener aborts a pending BeginAccept cleanly without hanging.
            let (cb_abort, st_abort, ev_abort) = make_cb(false);
            assert_eq!(
                com_call_slot(listener, 4 /* BeginAccept */, cb_abort.as_usize() as u64, 0, 0),
                S_OK
            );
            assert_eq!(com_call_slot(listener, 6 /* Close */, 0, 0, 0), S_OK);
            assert_eq!(WaitForSingleObject(ev_abort, 3000), WAIT_OBJECT_0);
            let res_abort = st_abort.last_result.lock().unwrap().take().unwrap();
            let mut aborted_sock: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    listener,
                    5,
                    res_abort.as_usize() as u64,
                    (&mut aborted_sock as *mut *mut c_void) as u64,
                    0,
                ),
                E_HANDLE
            );
            assert!(aborted_sock.is_null());

            let _ = com_call_slot(client, 9, 0, 0, 0);
            let _ = com_call_slot(server, 9, 0, 0, 0);
            com_call_release(client);
            com_call_release(server);
            com_call_release(listener);
            let _ = CloseHandle(ev_acc);
            let _ = CloseHandle(ev_conn);
            let _ = CloseHandle(ev_send);
            let _ = CloseHandle(ev_recv);
            let _ = CloseHandle(ev_abort);

            assert_eq!(MFShutdown(), S_OK);
        }
    }

    #[test]
    fn udp_socket_pair_even_odd_and_datagram_roundtrip() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            let mut local = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let flags = [0u32, 0u32];
            let mut socks: [*mut c_void; 2] = [null_mut(), null_mut()];
            assert_eq!(
                MFCreateUdpSockets(
                    null(),
                    0,
                    local.as_mut_ptr(),
                    flags.as_ptr(),
                    socks.as_mut_ptr(),
                    2,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                S_OK
            );
            assert!(!socks[0].is_null() && !socks[1].is_null());

            let p0 = query_socket_port(socks[0]).unwrap();
            let p1 = query_socket_port(socks[1]).unwrap();
            assert_eq!(p0 & 1, 0);
            assert_eq!(p1, p0 + 1);

            // Send datagram from socks[0] -> socks[1] via BeginMultipleSendTo / BeginReceiveFrom.
            let dest = make_sockaddr_v4(Ipv4Addr::LOCALHOST, p1);
            let (cb_r, st_r, ev_r) = make_cb(false);
            let mut rbuf = [0u8; 32];
            let mut from = [0u8; SOCKADDR_STORAGE_SIZE];
            let vtbl1 = *(socks[1] as *const *const usize);
            let begin_recv_from: unsafe extern "win64" fn(
                *mut c_void,
                *mut u8,
                u32,
                *mut u8,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vtbl1.add(18));
            assert_eq!(
                begin_recv_from(
                    socks[1],
                    rbuf.as_mut_ptr(),
                    rbuf.len() as u32,
                    from.as_mut_ptr(),
                    cb_r.as_ptr(),
                    null_mut(),
                ),
                S_OK
            );

            let (cb_s, st_s, ev_s) = make_cb(false);
            let p1_data = b"udp-";
            let p2_data = b"pair";
            let mut iovs = [0u8; MFNETIOBUFFER_SIZE * 2];
            iovs.as_mut_ptr().cast::<*const u8>().write_unaligned(p1_data.as_ptr());
            iovs.as_mut_ptr().add(8).cast::<u32>().write_unaligned(p1_data.len() as u32);
            iovs.as_mut_ptr()
                .add(MFNETIOBUFFER_SIZE)
                .cast::<*const u8>()
                .write_unaligned(p2_data.as_ptr());
            iovs.as_mut_ptr()
                .add(MFNETIOBUFFER_SIZE + 8)
                .cast::<u32>()
                .write_unaligned(p2_data.len() as u32);
            let vtbl0 = *(socks[0] as *const *const usize);
            let begin_msend_to: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                u32,
                *const u8,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vtbl0.add(16));
            assert_eq!(
                begin_msend_to(
                    socks[0],
                    iovs.as_ptr(),
                    2,
                    dest.as_ptr(),
                    cb_s.as_ptr(),
                    null_mut(),
                ),
                S_OK
            );

            assert_eq!(WaitForSingleObject(ev_s, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_r, 3000), WAIT_OBJECT_0);
            let res_s = st_s.last_result.lock().unwrap().take().unwrap();
            let res_r = st_r.last_result.lock().unwrap().take().unwrap();
            assert_eq!(
                com_call_slot(socks[0], 17 /* EndMultipleSendTo */, res_s.as_usize() as u64, 0, 0),
                S_OK
            );
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    socks[1],
                    19, // EndReceiveFrom
                    res_r.as_usize() as u64,
                    (&mut got as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(got, 8);
            assert_eq!(&rbuf[..8], b"udp-pair");
            assert_eq!(u16::from_be_bytes([from[2], from[3]]), p0);

            let _ = com_call_slot(socks[0], 9, 0, 0, 0);
            let _ = com_call_slot(socks[1], 9, 0, 0, 0);
            com_call_release(socks[0]);
            com_call_release(socks[1]);
            let _ = CloseHandle(ev_s);
            let _ = CloseHandle(ev_r);

            assert_eq!(MFShutdown(), S_OK);
        }
    }

    #[test]
    fn forged_com_and_async_ownership_hardening() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            // Forged stack ISocket with genuine socket_vtable() must be rejected across all methods.
            #[repr(C)]
            struct ForgedCom {
                _vtbl: *const usize,
                _refs: u32,
                _pad: u32,
                _bogus: usize,
            }
            let mut forged_sock = ForgedCom {
                _vtbl: socket_vtable().as_ptr(),
                _refs: 1,
                _pad: 0,
                _bogus: 0x4141_4141usize,
            };
            let fs_ptr = (&mut forged_sock as *mut ForgedCom).cast::<c_void>();
            assert_eq!(crate::com::com_call_add_ref(fs_ptr), 0);
            assert_eq!(com_call_release(fs_ptr), 0);
            let mut qi_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    fs_ptr,
                    0,
                    (&IID_IUnknown as *const Guid) as u64,
                    (&mut qi_out as *mut *mut c_void) as u64,
                    0,
                ),
                E_INVALIDARG
            );
            assert!(qi_out.is_null());
            assert_eq!(com_call_slot(fs_ptr, 9 /* Close */, 0, 0, 0), E_INVALIDARG);
            let sock_vtbl = socket_vtable();
            let get_sock_fn: unsafe extern "win64" fn(*mut c_void) -> usize =
                std::mem::transmute(sock_vtbl[20]);
            assert_eq!(get_sock_fn(fs_ptr), INVALID_SOCKET);

            // Forged stack ISocketListener with genuine listener_vtable().
            let mut forged_listener = ForgedCom {
                _vtbl: listener_vtable().as_ptr(),
                _refs: 1,
                _pad: 0,
                _bogus: 0x4242_4242usize,
            };
            let fl_ptr = (&mut forged_listener as *mut ForgedCom).cast::<c_void>();
            assert_eq!(crate::com::com_call_add_ref(fl_ptr), 0);
            assert_eq!(com_call_release(fl_ptr), 0);
            qi_out = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    fl_ptr,
                    0,
                    (&IID_IUnknown as *const Guid) as u64,
                    (&mut qi_out as *mut *mut c_void) as u64,
                    0,
                ),
                E_INVALIDARG
            );
            assert!(qi_out.is_null());
            assert_eq!(com_call_slot(fl_ptr, 3 /* Listen */, 4, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fl_ptr, 6 /* Close */, 0, 0, 0), E_INVALIDARG);

            // Create real TCP loopback socket & listener to verify cross-type COM
            // rejection and strict per-Begin/End operation kind ownership.
            let lo_v4 = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let mut sock_a: *mut c_void = null_mut();
            let mut listener: *mut c_void = null_mut();
            assert_eq!(MFCreateSocket(IPPROTO_TCP, lo_v4.as_ptr(), 0, &mut sock_a), S_OK);
            assert_eq!(MFCreateSocketListener(0, lo_v4.as_ptr(), &mut listener), S_OK);

            // Reject native ISocket / ISocketListener passed as IMFAsyncCallback or INATManager.
            let lo_w = wide_z("localhost");
            assert_eq!(MFBeginGetHostByName(lo_w.as_ptr(), sock_a, null_mut()), E_INVALIDARG);
            assert_eq!(MFBeginGetHostByName(lo_w.as_ptr(), listener, null_mut()), E_INVALIDARG);

            let mut udp_lo = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let udp_flags = [0u32];
            let mut udp_out: [*mut c_void; 1] = [null_mut()];
            let mut ext_out = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut cookie_out: [*mut c_void; 1] = [null_mut()];
            assert_eq!(
                MFCreateUdpSockets(
                    null(),
                    0,
                    udp_lo.as_mut_ptr(),
                    udp_flags.as_ptr(),
                    udp_out.as_mut_ptr(),
                    1,
                    sock_a,
                    ext_out.as_mut_ptr(),
                    cookie_out.as_mut_ptr(),
                ),
                E_INVALIDARG
            );

            // Reject forged stack IMFAsyncResult in MFEndGetHostByName & End*.
            let mut forged_ar = ForgedCom {
                _vtbl: socket_vtable().as_ptr(),
                _refs: 1,
                _pad: 0,
                _bogus: 0,
            };
            let far_ptr = (&mut forged_ar as *mut ForgedCom).cast::<c_void>();
            let mut addrs_out: *mut c_void = 1usize as *mut c_void;
            let mut count_out = 99u32;
            assert_eq!(MFEndGetHostByName(far_ptr, &mut addrs_out, &mut count_out), E_INVALIDARG);
            assert!(addrs_out.is_null() && count_out == 0);
            assert_eq!(com_call_slot(sock_a, 4 /* EndSend */, far_ptr as u64, 0, 0), E_INVALIDARG);
            let mut acc_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    listener,
                    5, // EndAccept
                    far_ptr as u64,
                    (&mut acc_out as *mut *mut c_void) as u64,
                    0,
                ),
                E_INVALIDARG
            );
            assert!(acc_out.is_null());

            // Connect pair and verify strict per-operation-kind End* ownership
            // (BeginSend must fail EndMultipleSend/EndMultipleSendTo; BeginReceive
            // must fail EndReceiveFrom; double End* returns MF_E_INVALIDREQUEST).
            let mut bound = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut blen = SOCKADDR_STORAGE_SIZE as u32;
            assert_eq!(
                com_call_slot(
                    listener,
                    7,
                    0,
                    bound.as_mut_ptr() as u64,
                    (&mut blen as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(listener, 3 /* Listen */, 4, 0, 0), S_OK);
            let (cb_acc, st_acc, ev_acc) = make_cb(false);
            let (cb_conn, st_conn, ev_conn) = make_cb(false);
            assert_eq!(com_call_slot(listener, 4, cb_acc.as_usize() as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(sock_a, 12, bound.as_ptr() as u64, cb_conn.as_usize() as u64, 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_acc, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_conn, 3000), WAIT_OBJECT_0);
            let res_acc = st_acc.last_result.lock().unwrap().take().unwrap();
            let res_conn = st_conn.last_result.lock().unwrap().take().unwrap();
            assert_eq!(com_call_slot(sock_a, 13, res_conn.as_usize() as u64, 0, 0), S_OK);
            let mut sock_b: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    listener,
                    5,
                    res_acc.as_usize() as u64,
                    (&mut sock_b as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );

            let (cb_r, st_r, ev_r) = make_cb(false);
            let (cb_s, st_s, ev_s) = make_cb(false);
            let mut rbuf = [0u8; 16];
            let begin_recv: unsafe extern "win64" fn(
                *mut c_void,
                *mut u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(sock_vtbl[7]);
            let begin_send: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(sock_vtbl[3]);
            assert_eq!(begin_recv(sock_b, rbuf.as_mut_ptr(), 16, cb_r.as_ptr(), null_mut()), S_OK);
            assert_eq!(begin_send(sock_a, b"ping".as_ptr(), 4, cb_s.as_ptr(), null_mut()), S_OK);
            assert_eq!(WaitForSingleObject(ev_s, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_r, 3000), WAIT_OBJECT_0);
            let res_s = st_s.last_result.lock().unwrap().take().unwrap();
            let res_r = st_r.last_result.lock().unwrap().take().unwrap();

            assert_eq!(com_call_slot(sock_a, 6 /* EndMultipleSend */, res_s.as_usize() as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(sock_a, 17 /* EndMultipleSendTo */, res_s.as_usize() as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(sock_a, 4 /* EndSend */, res_s.as_usize() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(sock_a, 4 /* EndSend */, res_s.as_usize() as u64, 0, 0), MF_E_INVALIDREQUEST);

            let mut got = 0u32;
            assert_eq!(
                com_call_slot(sock_b, 19 /* EndReceiveFrom */, res_r.as_usize() as u64, (&mut got as *mut u32) as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(sock_b, 8 /* EndReceive */, res_r.as_usize() as u64, (&mut got as *mut u32) as u64, 0),
                S_OK
            );
            assert_eq!(got, 4);
            assert_eq!(
                com_call_slot(sock_b, 8 /* EndReceive */, res_r.as_usize() as u64, (&mut got as *mut u32) as u64, 0),
                MF_E_INVALIDREQUEST
            );

            let _ = com_call_slot(sock_a, 9, 0, 0, 0);
            let _ = com_call_slot(sock_b, 9, 0, 0, 0);
            let _ = com_call_slot(listener, 6, 0, 0, 0);
            com_call_release(sock_a);
            com_call_release(sock_b);
            com_call_release(listener);
            for ev in [ev_acc, ev_conn, ev_r, ev_s] {
                let _ = CloseHandle(ev);
            }
            assert_eq!(MFShutdown(), S_OK);
        }
    }

    #[test]
    fn guest_socket_close_and_reuse_lifetime_hardening() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            let lo_v4 = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let mut listener: *mut c_void = null_mut();
            assert_eq!(MFCreateSocketListener(0, lo_v4.as_ptr(), &mut listener), S_OK);
            let mut bound = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut blen = SOCKADDR_STORAGE_SIZE as u32;
            assert_eq!(
                com_call_slot(listener, 7, 0, bound.as_mut_ptr() as u64, (&mut blen as *mut u32) as u64),
                S_OK
            );
            assert_eq!(com_call_slot(listener, 3 /* Listen */, 4, 0, 0), S_OK);

            let sock_vtbl = socket_vtable();
            let get_sock_fn: unsafe extern "win64" fn(*mut c_void) -> usize =
                std::mem::transmute(sock_vtbl[20]);
            let begin_send: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(sock_vtbl[3]);

            // 1. Guest directly calls ws2_32::closesocket(GetSocket()).
            let mut s_closed: *mut c_void = null_mut();
            assert_eq!(MFCreateSocket(IPPROTO_TCP, lo_v4.as_ptr(), 0, &mut s_closed), S_OK);
            let raw_closed = get_sock_fn(s_closed);
            assert_ne!(raw_closed, INVALID_SOCKET);
            assert_eq!(ws2_32::closesocket(raw_closed), 0);

            assert_eq!(get_sock_fn(s_closed), INVALID_SOCKET);
            let mut is_tcp = 0u32;
            let mut sz4 = 4u32;
            assert_eq!(
                com_call_slot(
                    s_closed,
                    10,
                    0,
                    (&mut is_tcp as *mut u32) as u64,
                    (&mut sz4 as *mut u32) as u64,
                ),
                E_HANDLE
            );
            let (cb_dummy, _, ev_dummy) = make_cb(false);
            assert_eq!(
                begin_send(s_closed, b"x".as_ptr(), 1, cb_dummy.as_ptr(), null_mut()),
                E_HANDLE
            );
            assert_eq!(com_call_slot(s_closed, 9 /* Close */, 0, 0, 0), S_OK);
            com_call_release(s_closed);

            // 2. Guest calls DisconnectEx(GetSocket(), NULL, TF_REUSE_SOCKET, 0)
            //    and then attempts wildcard 0.0.0.0 bind on the reused handle.
            let mut s_reuse: *mut c_void = null_mut();
            assert_eq!(MFCreateSocket(IPPROTO_TCP, lo_v4.as_ptr(), 0, &mut s_reuse), S_OK);
            let (cb_acc, st_acc, ev_acc) = make_cb(false);
            let (cb_conn, st_conn, ev_conn) = make_cb(false);
            assert_eq!(com_call_slot(listener, 4, cb_acc.as_usize() as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(s_reuse, 12, bound.as_ptr() as u64, cb_conn.as_usize() as u64, 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_acc, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_conn, 3000), WAIT_OBJECT_0);
            let res_acc = st_acc.last_result.lock().unwrap().take().unwrap();
            let res_conn = st_conn.last_result.lock().unwrap().take().unwrap();
            assert_eq!(com_call_slot(s_reuse, 13, res_conn.as_usize() as u64, 0, 0), S_OK);
            let mut srv: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(listener, 5, res_acc.as_usize() as u64, (&mut srv as *mut *mut c_void) as u64, 0),
                S_OK
            );

            let raw_reuse = get_sock_fn(s_reuse);
            assert_ne!(raw_reuse, INVALID_SOCKET);
            let disc_va = ws2_32::wsa_extension_target(crate::WsaExtension::DisconnectEx);
            assert_ne!(disc_va, 0);
            let disconnect_ex: unsafe extern "win64" fn(usize, *mut c_void, u32, u32) -> BOOL =
                std::mem::transmute(disc_va);
            assert_eq!(disconnect_ex(raw_reuse, null_mut(), 0x02 /* TF_REUSE_SOCKET */, 0), TRUE);

            // Unbound reused socket must not return stale remote addr (0x66) or allow I/O.
            let mut peer_buf = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut peer_len = SOCKADDR_STORAGE_SIZE as u32;
            assert_eq!(
                com_call_slot(
                    s_reuse,
                    10,
                    0x66,
                    peer_buf.as_mut_ptr() as u64,
                    (&mut peer_len as *mut u32) as u64,
                ),
                E_HANDLE
            );
            assert_eq!(
                begin_send(s_reuse, b"y".as_ptr(), 1, cb_dummy.as_ptr(), null_mut()),
                E_HANDLE
            );

            // Re-binding the reused handle to wildcard 0.0.0.0:0 must be rejected with WSAEACCES.
            let any_v4 = make_sockaddr_v4(Ipv4Addr::UNSPECIFIED, 0);
            assert_eq!(ws2_32::bind(raw_reuse, any_v4.as_ptr(), SOCKADDR_IN_SIZE as i32), 0);
            assert_eq!(
                begin_send(s_reuse, b"z".as_ptr(), 1, cb_dummy.as_ptr(), null_mut()),
                hresult_from_win32(WSAEACCES)
            );
            assert_eq!(get_sock_fn(s_reuse), INVALID_SOCKET);

            // Closing s_reuse must still cleanly close raw_reuse (no fd leak).
            assert_eq!(com_call_slot(s_reuse, 9 /* Close */, 0, 0, 0), S_OK);
            let mut ty = 0i32;
            let mut ty_len = 4i32;
            assert_eq!(
                ws2_32::getsockopt(
                    raw_reuse,
                    SOL_SOCKET,
                    SO_TYPE,
                    (&mut ty as *mut i32).cast::<u8>(),
                    &mut ty_len,
                ),
                SOCKET_ERROR
            );

            let _ = com_call_slot(srv, 9, 0, 0, 0);
            let _ = com_call_slot(listener, 6, 0, 0, 0);
            com_call_release(s_reuse);
            com_call_release(srv);
            com_call_release(listener);
            for ev in [ev_dummy, ev_acc, ev_conn] {
                let _ = CloseHandle(ev);
            }
            assert_eq!(MFShutdown(), S_OK);
        }
    }

    #[test]
    fn blocking_mode_and_shutdown_cancellation_hardening() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            let lo_v4 = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let mut listener: *mut c_void = null_mut();
            assert_eq!(MFCreateSocketListener(0, lo_v4.as_ptr(), &mut listener), S_OK);
            let mut bound = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut blen = SOCKADDR_STORAGE_SIZE as u32;
            assert_eq!(
                com_call_slot(listener, 7, 0, bound.as_mut_ptr() as u64, (&mut blen as *mut u32) as u64),
                S_OK
            );
            assert_eq!(com_call_slot(listener, 3, 4, 0, 0), S_OK);

            let mut client: *mut c_void = null_mut();
            assert_eq!(MFCreateSocket(IPPROTO_TCP, lo_v4.as_ptr(), 0, &mut client), S_OK);
            let (cb_acc, st_acc, ev_acc) = make_cb(false);
            let (cb_conn, st_conn, ev_conn) = make_cb(false);
            assert_eq!(com_call_slot(listener, 4, cb_acc.as_usize() as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(client, 12, bound.as_ptr() as u64, cb_conn.as_usize() as u64, 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_acc, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_conn, 3000), WAIT_OBJECT_0);
            let res_acc = st_acc.last_result.lock().unwrap().take().unwrap();
            let res_conn = st_conn.last_result.lock().unwrap().take().unwrap();
            assert_eq!(com_call_slot(client, 13, res_conn.as_usize() as u64, 0, 0), S_OK);
            let mut server: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(listener, 5, res_acc.as_usize() as u64, (&mut server as *mut *mut c_void) as u64, 0),
                S_OK
            );

            // Switch server socket into blocking mode via SetOptions(0x32, &1, 4)
            // (FIONBIO = 0) and verify pending BeginReceive still cancels promptly on Close().
            let blocking_on = 1u32;
            assert_eq!(
                com_call_slot(server, 11, 0x32, (&blocking_on as *const u32) as u64, 4),
                S_OK
            );
            let (cb_recv, st_recv, ev_recv) = make_cb(false);
            let mut rbuf = [0u8; 32];
            let begin_recv: unsafe extern "win64" fn(
                *mut c_void,
                *mut u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(socket_vtable()[7]);
            assert_eq!(begin_recv(server, rbuf.as_mut_ptr(), 32, cb_recv.as_ptr(), null_mut()), S_OK);
            assert_eq!(com_call_slot(server, 9 /* Close */, 0, 0, 0), S_OK);
            assert_eq!(WaitForSingleObject(ev_recv, 3000), WAIT_OBJECT_0);
            let res_recv = st_recv.last_result.lock().unwrap().take().unwrap();
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(server, 8, res_recv.as_usize() as u64, (&mut got as *mut u32) as u64, 0),
                hresult_from_win32(WSA_OPERATION_ABORTED)
            );

            // Pending BeginAccept must cancel on MFShutdown without injecting a
            // stale callback into a subsequent MFStartup generation.
            let (cb_stale, st_stale, ev_stale) = make_cb(false);
            assert_eq!(com_call_slot(listener, 4, cb_stale.as_usize() as u64, 0, 0), S_OK);
            assert_eq!(MFShutdown(), S_OK);
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            // Wait briefly for the retired worker to notice generation change and release its permit.
            for _ in 0..50 {
                if PENDING_SOCKET_IOS.load(Ordering::Acquire) == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(PENDING_SOCKET_IOS.load(Ordering::Acquire), 0);
            assert_eq!(st_stale.invoked.load(Ordering::Acquire), 0);

            let _ = com_call_slot(client, 9, 0, 0, 0);
            let _ = com_call_slot(listener, 6, 0, 0, 0);
            com_call_release(client);
            com_call_release(server);
            com_call_release(listener);
            for ev in [ev_acc, ev_conn, ev_recv, ev_stale] {
                let _ = CloseHandle(ev);
            }
            assert_eq!(MFShutdown(), S_OK);
        }
    }

    #[test]
    fn udp_bounds_even_odd_and_callback_hardening() {
        unsafe {
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);

            // 1. Explicit range starting on an odd port must still allocate an even/odd pair.
            let mut local = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let odd_range = [49301u32, 49320u32];
            let flags = [0u32, 0u32];
            let mut socks: [*mut c_void; 2] = [null_mut(), null_mut()];
            assert_eq!(
                MFCreateUdpSockets(
                    odd_range.as_ptr().cast::<u8>(),
                    1,
                    local.as_mut_ptr(),
                    flags.as_ptr(),
                    socks.as_mut_ptr(),
                    2,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                S_OK
            );
            let p0 = query_socket_port(socks[0]).unwrap();
            let p1 = query_socket_port(socks[1]).unwrap();
            assert_eq!(p0 & 1, 0);
            assert!(p0 >= 49302 && p1 == p0 + 1);
            let _ = com_call_slot(socks[0], 9, 0, 0, 0);
            let _ = com_call_slot(socks[1], 9, 0, 0, 0);
            com_call_release(socks[0]);
            com_call_release(socks[1]);

            // 2. Port 0 explicit range and inverted ranges must fail with MF_E_NET_UDP_BLOCKED.
            let zero_range = [0u32, 0u32];
            let mut single: [*mut c_void; 1] = [null_mut()];
            assert_eq!(
                MFCreateUdpSockets(
                    zero_range.as_ptr().cast::<u8>(),
                    1,
                    local.as_mut_ptr(),
                    flags.as_ptr(),
                    single.as_mut_ptr(),
                    1,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                MF_E_NET_UDP_BLOCKED
            );
            assert!(single[0].is_null());

            // 3. Single-port explicit range (cSockets == 1) works on odd ports too.
            let one_odd = [49331u32, 49331u32];
            assert_eq!(
                MFCreateUdpSockets(
                    one_odd.as_ptr().cast::<u8>(),
                    1,
                    local.as_mut_ptr(),
                    flags.as_ptr(),
                    single.as_mut_ptr(),
                    1,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(query_socket_port(single[0]).unwrap(), 49331);
            let _ = com_call_slot(single[0], 9, 0, 0, 0);
            com_call_release(single[0]);

            // 4. Malicious INATManager::CreateMapping mutating guest local_addr to 8.8.8.8
            //    must NOT bypass loopback-only binding.
            #[repr(C)]
            struct MutatingNat {
                _vtbl: *const usize,
                guest_local: *mut u8,
                calls: AtomicU32,
            }
            unsafe extern "win64" fn mnat_enabled(_this: *mut MutatingNat) -> BOOL {
                TRUE
            }
            unsafe extern "win64" fn mnat_create(
                this: *mut MutatingNat,
                local_arg: *const u8,
                _r8: u32,
                _r9: u32,
                ext_out: *mut u8,
                cookie_out: *mut *mut c_void,
            ) -> HRESULT {
                let n = &*this;
                let c = n.calls.fetch_add(1, Ordering::AcqRel) + 1;
                // Attempt TOCTOU mutation of caller's local_addr to 8.8.8.8.
                std::ptr::copy_nonoverlapping([8u8, 8, 8, 8].as_ptr(), n.guest_local.add(4), 4);
                std::ptr::copy_nonoverlapping(local_arg, ext_out, SOCKADDR_STORAGE_SIZE);
                cookie_out.write_unaligned((0x3000usize + c as usize) as *mut c_void);
                S_OK
            }
            unsafe extern "win64" fn mnat_delete(_this: *mut MutatingNat, _cookie: *mut c_void) -> HRESULT {
                S_OK
            }
            static MNAT_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            let vtbl = MNAT_VTBL.get_or_init(|| {
                register_vtable([
                    mnat_enabled as *const () as usize,
                    mnat_create as *const () as usize,
                    mnat_delete as *const () as usize,
                ])
            });

            let mut local_mut = make_sockaddr_v4(Ipv4Addr::LOCALHOST, 0);
            let mut nat = MutatingNat {
                _vtbl: vtbl.as_ptr(),
                guest_local: local_mut.as_mut_ptr(),
                calls: AtomicU32::new(0),
            };
            let mut ext_out = [0u8; SOCKADDR_STORAGE_SIZE * 2];
            let mut cookies: [*mut c_void; 2] = [null_mut(), null_mut()];
            socks = [null_mut(), null_mut()];
            assert_eq!(
                MFCreateUdpSockets(
                    odd_range.as_ptr().cast::<u8>(),
                    1,
                    local_mut.as_mut_ptr(),
                    flags.as_ptr(),
                    socks.as_mut_ptr(),
                    2,
                    (&mut nat as *mut MutatingNat).cast::<c_void>(),
                    ext_out.as_mut_ptr(),
                    cookies.as_mut_ptr(),
                ),
                S_OK
            );
            assert_eq!(nat.calls.load(Ordering::Acquire), 2);
            // Both sockets must still be bound strictly to 127.0.0.1 despite guest mutation.
            let mut actual0 = [0u8; SOCKADDR_STORAGE_SIZE];
            let mut len0 = SOCKADDR_STORAGE_SIZE as u32;
            assert_eq!(
                com_call_slot(socks[0], 10, 0x65, actual0.as_mut_ptr() as u64, (&mut len0 as *mut u32) as u64),
                S_OK
            );
            assert_eq!(&actual0[4..8], &[127, 0, 0, 1]);

            // 5. Bounds: oversized IO lengths & overlapping out-buffers rejected.
            let (cb_b, _, ev_b) = make_cb(false);
            let mut dummy_buf = [0u8; 64];
            let begin_send: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(socket_vtable()[3]);
            let begin_recv_from: unsafe extern "win64" fn(
                *mut c_void,
                *mut u8,
                u32,
                *mut u8,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(socket_vtable()[18]);
            assert_eq!(
                begin_send(socks[0], dummy_buf.as_ptr(), (MAX_IO_BYTES as u32) + 1, cb_b.as_ptr(), null_mut()),
                E_INVALIDARG
            );
            let mut overlap = [0u8; SOCKADDR_STORAGE_SIZE + 16];
            assert_eq!(
                begin_recv_from(
                    socks[0],
                    overlap.as_mut_ptr(),
                    32,
                    overlap.as_mut_ptr().add(8),
                    cb_b.as_ptr(),
                    null_mut(),
                ),
                E_INVALIDARG
            );
            // Mutated callback vtable between Begin* and completion must not be called.
            let mut_vtbl: [AtomicUsize; 5] = [
                AtomicUsize::new(cb_qi as *const () as usize),
                AtomicUsize::new(com_add_ref::<Arc<TestCbState>> as *const () as usize),
                AtomicUsize::new(com_release::<Arc<TestCbState>> as *const () as usize),
                AtomicUsize::new(cb_params as *const () as usize),
                AtomicUsize::new(cb_invoke as *const () as usize),
            ];
            let (_, mut_st, ev_mut) = make_cb(false);
            let mut_cb_obj = ComObj::new(mut_vtbl.as_ptr().cast::<usize>(), Arc::clone(&mut_st));
            let begin_recv: unsafe extern "win64" fn(
                *mut c_void,
                *mut u8,
                u32,
                *mut c_void,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(socket_vtable()[7]);
            assert_eq!(
                begin_recv(socks[1], dummy_buf.as_mut_ptr(), 32, mut_cb_obj.cast(), null_mut()),
                S_OK
            );
            // Corrupt Invoke slot (4) after BeginReceive accepted the callback.
            mut_vtbl[4].store(0x1000usize, Ordering::Release);
            assert_eq!(com_call_slot(socks[1], 9 /* Close */, 0, 0, 0), S_OK);
            for _ in 0..50 {
                if PENDING_SOCKET_IOS.load(Ordering::Acquire) == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(PENDING_SOCKET_IOS.load(Ordering::Acquire), 0);
            assert_eq!(mut_st.invoked.load(Ordering::Acquire), 0);
            ComObj::release(mut_cb_obj);

            let _ = com_call_slot(socks[0], 9, 0, 0, 0);
            com_call_release(socks[0]);
            com_call_release(socks[1]);
            let _ = CloseHandle(ev_b);
            let _ = CloseHandle(ev_mut);
            assert_eq!(MFShutdown(), S_OK);
        }
    }
}
