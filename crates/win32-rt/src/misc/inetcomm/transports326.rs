//! Guest-local disconnected IMAP and NNTP transport COM objects for `inetcomm.dll`:
//! - `CreateIMAPTransport2` (ord #5, RVA `0x28160`; also aliased by `CreateIMAPTransport`, ord #4)
//! - `CreateNNTPTransport` (ord #6, RVA `0x281b0`)
//!
//! # Retail PE & Wine verification
//! Verified via read-only static disassembly (`xcrun llvm-objdump -d --no-show-raw-insn`)
//! against retail Windows 10 x64 `inetcomm.dll` (`ImageBase = 0x180000000`) and
//! Wine 12 `include/imnxport.idl` / `include/imnact.idl`:
//!
//! - `CreateIMAPTransport2(IIMAPTransport2 **ppTransport)` (`0x28160`):
//!   - Rejects null `ppTransport` with `E_INVALIDARG` (`0x80070057`), unwritable
//!     destination with `E_POINTER`.
//!   - Primary vtable (`0x1800daeb8`): 51 slots (`0..=50`), `IIMAPTransport3 :
//!     IIMAPTransport2 : IIMAPTransport : IInternetTransport : IUnknown`.
//!   - QITAB (`0x1800dbf60` + base `0x1800dc9c0`): `IID_IUnknown`,
//!     `IID_IInternetTransport` (`1f636c01-364e-11d0-81d3-00c04fd85ab4`),
//!     `IID_IIMAPTransport` (`e9e9d8a8-4edd-11d0-874f-00aa00530ee9`),
//!     `IID_IIMAPTransport2` (`da8283c0-37c5-11d2-acd9-0080c7b6e3c5`),
//!     `IID_IIMAPTransport3` (`cee230c2-70cd-47bc-aab3-c59d68f914bc`).
//!   - Initial state: `GetIXPType() == IXP_IMAP (3)`, `GetStatus() == IXP_DISCONNECTED (8)`,
//!     `IsState(IXP_IS_READY) == S_OK`, `IsState(CONNECTED|BUSY|AUTHENTICATED|other) == S_FALSE`,
//!     `GetServerInfo()` returns zeroed `INETSERVER` (`0x518` bytes, no credentials).
//!   - Stateful local actions: `InitNew`/`InitNewW` (slots 12, 50), `SetDefaultCBHandler`
//!     (slot 39), `HandsOffCallback` (slot 8), `DropConnection` (slot 10), `ResetWindow`
//!     (slot 47), `NewIRangeList` (slot 13 -> `CreateRangeList`), message sequence-number
//!     to UID table (slots 32..=38), `SetTransportFlags` (slot 41), `SetOption45` (slot 45),
//!     RFC 2060/3501 modified UTF-7 codecs (`MailboxToUTF7` slot 42, `UTF7ToMailbox` slot 43,
//!     `UnicodeToUTF7` slot 48, `UTF7ToUnicode` slot 49).
//!   - Disconnected/network methods refuse honestly with retail failures (`IXP_E_NOT_INIT`,
//!     `IXP_E_NOT_CONNECTED`, `IXP_E_FAILED_TO_CONNECT`, `IMAP_E_NOT_CONNECTED`,
//!     `E_UNEXPECTED`, `E_NOTIMPL`).
//!
//! - `CreateNNTPTransport(INNTPTransport **ppTransport)` (`0x281b0`):
//!   - Primary vtable (`0x1800da7c8`): 35 slots (`0..=34`), `INNTPTransport3 :
//!     INNTPTransport2 : INNTPTransport : IInternetTransport : IUnknown`.
//!   - QITAB (`0x1800dbc90` + base `0x1800dc9c0`): `IID_IUnknown`,
//!     `IID_IInternetTransport`, `IID_INNTPTransport` (`0df2c7e5-3435-11d0-81d0-00c04fd85ab4`),
//!     `IID_INNTPTransport2` (`0df2c7ed-3435-11d0-81d0-00c04fd85ab4`),
//!     `IID_INNTPTransport3` (`df8350e6-4b31-4e08-82d4-65edcac6017c`).
//!   - Initial state: `GetIXPType() == IXP_NNTP (0)`, `GetStatus() == IXP_DISCONNECTED (8)`,
//!     `IsState(IXP_IS_READY) == S_OK`, `IsState(CONNECTED|BUSY|AUTHENTICATED|other) == S_FALSE`.
//!   - Stateful local actions: `InitNew`/`InitNewW` (slots 12, 34), `HandsOffCallback`
//!     (slot 8), `DropConnection` (slot 10), `ReleaseResponse`/`ReleaseResponse2` (slots 30, 33),
//!     `ResetWindow` (slot 32).
//!   - Disconnected/network commands (slots 6, 7, 9, 13..=29, 31) refuse honestly without
//!     networking or credential handling.
//!
//! Strictly guest-local: zero networking, zero credential handling, zero host filesystem I/O.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod ras629;
pub(super) mod ras_factory;
pub use ras629::CreateRASTransport;

use super::CreateRangeList;
use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::strings::{decode_cp, encode_cp};
use crate::types::{
    err, DWORD, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, LPCSTR,
    LPCWSTR, LPSTR, LPVOID, LPWSTR, S_FALSE, S_OK, ULONG,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// The last guest Release can remove the private COM entry while a method
// still holds an Arc or the transport is releasing a guest callback.
static TRANSPORTS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn in_use() -> bool {
    TRANSPORTS.load(Ordering::Acquire) != 0 || ras_factory::locked()
}

struct ModuleLease;

impl ModuleLease {
    fn new() -> Self {
        TRANSPORTS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for ModuleLease {
    fn drop(&mut self) {
        TRANSPORTS.fetch_sub(1, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// Verified IIDs, enums, layouts, and HRESULT constants
// ---------------------------------------------------------------------------

pub const IID_IINTERNET_TRANSPORT: Guid = guid("1f636c01-364e-11d0-81d3-00c04fd85ab4");
pub const IID_IIMAP_TRANSPORT: Guid = guid("e9e9d8a8-4edd-11d0-874f-00aa00530ee9");
pub const IID_IIMAP_TRANSPORT2: Guid = guid("da8283c0-37c5-11d2-acd9-0080c7b6e3c5");
pub const IID_IIMAP_TRANSPORT3: Guid = guid("cee230c2-70cd-47bc-aab3-c59d68f914bc");
pub const IID_INNTP_TRANSPORT: Guid = guid("0df2c7e5-3435-11d0-81d0-00c04fd85ab4");
pub const IID_INNTP_TRANSPORT2: Guid = guid("0df2c7ed-3435-11d0-81d0-00c04fd85ab4");
pub const IID_INNTP_TRANSPORT3: Guid = guid("df8350e6-4b31-4e08-82d4-65edcac6017c");

const IMAP_SUPPORTED_IIDS: [Guid; 4] = [
    IID_IINTERNET_TRANSPORT,
    IID_IIMAP_TRANSPORT,
    IID_IIMAP_TRANSPORT2,
    IID_IIMAP_TRANSPORT3,
];

const NNTP_SUPPORTED_IIDS: [Guid; 4] = [
    IID_IINTERNET_TRANSPORT,
    IID_INNTP_TRANSPORT,
    IID_INNTP_TRANSPORT2,
    IID_INNTP_TRANSPORT3,
];

// `IXPTYPE` (`imnxport.idl`).
const IXP_NNTP: u32 = 0;
const IXP_IMAP: u32 = 3;

// `IXPSTATUS` (`imnxport.idl`).
const IXP_DISCONNECTED: u32 = 8;

// `IXPISSTATE` (`imnxport.idl`).
const IXP_IS_CONNECTED: u32 = 0;
const IXP_IS_BUSY: u32 = 1;
const IXP_IS_READY: u32 = 2;
const IXP_IS_AUTHENTICATED: u32 = 3;

// Retail `inetcomm.dll` & `imnxport.idl` HRESULTs.
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const OLE_E_BLANK: HRESULT = 0x8004_0007u32 as i32;
const HR_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;
const IXP_E_NOT_CONNECTED: HRESULT = 0x800C_CC05u32 as i32;
const IXP_E_NOT_INIT: HRESULT = 0x800C_CC0Cu32 as i32;
const IXP_E_FAILED_TO_CONNECT: HRESULT = 0x800C_CC0Eu32 as i32;
const IMAP_E_NOT_CONNECTED: HRESULT = 0x800C_CCDEu32 as i32;
const IMAP_S_FALLBACK_UTF7: HRESULT = 0x000C_CCE1u32 as i32;

// Verified struct sizes on x64 (`imnxport.idl` + retail disassembly).
/// `INETSERVER` = 5 * 256 CHARs + 6 * DWORD = `0x518` bytes (`0x18002865f`).
const INETSERVER_SIZE: usize = 0x518;
/// `NNTPRESPONSE` x64 layout: `state` (+0x0), `fDone` (+0x4), `rIxpResult` (+0x8..+0x38),
/// `pTransport` (+0x38), `fValidInfo` (+0x40), union payload (+0x48..+0x60).
const NNTPRESPONSE_SIZE: usize = 0x60;

// Code pages and IMAP transport flags (`0x1800c5c20`, `0x1800c0f99`, `0x1800c106b`).
const CP_UNICODE_LE: DWORD = 1200;
const CP_ACP: DWORD = 0;
const IMAP_FLAG_UTF7_FALLBACK: DWORD = 0x4;
const IMAP_FLAG_KEEP_CODEPAGE: DWORD = 0x8;

// Bounded resource limits.
const MAX_LIVE_TRANSPORTS: usize = 1024;
const MAX_SEQNUM_TABLE: usize = 1 << 20;
const MAX_LOG_PATH_UNITS: usize = 4096;
const MAX_MAILBOX_UNITS: usize = 16384;

// ---------------------------------------------------------------------------
// Checked guest memory & private COM ownership helpers
// ---------------------------------------------------------------------------

static LIVE_IMAP: LazyLock<PrivateComTable<ImapTransportState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_TRANSPORTS));
static LIVE_NNTP: LazyLock<PrivateComTable<NntpTransportState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_TRANSPORTS));

#[inline]
fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_IMAP.overlaps_any(addr, len)
        || LIVE_NNTP.overlaps_any(addr, len)
        || ras629::overlaps(addr, len)
        || ras_factory::overlaps(addr, len)
}

#[inline]
fn readable_guest_bytes(ptr: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_guest_bytes(ptr: *mut u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null()
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
}

#[inline]
fn writable_guest<T>(ptr: *mut T) -> bool {
    writable_guest_bytes(ptr.cast::<u8>(), size_of::<T>())
}

#[inline]
unsafe fn write_checked<T>(ptr: *mut T, value: T) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    if !writable_guest(ptr) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(value);
    Ok(())
}

unsafe fn check_optional_ansi_path(ptr: LPCSTR) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Ok(());
    }
    read_terminated_bytes::<1>(ptr as usize, MAX_LOG_PATH_UNITS)
        .map(|_| ())
        .map_err(map_mem_err)
}

