//! Retail Windows x64 `windows.networking.dll` ordinal `#1` export replacing
//! the sole remaining Wine 12 stub row in `db/wine12_exports.tsv`.
//!
//! # Static factual ABI evidence
//! Verified via read-only `llvm-objdump -p`, `-h`, `-s`, and `-d` against
//! Microsoft x64 `Windows.Networking.dll`
//! (SHA-256 `0420339649e4690aa849d40411d2be752fc3ac05097a83058cc2a0be98324624`,
//! 8 exports, ordinal base 1):
//!
//! - Ordinal `#1` (unnamed ordinal-only export, RVA `0x71670`):
//!   `HRESULT WINAPI MakeStreamSocketWithSocketHandle(SOCKET socket, UINT32 sessionKeyLength, const BYTE *sessionKey, PCWSTR remoteHostNameString, PCWSTR remoteServiceNameString, IStreamSocket **outSocket)`.
//!   - Reads 6 Win64 parameters (`%rcx` `socket`, 32-bit `%edx` `sessionKeyLength`,
//!     `%r8` `sessionKey`, `%r9` `remoteHostNameString`, `[rsp+0x28]`
//!     `remoteServiceNameString`, `[rsp+0x30]` `outSocket`).
//!   - Early validation (`0x180071697..0x1800716b2`) before touching `*outSocket`:
//!     returns `E_INVALIDARG` (`0x80070057`) when `outSocket == NULL`,
//!     `socket == INVALID_SOCKET` (`-1`), or `sessionKeyLength != 0 && sessionKey == NULL`.
//!     Otherwise zeros `*outSocket` (`0x1800716b2`) and calls
//!     `StreamSocketServer::MakeStreamSocketWithSocketHandle` (`0x18004b5dc`),
//!     then `QueryInterface(&IID_IStreamSocket, outSocket)` (`0x1800716de`,
//!     `{69A22CF3-FC7B-4857-AF38-F6E7DE6A5B49}` at `0x1800b94b8`) and releases the
//!     temporary server ref.
//!   - `StreamSocketServer::MakeStreamSocketWithSocketHandle` (`0x18004b5dc`):
//!     - When `remoteHostNameString != NULL`, parses/creates an `IHostName`
//!       (`Windows.Networking.HostName.dll!CreateHostNameFromString` at `0x18004b6ea`)
//!       and queries `IHostName::get_Type` (vtable offset `0x50` at `0x18004b71a`).
//!       Invalid hostname strings fail before taking ownership of `socket`.
//!       `HostNameType::Bluetooth` (`3`, `0x18004b756`) enters the `AF_BTH`
//!       (`0x20`) branch (`WSAStringToAddressW`), which is hardware-dependent
//!       and honestly fails here with `HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)`
//!       (`0x80070032`).
//!     - For IP sockets (`0x18004b97a`), takes ownership of `socket` in a
//!       refcounted wrapper whose destructor (`0x18002d050`) calls
//!       `WS2_32!closesocket` (`#3`), queries `WSAPROTOCOL_INFOW` via
//!       `getsockopt(SOL_SOCKET, SO_PROTOCOL_INFOW=0x2005)` (`0x18004be0a`,
//!       628 bytes, `iAddressFamily` at `+0x4c` / `76`, `iSocketType` at
//!       `+0x58` / `88`, `iProtocol` at `+0x5c` / `92` — verified against
//!       `ws2_32::SocketProtocol::write_info`), verifies IPv4/IPv6 TCP loopback
//!       on both local and remote endpoints via `getsockname` (`0x18002e9af`)
//!       and `getpeername` (`0x18002ebaf`) BEFORE applying `TCP_NODELAY = 1`
//!       (`0x18004c0f4`), rejects non-TCP or non-loopback sockets with
//!       `0x80070032` (`0x18003df92`), copies `sessionKey` bytes (capped at
//!       1 MiB) for `IStreamSocketInformation::get_SessionKey`, and populates
//!       `LocalAddress`/`LocalPort`/`RemoteAddress`/`RemotePort`/`RemoteHostName`/
//!       `RemoteServiceName` (`0x18003e00c..0x18003e2c1`).
//!   - `StreamSocketControl` defaults (`0x180039064..0x1800390a9`):
//!     `NoDelay = true`, `KeepAlive = false`, `OutboundBufferSizeInBytes = 0`,
//!     `QualityOfService = Normal (0)`, `OutboundUnicastHopLimit = 128 (0x80)`.
//!     Setters on a connected socket return `E_ILLEGAL_METHOD_CALL` (`0x8000000e`)
//!     and on a closed socket return `RO_E_CLOSED` (`0x80000013`) (`0x18004ea10`).
//!
//! # Scope and limitations
//! - Strictly restricted to connected guest-local WinSock (`ws2_32`) IPv4/IPv6
//!   TCP loopback sockets (both local and remote endpoints must be loopback);
//!   all other sockets are rejected with `HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)`
//!   before any socket option is modified. Zero host mutation, zero external
//!   network calls, zero Bluetooth/RFCOMM hardware.
//! - `IStreamSocket::UpgradeToSslAsync`,
//!   `IStreamSocketInformation::get_RoundTripTimeStatistics`, and
//!   `IStreamSocketInformation::get_BandwidthStatistics` honestly return
//!   `E_NOTIMPL` (no fake TLS upgrade, no fabricated telemetry).
//! - `IInputStream::ReadAsync` and `IOutputStream::WriteAsync` accept only
//!   genuine runtime `Windows.Storage.Streams.Buffer` objects (via
//!   `windows_storage::runtime_buffer_access`, zero untrusted COM dispatch),
//!   cap transfers at 16 MiB, and perform strictly nonblocking immediately-ready
//!   (including partial) I/O via `ws2_32::try_recv_nonblocking` /
//!   `ws2_32::try_send_nonblocking`, completing with
//!   `HRESULT_FROM_WIN32(WSAEWOULDBLOCK)` when nothing is immediately ready.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{
    guid, name_iid, register_vtable_once, Guid, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::kernel32::memory::{
    guest_io_accessible, read_guest_io_bytes, read_terminated_text, write_guest_io_bytes,
};
use crate::misc::combase::{
    interface::method as validated_com_method, rust_to_hstring, WindowsDeleteString,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::windows_networking_hostname::{create_host_name, HOST_NAME_TYPE_BLUETOOTH};
use crate::misc::windows_storage::{
    create_buffer, runtime_buffer_access, IID_IAsyncInfo,
    IID_IAsyncOperationWithProgress_IBuffer_UINT32, IID_IAsyncOperationWithProgress_UINT32_UINT32,
    IID_IAsyncOperation_boolean, IID_IClosable, IID_IInputStream, IID_IOutputStream, RO_E_CLOSED,
};
use crate::misc::ws2_32;
use crate::types::{
    err, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// WinRT IIDs, constants, caps, and error codes (windows.networking.sockets.idl)
// ---------------------------------------------------------------------------

pub(crate) const IID_IStreamSocket: Guid = guid("69a22cf3-fc7b-4857-af38-f6e7de6a5b49");
pub(crate) const IID_IStreamSocketControl: Guid = guid("fe25adf1-92ab-4af3-9992-0f4c85e36cc4");
pub(crate) const IID_IStreamSocketInformation: Guid = guid("3b80ae30-5e68-4205-88f0-dc85d2e25ded");

const RC_STREAM_SOCKET: &str = "Windows.Networking.Sockets.StreamSocket";
const RC_STREAM_SOCKET_CONTROL: &str = "Windows.Networking.Sockets.StreamSocketControl";
const RC_STREAM_SOCKET_INFO: &str = "Windows.Networking.Sockets.StreamSocketInformation";
const RC_INPUT_STREAM: &str = "Windows.Storage.Streams.IInputStream";
const RC_OUTPUT_STREAM: &str = "Windows.Storage.Streams.IOutputStream";

const E_ILLEGAL_METHOD_CALL: HRESULT = 0x8000_000Eu32 as i32;
const HRESULT_ERROR_NOT_SUPPORTED: HRESULT = 0x8007_0032u32 as i32;

const INVALID_SOCKET_HANDLE: usize = usize::MAX;
const SOL_SOCKET_WIN: i32 = 0xffff;
const SO_PROTOCOL_INFOW_WIN: i32 = 0x2005;
const IPPROTO_TCP_WIN: i32 = 6;
const TCP_NODELAY_WIN: i32 = 1;
const AF_INET_WIN: i32 = 2;
const AF_INET6_WIN: i32 = 23;
const SOCK_STREAM_WIN: i32 = 1;
const WSAEWOULDBLOCK_WIN: i32 = 10035;

// Verified against `ws2_32::WSA_PROTOCOL_INFOW_SIZE` (628) and
// `ws2_32::SocketProtocol::write_info` (`put(76, family)`, `put(88, sock_type)`,
// `put(92, protocol)`).
const WSAPROTOCOL_INFOW_BYTES: usize = 0x274;
const WSAPROTOCOL_INFO_FAMILY_OFF: usize = 76;
const WSAPROTOCOL_INFO_TYPE_OFF: usize = 88;
const WSAPROTOCOL_INFO_PROTOCOL_OFF: usize = 92;

const SOCKADDR_STORAGE_BYTES: usize = 0x80;
const RTT_STATISTICS_BYTES: usize = 16;
const BANDWIDTH_STATISTICS_BYTES: usize = 40;

const INPUT_STREAM_OPTIONS_PARTIAL: u32 = 1;
const INPUT_STREAM_OPTIONS_READ_AHEAD: u32 = 2;
const INPUT_STREAM_OPTIONS_VALID_MASK: u32 =
    INPUT_STREAM_OPTIONS_PARTIAL | INPUT_STREAM_OPTIONS_READ_AHEAD;

const MAX_SESSION_KEY_BYTES: usize = 1024 * 1024; // 1 MiB
const MAX_STREAM_IO_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
const MAX_HOST_NAME_UNITS: usize = 4096;
const MAX_SERVICE_NAME_UNITS: usize = 4096;

static NEXT_SOCKET_ASYNC_ID: AtomicU32 = AtomicU32::new(1);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IStreamSocket, "IStreamSocket");
        name_iid(IID_IStreamSocketControl, "IStreamSocketControl");
        name_iid(IID_IStreamSocketInformation, "IStreamSocketInformation");
    });
}

#[inline]
fn hresult_from_win32(code: i32) -> HRESULT {
    if code <= 0 {
        code
    } else {
        (0x8007_0000u32 | ((code as u32) & 0xffff)) as HRESULT
    }
}

// ---------------------------------------------------------------------------
// Validated guest memory & COM helpers (zero raw deref / zero unchecked slots)
// ---------------------------------------------------------------------------

unsafe fn check_guest_out_bytes(out: *mut u8, len: usize) -> Result<(), HRESULT> {
    if out.is_null() || !guest_io_accessible(out as usize, len, true) {
        return Err(E_POINTER);
    }
    Ok(())
}

unsafe fn read_guest_guid(p: *const Guid) -> Result<Guid, HRESULT> {
    if p.is_null() || !guest_io_accessible(p as usize, std::mem::size_of::<Guid>(), false) {
        return Err(E_POINTER);
    }
    let mut bytes = [0u8; 16];
    read_guest_io_bytes(p as *const u8, &mut bytes).map_err(|_| E_POINTER)?;
    Ok(Guid::from_bytes(bytes))
}

unsafe fn write_guest_bytes(out: *mut u8, bytes: &[u8]) -> HRESULT {
    if out.is_null() || !guest_io_accessible(out as usize, bytes.len(), true) {
        return E_POINTER;
    }
    if write_guest_io_bytes(out, bytes).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe fn write_guest_u8(out: *mut u8, val: u8) -> HRESULT {
    write_guest_bytes(out, &[val])
}

unsafe fn write_guest_u32(out: *mut u32, val: u32) -> HRESULT {
    write_guest_bytes(out as *mut u8, &val.to_ne_bytes())
}

unsafe fn write_guest_i32(out: *mut i32, val: i32) -> HRESULT {
    write_guest_bytes(out as *mut u8, &val.to_ne_bytes())
}

unsafe fn write_guest_usize(out: *mut usize, val: usize) -> HRESULT {
    write_guest_bytes(out as *mut u8, &val.to_ne_bytes())
}

unsafe fn write_guest_ptr<T>(out: *mut *mut T, val: *mut T) -> HRESULT {
    write_guest_bytes(out as *mut u8, &(val as usize).to_ne_bytes())
}

unsafe fn write_guest_null_out<T>(out: *mut *mut T) -> Result<(), HRESULT> {
    let hr = write_guest_ptr(out, std::ptr::null_mut());
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn write_guest_hstring(s: &str, out: *mut usize) -> HRESULT {
    if check_guest_out_bytes(out as *mut u8, std::mem::size_of::<usize>()).is_err() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            let hr = write_guest_usize(out, h);
            if hr < 0 {
                let _ = WindowsDeleteString(h);
            }
            hr
        }
        Err(hr) => {
            let _ = write_guest_usize(out, 0);
            hr
        }
    }
}