unsafe fn check_optional_wide_path(ptr: LPCWSTR) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Ok(());
    }
    read_terminated_bytes::<2>(ptr as usize, MAX_LOG_PATH_UNITS)
        .map(|_| ())
        .map_err(map_mem_err)
}

fn map_mem_err(code: u32) -> HRESULT {
    match code {
        err::ERROR_NOACCESS | err::ERROR_INVALID_ADDRESS => E_POINTER,
        err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
        _ => E_INVALIDARG,
    }
}

unsafe fn is_own_transport_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_IMAP.contains(addr) || LIVE_NNTP.contains(addr) {
        return true;
    }
    if readable_guest_bytes(obj.cast::<u8>(), size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == imap_vtable() || vt == nntp_vtable() {
            return true;
        }
    }
    false
}

/// Owned reference to a validated guest or native COM callback interface.
///
/// Validates `AddRef` (slot 1) and `Release` (slot 2) before and after guest
/// reentry and never holds any transport mutex across COM calls.
struct GuestComRef(*mut c_void);

unsafe impl Send for GuestComRef {}
unsafe impl Sync for GuestComRef {}

impl GuestComRef {
    unsafe fn retain_callback(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        if is_own_transport_object(ptr) {
            return Err(E_INVALIDARG);
        }
        let add_ref_fn = validated_com_method(ptr, 1)?;
        validated_com_method(ptr, 2)?;
        let _ = crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        // Re-validate vtable after guest reentry in case AddRef tampered with it.
        let _ = validated_com_method(ptr, 1)?;
        let _ = validated_com_method(ptr, 2)?;
        Ok(guard)
    }
}

impl Drop for GuestComRef {
    fn drop(&mut self) {
        let p = self.0;
        self.0 = null_mut();
        if !p.is_null() {
            unsafe {
                if let Ok(release_fn) = validated_com_method(p, 2) {
                    let _ = crate::call_guest8(release_fn, p as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// RFC 2060 / RFC 3501 §5.1.3 Modified UTF-7 codec (IMAP slots 42, 43, 48, 49)
// ---------------------------------------------------------------------------

const MOD_B64_ENCODE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

#[inline]
fn mod_b64_decode_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b',' => Some(63),
        _ => None,
    }
}

#[inline]
fn is_direct_imap_utf7(u: u16) -> bool {
    (0x20..=0x7E).contains(&u) && u != 0x26
}

fn encode_modified_utf7(units: &[u16]) -> Result<Vec<u8>, HRESULT> {
    let mut out = Vec::new();
    let reserve = units
        .len()
        .checked_mul(4)
        .and_then(|n| n.checked_add(1))
        .ok_or(E_OUTOFMEMORY)?;
    out.try_reserve(reserve).map_err(|_| E_OUTOFMEMORY)?;

    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        if u == 0x26 {
            out.extend_from_slice(b"&-");
            i += 1;
        } else if is_direct_imap_utf7(u) {
            out.push(u as u8);
            i += 1;
        } else {
            let start = i;
            while i < units.len() && !is_direct_imap_utf7(units[i]) && units[i] != 0x26 {
                i += 1;
            }
            out.push(b'&');
            let mut acc: u32 = 0;
            let mut bits: u32 = 0;
            for &unit in &units[start..i] {
                for byte in unit.to_be_bytes() {
                    acc = (acc << 8) | (byte as u32);
                    bits += 8;
                    while bits >= 6 {
                        bits -= 6;
                        out.push(MOD_B64_ENCODE[((acc >> bits) & 0x3F) as usize]);
                    }
                }
            }
            if bits > 0 {
                out.push(MOD_B64_ENCODE[((acc << (6 - bits)) & 0x3F) as usize]);
            }
            out.push(b'-');
        }
    }
    Ok(out)
}

fn decode_modified_utf7(bytes: &[u8], code_page: DWORD) -> Result<Vec<u16>, HRESULT> {
    let mut out = Vec::new();
    out.try_reserve(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;

    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'&' {
                i += 1;
            }
            let chunk = &bytes[start..i];
            if chunk.iter().all(|&b| b < 0x80) {
                for &b in chunk {
                    out.push(b as u16);
                }
            } else {
                let text = decode_cp(code_page, chunk)
                    .unwrap_or_else(|()| chunk.iter().map(|&b| b as char).collect::<String>());
                out.extend(text.encode_utf16());
            }
            continue;
        }

        // Shift introducer '&'.
        i += 1;
        if i >= bytes.len() {
            return Err(E_FAIL);
        }
        if bytes[i] == b'-' {
            out.push(0x0026);
            i += 1;
            continue;
        }

        let shift_start = i;
        while i < bytes.len() && bytes[i] != b'-' {
            if mod_b64_decode_val(bytes[i]).is_none() {
                return Err(E_FAIL);
            }
            i += 1;
        }
        if i >= bytes.len() || i == shift_start {
            return Err(E_FAIL);
        }
        let b64 = &bytes[shift_start..i];
        i += 1; // consume '-'

        let mut acc: u32 = 0;
        let mut bits: u32 = 0;
        let mut decoded_bytes = Vec::new();
        decoded_bytes
            .try_reserve((b64.len() * 3) / 4 + 1)
            .map_err(|_| E_OUTOFMEMORY)?;
        for &ch in b64 {
            let v = mod_b64_decode_val(ch).ok_or(E_FAIL)?;
            acc = (acc << 6) | (v as u32);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                decoded_bytes.push(((acc >> bits) & 0xFF) as u8);
            }
        }
        // RFC 3501 §5.1.3: leftover padding bits must be < 6 bits and all zero,
        // and decoded UTF-16BE byte count must be non-empty and even.
        if bits >= 6
            || (acc & ((1u32 << bits) - 1)) != 0
            || decoded_bytes.is_empty()
            || decoded_bytes.len() % 2 != 0
        {
            return Err(E_FAIL);
        }
        for pair in decoded_bytes.chunks_exact(2) {
            out.push(u16::from_be_bytes([pair[0], pair[1]]));
        }
    }
    Ok(out)
}

unsafe fn alloc_cotask_ansi(bytes: &[u8]) -> Result<LPSTR, HRESULT> {
    let total = bytes.len().checked_add(1).ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(total).cast::<u8>();
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    }
    mem.add(bytes.len()).write(0);
    Ok(mem)
}

unsafe fn alloc_cotask_wide(units: &[u16]) -> Result<LPWSTR, HRESULT> {
    let byte_len = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(byte_len).cast::<u8>();
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (idx, &u) in units.iter().enumerate() {
        let le = u.to_le_bytes();
        mem.add(idx * 2).write(le[0]);
        mem.add(idx * 2 + 1).write(le[1]);
    }
    mem.add(units.len() * 2).write(0);
    mem.add(units.len() * 2 + 1).write(0);
    Ok(mem.cast::<u16>())
}

// ---------------------------------------------------------------------------
// Shared disconnected `IInternetTransport` helpers
// ---------------------------------------------------------------------------

#[inline]
fn disconnected_is_state(isstate: u32) -> HRESULT {
    // Retail `CInternetTransport::IsState` (`0x1800cafe0`) with
    // `status = IXP_DISCONNECTED (8)`, `busy = 0`, `authenticated = 0`:
    // `IXP_IS_READY (2)` -> `S_OK`; all others (including unknown) -> `S_FALSE`.
    match isstate {
        IXP_IS_READY => S_OK,
        IXP_IS_CONNECTED | IXP_IS_BUSY | IXP_IS_AUTHENTICATED => S_FALSE,
        _ => S_FALSE,
    }
}

unsafe fn disconnected_get_server_info(p_inet_server: LPVOID) -> HRESULT {
    if p_inet_server.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest_bytes(p_inet_server.cast::<u8>(), INETSERVER_SIZE) {
        return E_POINTER;
    }
    ptr::write_bytes(p_inet_server.cast::<u8>(), 0, INETSERVER_SIZE);
    S_OK
}

unsafe fn disconnected_inet_server_from_account(
    p_account: LPVOID,
    p_inet_server: LPVOID,
) -> HRESULT {
    if p_account.is_null() || p_inet_server.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest_bytes(p_inet_server.cast::<u8>(), INETSERVER_SIZE) {
        return E_POINTER;
    }
    ptr::write_bytes(p_inet_server.cast::<u8>(), 0, INETSERVER_SIZE);
    E_NOTIMPL
}

unsafe fn disconnected_connect(initialized: bool, p_inet_server: LPVOID) -> HRESULT {
    if p_inet_server.is_null() {
        return E_INVALIDARG;
    }
    if !readable_guest_bytes(p_inet_server.cast::<u8>(), INETSERVER_SIZE) {
        return E_POINTER;
    }
    if !initialized {
        return IXP_E_NOT_INIT;
    }
    IXP_E_FAILED_TO_CONNECT
}

// ---------------------------------------------------------------------------
// IMAP Transport (`IIMAPTransport` / `IIMAPTransport2` / `IIMAPTransport3`)
// ---------------------------------------------------------------------------

struct ImapInner {
    initialized: bool,
    callback: Option<GuestComRef>,
    /// 1-based message sequence number -> UID table (`0` = unmapped slot).
    seq_to_uid: Vec<u32>,
    highest_msn: u32,
    transport_flags: u32,
    code_page: u32,
    option45: u32,
}

impl Default for ImapInner {
    fn default() -> Self {
        Self {
            initialized: false,
            callback: None,
            seq_to_uid: Vec::new(),
            highest_msn: 0,
            transport_flags: 0,
            code_page: CP_ACP,
            option45: 0,
        }
    }
}

struct ImapTransportState {
    inner: Mutex<ImapInner>,
    _module: ModuleLease,
}

impl ImapTransportState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(ImapInner::default()),
            _module: ModuleLease::new(),
        }
    }
}

impl Drop for ImapTransportState {
    fn drop(&mut self) {
        let cb = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .callback
            .take();
        drop(cb);
    }
}

// Slot 0: QueryInterface
unsafe extern "win64" fn imap_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    LIVE_IMAP.query_interface(this, riid, ppv, &IMAP_SUPPORTED_IIDS, writable_guest)
}

// Slot 1: AddRef
unsafe extern "win64" fn imap_add_ref(this: LPVOID) -> ULONG {
    LIVE_IMAP.add_ref(this)
}

// Slot 2: Release
unsafe extern "win64" fn imap_release(this: LPVOID) -> ULONG {
    let (refs, dropped) = LIVE_IMAP.release(this);
    // Drop Arc<ImapTransportState> outside table lock so callback Release can reenter safely.
    drop(dropped);
    refs
}

// Slot 3: IInternetTransport::GetServerInfo
unsafe extern "win64" fn imap_get_server_info(this: LPVOID, p_inet_server: LPVOID) -> HRESULT {
    let Some(_state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    disconnected_get_server_info(p_inet_server)
}

// Slot 4: IInternetTransport::GetIXPType
unsafe extern "win64" fn imap_get_ixp_type(this: LPVOID) -> u32 {
    if LIVE_IMAP.pin(this).is_some() {
        IXP_IMAP
    } else {
        u32::MAX
    }
}

// Slot 5: IInternetTransport::IsState
unsafe extern "win64" fn imap_is_state(this: LPVOID, isstate: u32) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    disconnected_is_state(isstate)
}

// Slot 6: IInternetTransport::InetServerFromAccount
unsafe extern "win64" fn imap_inet_server_from_account(
    this: LPVOID,
    p_account: LPVOID,
    p_inet_server: LPVOID,
) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    disconnected_inet_server_from_account(p_account, p_inet_server)
}

// Slot 7: IInternetTransport::Connect
unsafe extern "win64" fn imap_connect(
    this: LPVOID,
    p_inet_server: LPVOID,
    _f_authenticate: u8,
    _f_command_logging: u8,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    disconnected_connect(initialized, p_inet_server)
}

// Slot 8: IInternetTransport::HandsOffCallback
unsafe extern "win64" fn imap_hands_off_callback(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let old = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .callback
        .take();
    match old {
        Some(cb) => {
            drop(cb);
            S_OK
        }
        None => S_FALSE,
    }
}

// Slot 9: IInternetTransport::Disconnect
unsafe extern "win64" fn imap_disconnect(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        IXP_E_NOT_INIT
    } else {
        IXP_E_NOT_CONNECTED
    }
}

// Slot 10: IInternetTransport::DropConnection
unsafe extern "win64" fn imap_drop_connection(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        IXP_E_NOT_INIT
    } else {
        S_OK
    }
}

// Slot 11: IInternetTransport::GetStatus
unsafe extern "win64" fn imap_get_status(this: LPVOID, p_current_status: *mut u32) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    match write_checked(p_current_status, IXP_DISCONNECTED) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe fn imap_init_common(this: LPVOID, p_cb: LPVOID) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let new_cb = match GuestComRef::retain_callback(p_cb) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    // Re-verify `this` stayed live across callback AddRef reentry.
    if !LIVE_IMAP
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &state))
    {
        drop(new_cb);
        return E_INVALIDARG;
    }
    let old_cb = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.initialized = true;
        guard.callback.replace(new_cb)
    };
    drop(old_cb);
    S_OK
}

// Slot 12: IIMAPTransport::InitNew
unsafe extern "win64" fn imap_init_new(
    this: LPVOID,
    psz_log_file_path: LPCSTR,
    p_cb_handler: LPVOID,
) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if let Err(hr) = check_optional_ansi_path(psz_log_file_path) {
        return hr;
    }
    imap_init_common(this, p_cb_handler)
}

// Slot 13: IIMAPTransport::NewIRangeList
unsafe extern "win64" fn imap_new_range_list(
    this: LPVOID,
    pprl_new_range_list: *mut LPVOID,
) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if pprl_new_range_list.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pprl_new_range_list) {
        return E_POINTER;
    }
    CreateRangeList(pprl_new_range_list)
}

// Slot 14: IIMAPTransport::Capability
unsafe extern "win64" fn imap_capability(
    this: LPVOID,
    pdw_capability_flags: *mut DWORD,
) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if let Err(hr) = write_checked(pdw_capability_flags, 0) {
        return hr;
    }
    IMAP_E_NOT_CONNECTED
}

// Slots 15..=31 & 40: Disconnected IMAP network commands
unsafe extern "win64" fn imap_disconnected_cmd(this: LPVOID) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    IMAP_E_NOT_CONNECTED
}

// Slot 32: IIMAPTransport::ResizeMsgSeqNumTable
unsafe extern "win64" fn imap_resize_seq_num_table(
    this: LPVOID,
    dw_size_of_mbox: DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    let cur_cap = guard.seq_to_uid.len() as u32;
    if dw_size_of_mbox == cur_cap {
        return S_OK;
    }
    if dw_size_of_mbox < guard.highest_msn {
        return S_OK;
    }
    if dw_size_of_mbox == 0 {
        guard.seq_to_uid.clear();
        guard.highest_msn = 0;
        return S_OK;
    }
    if (dw_size_of_mbox as u64)
        .checked_mul(4)
        .is_none_or(|b| b > u32::MAX as u64)
    {
        return HR_ARITHMETIC_OVERFLOW;
    }
    let target = dw_size_of_mbox as usize;
    if target > MAX_SEQNUM_TABLE {
        guard.seq_to_uid.clear();
        guard.highest_msn = 0;
        return E_OUTOFMEMORY;
    }
    if target > guard.seq_to_uid.len() {
        let extra = target - guard.seq_to_uid.len();
        if guard.seq_to_uid.try_reserve(extra).is_err() {
            guard.seq_to_uid.clear();
            guard.highest_msn = 0;
            return E_OUTOFMEMORY;
        }
        guard.seq_to_uid.resize(target, 0);
    } else {
        guard.seq_to_uid.truncate(target);
    }
    S_OK
}

// Slot 33: IIMAPTransport::UpdateSeqNumToUID
unsafe extern "win64" fn imap_update_seq_num_to_uid(
    this: LPVOID,
    dw_msg_seq_num: DWORD,
    dw_uid: DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    if dw_msg_seq_num == 0 || dw_uid == 0 {
        return E_INVALIDARG;
    }
    if (dw_msg_seq_num as u64)
        .checked_mul(4)
        .is_none_or(|b| b > u32::MAX as u64)
    {
        return HR_ARITHMETIC_OVERFLOW;
    }
    let needed = dw_msg_seq_num as usize;
    if needed > MAX_SEQNUM_TABLE {
        return E_OUTOFMEMORY;
    }
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if needed > guard.seq_to_uid.len() {
        let extra = needed - guard.seq_to_uid.len();
        if guard.seq_to_uid.try_reserve(extra).is_err() {
            return E_OUTOFMEMORY;
        }
        guard.seq_to_uid.resize(needed, 0);
    }
    guard.seq_to_uid[needed - 1] = dw_uid;
    if dw_msg_seq_num > guard.highest_msn {
        guard.highest_msn = dw_msg_seq_num;
    }
    S_OK
}

// Slot 34: IIMAPTransport::RemoveSequenceNum
unsafe extern "win64" fn imap_remove_sequence_num(
    this: LPVOID,
    dw_deleted_msg_seq_num: DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if dw_deleted_msg_seq_num == 0 || dw_deleted_msg_seq_num > guard.highest_msn {
        return E_FAIL;
    }
    let idx = (dw_deleted_msg_seq_num - 1) as usize;
    let highest = guard.highest_msn as usize;
    if highest > guard.seq_to_uid.len() {
        return E_FAIL;
    }
    guard.seq_to_uid.copy_within((idx + 1)..highest, idx);
    guard.highest_msn -= 1;
    let tail = guard.highest_msn as usize;
    guard.seq_to_uid[tail] = 0;
    S_OK
}