unsafe fn write_guest_iids(
    iids: &[Guid],
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if check_guest_out_bytes(count_out as *mut u8, std::mem::size_of::<u32>()).is_err()
        || check_guest_out_bytes(iids_out as *mut u8, std::mem::size_of::<*mut Guid>()).is_err()
    {
        return E_POINTER;
    }
    if iids.is_empty() {
        if write_guest_u32(count_out, 0) < 0 || write_guest_ptr(iids_out, std::ptr::null_mut()) < 0
        {
            return E_POINTER;
        }
        return S_OK;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        let _ = write_guest_u32(count_out, 0);
        let _ = write_guest_ptr(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (idx, &g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), g);
    }
    if write_guest_u32(count_out, iids.len() as u32) < 0 || write_guest_ptr(iids_out, mem) < 0 {
        CoTaskMemFree(mem as *mut c_void);
        return E_POINTER;
    }
    S_OK
}

unsafe fn write_guest_trust_level(out: *mut i32) -> HRESULT {
    write_guest_i32(out, 0) // BaseTrust
}

fn read_guest_wide_string(ptr: *const u16, max_units: usize) -> Result<String, HRESULT> {
    read_terminated_text(ptr as usize, true, max_units).map_err(|code| match code {
        err::ERROR_NOACCESS => E_POINTER,
        err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
        err::ERROR_INSUFFICIENT_BUFFER => E_INVALIDARG,
        _ => E_INVALIDARG,
    })
}

unsafe fn com_add_ref_checked(ptr: *mut c_void) -> Result<(), HRESULT> {
    let add_ref = validated_com_method(ptr, 1)?;
    let _ = crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
    Ok(())
}

unsafe fn com_release_checked(ptr: *mut c_void) {
    if !ptr.is_null() {
        if let Ok(release) = validated_com_method(ptr, 2) {
            let _ = crate::call_guest8(release, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

/// RAII guard for a WinSock `SOCKET` once ownership transfers into the wrapper.
struct OwnedSocket(Option<usize>);

impl OwnedSocket {
    fn new(socket: usize) -> Self {
        Self(Some(socket))
    }

    fn take(mut self) -> usize {
        self.0.take().unwrap_or(INVALID_SOCKET_HANDLE)
    }
}

impl Drop for OwnedSocket {
    fn drop(&mut self) {
        if let Some(s) = self.0.take() {
            if s != INVALID_SOCKET_HANDLE {
                unsafe {
                    let _ = ws2_32::closesocket(s);
                }
            }
        }
    }
}

/// RAII guard for an owned runtime-created `IHostName*` COM pointer.
struct OwnedHostName(*mut c_void);

impl OwnedHostName {
    fn into_raw(self) -> usize {
        let ptr = self.0 as usize;
        std::mem::forget(self);
        ptr
    }
}

impl Drop for OwnedHostName {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                com_release_checked(self.0);
            }
        }
    }
}

/// Parse a Windows `SOCKADDR_IN` or `SOCKADDR_IN6` returned by `ws2_32` and
/// strictly require a matching family, non-zero port, and loopback IP address
/// (`127.0.0.0/8`, `::1`, or IPv4-mapped `::ffff:127.0.0.0/104`).
fn parse_loopback_sockaddr(
    sa: &[u8],
    len: usize,
    expected_family: i32,
) -> Result<(String, u16), HRESULT> {
    if len > sa.len() || len < 4 {
        return Err(HRESULT_ERROR_NOT_SUPPORTED);
    }
    let family = u16::from_le_bytes([sa[0], sa[1]]) as i32;
    if family != expected_family {
        return Err(HRESULT_ERROR_NOT_SUPPORTED);
    }
    let port = u16::from_be_bytes([sa[2], sa[3]]);
    if port == 0 {
        return Err(HRESULT_ERROR_NOT_SUPPORTED);
    }
    match family {
        AF_INET_WIN => {
            if len < 16 {
                return Err(HRESULT_ERROR_NOT_SUPPORTED);
            }
            let addr = Ipv4Addr::new(sa[4], sa[5], sa[6], sa[7]);
            if !addr.is_loopback() {
                return Err(HRESULT_ERROR_NOT_SUPPORTED);
            }
            Ok((addr.to_string(), port))
        }
        AF_INET6_WIN => {
            if len < 28 {
                return Err(HRESULT_ERROR_NOT_SUPPORTED);
            }
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&sa[8..24]);
            let addr = Ipv6Addr::from(octets);
            let is_loopback =
                addr.is_loopback() || addr.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback());
            if !is_loopback {
                return Err(HRESULT_ERROR_NOT_SUPPORTED);
            }
            Ok((addr.to_string(), port))
        }
        _ => Err(HRESULT_ERROR_NOT_SUPPORTED),
    }
}

// ---------------------------------------------------------------------------
// Hardened completed `IAsyncOperation<T>` / `IAsyncOperationWithProgress<T,P>`
// (validated guest outputs + validated callback vtable slots)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum SocketAsyncResult {
    Bool(u8),
    U32(u32),
    /// Genuine runtime `Windows.Storage.Streams.Buffer` (`IBuffer*`) or `0`.
    Buffer(usize),
}

struct RetainedHandler(usize);

impl RetainedHandler {
    unsafe fn retain(ptr: *mut c_void) -> Result<Arc<Self>, HRESULT> {
        // Validate AddRef (slot 1), Release (slot 2), and Invoke (slot 3) up front.
        let add_ref = validated_com_method(ptr, 1)?;
        let _release = validated_com_method(ptr, 2)?;
        let _invoke = validated_com_method(ptr, 3)?;
        let _ = crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Arc::new(Self(ptr as usize)))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for RetainedHandler {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                com_release_checked(self.0 as *mut c_void);
            }
        }
    }
}

#[repr(C)]
struct SocketAsyncOp {
    vtbl_op: *const usize,
    vtbl_info: *const usize,
    refs: AtomicU32,
    op_iid: Guid,
    id: u32,
    hr: HRESULT,
    result: SocketAsyncResult,
    completed_handler: Mutex<Option<Arc<RetainedHandler>>>,
    progress_handler: Mutex<Option<Arc<RetainedHandler>>>,
    closed: AtomicBool,
}

impl Drop for SocketAsyncOp {
    fn drop(&mut self) {
        if let SocketAsyncResult::Buffer(p) = self.result {
            if p != 0 {
                unsafe {
                    com_release_checked(p as *mut c_void);
                }
            }
        }
        let ch = self
            .completed_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(ch);
        let ph = self
            .progress_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(ph);
    }
}

static ASYNC_OP_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static ASYNC_OP_PROG_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static ASYNC_INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

unsafe fn async_from_info(p: *mut c_void) -> Option<*mut SocketAsyncOp> {
    if p.is_null() {
        return None;
    }
    Some((p as *mut u8).sub(std::mem::offset_of!(SocketAsyncOp, vtbl_info)) as *mut SocketAsyncOp)
}

unsafe extern "win64" fn ao_qi(
    this: *mut SocketAsyncOp,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(ppv) {
        return hr;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == (*this).op_iid
    {
        ao_add_ref(this);
        let hr = write_guest_ptr(ppv, this as *mut c_void);
        if hr < 0 {
            ao_release(this);
        }
        hr
    } else if iid == IID_IAsyncInfo {
        ao_add_ref(this);
        let iface = std::ptr::addr_of_mut!((*this).vtbl_info) as *mut c_void;
        let hr = write_guest_ptr(ppv, iface);
        if hr < 0 {
            ao_release(this);
        }
        hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ao_add_ref(this: *mut SocketAsyncOp) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ao_release(this: *mut SocketAsyncOp) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ao_get_iids(
    this: *mut SocketAsyncOp,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_iids(&[(*this).op_iid, IID_IAsyncInfo], c, i)
}

unsafe extern "win64" fn ao_get_rcn(this: *mut SocketAsyncOp, o: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if write_guest_usize(o, 0) < 0 {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ao_get_trust(this: *mut SocketAsyncOp, o: *mut i32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_trust_level(o)
}

unsafe extern "win64" fn ao_put_progress(
    this: *mut SocketAsyncOp,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let retained = if handler.is_null() {
        None
    } else {
        match RetainedHandler::retain(handler) {
            Ok(h) => Some(h),
            Err(hr) => return hr,
        }
    };
    let prev = {
        let mut g = (*this)
            .progress_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, retained)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ao_get_progress(
    this: *mut SocketAsyncOp,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    let guard = {
        let g = (*this)
            .progress_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.as_ref().map(Arc::clone)
    };
    if let Some(h) = guard {
        let p = h.as_ptr();
        if let Err(hr) = com_add_ref_checked(p) {
            return hr;
        }
        let hr = write_guest_ptr(out, p);
        if hr < 0 {
            com_release_checked(p);
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn ao_put_completed(
    this: *mut SocketAsyncOp,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let retained = if handler.is_null() {
        None
    } else {
        match RetainedHandler::retain(handler) {
            Ok(h) => Some(h),
            Err(hr) => return hr,
        }
    };
    let invoke_guard = retained.as_ref().map(Arc::clone);
    let prev = {
        let mut g = (*this)
            .completed_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, retained)
    };
    drop(prev);
    // Already completed: invoke validated completion delegate outside any lock
    // while keeping both `this` and the delegate alive.
    if let Some(h) = invoke_guard {
        ao_add_ref(this);
        let status: u64 = if (*this).hr >= 0 { 1 } else { 3 }; // Completed / Error
        if let Ok(invoke) = validated_com_method(h.as_ptr(), 3) {
            let _ = crate::call_guest8(
                invoke,
                h.as_ptr() as u64,
                this as u64,
                status,
                0,
                0,
                0,
                0,
                0,
            );
        }
        drop(h);
        ao_release(this);
    }
    S_OK
}

unsafe extern "win64" fn ao_get_completed(
    this: *mut SocketAsyncOp,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    let guard = {
        let g = (*this)
            .completed_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.as_ref().map(Arc::clone)
    };
    if let Some(h) = guard {
        let p = h.as_ptr();
        if let Err(hr) = com_add_ref_checked(p) {
            return hr;
        }
        let hr = write_guest_ptr(out, p);
        if hr < 0 {
            com_release_checked(p);
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn ao_get_results(this: *mut SocketAsyncOp, out: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let needed = match (*this).result {
        SocketAsyncResult::Bool(_) => 1,
        SocketAsyncResult::U32(_) => 4,
        SocketAsyncResult::Buffer(_) => std::mem::size_of::<*mut c_void>(),
    };
    if let Err(hr) = check_guest_out_bytes(out as *mut u8, needed) {
        return hr;
    }
    if (*this).closed.load(Ordering::Acquire) {
        return RO_E_CLOSED;
    }
    if (*this).hr < 0 {
        return (*this).hr;
    }
    match (*this).result {
        SocketAsyncResult::Bool(b) => write_guest_u8(out as *mut u8, b),
        SocketAsyncResult::U32(v) => write_guest_u32(out as *mut u32, v),
        SocketAsyncResult::Buffer(p) => {
            if p != 0 {
                if let Err(hr) = runtime_buffer_access(p as *mut c_void, true, |_, _, _| Ok(())) {
                    return hr;
                }
            }
            let hr = write_guest_ptr(out as *mut *mut c_void, p as *mut c_void);
            if hr < 0 && p != 0 {
                com_release_checked(p as *mut c_void);
            }
            hr
        }
    }
}

unsafe extern "win64" fn ai_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    ao_qi(this, r, o)
}
unsafe extern "win64" fn ai_add_ref(p: *mut c_void) -> u32 {
    let Some(this) = async_from_info(p) else {
        return 0;
    };
    ao_add_ref(this)
}
unsafe extern "win64" fn ai_release(p: *mut c_void) -> u32 {
    let Some(this) = async_from_info(p) else {
        return 0;
    };
    ao_release(this)
}
unsafe extern "win64" fn ai_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    ao_get_iids(this, c, i)
}
unsafe extern "win64" fn ai_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    ao_get_rcn(this, o)
}
unsafe extern "win64" fn ai_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    ao_get_trust(this, o)
}
unsafe extern "win64" fn ai_get_id(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    write_guest_u32(out, (*this).id)
}
unsafe extern "win64" fn ai_get_status(p: *mut c_void, out: *mut i32) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    let status = if (*this).hr >= 0 { 1 } else { 3 }; // Completed / Error
    write_guest_i32(out, status)
}
unsafe extern "win64" fn ai_get_error_code(p: *mut c_void, out: *mut HRESULT) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    let hr = (*this).hr;
    write_guest_i32(out, if hr >= 0 { S_OK } else { hr })
}
unsafe extern "win64" fn ai_cancel(p: *mut c_void) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    S_OK
}
unsafe extern "win64" fn ai_close(p: *mut c_void) -> HRESULT {
    let Some(this) = async_from_info(p) else {
        return E_POINTER;
    };
    (*this).closed.store(true, Ordering::Release);
    S_OK
}

fn async_op_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_OP_VTBL, || {
        [
            ao_qi as *const () as usize,
            ao_add_ref as *const () as usize,
            ao_release as *const () as usize,
            ao_get_iids as *const () as usize,
            ao_get_rcn as *const () as usize,
            ao_get_trust as *const () as usize,
            ao_put_completed as *const () as usize,
            ao_get_completed as *const () as usize,
            ao_get_results as *const () as usize,
        ]
    })
}

fn async_op_prog_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_OP_PROG_VTBL, || {
        [
            ao_qi as *const () as usize,
            ao_add_ref as *const () as usize,
            ao_release as *const () as usize,
            ao_get_iids as *const () as usize,
            ao_get_rcn as *const () as usize,
            ao_get_trust as *const () as usize,
            ao_put_progress as *const () as usize,
            ao_get_progress as *const () as usize,
            ao_put_completed as *const () as usize,
            ao_get_completed as *const () as usize,
            ao_get_results as *const () as usize,
        ]
    })
}