// Slot 35: IIMAPTransport::MsgSeqNumToUID
unsafe extern "win64" fn imap_msg_seq_num_to_uid(
    this: LPVOID,
    dw_msg_seq_num: DWORD,
    pdw_uid: *mut DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    if pdw_uid.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pdw_uid) {
        return E_POINTER;
    }
    let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if dw_msg_seq_num == 0 || dw_msg_seq_num > guard.highest_msn {
        pdw_uid.write_unaligned(0);
        return E_FAIL;
    }
    let uid = guard
        .seq_to_uid
        .get((dw_msg_seq_num - 1) as usize)
        .copied()
        .unwrap_or(0);
    pdw_uid.write_unaligned(uid);
    if uid == 0 {
        OLE_E_BLANK
    } else {
        S_OK
    }
}

// Slot 36: IIMAPTransport::GetMsgSeqNumToUIDArray
unsafe extern "win64" fn imap_get_seq_num_to_uid_array(
    this: LPVOID,
    ppdw_array: *mut *mut DWORD,
    pdw_count: *mut DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    if ppdw_array.is_null() || pdw_count.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppdw_array) || !writable_guest(pdw_count) {
        return E_POINTER;
    }
    ppdw_array.write_unaligned(null_mut());
    pdw_count.write_unaligned(0);

    let snapshot = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let n = (guard.highest_msn as usize).min(guard.seq_to_uid.len());
        guard.seq_to_uid[..n].to_vec()
    };
    if snapshot.is_empty() {
        return S_OK;
    }
    let Some(byte_len) = snapshot.len().checked_mul(size_of::<DWORD>()) else {
        return HR_ARITHMETIC_OVERFLOW;
    };
    let buf = CoTaskMemAlloc(byte_len).cast::<u8>();
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, &uid) in snapshot.iter().enumerate() {
        let le = uid.to_le_bytes();
        ptr::copy_nonoverlapping(le.as_ptr(), buf.add(idx * 4), 4);
    }
    // Revalidate outputs after allocation.
    if !writable_guest(ppdw_array) || !writable_guest(pdw_count) {
        CoTaskMemFree(buf.cast());
        return E_POINTER;
    }
    ppdw_array.write_unaligned(buf.cast::<DWORD>());
    pdw_count.write_unaligned(snapshot.len() as DWORD);
    S_OK
}

// Slot 37: IIMAPTransport::GetHighestMsgSeqNum
unsafe extern "win64" fn imap_get_highest_seq_num(
    this: LPVOID,
    pdw_highest_msn: *mut DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let highest = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .highest_msn;
    match write_checked(pdw_highest_msn, highest) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

// Slot 38: IIMAPTransport::ResetMsgSeqNumToUID
unsafe extern "win64" fn imap_reset_seq_num_to_uid(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.seq_to_uid.clear();
    guard.highest_msn = 0;
    S_OK
}

// Slot 39: IIMAPTransport::SetDefaultCBHandler
unsafe extern "win64" fn imap_set_default_cb_handler(
    this: LPVOID,
    p_cb_handler: LPVOID,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let new_cb = match GuestComRef::retain_callback(p_cb_handler) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    if !LIVE_IMAP
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &state))
    {
        drop(new_cb);
        return E_INVALIDARG;
    }
    let old_cb = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .callback
        .replace(new_cb);
    drop(old_cb);
    S_OK
}

// Slot 41: IIMAPTransport2::SetTransportFlags (retail `0x1800c5c20`)
unsafe extern "win64" fn imap_set_transport_flags(
    this: LPVOID,
    dw_flags: DWORD,
    ui_code_page: DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if (dw_flags & IMAP_FLAG_KEEP_CODEPAGE) == 0 {
        guard.code_page = ui_code_page;
    }
    guard.transport_flags = dw_flags & !IMAP_FLAG_KEEP_CODEPAGE;
    S_OK
}

// Slot 42: IIMAPTransport2::MailboxToUTF7 (retail `0x1800c1040`)
unsafe extern "win64" fn imap_mailbox_to_utf7(
    this: LPVOID,
    psz_source: *const u8,
    ppsz_dest: *mut LPSTR,
    ui_code_page: DWORD,
    _dw_reserved: DWORD,
) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if ppsz_dest.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppsz_dest) {
        return E_POINTER;
    }
    if psz_source.is_null() {
        ppsz_dest.write_unaligned(null_mut());
        return E_INVALIDARG;
    }

    // Snapshot input before zeroing `*ppsz_dest` in case source and destination alias.
    let units: Vec<u16> = if ui_code_page == CP_UNICODE_LE {
        let raw = match read_terminated_bytes::<2>(psz_source as usize, MAX_MAILBOX_UNITS) {
            Ok(b) => b,
            Err(code) => {
                ppsz_dest.write_unaligned(null_mut());
                return map_mem_err(code);
            }
        };
        raw.chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    } else {
        let raw = match read_terminated_bytes::<1>(psz_source as usize, MAX_MAILBOX_UNITS) {
            Ok(b) => b,
            Err(code) => {
                ppsz_dest.write_unaligned(null_mut());
                return map_mem_err(code);
            }
        };
        let text = decode_cp(ui_code_page, &raw)
            .unwrap_or_else(|()| raw.iter().map(|&b| b as char).collect::<String>());
        text.encode_utf16().collect()
    };
    ppsz_dest.write_unaligned(null_mut());

    let encoded = match encode_modified_utf7(&units) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let out_ptr = match alloc_cotask_ansi(&encoded) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !writable_guest(ppsz_dest) {
        CoTaskMemFree(out_ptr.cast());
        return E_POINTER;
    }
    ppsz_dest.write_unaligned(out_ptr);
    S_OK
}

// Slot 43: IIMAPTransport2::UTF7ToMailbox (retail `0x1800c0bf0`)
unsafe extern "win64" fn imap_utf7_to_mailbox(
    this: LPVOID,
    psz_source: LPCSTR,
    ppsz_dest: *mut LPVOID,
    ui_code_page: DWORD,
    _dw_reserved: DWORD,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    if ppsz_dest.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppsz_dest) {
        return E_POINTER;
    }
    if psz_source.is_null() {
        ppsz_dest.write_unaligned(null_mut());
        return E_INVALIDARG;
    }

    let raw = match read_terminated_bytes::<1>(psz_source as usize, MAX_MAILBOX_UNITS) {
        Ok(b) => b,
        Err(code) => {
            ppsz_dest.write_unaligned(null_mut());
            return map_mem_err(code);
        }
    };
    ppsz_dest.write_unaligned(null_mut());
    let (flags, state_cp) = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (guard.transport_flags, guard.code_page)
    };

    let (units, ok_hr) = match decode_modified_utf7(&raw, state_cp) {
        Ok(u) => (u, S_OK),
        Err(_) if (flags & IMAP_FLAG_UTF7_FALLBACK) != 0 => {
            let fallback: Vec<u16> = raw.iter().map(|&b| (b as i8 as i16) as u16).collect();
            (fallback, IMAP_S_FALLBACK_UTF7)
        }
        Err(hr) => return hr,
    };

    let out_ptr: LPVOID = if ui_code_page == CP_UNICODE_LE {
        match alloc_cotask_wide(&units) {
            Ok(p) => p.cast(),
            Err(hr) => return hr,
        }
    } else {
        let text = String::from_utf16_lossy(&units);
        let narrow = encode_cp(ui_code_page, &text);
        match alloc_cotask_ansi(&narrow) {
            Ok(p) => p.cast(),
            Err(hr) => return hr,
        }
    };

    if !writable_guest(ppsz_dest) {
        CoTaskMemFree(out_ptr);
        return E_POINTER;
    }
    ppsz_dest.write_unaligned(out_ptr);
    ok_hr
}

// Slot 44: Unsupported / E_NOTIMPL (retail `0x1800320a0`)
unsafe extern "win64" fn imap_slot44_notimpl(this: LPVOID) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

// Slot 45: SetOption45 (retail `0x1800bf8c0`)
unsafe extern "win64" fn imap_set_option45(this: LPVOID, value: DWORD) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .option45 = value;
    S_OK
}

// Slot 46: SetWindow (retail `0x1800c5c40`)
unsafe extern "win64" fn imap_set_window(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        E_UNEXPECTED
    } else {
        E_NOTIMPL
    }
}

// Slot 47: ResetWindow (retail `0x1800c57d0`)
unsafe extern "win64" fn imap_reset_window(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        E_UNEXPECTED
    } else {
        S_OK
    }
}

// Slot 48: UnicodeToUTF7 (retail `0x1800c1100`)
unsafe extern "win64" fn imap_unicode_to_utf7(
    this: LPVOID,
    psz_unicode: LPCWSTR,
    ppsz_utf7: *mut LPSTR,
) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if ppsz_utf7.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppsz_utf7) {
        return E_POINTER;
    }
    if psz_unicode.is_null() {
        ppsz_utf7.write_unaligned(null_mut());
        return E_INVALIDARG;
    }
    let raw = match read_terminated_bytes::<2>(psz_unicode as usize, MAX_MAILBOX_UNITS) {
        Ok(b) => b,
        Err(code) => {
            ppsz_utf7.write_unaligned(null_mut());
            return map_mem_err(code);
        }
    };
    ppsz_utf7.write_unaligned(null_mut());
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let encoded = match encode_modified_utf7(&units) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let out_ptr = match alloc_cotask_ansi(&encoded) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !writable_guest(ppsz_utf7) {
        CoTaskMemFree(out_ptr.cast());
        return E_POINTER;
    }
    ppsz_utf7.write_unaligned(out_ptr);
    S_OK
}