fn async_info_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_INFO_VTBL, || {
        [
            ai_qi as *const () as usize,
            ai_add_ref as *const () as usize,
            ai_release as *const () as usize,
            ai_get_iids as *const () as usize,
            ai_get_rcn as *const () as usize,
            ai_get_trust as *const () as usize,
            ai_get_id as *const () as usize,
            ai_get_status as *const () as usize,
            ai_get_error_code as *const () as usize,
            ai_cancel as *const () as usize,
            ai_close as *const () as usize,
        ]
    })
}

fn create_socket_async_op(
    op_iid: Guid,
    has_progress: bool,
    hr: HRESULT,
    result: SocketAsyncResult,
) -> *mut c_void {
    Box::into_raw(Box::new(SocketAsyncOp {
        vtbl_op: if has_progress {
            async_op_prog_vtbl()
        } else {
            async_op_vtbl()
        },
        vtbl_info: async_info_vtbl(),
        refs: AtomicU32::new(1),
        op_iid,
        id: NEXT_SOCKET_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        hr,
        result,
        completed_handler: Mutex::new(None),
        progress_handler: Mutex::new(None),
        closed: AtomicBool::new(false),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Shared state for StreamSocket, Control, Information, Input/Output Streams
// ---------------------------------------------------------------------------

struct StreamSocketCore {
    socket: AtomicUsize,
    closed: AtomicBool,
    // Control defaults matching retail StreamSocketControl ctor (0x180039064..0x1800390a9).
    no_delay: bool,
    keep_alive: bool,
    outbound_buffer_size: u32,
    quality_of_service: i32,
    outbound_unicast_hop_limit: u8,
    // Connection information (owned runtime IHostName* refs released in Drop).
    local_address: usize,
    local_port: String,
    remote_address: usize,
    remote_port: String,
    remote_host_name: usize,
    remote_service_name: String,
    protection_level: i32,
    session_key: Vec<u8>,
}

impl StreamSocketCore {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn current_socket(&self) -> Option<usize> {
        if self.is_closed() {
            return None;
        }
        let s = self.socket.load(Ordering::Acquire);
        (s != INVALID_SOCKET_HANDLE).then_some(s)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let prev = self.socket.swap(INVALID_SOCKET_HANDLE, Ordering::AcqRel);
        if prev != INVALID_SOCKET_HANDLE {
            unsafe {
                let _ = ws2_32::closesocket(prev);
            }
        }
    }
}

impl Drop for StreamSocketCore {
    fn drop(&mut self) {
        self.close();
        unsafe {
            if self.local_address != 0 {
                com_release_checked(self.local_address as *mut c_void);
            }
            if self.remote_address != 0 {
                com_release_checked(self.remote_address as *mut c_void);
            }
            if self.remote_host_name != 0 {
                com_release_checked(self.remote_host_name as *mut c_void);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// `IStreamSocketControl`
// ---------------------------------------------------------------------------

#[repr(C)]
struct StreamSocketControlObj {
    vtbl: *const usize,
    refs: AtomicU32,
    core: Arc<StreamSocketCore>,
}

static CONTROL_VTBL: OnceLock<[usize; 16]> = OnceLock::new();

unsafe extern "win64" fn ctrl_qi(
    this: *mut StreamSocketControlObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(ppv) {
        return hr;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IStreamSocketControl
    {
        ctrl_add_ref(this);
        let hr = write_guest_ptr(ppv, this as *mut c_void);
        if hr < 0 {
            ctrl_release(this);
        }
        hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ctrl_add_ref(this: *mut StreamSocketControlObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ctrl_release(this: *mut StreamSocketControlObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ctrl_get_iids(
    this: *mut StreamSocketControlObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_iids(&[IID_IStreamSocketControl], c, i)
}

unsafe extern "win64" fn ctrl_get_rcn(
    this: *mut StreamSocketControlObj,
    out: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(RC_STREAM_SOCKET_CONTROL, out)
}

unsafe extern "win64" fn ctrl_get_trust(
    this: *mut StreamSocketControlObj,
    out: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_trust_level(out)
}

unsafe extern "win64" fn ctrl_get_no_delay(
    this: *mut StreamSocketControlObj,
    out: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_u8(out, u8::from((*this).core.as_ref().no_delay))
}

unsafe extern "win64" fn ctrl_put_connected_only(
    this: *mut StreamSocketControlObj,
    _val: usize,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    // Retail 0x18004ea10: connected sockets reject control mutation with
    // E_ILLEGAL_METHOD_CALL, and closed sockets return RO_E_CLOSED.
    if (*this).core.is_closed() {
        RO_E_CLOSED
    } else {
        E_ILLEGAL_METHOD_CALL
    }
}

unsafe extern "win64" fn ctrl_get_keep_alive(
    this: *mut StreamSocketControlObj,
    out: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_u8(out, u8::from((*this).core.as_ref().keep_alive))
}

unsafe extern "win64" fn ctrl_get_outbound_buf(
    this: *mut StreamSocketControlObj,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_u32(out, (*this).core.as_ref().outbound_buffer_size)
}

unsafe extern "win64" fn ctrl_get_qos(this: *mut StreamSocketControlObj, out: *mut i32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_i32(out, (*this).core.as_ref().quality_of_service)
}

unsafe extern "win64" fn ctrl_get_hop_limit(
    this: *mut StreamSocketControlObj,
    out: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_u8(out, (*this).core.as_ref().outbound_unicast_hop_limit)
}

fn control_vtbl() -> *const usize {
    register_vtable_once(&CONTROL_VTBL, || {
        [
            ctrl_qi as *const () as usize,
            ctrl_add_ref as *const () as usize,
            ctrl_release as *const () as usize,
            ctrl_get_iids as *const () as usize,
            ctrl_get_rcn as *const () as usize,
            ctrl_get_trust as *const () as usize,
            ctrl_get_no_delay as *const () as usize,
            ctrl_put_connected_only as *const () as usize,
            ctrl_get_keep_alive as *const () as usize,
            ctrl_put_connected_only as *const () as usize,
            ctrl_get_outbound_buf as *const () as usize,
            ctrl_put_connected_only as *const () as usize,
            ctrl_get_qos as *const () as usize,
            ctrl_put_connected_only as *const () as usize,
            ctrl_get_hop_limit as *const () as usize,
            ctrl_put_connected_only as *const () as usize,
        ]
    })
}

fn create_control(core: Arc<StreamSocketCore>) -> *mut c_void {
    Box::into_raw(Box::new(StreamSocketControlObj {
        vtbl: control_vtbl(),
        refs: AtomicU32::new(1),
        core,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `IStreamSocketInformation`
// ---------------------------------------------------------------------------

#[repr(C)]
struct StreamSocketInfoObj {
    vtbl: *const usize,
    refs: AtomicU32,
    core: Arc<StreamSocketCore>,
}

static INFO_VTBL: OnceLock<[usize; 16]> = OnceLock::new();

unsafe extern "win64" fn info_qi(
    this: *mut StreamSocketInfoObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(ppv) {
        return hr;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IStreamSocketInformation
    {
        info_add_ref(this);
        let hr = write_guest_ptr(ppv, this as *mut c_void);
        if hr < 0 {
            info_release(this);
        }
        hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn info_add_ref(this: *mut StreamSocketInfoObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn info_release(this: *mut StreamSocketInfoObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn info_get_iids(
    this: *mut StreamSocketInfoObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_iids(&[IID_IStreamSocketInformation], c, i)
}

unsafe extern "win64" fn info_get_rcn(this: *mut StreamSocketInfoObj, out: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(RC_STREAM_SOCKET_INFO, out)
}

unsafe extern "win64" fn info_get_trust(this: *mut StreamSocketInfoObj, out: *mut i32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_trust_level(out)
}

unsafe fn write_retained_com_out(ptr_addr: usize, out: *mut *mut c_void) -> HRESULT {
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    if ptr_addr != 0 {
        let p = ptr_addr as *mut c_void;
        if let Err(hr) = com_add_ref_checked(p) {
            return hr;
        }
        let hr = write_guest_ptr(out, p);
        if hr < 0 {
            com_release_checked(p);
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn info_get_local_address(
    this: *mut StreamSocketInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_retained_com_out((*this).core.as_ref().local_address, out)
}

unsafe extern "win64" fn info_get_local_port(
    this: *mut StreamSocketInfoObj,
    out: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(&(*this).core.as_ref().local_port, out)
}

unsafe extern "win64" fn info_get_remote_host_name(
    this: *mut StreamSocketInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_retained_com_out((*this).core.as_ref().remote_host_name, out)
}

unsafe extern "win64" fn info_get_remote_address(
    this: *mut StreamSocketInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_retained_com_out((*this).core.as_ref().remote_address, out)
}

unsafe extern "win64" fn info_get_remote_service_name(
    this: *mut StreamSocketInfoObj,
    out: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(&(*this).core.as_ref().remote_service_name, out)
}

unsafe extern "win64" fn info_get_remote_port(
    this: *mut StreamSocketInfoObj,
    out: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(&(*this).core.as_ref().remote_port, out)
}

unsafe extern "win64" fn info_get_rtt_stats(
    this: *mut StreamSocketInfoObj,
    out: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = check_guest_out_bytes(out, RTT_STATISTICS_BYTES) {
        return hr;
    }
    // Do not fabricate TCP RTT telemetry.
    E_NOTIMPL
}

unsafe extern "win64" fn info_get_bandwidth_stats(
    this: *mut StreamSocketInfoObj,
    out: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = check_guest_out_bytes(out, BANDWIDTH_STATISTICS_BYTES) {
        return hr;
    }
    // Do not fabricate TCP bandwidth estimation telemetry.
    E_NOTIMPL
}

unsafe extern "win64" fn info_get_protection_level(
    this: *mut StreamSocketInfoObj,
    out: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_i32(out, (*this).core.as_ref().protection_level)
}

unsafe extern "win64" fn info_get_session_key(
    this: *mut StreamSocketInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    let key = &(*this).core.as_ref().session_key;
    if key.is_empty() {
        return S_OK;
    }
    let Ok(len) = u32::try_from(key.len()) else {
        return E_OUTOFMEMORY;
    };
    match create_buffer(len, key) {
        Ok(buf) => {
            let hr = write_guest_ptr(out, buf);
            if hr < 0 {
                com_release_checked(buf);
            }
            hr
        }
        Err(hr) => hr,
    }
}

fn info_vtbl() -> *const usize {
    register_vtable_once(&INFO_VTBL, || {
        [
            info_qi as *const () as usize,
            info_add_ref as *const () as usize,
            info_release as *const () as usize,
            info_get_iids as *const () as usize,
            info_get_rcn as *const () as usize,
            info_get_trust as *const () as usize,
            info_get_local_address as *const () as usize,
            info_get_local_port as *const () as usize,
            info_get_remote_host_name as *const () as usize,
            info_get_remote_address as *const () as usize,
            info_get_remote_service_name as *const () as usize,
            info_get_remote_port as *const () as usize,
            info_get_rtt_stats as *const () as usize,
            info_get_bandwidth_stats as *const () as usize,
            info_get_protection_level as *const () as usize,
            info_get_session_key as *const () as usize,
        ]
    })
}

fn create_info(core: Arc<StreamSocketCore>) -> *mut c_void {
    Box::into_raw(Box::new(StreamSocketInfoObj {
        vtbl: info_vtbl(),
        refs: AtomicU32::new(1),
        core,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `IInputStream` + `IClosable` backed by nonblocking `ws2_32::try_recv_nonblocking`
// ---------------------------------------------------------------------------

#[repr(C)]
struct SocketInputStreamObj {
    vtbl_in: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    core: Arc<StreamSocketCore>,
}

static INPUT_STREAM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static INPUT_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn input_from_close(p: *mut c_void) -> Option<*mut SocketInputStreamObj> {
    if p.is_null() {
        return None;
    }
    Some(
        (p as *mut u8).sub(std::mem::offset_of!(SocketInputStreamObj, vtbl_close))
            as *mut SocketInputStreamObj,
    )
}

unsafe extern "win64" fn sin_qi(
    this: *mut SocketInputStreamObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(ppv) {
        return hr;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IInputStream
    {
        sin_add_ref(this);
        let hr = write_guest_ptr(ppv, this as *mut c_void);
        if hr < 0 {
            sin_release(this);
        }
        hr
    } else if iid == IID_IClosable {
        sin_add_ref(this);
        let iface = std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void;
        let hr = write_guest_ptr(ppv, iface);
        if hr < 0 {
            sin_release(this);
        }
        hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn sin_add_ref(this: *mut SocketInputStreamObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sin_release(this: *mut SocketInputStreamObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn sin_get_iids(
    this: *mut SocketInputStreamObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_iids(&[IID_IInputStream, IID_IClosable], c, i)
}

unsafe extern "win64" fn sin_get_rcn(this: *mut SocketInputStreamObj, out: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(RC_INPUT_STREAM, out)
}

unsafe extern "win64" fn sin_get_trust(this: *mut SocketInputStreamObj, out: *mut i32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_trust_level(out)
}

unsafe extern "win64" fn sin_read_async(
    this: *mut SocketInputStreamObj,
    buffer: *mut c_void,
    count: u32,
    options: u32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    if (options & !INPUT_STREAM_OPTIONS_VALID_MASK) != 0 {
        return E_INVALIDARG;
    }
    let Some(sock) = (*this).core.current_socket() else {
        return RO_E_CLOSED;
    };

    // Restrict `buffer` strictly to genuine runtime Windows.Storage.Streams.Buffer
    // objects (zero untrusted COM dispatch) and enforce the 16 MiB stream cap.
    let cap = match runtime_buffer_access(buffer, false, |_ptr, cap, _len| Ok(cap)) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let target = count as usize;
    if target > MAX_STREAM_IO_BYTES || count > cap {
        return E_INVALIDARG;
    }

    if target == 0 {
        if let Err(hr) = runtime_buffer_access(buffer, true, |_ptr, _cap, len| {
            len.store(0, Ordering::Release);
            Ok(())
        }) {
            return hr;
        }
        let op = create_socket_async_op(
            IID_IAsyncOperationWithProgress_IBuffer_UINT32,
            true,
            S_OK,
            SocketAsyncResult::Buffer(buffer as usize),
        );
        let hr = write_guest_ptr(op_out, op);
        if hr < 0 {
            ao_release(op as *mut SocketAsyncOp);
        }
        return hr;
    }

    let mut tmp = Vec::new();
    if tmp.try_reserve_exact(target).is_err() {
        return E_OUTOFMEMORY;
    }
    tmp.resize(target, 0);

    // Strictly nonblocking: consume only immediately ready bytes (including
    // partial reads) without ever blocking the calling thread.
    let partial = (options & INPUT_STREAM_OPTIONS_PARTIAL) != 0;
    let mut total: usize = 0;
    let mut read_hr = S_OK;
    while total < target {
        match ws2_32::try_recv_nonblocking(sock, &mut tmp[total..target]) {
            Ok(0) => break, // Clean EOF
            Ok(n) => {
                total += n;
                if partial {
                    break;
                }
            }
            Err(WSAEWOULDBLOCK_WIN) => {
                if total == 0 {
                    read_hr = hresult_from_win32(WSAEWOULDBLOCK_WIN);
                }
                break;
            }
            Err(wsa) => {
                if total == 0 {
                    read_hr = hresult_from_win32(wsa);
                }
                break;
            }
        }
    }

    if read_hr < 0 {
        let op = create_socket_async_op(
            IID_IAsyncOperationWithProgress_IBuffer_UINT32,
            true,
            read_hr,
            SocketAsyncResult::Buffer(0),
        );
        let hr = write_guest_ptr(op_out, op);
        if hr < 0 {
            ao_release(op as *mut SocketAsyncOp);
        }
        return hr;
    }

    if let Err(hr) = runtime_buffer_access(buffer, true, |dst_ptr, cap_now, len| {
        if total > cap_now as usize {
            return Err(E_INVALIDARG);
        }
        if total > 0 {
            std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst_ptr, total);
        }
        len.store(total as u32, Ordering::Release);
        Ok(())
    }) {
        return hr;
    }

    let op = create_socket_async_op(
        IID_IAsyncOperationWithProgress_IBuffer_UINT32,
        true,
        S_OK,
        SocketAsyncResult::Buffer(buffer as usize),
    );
    let hr = write_guest_ptr(op_out, op);
    if hr < 0 {
        ao_release(op as *mut SocketAsyncOp);
    }
    hr
}

unsafe extern "win64" fn sinc_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    let Some(this) = input_from_close(p) else {
        return E_POINTER;
    };
    sin_qi(this, r, o)
}
unsafe extern "win64" fn sinc_add_ref(p: *mut c_void) -> u32 {
    let Some(this) = input_from_close(p) else {
        return 0;
    };
    sin_add_ref(this)
}
unsafe extern "win64" fn sinc_release(p: *mut c_void) -> u32 {
    let Some(this) = input_from_close(p) else {
        return 0;
    };
    sin_release(this)
}
unsafe extern "win64" fn sinc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    let Some(this) = input_from_close(p) else {
        return E_POINTER;
    };
    sin_get_iids(this, c, i)
}
unsafe extern "win64" fn sinc_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    let Some(this) = input_from_close(p) else {
        return E_POINTER;
    };
    sin_get_rcn(this, o)
}
unsafe extern "win64" fn sinc_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    let Some(this) = input_from_close(p) else {
        return E_POINTER;
    };
    sin_get_trust(this, o)
}
unsafe extern "win64" fn sinc_close(p: *mut c_void) -> HRESULT {
    let Some(this) = input_from_close(p) else {
        return E_POINTER;
    };
    (*this).core.close();
    S_OK
}

fn input_stream_vtbl() -> *const usize {
    register_vtable_once(&INPUT_STREAM_VTBL, || {
        [
            sin_qi as *const () as usize,
            sin_add_ref as *const () as usize,
            sin_release as *const () as usize,
            sin_get_iids as *const () as usize,
            sin_get_rcn as *const () as usize,
            sin_get_trust as *const () as usize,
            sin_read_async as *const () as usize,
        ]
    })
}

fn input_close_vtbl() -> *const usize {
    register_vtable_once(&INPUT_CLOSE_VTBL, || {
        [
            sinc_qi as *const () as usize,
            sinc_add_ref as *const () as usize,
            sinc_release as *const () as usize,
            sinc_get_iids as *const () as usize,
            sinc_get_rcn as *const () as usize,
            sinc_get_trust as *const () as usize,
            sinc_close as *const () as usize,
        ]
    })
}

fn create_input_stream(core: Arc<StreamSocketCore>) -> *mut c_void {
    Box::into_raw(Box::new(SocketInputStreamObj {
        vtbl_in: input_stream_vtbl(),
        vtbl_close: input_close_vtbl(),
        refs: AtomicU32::new(1),
        core,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `IOutputStream` + `IClosable` backed by nonblocking `ws2_32::try_send_nonblocking`
// ---------------------------------------------------------------------------

#[repr(C)]
struct SocketOutputStreamObj {
    vtbl_out: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    core: Arc<StreamSocketCore>,
}

static OUTPUT_STREAM_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static OUTPUT_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn output_from_close(p: *mut c_void) -> Option<*mut SocketOutputStreamObj> {
    if p.is_null() {
        return None;
    }
    Some(
        (p as *mut u8).sub(std::mem::offset_of!(SocketOutputStreamObj, vtbl_close))
            as *mut SocketOutputStreamObj,
    )
}

unsafe extern "win64" fn sout_qi(
    this: *mut SocketOutputStreamObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(ppv) {
        return hr;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IOutputStream
    {
        sout_add_ref(this);
        let hr = write_guest_ptr(ppv, this as *mut c_void);
        if hr < 0 {
            sout_release(this);
        }
        hr
    } else if iid == IID_IClosable {
        sout_add_ref(this);
        let iface = std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void;
        let hr = write_guest_ptr(ppv, iface);
        if hr < 0 {
            sout_release(this);
        }
        hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn sout_add_ref(this: *mut SocketOutputStreamObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sout_release(this: *mut SocketOutputStreamObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn sout_get_iids(
    this: *mut SocketOutputStreamObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_iids(&[IID_IOutputStream, IID_IClosable], c, i)
}

unsafe extern "win64" fn sout_get_rcn(
    this: *mut SocketOutputStreamObj,
    out: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(RC_OUTPUT_STREAM, out)
}

unsafe extern "win64" fn sout_get_trust(
    this: *mut SocketOutputStreamObj,
    out: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_trust_level(out)
}

unsafe extern "win64" fn sout_write_async(
    this: *mut SocketOutputStreamObj,
    buffer: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    let Some(sock) = (*this).core.current_socket() else {
        return RO_E_CLOSED;
    };

    // Restrict `buffer` strictly to genuine runtime Windows.Storage.Streams.Buffer
    // objects (zero untrusted COM dispatch) and enforce the 16 MiB stream cap.
    let src_bytes = match runtime_buffer_access(buffer, false, |src_ptr, cap, len_atomic| {
        let len = len_atomic.load(Ordering::Acquire) as usize;
        if len > cap as usize || len > MAX_STREAM_IO_BYTES {
            return Err(E_INVALIDARG);
        }
        let mut out = Vec::new();
        if len > 0 {
            out.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
            out.resize(len, 0);
            std::ptr::copy_nonoverlapping(src_ptr, out.as_mut_ptr(), len);
        }
        Ok(out)
    }) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    // Strictly nonblocking: write only what is immediately accepted by the
    // loopback socket buffer (reporting partial progress on WSAEWOULDBLOCK).
    let mut sent_total: usize = 0;
    let mut send_hr = S_OK;
    while sent_total < src_bytes.len() {
        match ws2_32::try_send_nonblocking(sock, &src_bytes[sent_total..]) {
            Ok(0) => {
                if sent_total == 0 {
                    send_hr = hresult_from_win32(WSAEWOULDBLOCK_WIN);
                }
                break;
            }
            Ok(n) => {
                sent_total += n;
            }
            Err(WSAEWOULDBLOCK_WIN) => {
                if sent_total == 0 {
                    send_hr = hresult_from_win32(WSAEWOULDBLOCK_WIN);
                }
                break;
            }
            Err(wsa) => {
                if sent_total == 0 {
                    send_hr = hresult_from_win32(wsa);
                }
                break;
            }
        }
    }

    let op = create_socket_async_op(
        IID_IAsyncOperationWithProgress_UINT32_UINT32,
        true,
        send_hr,
        SocketAsyncResult::U32(sent_total as u32),
    );
    let hr = write_guest_ptr(op_out, op);
    if hr < 0 {
        ao_release(op as *mut SocketAsyncOp);
    }
    hr
}

unsafe extern "win64" fn sout_flush_async(
    this: *mut SocketOutputStreamObj,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    if (*this).core.is_closed() {
        return RO_E_CLOSED;
    }
    let op = create_socket_async_op(
        IID_IAsyncOperation_boolean,
        false,
        S_OK,
        SocketAsyncResult::Bool(1),
    );
    let hr = write_guest_ptr(op_out, op);
    if hr < 0 {
        ao_release(op as *mut SocketAsyncOp);
    }
    hr
}

unsafe extern "win64" fn soutc_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    let Some(this) = output_from_close(p) else {
        return E_POINTER;
    };
    sout_qi(this, r, o)
}
unsafe extern "win64" fn soutc_add_ref(p: *mut c_void) -> u32 {
    let Some(this) = output_from_close(p) else {
        return 0;
    };
    sout_add_ref(this)
}
unsafe extern "win64" fn soutc_release(p: *mut c_void) -> u32 {
    let Some(this) = output_from_close(p) else {
        return 0;
    };
    sout_release(this)
}
unsafe extern "win64" fn soutc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    let Some(this) = output_from_close(p) else {
        return E_POINTER;
    };
    sout_get_iids(this, c, i)
}
unsafe extern "win64" fn soutc_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    let Some(this) = output_from_close(p) else {
        return E_POINTER;
    };
    sout_get_rcn(this, o)
}
unsafe extern "win64" fn soutc_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    let Some(this) = output_from_close(p) else {
        return E_POINTER;
    };
    sout_get_trust(this, o)
}
unsafe extern "win64" fn soutc_close(p: *mut c_void) -> HRESULT {
    let Some(this) = output_from_close(p) else {
        return E_POINTER;
    };
    (*this).core.close();
    S_OK
}

fn output_stream_vtbl() -> *const usize {
    register_vtable_once(&OUTPUT_STREAM_VTBL, || {
        [
            sout_qi as *const () as usize,
            sout_add_ref as *const () as usize,
            sout_release as *const () as usize,
            sout_get_iids as *const () as usize,
            sout_get_rcn as *const () as usize,
            sout_get_trust as *const () as usize,
            sout_write_async as *const () as usize,
            sout_flush_async as *const () as usize,
        ]
    })
}

fn output_close_vtbl() -> *const usize {
    register_vtable_once(&OUTPUT_CLOSE_VTBL, || {
        [
            soutc_qi as *const () as usize,
            soutc_add_ref as *const () as usize,
            soutc_release as *const () as usize,
            soutc_get_iids as *const () as usize,
            soutc_get_rcn as *const () as usize,
            soutc_get_trust as *const () as usize,
            soutc_close as *const () as usize,
        ]
    })
}

fn create_output_stream(core: Arc<StreamSocketCore>) -> *mut c_void {
    Box::into_raw(Box::new(SocketOutputStreamObj {
        vtbl_out: output_stream_vtbl(),
        vtbl_close: output_close_vtbl(),
        refs: AtomicU32::new(1),
        core,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `IStreamSocket` + `IClosable`
// ---------------------------------------------------------------------------

#[repr(C)]
struct StreamSocketObj {
    vtbl_socket: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    core: Arc<StreamSocketCore>,
}

static STREAM_SOCKET_VTBL: OnceLock<[usize; 15]> = OnceLock::new();
static STREAM_SOCKET_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn sock_from_close(p: *mut c_void) -> Option<*mut StreamSocketObj> {
    if p.is_null() {
        return None;
    }
    Some(
        (p as *mut u8).sub(std::mem::offset_of!(StreamSocketObj, vtbl_close))
            as *mut StreamSocketObj,
    )
}

unsafe extern "win64" fn ss_qi(
    this: *mut StreamSocketObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(ppv) {
        return hr;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IStreamSocket
    {
        ss_add_ref(this);
        let hr = write_guest_ptr(ppv, this as *mut c_void);
        if hr < 0 {
            ss_release(this);
        }
        hr
    } else if iid == IID_IClosable {
        ss_add_ref(this);
        let iface = std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void;
        let hr = write_guest_ptr(ppv, iface);
        if hr < 0 {
            ss_release(this);
        }
        hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ss_add_ref(this: *mut StreamSocketObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ss_release(this: *mut StreamSocketObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ss_get_iids(
    this: *mut StreamSocketObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_iids(&[IID_IStreamSocket, IID_IClosable], c, i)
}

unsafe extern "win64" fn ss_get_rcn(this: *mut StreamSocketObj, out: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_hstring(RC_STREAM_SOCKET, out)
}

unsafe extern "win64" fn ss_get_trust(this: *mut StreamSocketObj, out: *mut i32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    write_guest_trust_level(out)
}

unsafe extern "win64" fn ss_get_control(
    this: *mut StreamSocketObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    let ctrl = create_control(Arc::clone(&(*this).core));
    let hr = write_guest_ptr(out, ctrl);
    if hr < 0 {
        ctrl_release(ctrl as *mut StreamSocketControlObj);
    }
    hr
}

unsafe extern "win64" fn ss_get_information(
    this: *mut StreamSocketObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    let info = create_info(Arc::clone(&(*this).core));
    let hr = write_guest_ptr(out, info);
    if hr < 0 {
        info_release(info as *mut StreamSocketInfoObj);
    }
    hr
}

unsafe extern "win64" fn ss_get_input_stream(
    this: *mut StreamSocketObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    let stream = create_input_stream(Arc::clone(&(*this).core));
    let hr = write_guest_ptr(out, stream);
    if hr < 0 {
        sin_release(stream as *mut SocketInputStreamObj);
    }
    hr
}

unsafe extern "win64" fn ss_get_output_stream(
    this: *mut StreamSocketObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(out) {
        return hr;
    }
    let stream = create_output_stream(Arc::clone(&(*this).core));
    let hr = write_guest_ptr(out, stream);
    if hr < 0 {
        sout_release(stream as *mut SocketOutputStreamObj);
    }
    hr
}

unsafe extern "win64" fn ss_connect_ep_async(
    this: *mut StreamSocketObj,
    _endpoint_pair: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    if (*this).core.is_closed() {
        RO_E_CLOSED
    } else {
        E_ILLEGAL_METHOD_CALL
    }
}

unsafe extern "win64" fn ss_connect_async(
    this: *mut StreamSocketObj,
    _remote_host: *mut c_void,
    _remote_service: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    if (*this).core.is_closed() {
        RO_E_CLOSED
    } else {
        E_ILLEGAL_METHOD_CALL
    }
}

unsafe extern "win64" fn ss_connect_ep_prot_async(
    this: *mut StreamSocketObj,
    _endpoint_pair: *mut c_void,
    _protection_level: i32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    if (*this).core.is_closed() {
        RO_E_CLOSED
    } else {
        E_ILLEGAL_METHOD_CALL
    }
}

unsafe extern "win64" fn ss_connect_prot_async(
    this: *mut StreamSocketObj,
    _remote_host: *mut c_void,
    _remote_service: usize,
    _protection_level: i32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    if (*this).core.is_closed() {
        RO_E_CLOSED
    } else {
        E_ILLEGAL_METHOD_CALL
    }
}

unsafe extern "win64" fn ss_upgrade_to_ssl_async(
    this: *mut StreamSocketObj,
    _protection_level: i32,
    _validation_host: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = write_guest_null_out(op_out) {
        return hr;
    }
    if (*this).core.is_closed() {
        RO_E_CLOSED
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn ssc_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    let Some(this) = sock_from_close(p) else {
        return E_POINTER;
    };
    ss_qi(this, r, o)
}
unsafe extern "win64" fn ssc_add_ref(p: *mut c_void) -> u32 {
    let Some(this) = sock_from_close(p) else {
        return 0;
    };
    ss_add_ref(this)
}
unsafe extern "win64" fn ssc_release(p: *mut c_void) -> u32 {
    let Some(this) = sock_from_close(p) else {
        return 0;
    };
    ss_release(this)
}
unsafe extern "win64" fn ssc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    let Some(this) = sock_from_close(p) else {
        return E_POINTER;
    };
    ss_get_iids(this, c, i)
}
unsafe extern "win64" fn ssc_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    let Some(this) = sock_from_close(p) else {
        return E_POINTER;
    };
    ss_get_rcn(this, o)
}
unsafe extern "win64" fn ssc_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    let Some(this) = sock_from_close(p) else {
        return E_POINTER;
    };
    ss_get_trust(this, o)
}
unsafe extern "win64" fn ssc_close(p: *mut c_void) -> HRESULT {
    let Some(this) = sock_from_close(p) else {
        return E_POINTER;
    };
    (*this).core.close();
    S_OK
}

fn stream_socket_vtbl() -> *const usize {
    register_vtable_once(&STREAM_SOCKET_VTBL, || {
        [
            ss_qi as *const () as usize,
            ss_add_ref as *const () as usize,
            ss_release as *const () as usize,
            ss_get_iids as *const () as usize,
            ss_get_rcn as *const () as usize,
            ss_get_trust as *const () as usize,
            ss_get_control as *const () as usize,
            ss_get_information as *const () as usize,
            ss_get_input_stream as *const () as usize,
            ss_get_output_stream as *const () as usize,
            ss_connect_ep_async as *const () as usize,
            ss_connect_async as *const () as usize,
            ss_connect_ep_prot_async as *const () as usize,
            ss_connect_prot_async as *const () as usize,
            ss_upgrade_to_ssl_async as *const () as usize,
        ]
    })
}

fn stream_socket_close_vtbl() -> *const usize {
    register_vtable_once(&STREAM_SOCKET_CLOSE_VTBL, || {
        [
            ssc_qi as *const () as usize,
            ssc_add_ref as *const () as usize,
            ssc_release as *const () as usize,
            ssc_get_iids as *const () as usize,
            ssc_get_rcn as *const () as usize,
            ssc_get_trust as *const () as usize,
            ssc_close as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported ordinal `#1` (`windows.networking.dll`, RVA `0x71670`)
// ---------------------------------------------------------------------------

/// `windows.networking.dll` ordinal `#1` (RVA `0x71670`): wraps a connected
/// loopback IPv4/IPv6 TCP WinSock `SOCKET` handle in a WinRT
/// `Windows.Networking.Sockets.StreamSocket` (`IStreamSocket`
/// `{69A22CF3-FC7B-4857-AF38-F6E7DE6A5B49}`).
pub(super) unsafe extern "win64" fn make_stream_socket_with_socket_handle(
    socket: usize,
    session_key_len: u32,
    session_key: *const u8,
    remote_host_name: *const u16,
    remote_service_name: *const u16,
    out_socket: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();

    // Retail 0x180071697..0x1800716b2: validate arguments before zeroing *out_socket.
    if out_socket.is_null()
        || socket == INVALID_SOCKET_HANDLE
        || (session_key_len != 0 && session_key.is_null())
    {
        return E_INVALIDARG;
    }
    if let Err(hr) = write_guest_null_out(out_socket) {
        return hr;
    }

    // Validate and copy optional SessionKey (capped at 1 MiB) BEFORE taking
    // ownership of `socket`.
    let mut copied_key = Vec::new();
    if session_key_len > 0 {
        let len = session_key_len as usize;
        if len > MAX_SESSION_KEY_BYTES {
            return E_INVALIDARG;
        }
        if !guest_io_accessible(session_key as usize, len, false) {
            return E_POINTER;
        }
        if copied_key.try_reserve_exact(len).is_err() {
            return E_OUTOFMEMORY;
        }
        copied_key.resize(len, 0);
        if read_guest_io_bytes(session_key, &mut copied_key).is_err() {
            return E_POINTER;
        }
    }

    // Retail 0x18004b6de..0x18004b765: parse optional remoteHostNameString
    // via bounded guest memory reader BEFORE wrapping/taking ownership of `socket`.
    let explicit_remote_host: Option<OwnedHostName> = if !remote_host_name.is_null() {
        let host_str = match read_guest_wide_string(remote_host_name, MAX_HOST_NAME_UNITS) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let host_ptr = match create_host_name(&host_str, None) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let guard = OwnedHostName(host_ptr);
        let get_type = match validated_com_method(host_ptr, 10) {
            Ok(t) => t,
            Err(hr) => return hr,
        };
        let mut kind: i32 = 0;
        let hr_type = crate::call_guest8(
            get_type,
            host_ptr as u64,
            &mut kind as *mut i32 as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr_type < 0 {
            return hr_type;
        }
        if kind == HOST_NAME_TYPE_BLUETOOTH {
            // Bluetooth AF_BTH transport is unavailable in guest-local mode.
            return HRESULT_ERROR_NOT_SUPPORTED;
        }
        Some(guard)
    } else {
        None
    };

    let explicit_remote_service: Option<String> = if !remote_service_name.is_null() {
        match read_guest_wide_string(remote_service_name, MAX_SERVICE_NAME_UNITS) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    // Retail 0x18004b97a: take ownership of the WinSock socket handle.
    let owned_sock = OwnedSocket::new(socket);

    // Retail 0x18004bde3..0x18004be6c: query WSAPROTOCOL_INFOW (0x274 bytes).
    let mut proto_buf = [0u8; WSAPROTOCOL_INFOW_BYTES];
    let mut proto_len = WSAPROTOCOL_INFOW_BYTES as i32;
    if ws2_32::getsockopt(
        socket,
        SOL_SOCKET_WIN,
        SO_PROTOCOL_INFOW_WIN,
        proto_buf.as_mut_ptr(),
        &mut proto_len,
    ) != 0
    {
        return hresult_from_win32(ws2_32::WSAGetLastError());
    }
    if proto_len < WSAPROTOCOL_INFOW_BYTES as i32 {
        return HRESULT_ERROR_NOT_SUPPORTED;
    }
    let family = i32::from_le_bytes([
        proto_buf[WSAPROTOCOL_INFO_FAMILY_OFF],
        proto_buf[WSAPROTOCOL_INFO_FAMILY_OFF + 1],
        proto_buf[WSAPROTOCOL_INFO_FAMILY_OFF + 2],
        proto_buf[WSAPROTOCOL_INFO_FAMILY_OFF + 3],
    ]);
    let sock_type = i32::from_le_bytes([
        proto_buf[WSAPROTOCOL_INFO_TYPE_OFF],
        proto_buf[WSAPROTOCOL_INFO_TYPE_OFF + 1],
        proto_buf[WSAPROTOCOL_INFO_TYPE_OFF + 2],
        proto_buf[WSAPROTOCOL_INFO_TYPE_OFF + 3],
    ]);
    let protocol = i32::from_le_bytes([
        proto_buf[WSAPROTOCOL_INFO_PROTOCOL_OFF],
        proto_buf[WSAPROTOCOL_INFO_PROTOCOL_OFF + 1],
        proto_buf[WSAPROTOCOL_INFO_PROTOCOL_OFF + 2],
        proto_buf[WSAPROTOCOL_INFO_PROTOCOL_OFF + 3],
    ]);

    // Strictly restrict to IPv4/IPv6 TCP stream sockets BEFORE mutating options.
    if (family != AF_INET_WIN && family != AF_INET6_WIN)
        || sock_type != SOCK_STREAM_WIN
        || protocol != IPPROTO_TCP_WIN
    {
        return HRESULT_ERROR_NOT_SUPPORTED;
    }

    // Retail 0x18003dec7 & 0x18003df06: query BOTH local and remote endpoints
    // BEFORE applying TCP_NODELAY, and require both endpoints to be loopback.
    let mut local_sa = [0u8; SOCKADDR_STORAGE_BYTES];
    let mut local_len = SOCKADDR_STORAGE_BYTES as i32;
    if ws2_32::getsockname(socket, local_sa.as_mut_ptr(), &mut local_len) != 0 {
        return hresult_from_win32(ws2_32::WSAGetLastError());
    }

    let mut remote_sa = [0u8; SOCKADDR_STORAGE_BYTES];
    let mut remote_len = SOCKADDR_STORAGE_BYTES as i32;
    if ws2_32::getpeername(socket, remote_sa.as_mut_ptr(), &mut remote_len) != 0 {
        return hresult_from_win32(ws2_32::WSAGetLastError());
    }

    if local_len < 0 || remote_len < 0 {
        return HRESULT_ERROR_NOT_SUPPORTED;
    }
    let (local_ip, local_port_num) =
        match parse_loopback_sockaddr(&local_sa, local_len as usize, family) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
    let (remote_ip, remote_port_num) =
        match parse_loopback_sockaddr(&remote_sa, remote_len as usize, family) {
            Ok(v) => v,
            Err(hr) => return hr,
        };

    // Retail 0x18004be8b..0x18004c112: apply default TCP_NODELAY = 1 only after
    // confirming connected IPv4/IPv6 TCP loopback on both endpoints.
    let nodelay: u32 = 1;
    let nodelay_bytes = nodelay.to_le_bytes();
    if ws2_32::setsockopt(
        socket,
        IPPROTO_TCP_WIN,
        TCP_NODELAY_WIN,
        nodelay_bytes.as_ptr(),
        nodelay_bytes.len() as i32,
    ) != 0
    {
        return hresult_from_win32(ws2_32::WSAGetLastError());
    }

    let local_host = match create_host_name(&local_ip, None) {
        Ok(p) => OwnedHostName(p),
        Err(hr) => return hr,
    };
    let remote_addr_host = match create_host_name(&remote_ip, None) {
        Ok(p) => OwnedHostName(p),
        Err(hr) => return hr,
    };

    // Retail 0x18003e05d..0x18003e0a6: RemoteHostName defaults to RemoteAddress when omitted.
    let remote_host = match explicit_remote_host {
        Some(h) => h,
        None => {
            if let Err(hr) = com_add_ref_checked(remote_addr_host.0) {
                return hr;
            }
            OwnedHostName(remote_addr_host.0)
        }
    };

    let local_port = local_port_num.to_string();
    let remote_port = remote_port_num.to_string();
    let remote_service_name_str = explicit_remote_service.unwrap_or_else(|| remote_port.clone());

    let core = Arc::new(StreamSocketCore {
        socket: AtomicUsize::new(owned_sock.take()),
        closed: AtomicBool::new(false),
        no_delay: true,
        keep_alive: false,
        outbound_buffer_size: 0,
        quality_of_service: 0,
        outbound_unicast_hop_limit: 0x80,
        local_address: local_host.into_raw(),
        local_port,
        remote_address: remote_addr_host.into_raw(),
        remote_port,
        remote_host_name: remote_host.into_raw(),
        remote_service_name: remote_service_name_str,
        protection_level: 0,
        session_key: copied_key,
    });

    let obj = Box::into_raw(Box::new(StreamSocketObj {
        vtbl_socket: stream_socket_vtbl(),
        vtbl_close: stream_socket_close_vtbl(),
        refs: AtomicU32::new(1),
        core,
    })) as *mut c_void;

    let hr = write_guest_ptr(out_socket, obj);
    if hr < 0 {
        ss_release(obj as *mut StreamSocketObj);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::combase::hstring_to_rust;
    use crate::misc::windows_networking_hostname::IID_IHostName;
    use crate::misc::windows_storage::{IID_IBuffer, IID_IBufferByteAccess};
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    const IPPROTO_UDP_WIN: i32 = 17;
    const SOCK_DGRAM_WIN: i32 = 2;
    const WSAENOTSOCK_HR: HRESULT = 0x8007_2736u32 as i32;
    const WSAEINVAL_HR: HRESULT = 0x8007_2726u32 as i32;
    const WSAEWOULDBLOCK_HR: HRESULT = 0x8007_2733u32 as i32;

    struct WsaGuard;

    impl WsaGuard {
        unsafe fn start() -> Self {
            let mut wsa = [0u8; 512];
            assert_eq!(ws2_32::WSAStartup(0x0202, wsa.as_mut_ptr()), 0);
            Self
        }
    }

    impl Drop for WsaGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = ws2_32::WSACleanup();
            }
        }
    }

    struct VmPage(*mut c_void);

    impl VmPage {
        unsafe fn new(prot: u32) -> Self {
            let p = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, prot);
            assert!(!p.is_null());
            Self(p)
        }
    }

    impl Drop for VmPage {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.0, 0, MEM_RELEASE);
            }
        }
    }

    unsafe fn wait_readable(sock: usize) {
        let mut fd_set = [0u8; 16];
        fd_set[0..4].copy_from_slice(&1u32.to_ne_bytes());
        fd_set[8..16].copy_from_slice(&sock.to_ne_bytes());
        let tv = ws2_32::WinTimeVal {
            tv_sec: 1,
            tv_usec: 0,
        };
        assert_eq!(
            ws2_32::select(0, fd_set.as_mut_ptr(), null_mut(), null_mut(), &tv),
            1
        );
    }

    unsafe fn loopback_pair_v4() -> (usize, usize, u16, u16) {
        let listener = ws2_32::socket(AF_INET_WIN, SOCK_STREAM_WIN, IPPROTO_TCP_WIN);
        assert_ne!(listener, INVALID_SOCKET_HANDLE);

        let mut bind_sa = [0u8; 16];
        bind_sa[0..2].copy_from_slice(&(AF_INET_WIN as u16).to_le_bytes());
        bind_sa[4..8].copy_from_slice(&[127, 0, 0, 1]);
        assert_eq!(ws2_32::bind(listener, bind_sa.as_ptr(), 16), 0);
        assert_eq!(ws2_32::listen(listener, 1), 0);

        let mut listen_sa = [0u8; 16];
        let mut listen_len = 16i32;
        assert_eq!(
            ws2_32::getsockname(listener, listen_sa.as_mut_ptr(), &mut listen_len),
            0
        );
        let server_port = u16::from_be_bytes([listen_sa[2], listen_sa[3]]);
        assert_ne!(server_port, 0);

        let client = ws2_32::socket(AF_INET_WIN, SOCK_STREAM_WIN, IPPROTO_TCP_WIN);
        assert_ne!(client, INVALID_SOCKET_HANDLE);
        assert_eq!(ws2_32::connect(client, listen_sa.as_ptr(), 16), 0);

        let mut peer_sa = [0u8; 16];
        let mut peer_len = 16i32;
        let accepted = ws2_32::accept(listener, peer_sa.as_mut_ptr(), &mut peer_len);
        assert_ne!(accepted, INVALID_SOCKET_HANDLE);
        let _ = ws2_32::closesocket(listener);

        let mut cli_sa = [0u8; 16];
        let mut cli_len = 16i32;
        assert_eq!(
            ws2_32::getsockname(client, cli_sa.as_mut_ptr(), &mut cli_len),
            0
        );
        let client_port = u16::from_be_bytes([cli_sa[2], cli_sa[3]]);
        assert_ne!(client_port, 0);

        (client, accepted, client_port, server_port)
    }

    unsafe fn loopback_pair_v6() -> (usize, usize, u16, u16) {
        let listener = ws2_32::socket(AF_INET6_WIN, SOCK_STREAM_WIN, IPPROTO_TCP_WIN);
        assert_ne!(listener, INVALID_SOCKET_HANDLE);

        let mut bind_sa = [0u8; 28];
        bind_sa[0..2].copy_from_slice(&(AF_INET6_WIN as u16).to_le_bytes());
        bind_sa[23] = 1; // ::1
        assert_eq!(ws2_32::bind(listener, bind_sa.as_ptr(), 28), 0);
        assert_eq!(ws2_32::listen(listener, 1), 0);

        let mut listen_sa = [0u8; 28];
        let mut listen_len = 28i32;
        assert_eq!(
            ws2_32::getsockname(listener, listen_sa.as_mut_ptr(), &mut listen_len),
            0
        );
        let server_port = u16::from_be_bytes([listen_sa[2], listen_sa[3]]);
        assert_ne!(server_port, 0);

        let client = ws2_32::socket(AF_INET6_WIN, SOCK_STREAM_WIN, IPPROTO_TCP_WIN);
        assert_ne!(client, INVALID_SOCKET_HANDLE);
        assert_eq!(ws2_32::connect(client, listen_sa.as_ptr(), 28), 0);

        let mut peer_sa = [0u8; 28];
        let mut peer_len = 28i32;
        let accepted = ws2_32::accept(listener, peer_sa.as_mut_ptr(), &mut peer_len);
        assert_ne!(accepted, INVALID_SOCKET_HANDLE);
        let _ = ws2_32::closesocket(listener);

        let mut cli_sa = [0u8; 28];
        let mut cli_len = 28i32;
        assert_eq!(
            ws2_32::getsockname(client, cli_sa.as_mut_ptr(), &mut cli_len),
            0
        );
        let client_port = u16::from_be_bytes([cli_sa[2], cli_sa[3]]);
        assert_ne!(client_port, 0);

        (client, accepted, client_port, server_port)
    }

    unsafe fn host_raw_name(host: *mut c_void) -> String {
        let mut h: usize = 0;
        assert_eq!(
            com_call_slot(host, 7, &mut h as *mut usize as u64, 0, 0),
            S_OK
        );
        let s = hstring_to_rust(h);
        let _ = WindowsDeleteString(h);
        s
    }

    #[repr(C)]
    struct FakeBufferObj {
        vtbl: *const usize,
        calls: AtomicU32,
    }

    static FAKE_BUF_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

    unsafe extern "win64" fn fake_buf_trap(this: *mut FakeBufferObj) -> HRESULT {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        S_OK
    }

    fn fake_buffer_vtbl() -> *const usize {
        register_vtable_once(&FAKE_BUF_VTBL, || [fake_buf_trap as *const () as usize; 9])
    }

    #[test]
    fn ordinal_1_export_registered_and_strictly_ordinal_only() {
        let ptr = crate::lookup_ordinal("windows.networking.dll", 1)
            .expect("windows.networking.dll!#1 must be registered");
        assert_eq!(ptr, make_stream_socket_with_socket_handle as *const ());
        assert!(!crate::is_wine_stub(ptr));
        assert_eq!(crate::lookup("windows.networking.dll", "#1"), None);
    }

    #[test]
    fn wsaprotocol_infow_offsets_and_loopback_endpoint_filter() {
        unsafe {
            let _wsa = WsaGuard::start();
            for (fam, ty, proto) in [
                (AF_INET_WIN, SOCK_STREAM_WIN, IPPROTO_TCP_WIN),
                (AF_INET6_WIN, SOCK_STREAM_WIN, IPPROTO_TCP_WIN),
                (AF_INET_WIN, SOCK_DGRAM_WIN, IPPROTO_UDP_WIN),
                (AF_INET6_WIN, SOCK_DGRAM_WIN, IPPROTO_UDP_WIN),
            ] {
                let s = ws2_32::socket(fam, ty, proto);
                assert_ne!(s, INVALID_SOCKET_HANDLE);
                let mut buf = [0u8; WSAPROTOCOL_INFOW_BYTES];
                let mut len = WSAPROTOCOL_INFOW_BYTES as i32;
                assert_eq!(
                    ws2_32::getsockopt(
                        s,
                        SOL_SOCKET_WIN,
                        SO_PROTOCOL_INFOW_WIN,
                        buf.as_mut_ptr(),
                        &mut len
                    ),
                    0
                );
                let got_fam = i32::from_le_bytes(
                    buf[WSAPROTOCOL_INFO_FAMILY_OFF..WSAPROTOCOL_INFO_FAMILY_OFF + 4]
                        .try_into()
                        .unwrap(),
                );
                let got_ty = i32::from_le_bytes(
                    buf[WSAPROTOCOL_INFO_TYPE_OFF..WSAPROTOCOL_INFO_TYPE_OFF + 4]
                        .try_into()
                        .unwrap(),
                );
                let got_proto = i32::from_le_bytes(
                    buf[WSAPROTOCOL_INFO_PROTOCOL_OFF..WSAPROTOCOL_INFO_PROTOCOL_OFF + 4]
                        .try_into()
                        .unwrap(),
                );
                assert_eq!((got_fam, got_ty, got_proto), (fam, ty, proto));
                let _ = ws2_32::closesocket(s);
            }
        }

        // IPv4 loopback accepted, non-loopback / port 0 / short rejected.
        let mut sa4 = [0u8; 16];
        sa4[0..2].copy_from_slice(&(AF_INET_WIN as u16).to_le_bytes());
        sa4[2..4].copy_from_slice(&8080u16.to_be_bytes());
        sa4[4..8].copy_from_slice(&[127, 0, 0, 1]);
        assert_eq!(
            parse_loopback_sockaddr(&sa4, 16, AF_INET_WIN),
            Ok(("127.0.0.1".to_string(), 8080))
        );
        assert_eq!(
            parse_loopback_sockaddr(&sa4, 15, AF_INET_WIN),
            Err(HRESULT_ERROR_NOT_SUPPORTED)
        );
        assert_eq!(
            parse_loopback_sockaddr(&sa4, 16, AF_INET6_WIN),
            Err(HRESULT_ERROR_NOT_SUPPORTED)
        );

        sa4[4..8].copy_from_slice(&[192, 0, 2, 1]);
        assert_eq!(
            parse_loopback_sockaddr(&sa4, 16, AF_INET_WIN),
            Err(HRESULT_ERROR_NOT_SUPPORTED)
        );
        sa4[4..8].copy_from_slice(&[0, 0, 0, 0]);
        assert_eq!(
            parse_loopback_sockaddr(&sa4, 16, AF_INET_WIN),
            Err(HRESULT_ERROR_NOT_SUPPORTED)
        );

        // IPv6 ::1 and ::ffff:127.0.0.1 accepted; non-loopback rejected.
        let mut sa6 = [0u8; 28];
        sa6[0..2].copy_from_slice(&(AF_INET6_WIN as u16).to_le_bytes());
        sa6[2..4].copy_from_slice(&9090u16.to_be_bytes());
        sa6[23] = 1;
        assert_eq!(
            parse_loopback_sockaddr(&sa6, 28, AF_INET6_WIN),
            Ok(("::1".to_string(), 9090))
        );
        let mut mapped = [0u8; 28];
        mapped[0..2].copy_from_slice(&(AF_INET6_WIN as u16).to_le_bytes());
        mapped[2..4].copy_from_slice(&9091u16.to_be_bytes());
        mapped[18..24].copy_from_slice(&[0xff, 0xff, 127, 0, 0, 1]);
        assert!(parse_loopback_sockaddr(&mapped, 28, AF_INET6_WIN).is_ok());

        let mut ext6 = [0u8; 28];
        ext6[0..2].copy_from_slice(&(AF_INET6_WIN as u16).to_le_bytes());
        ext6[2..4].copy_from_slice(&443u16.to_be_bytes());
        ext6[8..12].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8]);
        ext6[23] = 1;
        assert_eq!(
            parse_loopback_sockaddr(&ext6, 28, AF_INET6_WIN),
            Err(HRESULT_ERROR_NOT_SUPPORTED)
        );
    }

    #[test]
    fn validation_ownership_and_socket_rejection_paths() {
        unsafe {
            let _wsa = WsaGuard::start();
            let noaccess = VmPage::new(PAGE_NOACCESS);
            let readonly = VmPage::new(PAGE_READONLY);

            // NULL out_socket -> E_INVALIDARG
            assert_eq!(
                make_stream_socket_with_socket_handle(0, 0, null(), null(), null(), null_mut()),
                E_INVALIDARG
            );

            // INVALID_SOCKET -> E_INVALIDARG without touching *out_socket (retail 0x1800716a3)
            let sentinel = 0x1234usize as *mut c_void;
            let mut out = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    INVALID_SOCKET_HANDLE,
                    0,
                    null(),
                    null(),
                    null(),
                    &mut out
                ),
                E_INVALIDARG
            );
            assert_eq!(out, sentinel);

            // Nonzero session_key_len with NULL session_key -> E_INVALIDARG without touching *out_socket
            let mut out2 = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(42, 4, null(), null(), null(), &mut out2),
                E_INVALIDARG
            );
            assert_eq!(out2, sentinel);

            // Bogus non-socket handle -> zeroes *out_socket and returns HRESULT_FROM_WIN32(WSAENOTSOCK)
            let mut out3 = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    0xdead_beef,
                    0,
                    null(),
                    null(),
                    null(),
                    &mut out3
                ),
                WSAENOTSOCK_HR
            );
            assert!(out3.is_null());

            // Early validation failures (bad pointers, key > 1 MiB, bad/BT host) MUST NOT close socket.
            let (client, accepted, _, _) = loopback_pair_v4();

            // Read-only out_socket -> E_POINTER without closing socket
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    0,
                    null(),
                    null(),
                    null(),
                    readonly.0 as *mut *mut c_void
                ),
                E_POINTER
            );

            // Key > 1 MiB -> E_INVALIDARG without closing socket
            let key_byte = [0x11u8; 4];
            let mut out_cap = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    (MAX_SESSION_KEY_BYTES + 1) as u32,
                    key_byte.as_ptr(),
                    null(),
                    null(),
                    &mut out_cap
                ),
                E_INVALIDARG
            );
            assert!(out_cap.is_null());

            // Inaccessible session_key / remote_host_name / remote_service_name -> E_POINTER
            out_cap = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    16,
                    noaccess.0 as *const u8,
                    null(),
                    null(),
                    &mut out_cap
                ),
                E_POINTER
            );
            assert!(out_cap.is_null());

            out_cap = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    0,
                    null(),
                    noaccess.0 as *const u16,
                    null(),
                    &mut out_cap
                ),
                E_POINTER
            );
            assert!(out_cap.is_null());

            out_cap = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    0,
                    null(),
                    null(),
                    noaccess.0 as *const u16,
                    &mut out_cap
                ),
                E_POINTER
            );
            assert!(out_cap.is_null());

            // Invalid hostname & Bluetooth hostname fail BEFORE taking ownership of socket.
            let bad_host = to_wide_z("bad host name");
            let mut out4 = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    0,
                    null(),
                    bad_host.as_ptr(),
                    null(),
                    &mut out4
                ),
                E_INVALIDARG
            );
            assert!(out4.is_null());

            let bt_host = to_wide_z("(01:23:45:67:89:ab)");
            let mut out5 = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    0,
                    null(),
                    bt_host.as_ptr(),
                    null(),
                    &mut out5
                ),
                HRESULT_ERROR_NOT_SUPPORTED
            );
            assert!(out5.is_null());

            // Socket is still open and connected after all early validation rejections.
            let mut peer = [0u8; 16];
            let mut peer_len = 16i32;
            assert_eq!(
                ws2_32::getpeername(client, peer.as_mut_ptr(), &mut peer_len),
                0
            );
            let _ = ws2_32::closesocket(client);
            let _ = ws2_32::closesocket(accepted);

            // Connected UDP loopback socket rejected with ERROR_NOT_SUPPORTED before setsockopt and closed.
            let udp_srv = ws2_32::socket(AF_INET_WIN, SOCK_DGRAM_WIN, IPPROTO_UDP_WIN);
            assert_ne!(udp_srv, INVALID_SOCKET_HANDLE);
            let mut udp_sa = [0u8; 16];
            udp_sa[0..2].copy_from_slice(&(AF_INET_WIN as u16).to_le_bytes());
            udp_sa[4..8].copy_from_slice(&[127, 0, 0, 1]);
            assert_eq!(ws2_32::bind(udp_srv, udp_sa.as_ptr(), 16), 0);
            let mut udp_len = 16i32;
            assert_eq!(
                ws2_32::getsockname(udp_srv, udp_sa.as_mut_ptr(), &mut udp_len),
                0
            );
            let udp_cli = ws2_32::socket(AF_INET_WIN, SOCK_DGRAM_WIN, IPPROTO_UDP_WIN);
            assert_ne!(udp_cli, INVALID_SOCKET_HANDLE);
            assert_eq!(ws2_32::connect(udp_cli, udp_sa.as_ptr(), 16), 0);
            let mut out_udp = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    udp_cli,
                    0,
                    null(),
                    null(),
                    null(),
                    &mut out_udp
                ),
                HRESULT_ERROR_NOT_SUPPORTED
            );
            assert!(out_udp.is_null());
            let mut opt_buf = [0u8; 4];
            let mut opt_len = 4i32;
            assert_eq!(
                ws2_32::getsockopt(
                    udp_cli,
                    SOL_SOCKET_WIN,
                    0x1008,
                    opt_buf.as_mut_ptr(),
                    &mut opt_len
                ),
                -1
            );
            assert_eq!(ws2_32::WSAGetLastError(), 10038); // WSAENOTSOCK (owned & closed)
            let _ = ws2_32::closesocket(udp_srv);

            // getsockname on an unbound socket fails with WSAEINVAL before getpeername.
            let unconnected = ws2_32::socket(AF_INET_WIN, SOCK_STREAM_WIN, IPPROTO_TCP_WIN);
            assert_ne!(unconnected, INVALID_SOCKET_HANDLE);
            let mut out6 = sentinel;
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    unconnected,
                    0,
                    null(),
                    null(),
                    null(),
                    &mut out6
                ),
                WSAEINVAL_HR
            );
            assert!(out6.is_null());
            opt_len = 4;
            assert_eq!(
                ws2_32::getsockopt(
                    unconnected,
                    SOL_SOCKET_WIN,
                    0x1008,
                    opt_buf.as_mut_ptr(),
                    &mut opt_len
                ),
                -1
            );
            assert_eq!(ws2_32::WSAGetLastError(), 10038); // WSAENOTSOCK
        }
    }

    #[test]
    fn loopback_ipv4_stream_socket_lifecycle_nonblocking_io_and_hardening() {
        unsafe {
            let _wsa = WsaGuard::start();
            let noaccess = VmPage::new(PAGE_NOACCESS);
            let readonly = VmPage::new(PAGE_READONLY);
            let rw_data = VmPage::new(PAGE_READWRITE);

            let (client, accepted, client_port, server_port) = loopback_pair_v4();

            // Place all inputs and outputs at intentionally odd (unaligned) addresses.
            let host_w = to_wide_z("localhost");
            let svc_w = to_wide_z("https");
            let mut raw_host = vec![0xAAu8; 1 + host_w.len() * 2];
            std::ptr::copy_nonoverlapping(
                host_w.as_ptr() as *const u8,
                raw_host.as_mut_ptr().add(1),
                host_w.len() * 2,
            );
            let mut raw_svc = vec![0xBBu8; 1 + svc_w.len() * 2];
            std::ptr::copy_nonoverlapping(
                svc_w.as_ptr() as *const u8,
                raw_svc.as_mut_ptr().add(1),
                svc_w.len() * 2,
            );
            let raw_key = [0x99u8, 0xde, 0xad, 0xbe, 0xef, 0x42];
            let mut raw_out = [0xCCu8; std::mem::size_of::<*mut c_void>() + 3];
            let out_ptr = raw_out.as_mut_ptr().add(1) as *mut *mut c_void;

            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    5,
                    raw_key.as_ptr().add(1),
                    raw_host.as_ptr().add(1) as *const u16,
                    raw_svc.as_ptr().add(1) as *const u16,
                    out_ptr,
                ),
                S_OK
            );
            let sock_obj = std::ptr::read_unaligned(out_ptr);
            assert!(!sock_obj.is_null());

            // TCP_NODELAY was applied on the real WinSock socket.
            let mut nodelay = [0u8; 4];
            let mut nodelay_len = 4i32;
            assert_eq!(
                ws2_32::getsockopt(
                    client,
                    IPPROTO_TCP_WIN,
                    TCP_NODELAY_WIN,
                    nodelay.as_mut_ptr(),
                    &mut nodelay_len
                ),
                0
            );
            assert_ne!(u32::from_le_bytes(nodelay), 0);

            // Output pointer validation on QI and IInspectable methods.
            assert_eq!(
                com_call_qi(sock_obj, &IID_IClosable, readonly.0 as *mut *mut c_void),
                E_POINTER
            );
            let mut qi_tmp: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(sock_obj, noaccess.0 as *const Guid, &mut qi_tmp),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(sock_obj, 4, readonly.0 as u64, 0, 0),
                E_POINTER
            );

            // IInspectable metadata & QI
            let mut rcn: usize = 0;
            assert_eq!(
                com_call_slot(sock_obj, 4, &mut rcn as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(rcn), RC_STREAM_SOCKET);
            let _ = WindowsDeleteString(rcn);

            let mut iid_cnt: u32 = 0;
            let mut iids: *mut Guid = null_mut();
            assert_eq!(
                com_call_slot(
                    sock_obj,
                    3,
                    &mut iid_cnt as *mut u32 as u64,
                    &mut iids as *mut *mut Guid as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(iid_cnt, 2);
            assert_eq!(iids.read_unaligned(), IID_IStreamSocket);
            assert_eq!(iids.add(1).read_unaligned(), IID_IClosable);
            CoTaskMemFree(iids as *mut c_void);

            let mut closable: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sock_obj, &IID_IClosable, &mut closable), S_OK);
            assert!(!closable.is_null());

            // Control defaults + post-connect mutation rejection + read-only out rejection
            let mut ctrl: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(sock_obj, 6, &mut ctrl as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!ctrl.is_null());
            assert_eq!(com_call_slot(ctrl, 6, readonly.0 as u64, 0, 0), E_POINTER);
            let mut bval = 0u8;
            let mut u32val = 99u32;
            let mut i32val = 99i32;
            assert_eq!(
                com_call_slot(ctrl, 6, &mut bval as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(bval, 1);
            assert_eq!(
                com_call_slot(ctrl, 8, &mut bval as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(bval, 0);
            assert_eq!(
                com_call_slot(ctrl, 10, &mut u32val as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(u32val, 0);
            assert_eq!(
                com_call_slot(ctrl, 12, &mut i32val as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(i32val, 0);
            assert_eq!(
                com_call_slot(ctrl, 14, &mut bval as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(bval, 0x80);
            assert_eq!(com_call_slot(ctrl, 7, 0, 0, 0), E_ILLEGAL_METHOD_CALL);
            assert_eq!(com_call_slot(ctrl, 15, 64, 0, 0), E_ILLEGAL_METHOD_CALL);

            // Information properties + honest E_NOTIMPL for RTT/Bandwidth + SessionKey
            let mut info: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(sock_obj, 7, &mut info as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!info.is_null());

            let mut rtt_buf = [0xFFu8; RTT_STATISTICS_BYTES];
            let mut bw_buf = [0xFFu8; BANDWIDTH_STATISTICS_BYTES];
            assert_eq!(
                com_call_slot(info, 12, rtt_buf.as_mut_ptr() as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(
                com_call_slot(info, 13, bw_buf.as_mut_ptr() as u64, 0, 0),
                E_NOTIMPL
            );
            assert!(rtt_buf.iter().all(|&b| b == 0xFF));
            assert!(bw_buf.iter().all(|&b| b == 0xFF));
            assert_eq!(com_call_slot(info, 12, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(info, 12, readonly.0 as u64, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(info, 13, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(info, 13, readonly.0 as u64, 0, 0), E_POINTER);

            let mut local_addr: *mut c_void = null_mut();
            let mut remote_host: *mut c_void = null_mut();
            let mut remote_addr: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(info, 6, &mut local_addr as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(info, 8, &mut remote_host as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(info, 9, &mut remote_addr as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let mut check_hn: *mut c_void = null_mut();
            assert_eq!(com_call_qi(local_addr, &IID_IHostName, &mut check_hn), S_OK);
            com_call_release(check_hn);
            assert_eq!(host_raw_name(local_addr), "127.0.0.1");
            assert_eq!(host_raw_name(remote_addr), "127.0.0.1");
            assert_eq!(host_raw_name(remote_host), "localhost");
            com_call_release(local_addr);
            com_call_release(remote_host);
            com_call_release(remote_addr);

            let mut lp_h: usize = 0;
            let mut rp_h: usize = 0;
            let mut rs_h: usize = 0;
            assert_eq!(
                com_call_slot(info, 7, &mut lp_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(info, 10, &mut rs_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(info, 11, &mut rp_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(lp_h), client_port.to_string());
            assert_eq!(hstring_to_rust(rp_h), server_port.to_string());
            assert_eq!(hstring_to_rust(rs_h), "https");
            let _ = WindowsDeleteString(lp_h);
            let _ = WindowsDeleteString(rp_h);
            let _ = WindowsDeleteString(rs_h);

            let mut key_buf: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(info, 15, &mut key_buf as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!key_buf.is_null());
            let mut key_check: *mut c_void = null_mut();
            assert_eq!(com_call_qi(key_buf, &IID_IBuffer, &mut key_check), S_OK);
            com_call_release(key_check);
            let mut key_len: u32 = 0;
            assert_eq!(
                com_call_slot(key_buf, 7, &mut key_len as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(key_len, 5);
            let mut key_bba: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(key_buf, &IID_IBufferByteAccess, &mut key_bba),
                S_OK
            );
            let mut key_ptr: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(key_bba, 3, &mut key_ptr as *mut *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                std::slice::from_raw_parts(key_ptr, 5),
                &[0xde, 0xad, 0xbe, 0xef, 0x42]
            );
            com_call_release(key_bba);
            com_call_release(key_buf);
            com_call_release(info);

            // Streams: reject fake non-runtime IBuffer without dispatching any vtable slot.
            let mut out_stream: *mut c_void = null_mut();
            let mut in_stream: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    sock_obj,
                    9,
                    &mut out_stream as *mut *mut c_void as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(sock_obj, 8, &mut in_stream as *mut *mut c_void as u64, 0, 0),
                S_OK
            );

            let mut fake_buf = FakeBufferObj {
                vtbl: fake_buffer_vtbl(),
                calls: AtomicU32::new(0),
            };
            let mut bad_op: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    out_stream,
                    6,
                    &mut fake_buf as *mut FakeBufferObj as u64,
                    &mut bad_op as *mut *mut c_void as u64,
                    0
                ),
                E_INVALIDARG
            );
            assert!(bad_op.is_null());
            assert_eq!(fake_buf.calls.load(Ordering::Acquire), 0);

            let hr_fake_read = com_call_slot_raw(
                in_stream,
                6,
                &[
                    &mut fake_buf as *mut FakeBufferObj as u64,
                    8,
                    0,
                    &mut bad_op as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_fake_read, E_INVALIDARG);
            assert!(bad_op.is_null());
            assert_eq!(fake_buf.calls.load(Ordering::Acquire), 0);

            // Unmapped buffer -> E_POINTER; > 16 MiB read count -> E_INVALIDARG.
            assert_eq!(
                com_call_slot(
                    out_stream,
                    6,
                    noaccess.0 as u64,
                    &mut bad_op as *mut *mut c_void as u64,
                    0
                ),
                E_POINTER
            );
            let recv_buf = create_buffer(32, &[]).unwrap();
            let hr_over_cap = com_call_slot_raw(
                in_stream,
                6,
                &[
                    recv_buf as u64,
                    (MAX_STREAM_IO_BYTES + 1) as u64,
                    0,
                    &mut bad_op as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_over_cap, E_INVALIDARG);

            // Non-ready ReadAsync completes immediately with WSAEWOULDBLOCK (no blocking!).
            let mut wouldblock_op: *mut c_void = null_mut();
            let hr_wb = com_call_slot_raw(
                in_stream,
                6,
                &[
                    recv_buf as u64,
                    16,
                    0,
                    &mut wouldblock_op as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_wb, S_OK);
            assert!(!wouldblock_op.is_null());
            let mut wb_info: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(wouldblock_op, &IID_IAsyncInfo, &mut wb_info),
                S_OK
            );
            let mut st: i32 = 0;
            let mut ec: HRESULT = 0;
            assert_eq!(
                com_call_slot(wb_info, 7, &mut st as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(wb_info, 8, &mut ec as *mut HRESULT as u64, 0, 0),
                S_OK
            );
            assert_eq!(st, 3); // AsyncStatus::Error
            assert_eq!(ec, WSAEWOULDBLOCK_HR);
            let mut wb_res: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    wouldblock_op,
                    10,
                    &mut wb_res as *mut *mut c_void as u64,
                    0,
                    0
                ),
                WSAEWOULDBLOCK_HR
            );

            // Unchecked/malformed callback slots on put_Completed / put_Progress are rejected.
            assert_eq!(
                com_call_slot(wouldblock_op, 8, noaccess.0 as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(wouldblock_op, 6, noaccess.0 as u64, 0, 0),
                E_POINTER
            );
            let mut bad_vtbl_slots = [rw_data.0 as usize; 4];
            let mut bad_handler: *const usize = bad_vtbl_slots.as_ptr();
            assert_eq!(
                com_call_slot(
                    wouldblock_op,
                    8,
                    &mut bad_handler as *mut *const usize as u64,
                    0,
                    0
                ),
                E_POINTER
            );
            bad_vtbl_slots[3] = 0;
            bad_handler = bad_vtbl_slots.as_ptr();
            assert_eq!(
                com_call_slot(
                    wouldblock_op,
                    6,
                    &mut bad_handler as *mut *const usize as u64,
                    0,
                    0
                ),
                E_POINTER
            );

            com_call_release(wb_info);
            com_call_release(wouldblock_op);

            // Real loopback write via IOutputStream -> ws2_32::recv on accepted peer
            let send_buf = create_buffer(16, b"hello-stream").unwrap();
            let mut write_op: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    out_stream,
                    6,
                    send_buf as u64,
                    &mut write_op as *mut *mut c_void as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(write_op, 10, readonly.0 as u64, 0, 0),
                E_POINTER
            );
            let mut written: u32 = 0;
            assert_eq!(
                com_call_slot(write_op, 10, &mut written as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(written, 12);
            com_call_release(write_op);
            com_call_release(send_buf);

            let mut peer_rx = [0u8; 32];
            let mut rx_total = 0usize;
            while rx_total < 12 {
                let n = ws2_32::recv(
                    accepted,
                    peer_rx.as_mut_ptr().add(rx_total),
                    (12 - rx_total) as i32,
                    0,
                );
                assert!(n > 0);
                rx_total += n as usize;
            }
            assert_eq!(&peer_rx[..12], b"hello-stream");

            let mut flush_op: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    out_stream,
                    7,
                    &mut flush_op as *mut *mut c_void as u64,
                    0,
                    0
                ),
                S_OK
            );
            let mut flushed = 0u8;
            assert_eq!(
                com_call_slot(flush_op, 8, &mut flushed as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(flushed, 1);
            com_call_release(flush_op);

            // Immediately ready partial read: peer sends 5 bytes, caller asks for 16 -> returns 5 without blocking.
            let partial_msg = b"hello";
            assert_eq!(
                ws2_32::send(accepted, partial_msg.as_ptr(), partial_msg.len() as i32, 0),
                partial_msg.len() as i32
            );
            wait_readable(client);
            let mut read_op: *mut c_void = null_mut();
            let hr_read = com_call_slot_raw(
                in_stream,
                6,
                &[
                    recv_buf as u64,
                    16,
                    0,
                    &mut read_op as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_read, S_OK);
            let mut res_buf: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(read_op, 10, &mut res_buf as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(res_buf, recv_buf);
            let mut recv_len: u32 = 0;
            assert_eq!(
                com_call_slot(res_buf, 7, &mut recv_len as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(recv_len, partial_msg.len() as u32);
            let mut recv_bba: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(res_buf, &IID_IBufferByteAccess, &mut recv_bba),
                S_OK
            );
            let mut recv_ptr: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(recv_bba, 3, &mut recv_ptr as *mut *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                std::slice::from_raw_parts(recv_ptr, partial_msg.len()),
                partial_msg
            );
            com_call_release(recv_bba);
            com_call_release(res_buf);
            com_call_release(read_op);
            com_call_release(recv_buf);

            // ConnectAsync / UpgradeToSslAsync on connected socket
            let mut dummy_op: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(sock_obj, 11, 0, 0, &mut dummy_op as *mut *mut c_void as u64),
                E_ILLEGAL_METHOD_CALL
            );
            assert_eq!(
                com_call_slot(sock_obj, 14, 0, 0, &mut dummy_op as *mut *mut c_void as u64),
                E_NOTIMPL
            );

            // Close() closes owned socket (peer sees EOF) and transitions to RO_E_CLOSED
            assert_eq!(com_call_slot(closable, 6, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(closable, 6, 0, 0, 0), S_OK);
            let mut eof_buf = [0u8; 4];
            assert_eq!(ws2_32::recv(accepted, eof_buf.as_mut_ptr(), 4, 0), 0);
            assert_eq!(com_call_slot(ctrl, 7, 0, 0, 0), RO_E_CLOSED);
            assert_eq!(
                com_call_slot(
                    out_stream,
                    7,
                    &mut dummy_op as *mut *mut c_void as u64,
                    0,
                    0
                ),
                RO_E_CLOSED
            );

            com_call_release(in_stream);
            com_call_release(out_stream);
            com_call_release(ctrl);
            com_call_release(closable);
            com_call_release(sock_obj);
            let _ = ws2_32::closesocket(accepted);
        }
    }

    #[test]
    fn loopback_ipv6_stream_socket_and_release_closes_socket() {
        unsafe {
            let _wsa = WsaGuard::start();
            let (client, accepted, client_port, server_port) = loopback_pair_v6();

            let mut sock_obj: *mut c_void = null_mut();
            assert_eq!(
                make_stream_socket_with_socket_handle(
                    client,
                    0,
                    null(),
                    null(),
                    null(),
                    &mut sock_obj
                ),
                S_OK
            );
            assert!(!sock_obj.is_null());

            let mut info: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(sock_obj, 7, &mut info as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let mut local_addr: *mut c_void = null_mut();
            let mut remote_host: *mut c_void = null_mut();
            let mut remote_addr: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(info, 6, &mut local_addr as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(info, 8, &mut remote_host as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(info, 9, &mut remote_addr as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert_eq!(host_raw_name(local_addr), "::1");
            assert_eq!(host_raw_name(remote_addr), "::1");
            assert_eq!(host_raw_name(remote_host), "::1");
            com_call_release(local_addr);
            com_call_release(remote_addr);
            com_call_release(remote_host);

            let mut lp_h: usize = 0;
            let mut rs_h: usize = 0;
            assert_eq!(
                com_call_slot(info, 7, &mut lp_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(info, 10, &mut rs_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(lp_h), client_port.to_string());
            assert_eq!(hstring_to_rust(rs_h), server_port.to_string());
            let _ = WindowsDeleteString(lp_h);
            let _ = WindowsDeleteString(rs_h);

            let mut key_buf: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot(info, 15, &mut key_buf as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(key_buf.is_null());

            // Bidirectional IPv6 loopback I/O.
            let mut out_stream: *mut c_void = null_mut();
            let mut in_stream: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    sock_obj,
                    9,
                    &mut out_stream as *mut *mut c_void as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(sock_obj, 8, &mut in_stream as *mut *mut c_void as u64, 0, 0),
                S_OK
            );

            let send_buf = create_buffer(16, b"ipv6-ping").unwrap();
            let mut write_op: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    out_stream,
                    6,
                    send_buf as u64,
                    &mut write_op as *mut *mut c_void as u64,
                    0
                ),
                S_OK
            );
            let mut written: u32 = 0;
            assert_eq!(
                com_call_slot(write_op, 10, &mut written as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(written, 9);
            com_call_release(write_op);
            com_call_release(send_buf);

            let mut peer_rx = [0u8; 16];
            let mut got = 0usize;
            while got < 9 {
                let n = ws2_32::recv(accepted, peer_rx.as_mut_ptr().add(got), (9 - got) as i32, 0);
                assert!(n > 0);
                got += n as usize;
            }
            assert_eq!(&peer_rx[..9], b"ipv6-ping");

            let reply = b"ipv6-pong";
            assert_eq!(
                ws2_32::send(accepted, reply.as_ptr(), reply.len() as i32, 0),
                9
            );
            wait_readable(client);
            let recv_buf = create_buffer(16, &[]).unwrap();
            let mut read_op: *mut c_void = null_mut();
            let hr_read = com_call_slot_raw(
                in_stream,
                6,
                &[
                    recv_buf as u64,
                    16,
                    INPUT_STREAM_OPTIONS_PARTIAL as u64,
                    &mut read_op as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_read, S_OK);
            let mut res_buf: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(read_op, 10, &mut res_buf as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let mut recv_len: u32 = 0;
            assert_eq!(
                com_call_slot(res_buf, 7, &mut recv_len as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(recv_len, 9);
            com_call_release(res_buf);
            com_call_release(read_op);
            com_call_release(recv_buf);

            com_call_release(in_stream);
            com_call_release(out_stream);
            com_call_release(info);
            com_call_release(sock_obj);

            // Final Release closed the underlying IPv6 socket; peer observes EOF.
            let mut eof_buf = [0u8; 4];
            assert_eq!(ws2_32::recv(accepted, eof_buf.as_mut_ptr(), 4, 0), 0);
            let _ = ws2_32::closesocket(accepted);
        }
    }
}