// Slot 49: UTF7ToUnicode (retail `0x1800c0ca0`)
unsafe extern "win64" fn imap_utf7_to_unicode(
    this: LPVOID,
    psz_utf7: LPCSTR,
    ppsz_unicode: *mut LPWSTR,
) -> HRESULT {
    let Some(state) = LIVE_IMAP.pin(this) else {
        return E_INVALIDARG;
    };
    if ppsz_unicode.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppsz_unicode) {
        return E_POINTER;
    }
    if psz_utf7.is_null() {
        ppsz_unicode.write_unaligned(null_mut());
        return E_INVALIDARG;
    }
    let raw = match read_terminated_bytes::<1>(psz_utf7 as usize, MAX_MAILBOX_UNITS) {
        Ok(b) => b,
        Err(code) => {
            ppsz_unicode.write_unaligned(null_mut());
            return map_mem_err(code);
        }
    };
    ppsz_unicode.write_unaligned(null_mut());
    let (flags, state_cp) = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (guard.transport_flags, guard.code_page)
    };
    let (units, ok_hr) = match decode_modified_utf7(&raw, state_cp) {
        Ok(u) => (u, S_OK),
        Err(_) if (flags & IMAP_FLAG_UTF7_FALLBACK) != 0 => {
            let fallback: Vec<u16> = raw.iter().map(|&b| (b as i8 as i16) as u16).collect();
            (fallback, IMAP_S_FALLBACK_UTF7)
        }
        Err(hr) => return hr,
    };
    let out_ptr = match alloc_cotask_wide(&units) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !writable_guest(ppsz_unicode) {
        CoTaskMemFree(out_ptr.cast());
        return E_POINTER;
    }
    ppsz_unicode.write_unaligned(out_ptr);
    ok_hr
}

// Slot 50: IIMAPTransport3::InitNewW (retail `0x1800c0910`)
unsafe extern "win64" fn imap_init_new_w(
    this: LPVOID,
    pwsz_log_file_path: LPCWSTR,
    p_cb_handler: LPVOID,
) -> HRESULT {
    if LIVE_IMAP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if let Err(hr) = check_optional_wide_path(pwsz_log_file_path) {
        return hr;
    }
    imap_init_common(this, p_cb_handler)
}

fn imap_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 51]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let cmd = imap_disconnected_cmd as *const () as usize;
        [
            imap_qi as *const () as usize,              // 0  QueryInterface
            imap_add_ref as *const () as usize,         // 1  AddRef
            imap_release as *const () as usize,         // 2  Release
            imap_get_server_info as *const () as usize, // 3  GetServerInfo
            imap_get_ixp_type as *const () as usize,    // 4  GetIXPType
            imap_is_state as *const () as usize,        // 5  IsState
            imap_inet_server_from_account as *const () as usize, // 6  InetServerFromAccount
            imap_connect as *const () as usize,         // 7  Connect
            imap_hands_off_callback as *const () as usize, // 8  HandsOffCallback
            imap_disconnect as *const () as usize,      // 9  Disconnect
            imap_drop_connection as *const () as usize, // 10 DropConnection
            imap_get_status as *const () as usize,      // 11 GetStatus
            imap_init_new as *const () as usize,        // 12 InitNew
            imap_new_range_list as *const () as usize,  // 13 NewIRangeList
            imap_capability as *const () as usize,      // 14 Capability
            cmd,                                        // 15 Select
            cmd,                                        // 16 Examine
            cmd,                                        // 17 Create
            cmd,                                        // 18 Delete
            cmd,                                        // 19 Rename
            cmd,                                        // 20 Subscribe
            cmd,                                        // 21 Unsubscribe
            cmd,                                        // 22 List
            cmd,                                        // 23 Lsub
            cmd,                                        // 24 Append
            cmd,                                        // 25 Close
            cmd,                                        // 26 Expunge
            cmd,                                        // 27 Search
            cmd,                                        // 28 Fetch
            cmd,                                        // 29 Store
            cmd,                                        // 30 Copy
            cmd,                                        // 31 Noop
            imap_resize_seq_num_table as *const () as usize, // 32 ResizeMsgSeqNumTable
            imap_update_seq_num_to_uid as *const () as usize, // 33 UpdateSeqNumToUID
            imap_remove_sequence_num as *const () as usize, // 34 RemoveSequenceNum
            imap_msg_seq_num_to_uid as *const () as usize, // 35 MsgSeqNumToUID
            imap_get_seq_num_to_uid_array as *const () as usize, // 36 GetMsgSeqNumToUIDArray
            imap_get_highest_seq_num as *const () as usize, // 37 GetHighestMsgSeqNum
            imap_reset_seq_num_to_uid as *const () as usize, // 38 ResetMsgSeqNumToUID
            imap_set_default_cb_handler as *const () as usize, // 39 SetDefaultCBHandler
            cmd,                                        // 40 Status
            imap_set_transport_flags as *const () as usize, // 41 SetTransportFlags
            imap_mailbox_to_utf7 as *const () as usize, // 42 MailboxToUTF7
            imap_utf7_to_mailbox as *const () as usize, // 43 UTF7ToMailbox
            imap_slot44_notimpl as *const () as usize,  // 44 (retail E_NOTIMPL)
            imap_set_option45 as *const () as usize,    // 45 SetOption45
            imap_set_window as *const () as usize,      // 46 SetWindow
            imap_reset_window as *const () as usize,    // 47 ResetWindow
            imap_unicode_to_utf7 as *const () as usize, // 48 UnicodeToUTF7
            imap_utf7_to_unicode as *const () as usize, // 49 UTF7ToUnicode
            imap_init_new_w as *const () as usize,      // 50 InitNewW
        ]
    })
}

// ---------------------------------------------------------------------------
// NNTP Transport (`INNTPTransport` / `INNTPTransport2` / `INNTPTransport3`)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct NntpInner {
    initialized: bool,
    callback: Option<GuestComRef>,
}

struct NntpTransportState {
    inner: Mutex<NntpInner>,
    _module: ModuleLease,
}

impl NntpTransportState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(NntpInner::default()),
            _module: ModuleLease::new(),
        }
    }
}

impl Drop for NntpTransportState {
    fn drop(&mut self) {
        let cb = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .callback
            .take();
        drop(cb);
    }
}

// Slot 0: QueryInterface
unsafe extern "win64" fn nntp_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    LIVE_NNTP.query_interface(this, riid, ppv, &NNTP_SUPPORTED_IIDS, writable_guest)
}

// Slot 1: AddRef
unsafe extern "win64" fn nntp_add_ref(this: LPVOID) -> ULONG {
    LIVE_NNTP.add_ref(this)
}

// Slot 2: Release
unsafe extern "win64" fn nntp_release(this: LPVOID) -> ULONG {
    let (refs, dropped) = LIVE_NNTP.release(this);
    drop(dropped);
    refs
}

// Slot 3: IInternetTransport::GetServerInfo
unsafe extern "win64" fn nntp_get_server_info(this: LPVOID, p_inet_server: LPVOID) -> HRESULT {
    if LIVE_NNTP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    disconnected_get_server_info(p_inet_server)
}

// Slot 4: IInternetTransport::GetIXPType
unsafe extern "win64" fn nntp_get_ixp_type(this: LPVOID) -> u32 {
    if LIVE_NNTP.pin(this).is_some() {
        IXP_NNTP
    } else {
        u32::MAX
    }
}

// Slot 5: IInternetTransport::IsState
unsafe extern "win64" fn nntp_is_state(this: LPVOID, isstate: u32) -> HRESULT {
    if LIVE_NNTP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    disconnected_is_state(isstate)
}

// Slot 6: IInternetTransport::InetServerFromAccount
unsafe extern "win64" fn nntp_inet_server_from_account(
    this: LPVOID,
    p_account: LPVOID,
    p_inet_server: LPVOID,
) -> HRESULT {
    if LIVE_NNTP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    disconnected_inet_server_from_account(p_account, p_inet_server)
}

// Slot 7: IInternetTransport::Connect
unsafe extern "win64" fn nntp_connect(
    this: LPVOID,
    p_inet_server: LPVOID,
    _f_authenticate: u8,
    _f_command_logging: u8,
) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    disconnected_connect(initialized, p_inet_server)
}

// Slot 8: IInternetTransport::HandsOffCallback
unsafe extern "win64" fn nntp_hands_off_callback(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let old = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .callback
        .take();
    match old {
        Some(cb) => {
            drop(cb);
            S_OK
        }
        None => S_FALSE,
    }
}

// Slot 9: IInternetTransport::Disconnect
unsafe extern "win64" fn nntp_disconnect(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        IXP_E_NOT_INIT
    } else {
        IXP_E_NOT_CONNECTED
    }
}

// Slot 10: IInternetTransport::DropConnection
unsafe extern "win64" fn nntp_drop_connection(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        IXP_E_NOT_INIT
    } else {
        S_OK
    }
}

// Slot 11: IInternetTransport::GetStatus
unsafe extern "win64" fn nntp_get_status(this: LPVOID, p_current_status: *mut u32) -> HRESULT {
    if LIVE_NNTP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    match write_checked(p_current_status, IXP_DISCONNECTED) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe fn nntp_init_common(this: LPVOID, p_cb: LPVOID) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let new_cb = match GuestComRef::retain_callback(p_cb) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    if !LIVE_NNTP
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &state))
    {
        drop(new_cb);
        return E_INVALIDARG;
    }
    let old_cb = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.initialized = true;
        guard.callback.replace(new_cb)
    };
    drop(old_cb);
    S_OK
}

// Slot 12: INNTPTransport::InitNew
unsafe extern "win64" fn nntp_init_new(
    this: LPVOID,
    psz_log_file_path: LPCSTR,
    p_callback: LPVOID,
) -> HRESULT {
    if LIVE_NNTP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if let Err(hr) = check_optional_ansi_path(psz_log_file_path) {
        return hr;
    }
    nntp_init_common(this, p_callback)
}

// Slots 13..=29: Disconnected NNTP network commands
unsafe extern "win64" fn nntp_disconnected_cmd(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.initialized || guard.callback.is_none() {
        IXP_E_NOT_INIT
    } else {
        IXP_E_NOT_CONNECTED
    }
}

// Slots 30 & 33: INNTPTransport::ReleaseResponse / INNTPTransport2::ReleaseResponse2
// Retail `0x1800b1c60`: returns `S_FALSE` when `fDone == 0`; when `fDone != 0`,
// returns `S_OK` for non-owning/zeroed payloads and refuses unowned non-null
// payload pointers (`E_INVALIDARG`) because a disconnected transport never
// allocates network response buffers.
unsafe extern "win64" fn nntp_release_response(this: LPVOID, p_response: LPVOID) -> HRESULT {
    if LIVE_NNTP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if p_response.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest_bytes(p_response.cast::<u8>(), NNTPRESPONSE_SIZE) {
        return E_POINTER;
    }
    let mut snap = [0u8; NNTPRESPONSE_SIZE];
    ptr::copy_nonoverlapping(
        p_response.cast::<u8>(),
        snap.as_mut_ptr(),
        NNTPRESPONSE_SIZE,
    );
    let state_code = u32::from_le_bytes([snap[0], snap[1], snap[2], snap[3]]);
    let f_done = u32::from_le_bytes([snap[4], snap[5], snap[6], snap[7]]);
    if f_done == 0 {
        return S_FALSE;
    }
    let ptr48 = u64::from_le_bytes(snap[0x48..0x50].try_into().unwrap());
    let ptr50 = u64::from_le_bytes(snap[0x50..0x58].try_into().unwrap());
    let ptr58 = u64::from_le_bytes(snap[0x58..0x60].try_into().unwrap());
    let has_unowned_payload = match state_code {
        5 | 6 | 7 | 9 | 10 | 11 => ptr48 != 0,
        8 => ptr50 != 0,
        12 | 13 | 14 | 19 => ptr48 != 0 || ptr50 != 0,
        18 => ptr58 != 0,
        _ => false,
    };
    if has_unowned_payload {
        return E_INVALIDARG;
    }
    S_OK
}

// Slot 31: INNTPTransport2::SetWindow (retail `0x1800b21f0`)
unsafe extern "win64" fn nntp_set_window(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        E_UNEXPECTED
    } else {
        E_NOTIMPL
    }
}

// Slot 32: INNTPTransport2::ResetWindow (retail `0x1800b1f60`)
unsafe extern "win64" fn nntp_reset_window(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_NNTP.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !initialized {
        E_UNEXPECTED
    } else {
        S_OK
    }
}

// Slot 34: INNTPTransport3::InitNewW (retail `0x1800afd80`)
unsafe extern "win64" fn nntp_init_new_w(
    this: LPVOID,
    pwsz_log_file_path: LPCWSTR,
    p_callback: LPVOID,
) -> HRESULT {
    if LIVE_NNTP.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if let Err(hr) = check_optional_wide_path(pwsz_log_file_path) {
        return hr;
    }
    nntp_init_common(this, p_callback)
}

fn nntp_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 35]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let cmd = nntp_disconnected_cmd as *const () as usize;
        [
            nntp_qi as *const () as usize,              // 0  QueryInterface
            nntp_add_ref as *const () as usize,         // 1  AddRef
            nntp_release as *const () as usize,         // 2  Release
            nntp_get_server_info as *const () as usize, // 3  GetServerInfo
            nntp_get_ixp_type as *const () as usize,    // 4  GetIXPType
            nntp_is_state as *const () as usize,        // 5  IsState
            nntp_inet_server_from_account as *const () as usize, // 6  InetServerFromAccount
            nntp_connect as *const () as usize,         // 7  Connect
            nntp_hands_off_callback as *const () as usize, // 8  HandsOffCallback
            nntp_disconnect as *const () as usize,      // 9  Disconnect
            nntp_drop_connection as *const () as usize, // 10 DropConnection
            nntp_get_status as *const () as usize,      // 11 GetStatus
            nntp_init_new as *const () as usize,        // 12 InitNew
            cmd,                                        // 13 CommandAUTHINFO
            cmd,                                        // 14 CommandGROUP
            cmd,                                        // 15 CommandLAST
            cmd,                                        // 16 CommandNEXT
            cmd,                                        // 17 CommandSTAT
            cmd,                                        // 18 CommandARTICLE
            cmd,                                        // 19 CommandHEAD
            cmd,                                        // 20 CommandBODY
            cmd,                                        // 21 CommandPOST
            cmd,                                        // 22 CommandLIST
            cmd,                                        // 23 CommandLISTGROUP
            cmd,                                        // 24 CommandNEWGROUPS
            cmd,                                        // 25 CommandDATE
            cmd,                                        // 26 CommandMODE
            cmd,                                        // 27 CommandXHDR
            cmd,                                        // 28 CommandQUIT
            cmd,                                        // 29 GetHeaders
            nntp_release_response as *const () as usize, // 30 ReleaseResponse
            nntp_set_window as *const () as usize,      // 31 SetWindow
            nntp_reset_window as *const () as usize,    // 32 ResetWindow
            nntp_release_response as *const () as usize, // 33 ReleaseResponse2
            nntp_init_new_w as *const () as usize,      // 34 InitNewW
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported factory entrypoints (`CreateIMAPTransport2`, `CreateNNTPTransport`)
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI CreateIMAPTransport2(IIMAPTransport2 **ppTransport)`
/// (retail `inetcomm.dll` RVA `0x28160`, ord #5; aliased by `CreateIMAPTransport`).
pub unsafe extern "win64" fn CreateIMAPTransport2(pp_transport: *mut LPVOID) -> HRESULT {
    if pp_transport.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pp_transport) {
        return E_POINTER;
    }
    pp_transport.write_unaligned(null_mut());
    match LIVE_IMAP.alloc(imap_vtable(), Arc::new(ImapTransportState::new())) {
        Ok(ptr) => {
            if !writable_guest(pp_transport) {
                let _ = LIVE_IMAP.revoke(ptr);
                return E_POINTER;
            }
            pp_transport.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `HRESULT WINAPI CreateNNTPTransport(INNTPTransport **ppTransport)`
/// (retail `inetcomm.dll` RVA `0x281b0`, ord #6).
pub unsafe extern "win64" fn CreateNNTPTransport(pp_transport: *mut LPVOID) -> HRESULT {
    if pp_transport.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(pp_transport) {
        return E_POINTER;
    }
    pp_transport.write_unaligned(null_mut());
    match LIVE_NNTP.alloc(nntp_vtable(), Arc::new(NntpTransportState::new())) {
        Ok(ptr) => {
            if !writable_guest(pp_transport) {
                let _ = LIVE_NNTP.revoke(ptr);
                return E_POINTER;
            }
            pp_transport.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// Native unit tests (must stay at end of file for `win32-rt/build.rs`)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_qi, com_call_release, com_release, ComObj, IID_IUnknown,
    };
    use crate::types::E_NOINTERFACE;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct TestCbState {
        add_refs: AtomicU32,
        releases: AtomicU32,
        reenter_hands_off: Mutex<Option<LPVOID>>,
        tamper_vtbl_on_addref: AtomicU32,
    }

    type TestCbObj = ComObj<TestCbState>;

    unsafe extern "win64" fn test_cb_qi(
        this: *mut TestCbObj,
        riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.is_null() {
            return E_POINTER;
        }
        if riid.read_unaligned() == IID_IUnknown {
            test_cb_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn test_cb_add_ref(this: *mut TestCbObj) -> ULONG {
        let st = TestCbObj::inner(this);
        st.add_refs.fetch_add(1, Ordering::SeqCst);
        let reenter = st
            .reenter_hands_off
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(transport) = reenter {
            let _ = imap_hands_off_callback(transport);
        }
        if st.tamper_vtbl_on_addref.swap(0, Ordering::SeqCst) != 0 {
            // Corrupt own vtable pointer to an unreadable sentinel during reentry.
            this.cast::<usize>().write_unaligned(0x1000);
        }
        com_add_ref(this)
    }

    unsafe extern "win64" fn test_cb_release(this: *mut TestCbObj) -> ULONG {
        TestCbObj::inner(this)
            .releases
            .fetch_add(1, Ordering::SeqCst);
        com_release(this)
    }

    fn test_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                test_cb_qi as *const () as usize,
                test_cb_add_ref as *const () as usize,
                test_cb_release as *const () as usize,
            ]
        })
    }

    fn make_test_cb() -> *mut TestCbObj {
        ComObj::new(
            test_cb_vtable(),
            TestCbState {
                add_refs: AtomicU32::new(0),
                releases: AtomicU32::new(0),
                reenter_hands_off: Mutex::new(None),
                tamper_vtbl_on_addref: AtomicU32::new(0),
            },
        )
    }

    unsafe fn read_cstr(p: LPSTR) -> String {
        let mut out = Vec::new();
        let mut cur = p;
        while *cur != 0 {
            out.push(*cur);
            cur = cur.add(1);
        }
        String::from_utf8(out).unwrap()
    }

    unsafe fn read_wstr(p: LPWSTR) -> Vec<u16> {
        let mut out = Vec::new();
        let mut cur = p;
        while cur.read_unaligned() != 0 {
            out.push(cur.read_unaligned());
            cur = cur.add(1);
        }
        out
    }

    #[test]
    fn imap_positive_and_negative_lifecycle() {
        unsafe {
            assert_eq!(CreateIMAPTransport2(null_mut()), E_INVALIDARG);
            assert_eq!(CreateIMAPTransport2(0x1000 as *mut LPVOID), E_POINTER);

            let mut obj: LPVOID = null_mut();
            assert_eq!(CreateIMAPTransport2(&mut obj), S_OK);
            assert!(!obj.is_null());

            // QI for every verified interface, reject NNTP / unknown IIDs.
            for iid in [
                IID_IUnknown,
                IID_IINTERNET_TRANSPORT,
                IID_IIMAP_TRANSPORT,
                IID_IIMAP_TRANSPORT2,
                IID_IIMAP_TRANSPORT3,
            ] {
                let mut iface: LPVOID = null_mut();
                assert_eq!(com_call_qi(obj, &iid, &mut iface), S_OK);
                assert_eq!(iface, obj);
                assert!(com_call_release(iface) >= 1);
            }
            for bad_iid in [IID_INNTP_TRANSPORT, IID_INNTP_TRANSPORT2, Guid::ZERO] {
                let mut iface: LPVOID = 0x1234 as LPVOID;
                assert_eq!(com_call_qi(obj, &bad_iid, &mut iface), E_NOINTERFACE);
                assert!(iface.is_null());
            }

            // Disconnected state & unaligned output writes.
            assert_eq!(imap_get_ixp_type(obj), IXP_IMAP);
            let mut status_buf = [0xAAu8; 7];
            let unaligned_status = status_buf.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(imap_get_status(obj, unaligned_status), S_OK);
            assert_eq!(unaligned_status.read_unaligned(), IXP_DISCONNECTED);
            assert_eq!(imap_get_status(obj, null_mut()), E_INVALIDARG);

            assert_eq!(imap_is_state(obj, IXP_IS_CONNECTED), S_FALSE);
            assert_eq!(imap_is_state(obj, IXP_IS_BUSY), S_FALSE);
            assert_eq!(imap_is_state(obj, IXP_IS_READY), S_OK);
            assert_eq!(imap_is_state(obj, IXP_IS_AUTHENTICATED), S_FALSE);
            assert_eq!(imap_is_state(obj, 99), S_FALSE);

            // Uninitialized state checks.
            assert_eq!(imap_hands_off_callback(obj), S_FALSE);
            assert_eq!(imap_disconnect(obj), IXP_E_NOT_INIT);
            assert_eq!(imap_drop_connection(obj), IXP_E_NOT_INIT);
            assert_eq!(imap_set_window(obj), E_UNEXPECTED);
            assert_eq!(imap_reset_window(obj), E_UNEXPECTED);

            let mut srv = [0x5Au8; INETSERVER_SIZE + 3];
            assert_eq!(
                imap_connect(obj, srv.as_mut_ptr().add(1).cast(), 1, 0),
                IXP_E_NOT_INIT
            );
            assert_eq!(
                imap_get_server_info(obj, srv.as_mut_ptr().add(1).cast()),
                S_OK
            );
            assert!(srv[1..1 + INETSERVER_SIZE].iter().all(|&b| b == 0));
            assert_eq!(
                imap_inet_server_from_account(
                    obj,
                    srv.as_mut_ptr().cast(),
                    srv.as_mut_ptr().cast()
                ),
                E_NOTIMPL
            );

            // Reject invalid callbacks (null, self, unregistered/bad vtable).
            assert_eq!(imap_init_new(obj, ptr::null(), null_mut()), E_INVALIDARG);
            assert_eq!(imap_init_new(obj, ptr::null(), obj), E_INVALIDARG);
            let mut bogus_vtbl = [0x1000usize; 4];
            let mut bogus_cb = bogus_vtbl.as_mut_ptr() as usize;
            assert_eq!(
                imap_init_new(obj, ptr::null(), (&mut bogus_cb as *mut usize).cast()),
                E_POINTER
            );

            // Valid callback InitNew / reentrant SetDefaultCBHandler / HandsOffCallback.
            let cb1 = make_test_cb();
            let cb2 = make_test_cb();
            *TestCbObj::inner(cb2).reenter_hands_off.lock().unwrap() = Some(obj);
            assert_eq!(
                imap_init_new(obj, b"local.log\0".as_ptr(), cb1.cast()),
                S_OK
            );
            assert_eq!(TestCbObj::inner(cb1).add_refs.load(Ordering::SeqCst), 1);
            assert_eq!(imap_disconnect(obj), IXP_E_NOT_CONNECTED);
            assert_eq!(imap_drop_connection(obj), S_OK);
            assert_eq!(imap_set_window(obj), E_NOTIMPL);
            assert_eq!(imap_reset_window(obj), S_OK);
            assert_eq!(
                imap_connect(obj, srv.as_mut_ptr().add(1).cast(), 0, 0),
                IXP_E_FAILED_TO_CONNECT
            );

            assert_eq!(imap_set_default_cb_handler(obj, cb2.cast()), S_OK);
            assert_eq!(TestCbObj::inner(cb1).releases.load(Ordering::SeqCst), 1);
            assert_eq!(TestCbObj::inner(cb2).add_refs.load(Ordering::SeqCst), 1);
            assert_eq!(imap_hands_off_callback(obj), S_OK);
            assert_eq!(TestCbObj::inner(cb2).releases.load(Ordering::SeqCst), 1);
            assert_eq!(imap_hands_off_callback(obj), S_FALSE);

            // NewIRangeList creates genuine stateful IRangeList.
            let mut rl: LPVOID = null_mut();
            assert_eq!(imap_new_range_list(obj, &mut rl), S_OK);
            assert!(!rl.is_null());
            assert_eq!(com_call_release(rl), 0);

            // Capability & network commands fail honestly with IMAP_E_NOT_CONNECTED.
            let mut cap: DWORD = 0xDEAD_BEEF;
            assert_eq!(imap_capability(obj, &mut cap), IMAP_E_NOT_CONNECTED);
            assert_eq!(cap, 0);
            assert_eq!(imap_disconnected_cmd(obj), IMAP_E_NOT_CONNECTED);

            // Stateful sequence-number <-> UID table.
            assert_eq!(imap_resize_seq_num_table(obj, 4), S_OK);
            assert_eq!(imap_update_seq_num_to_uid(obj, 0, 10), E_INVALIDARG);
            assert_eq!(imap_update_seq_num_to_uid(obj, 1, 0), E_INVALIDARG);
            assert_eq!(imap_update_seq_num_to_uid(obj, 1, 100), S_OK);
            assert_eq!(imap_update_seq_num_to_uid(obj, 3, 300), S_OK);

            let mut highest: DWORD = 0;
            assert_eq!(imap_get_highest_seq_num(obj, &mut highest), S_OK);
            assert_eq!(highest, 3);

            let mut uid: DWORD = 99;
            assert_eq!(imap_msg_seq_num_to_uid(obj, 1, &mut uid), S_OK);
            assert_eq!(uid, 100);
            assert_eq!(imap_msg_seq_num_to_uid(obj, 2, &mut uid), OLE_E_BLANK);
            assert_eq!(uid, 0);
            assert_eq!(imap_msg_seq_num_to_uid(obj, 4, &mut uid), E_FAIL);
            assert_eq!(uid, 0);

            let mut arr: *mut DWORD = null_mut();
            let mut count: DWORD = 0;
            assert_eq!(
                imap_get_seq_num_to_uid_array(obj, &mut arr, &mut count),
                S_OK
            );
            assert_eq!(count, 3);
            assert!(!arr.is_null());
            assert_eq!(arr.add(0).read_unaligned(), 100);
            assert_eq!(arr.add(1).read_unaligned(), 0);
            assert_eq!(arr.add(2).read_unaligned(), 300);
            CoTaskMemFree(arr.cast());

            assert_eq!(imap_remove_sequence_num(obj, 2), S_OK);
            assert_eq!(imap_get_highest_seq_num(obj, &mut highest), S_OK);
            assert_eq!(highest, 2);
            assert_eq!(imap_msg_seq_num_to_uid(obj, 2, &mut uid), S_OK);
            assert_eq!(uid, 300);
            assert_eq!(imap_reset_seq_num_to_uid(obj), S_OK);
            assert_eq!(imap_get_highest_seq_num(obj, &mut highest), S_OK);
            assert_eq!(highest, 0);

            // Modified UTF-7 codecs (RFC 3501 §5.1.3) + fallback flag.
            let sample: Vec<u16> = "~peter/mail/日本語/台北 & Co"
                .encode_utf16()
                .chain([0])
                .collect();
            let mut enc: LPSTR = null_mut();
            assert_eq!(imap_unicode_to_utf7(obj, sample.as_ptr(), &mut enc), S_OK);
            assert_eq!(read_cstr(enc), "~peter/mail/&ZeVnLIqe-/&U,BTFw- &- Co");

            let mut dec: LPWSTR = null_mut();
            assert_eq!(imap_utf7_to_unicode(obj, enc, &mut dec), S_OK);
            assert_eq!(read_wstr(dec), &sample[..sample.len() - 1]);
            CoTaskMemFree(dec.cast());
            CoTaskMemFree(enc.cast());

            // MultiByte MailboxToUTF7 / UTF7ToMailbox (UTF-8 = 65001 and UTF-16LE = 1200).
            let mut mb_enc: LPSTR = null_mut();
            assert_eq!(
                imap_mailbox_to_utf7(obj, "Caf\u{00E9}&1\0".as_ptr(), &mut mb_enc, 65001, 0),
                S_OK
            );
            assert_eq!(read_cstr(mb_enc), "Caf&AOk-&-1");
            let mut mb_dec: LPVOID = null_mut();
            assert_eq!(
                imap_utf7_to_mailbox(obj, mb_enc, &mut mb_dec, 65001, 0),
                S_OK
            );
            assert_eq!(read_cstr(mb_dec.cast()), "Caf\u{00E9}&1");
            CoTaskMemFree(mb_dec);
            CoTaskMemFree(mb_enc.cast());

            // Malformed UTF-7 rejected by default, falls back with IMAP_S_FALLBACK_UTF7 when flag 0x4 set.
            let mut bad_dec: LPWSTR = null_mut();
            assert_eq!(
                imap_utf7_to_unicode(obj, b"Bad&***\0".as_ptr(), &mut bad_dec),
                E_FAIL
            );
            assert!(bad_dec.is_null());
            assert_eq!(
                imap_set_transport_flags(obj, IMAP_FLAG_UTF7_FALLBACK, 65001),
                S_OK
            );
            assert_eq!(
                imap_utf7_to_unicode(obj, b"Bad&***\0".as_ptr(), &mut bad_dec),
                IMAP_S_FALLBACK_UTF7
            );
            assert!(!bad_dec.is_null());
            CoTaskMemFree(bad_dec.cast());

            // Slot 44 returns E_NOTIMPL; slot 45 succeeds.
            assert_eq!(imap_slot44_notimpl(obj), E_NOTIMPL);
            assert_eq!(imap_set_option45(obj, 42), S_OK);

            // Releasing transport and test callbacks cleanly.
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(com_call_release(cb1.cast()), 0);
            assert_eq!(com_call_release(cb2.cast()), 0);
        }
    }

    #[test]
    fn nntp_positive_and_negative_lifecycle() {
        unsafe {
            assert_eq!(CreateNNTPTransport(null_mut()), E_INVALIDARG);
            assert_eq!(CreateNNTPTransport(0x1000 as *mut LPVOID), E_POINTER);

            let mut obj: LPVOID = null_mut();
            assert_eq!(CreateNNTPTransport(&mut obj), S_OK);
            assert!(!obj.is_null());

            // Genuine QI & cross-interface rejection.
            for iid in [
                IID_IUnknown,
                IID_IINTERNET_TRANSPORT,
                IID_INNTP_TRANSPORT,
                IID_INNTP_TRANSPORT2,
                IID_INNTP_TRANSPORT3,
            ] {
                let mut iface: LPVOID = null_mut();
                assert_eq!(com_call_qi(obj, &iid, &mut iface), S_OK);
                assert_eq!(iface, obj);
                assert!(com_call_release(iface) >= 1);
            }
            for bad_iid in [IID_IIMAP_TRANSPORT, IID_IIMAP_TRANSPORT2, Guid::ZERO] {
                let mut iface: LPVOID = 0x5678 as LPVOID;
                assert_eq!(com_call_qi(obj, &bad_iid, &mut iface), E_NOINTERFACE);
                assert!(iface.is_null());
            }

            assert_eq!(nntp_get_ixp_type(obj), IXP_NNTP);
            let mut status: u32 = 0;
            assert_eq!(nntp_get_status(obj, &mut status), S_OK);
            assert_eq!(status, IXP_DISCONNECTED);
            assert_eq!(nntp_is_state(obj, IXP_IS_CONNECTED), S_FALSE);
            assert_eq!(nntp_is_state(obj, IXP_IS_BUSY), S_FALSE);
            assert_eq!(nntp_is_state(obj, IXP_IS_READY), S_OK);
            assert_eq!(nntp_is_state(obj, IXP_IS_AUTHENTICATED), S_FALSE);

            // Uninitialized commands return IXP_E_NOT_INIT / E_UNEXPECTED.
            assert_eq!(nntp_hands_off_callback(obj), S_FALSE);
            assert_eq!(nntp_disconnect(obj), IXP_E_NOT_INIT);
            assert_eq!(nntp_drop_connection(obj), IXP_E_NOT_INIT);
            assert_eq!(nntp_disconnected_cmd(obj), IXP_E_NOT_INIT);
            assert_eq!(nntp_set_window(obj), E_UNEXPECTED);
            assert_eq!(nntp_reset_window(obj), E_UNEXPECTED);

            // InitNewW + ReleaseResponse + HandsOffCallback.
            let cb = make_test_cb();
            let log_w: Vec<u16> = "nntp.log".encode_utf16().chain([0]).collect();
            assert_eq!(nntp_init_new_w(obj, log_w.as_ptr(), cb.cast()), S_OK);
            assert_eq!(TestCbObj::inner(cb).add_refs.load(Ordering::SeqCst), 1);
            assert_eq!(nntp_disconnect(obj), IXP_E_NOT_CONNECTED);
            assert_eq!(nntp_drop_connection(obj), S_OK);
            assert_eq!(nntp_disconnected_cmd(obj), IXP_E_NOT_CONNECTED);
            assert_eq!(nntp_set_window(obj), E_NOTIMPL);
            assert_eq!(nntp_reset_window(obj), S_OK);

            // ReleaseResponse / ReleaseResponse2 checks.
            assert_eq!(nntp_release_response(obj, null_mut()), E_INVALIDARG);
            let mut resp = [0u8; NNTPRESPONSE_SIZE];
            assert_eq!(
                nntp_release_response(obj, resp.as_mut_ptr().cast()),
                S_FALSE
            );
            resp[4..8].copy_from_slice(&1u32.to_le_bytes()); // fDone = TRUE
            assert_eq!(nntp_release_response(obj, resp.as_mut_ptr().cast()), S_OK);
            // Non-null unowned payload pointer for state=12 (NS_ARTICLE) is refused safely.
            resp[0..4].copy_from_slice(&12u32.to_le_bytes());
            resp[0x48..0x50].copy_from_slice(&0x1234_5678u64.to_le_bytes());
            assert_eq!(
                nntp_release_response(obj, resp.as_mut_ptr().cast()),
                E_INVALIDARG
            );

            // Destroying transport automatically releases held callback.
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(TestCbObj::inner(cb).releases.load(Ordering::SeqCst), 1);
            assert_eq!(com_call_release(cb.cast()), 0);
        }
    }

    #[test]
    fn header_tamper_and_overlap_rejected() {
        unsafe {
            let mut obj: LPVOID = null_mut();
            assert_eq!(CreateIMAPTransport2(&mut obj), S_OK);

            // Output overlapping own COM header is rejected with E_POINTER.
            assert_eq!(imap_get_status(obj, obj.cast()), E_POINTER);
            assert_eq!(CreateNNTPTransport(obj.cast()), E_POINTER);

            // Tampering with private COM header invalidates subsequent calls safely.
            let saved_vtbl = obj.cast::<usize>().read_unaligned();
            obj.cast::<usize>().write_unaligned(0xDEAD_BEEF);
            let mut status: u32 = 0;
            assert_eq!(imap_get_status(obj, &mut status), E_INVALIDARG);
            assert_eq!(imap_get_ixp_type(obj), u32::MAX);
            assert_eq!(imap_add_ref(obj), 0);

            // Restore and release cleanly.
            obj.cast::<usize>().write_unaligned(saved_vtbl);

            // Mid-AddRef callback vtable corruption is caught on post-reentry validation.
            let bad_cb = make_test_cb();
            let saved_cb_vtbl = bad_cb.cast::<usize>().read_unaligned();
            TestCbObj::inner(bad_cb)
                .tamper_vtbl_on_addref
                .store(1, Ordering::SeqCst);
            assert_eq!(imap_init_new(obj, ptr::null(), bad_cb.cast()), E_POINTER);
            // Restore test callback vtable so test releases both refs without leaking.
            bad_cb.cast::<usize>().write_unaligned(saved_cb_vtbl);
            assert_eq!(com_call_release(bad_cb.cast()), 1);
            assert_eq!(com_call_release(bad_cb.cast()), 0);

            // Aliased `riid == ppv` in QueryInterface snapshots IID before zeroing `*ppv`.
            let mut alias_buf = IID_IIMAP_TRANSPORT2;
            let raw_alias = ptr::addr_of_mut!(alias_buf);
            assert_eq!(
                com_call_qi(obj, raw_alias.cast_const(), raw_alias.cast::<LPVOID>()),
                S_OK
            );
            let got = raw_alias.cast::<LPVOID>().read_unaligned();
            assert_eq!(got, obj);
            assert_eq!(com_call_release(got), 1);

            assert_eq!(com_call_release(obj), 0);
        }
    }
}
