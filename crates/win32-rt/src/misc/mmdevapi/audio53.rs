//! Verified retail Windows x64 `mmdevapi.dll` ordinal implementations replacing
//! resolvable Wine 12 stub entries in `db/wine12_exports.tsv`.
//!
//! # Factual ABI and behavior evidence
//! Statically verified (read-only `llvm-objdump -d` / PE export & `.pdata`
//! inspection, zero code copied or executed) against Microsoft Windows 10 x64
//! `MMDevAPI.DLL` 10.0.10240.16384 (SHA-256
//! `00a8b3f7451f01b9368c7f105983a278dbf1850676799bd6db8b991e3f74596e`,
//! ImageBase `0x180000000`):
//!
//! - **Implemented (9 exports)**:
//!   - `#4` (`Ord4_CreateRegistryPropertyStore`, RVA `0x25820`):
//!     `HRESULT WINAPI (LPCWSTR pszRegSubKey, REGSAM samDesired, IPropertyStore **ppStore)`.
//!     Constructs a guest-local `IPropertyStore` (`IID_IUnknown`,
//!     `IID_IPropertyStore`, vtable `0x180053248`) backed by
//!     `HKEY_LOCAL_MACHINE\<pszRegSubKey>` (lazy open: `RegCreateKeyExW` when
//!     `samDesired & KEY_SET_VALUE`, otherwise `RegOpenKeyExW`, with
//!     `KEY_WOW64_64KEY`). Formats keys as `"{%08x-%04x-%04x-%02x%02x-%02x%02x%02x%02x%02x%02x},%u"`;
//!     maps `REG_DWORD` <-> `VT_UI4`, `REG_SZ`/`REG_EXPAND_SZ` <-> `VT_LPWSTR`,
//!     `REG_MULTI_SZ` <-> `VT_VECTOR | VT_LPWSTR`, and `REG_BINARY` with the
//!     8-byte `[u16 vt, u16 0, u32 count]` header <-> `VT_BLOB`, `VT_CLSID`,
//!     `VT_LPSTR`, scalar numeric/bool/filetime types, and fixed-size vectors;
//!     `SetValue(..., VT_EMPTY)` deletes via `RegDeleteValueW` (`ERROR_FILE_NOT_FOUND` -> `S_OK`);
//!     missing values return `S_OK` + `VT_EMPTY`; `GetAt` out of range returns
//!     `E_INVALIDARG`; `Commit` returns `S_OK`.
//!   - `#5` (`Ord5_GetMMDeviceEnumerator`, RVA `0x189f0`):
//!     `HRESULT WINAPI (IMMDeviceEnumerator **ppEnumerator)`.
//!     Directly instantiates `CLSID_MMDeviceEnumerator` / `IID_IMMDeviceEnumerator`.
//!   - `#7` (`Ord7_GetEndpointType`, RVA `0x23f50`):
//!     `DWORD WINAPI (LPCWSTR pwstrDeviceId)`.
//!     Returns `(pwstrDeviceId[1] as u32).wrapping_sub(0x30)` (`0` for endpoint
//!     `{0.0.x...}`, `2` for devnode `{2}...`, `3` for subunit `{3...}`); safely
//!     returns `u32::MAX` on null/unreadable/truncated input.
//!   - `#8` (`Ord8_GetEndpointGuid`, RVA `0x1c550`):
//!     `HRESULT WINAPI (LPCWSTR pwstrDeviceId, GUID *pGuid)`.
//!     Resolves `pwstrDeviceId` via `IMMDeviceEnumerator::GetDevice` ->
//!     `IMMDevice::OpenPropertyStore(STGM_READ)` ->
//!     `IPropertyStore::GetValue(PKEY_AudioEndpoint_GUID)` (`VT_LPWSTR`, else
//!     `E_NOTFOUND` `0x80070490`) -> `CLSIDFromString`.
//!   - `#9` (`Ord9_GetEndpointInstanceId`, RVA `0x1c3c0`):
//!     `DWORD WINAPI (LPCWSTR pwstrDeviceId)`.
//!     When `pwstrDeviceId[1]` is `'0'` or `'3'`, parses base-16 `wcstoul` at
//!     `&pwstrDeviceId[7]`; otherwise returns `0`.
//!   - `#10` (`Ord10_RegisterNotificationClient`, RVA `0x1cd0`):
//!     `HRESULT WINAPI (DWORD dwEventMask, IUnknown *pCallback)`.
//!     Validates COM object and vtable slots 1..=3, `AddRef`s outside locks, and
//!     registers `(pCallback, dwEventMask)` on the guest-local notification bus.
//!   - `#11` (`Ord11_UnregisterNotificationClient`, RVA `0x1c60`):
//!     `HRESULT WINAPI (IUnknown *pCallback)`.
//!     Removes the first matching registration (`E_NOTFOUND` `0x80070490` if
//!     absent) and calls `Release` outside locks.
//!   - `#12` (`Ord12_SendNotification`, RVA `0x1cc0`):
//!     `HRESULT WINAPI (const void *pPacket, DWORD dwFlags)`.
//!     Validates `cbSize = *(u32*)pPacket >= 0x18` (else `E_INVALIDARG`
//!     `0x80070057`), stages a guest-heap copy stamped with sender PID at `+0x08`
//!     and `dwFlags` at `+0x10`, and invokes validated `vtbl[3](pClient, pkt)`
//!     for every registered client whose `(client.mask & pkt.mask) != 0`.
//!   - `#16` (`DllCanUnloadNow`, RVA `0x1aa50`):
//!     `HRESULT WINAPI ()`.
//!     Exported by name and at ordinal `#16` in retail x64 `MMDevAPI.DLL`.
//!     Returns `S_FALSE` while `SERVER_LOCKS`, live `#4` stores, or active `#10`
//!     registrations exist; returns `S_OK` otherwise.
//!
//!   - `#2` (RVA `0x15e0`) tears down device identities, DLL cache and
//!     notification registrations. `#15` (RVA `0x1b6f0`) purges identities alone.
//!   - `#3` (RVA `0x1cbf0`) only allocates the empty DLL-cache header on
//!     Windows. It has no supported guest-visible operation yet.
//!
//! # Scope and limits
//! - Strictly guest-local: `#4` uses the process-local `advapi32` virtual HKLM
//!   registry (never host OS registry); `#10`/`#11`/`#12` dispatch purely
//!   in-process without host ETW/RPC or background threads.
//! - All guest reads/writes are unaligned, bounded, and page-checked via
//!   `kernel32::guest`/`memory`; all guest COM callbacks are validated before
//!   dispatch and invoked with no internal locks held.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

#![allow(non_snake_case)]

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::audio::com::{
    ComObj, E_NOTFOUND, GUID, IID_IMMDeviceEnumerator, IID_IPropertyStore, IID_IUnknown,
};
use crate::audio::mmdevapi::create_enumerator;
use crate::audio::propsys::{
    PKEY_AudioEndpoint_GUID, PROPERTYKEY, VT_BLOB, VT_CLSID, VT_EMPTY, VT_LPWSTR, VT_UI4,
};
use crate::com::{com_call_release, com_call_slot};
use crate::heap::process_heap;
use crate::kernel32::guest::{
    ansi as guest_ansi, read as guest_read, wide as guest_wide, writable as guest_writable,
    write as guest_write,
};
use crate::kernel32::memory::{
    guest_io_accessible, read_guest_io_bytes, HeapAlloc, HeapFree,
};
use crate::kernel32::process::GetCurrentProcessId;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::ole32::{CLSIDFromString, CoTaskMemAlloc, CoTaskMemFree, PropVariantClear};
use crate::misc::shlwapi::SHLoadIndirectString;
use crate::types::{
    err, DWORD, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, LPCWSTR,
    S_FALSE, S_OK,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const _: () = {
    assert!(size_of::<GUID>() == 16);
    assert!(size_of::<PROPERTYKEY>() == 20);
};

// Registry constants (winreg.h / winnt.h)
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_SET_VALUE: u32 = 0x0002;
const KEY_WOW64_64KEY: u32 = 0x0100;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

const ERROR_DATATYPE_MISMATCH: u32 = 1629;
const ERROR_UNSUPPORTED_TYPE: u32 = 1630;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
const HRESULT_DATATYPE_MISMATCH: HRESULT = (0x8007_0000u32 | ERROR_DATATYPE_MISMATCH) as HRESULT;
const HRESULT_UNSUPPORTED_TYPE: HRESULT = (0x8007_0000u32 | ERROR_UNSUPPORTED_TYPE) as HRESULT;

// PROPVARIANT VARTYPE constants (wtypes.h)
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_LPSTR: u16 = 30;
const VT_FILETIME: u16 = 64;
const VT_VECTOR: u16 = 0x1000;

// Safety bounds
const MAX_SUBKEY_CHARS: usize = 260;
const MAX_ENDPOINT_ID_CHARS: usize = 512;
const MAX_PROP_STR_CHARS: usize = 32_768;
const MAX_REG_VALUE_BYTES: usize = 1024 * 1024;
const MAX_MULTI_SZ_ELEMS: usize = 4096;
const MAX_ENUM_PROPS: u32 = 65_536;
const MAX_NOTIFY_CLIENTS: usize = 256;
const MAX_NOTIFY_PACKET_BYTES: usize = 65_536;
const MIN_NOTIFY_PACKET_BYTES: usize = 0x18;
const MAX_DISPATCH_DEPTH: u32 = 16;

static LIVE_REG_STORES: AtomicU32 = AtomicU32::new(0);

struct NotifyClient {
    ptr: usize,
    mask: u32,
}

// A dispatch snapshot pins each registration, even if an earlier callback
// unregisters a later one. Drop the last pin outside the bus lock.
static NOTIFY_BUS: Mutex<Vec<Arc<NotifyClient>>> = Mutex::new(Vec::new());

pub(super) unsafe extern "win64" fn purge_devices() -> HRESULT {
    crate::audio::mmdevapi::purge_device_cache();
    S_OK
}

pub(super) unsafe extern "win64" fn teardown() -> HRESULT {
    purge_devices();
    super::activate402::clear_cache();
    // Release can synchronously register a fresh client or reenter teardown.
    // Active dispatch snapshots retain their pins until their callbacks finish.
    let old = std::mem::take(&mut *NOTIFY_BUS.lock().unwrap_or_else(|e| e.into_inner()));
    drop(old);
    S_OK
}

impl Drop for NotifyClient {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = validated_com_method(self.ptr as *mut c_void, 2) {
                crate::call_guest8(release, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

thread_local! {
    static DISPATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
}

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) < 0 {
        code as HRESULT
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

fn guid_from_bytes(b: &[u8; 16]) -> GUID {
    GUID::new(
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    )
}

fn guid_to_bytes(g: &GUID) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&g.data1.to_le_bytes());
    out[4..6].copy_from_slice(&g.data2.to_le_bytes());
    out[6..8].copy_from_slice(&g.data3.to_le_bytes());
    out[8..16].copy_from_slice(&g.data4);
    out
}

fn pkey_from_bytes(b: &[u8; 20]) -> PROPERTYKEY {
    let mut gb = [0u8; 16];
    gb.copy_from_slice(&b[0..16]);
    PROPERTYKEY {
        fmtid: guid_from_bytes(&gb),
        pid: u32::from_le_bytes([b[16], b[17], b[18], b[19]]),
    }
}

fn pkey_to_bytes(k: &PROPERTYKEY) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0..16].copy_from_slice(&guid_to_bytes(&k.fmtid));
    out[16..20].copy_from_slice(&k.pid.to_le_bytes());
    out
}

/// Retail format string at `0x1800532f0`:
/// `"{%08x-%04x-%04x-%02x%02x-%02x%02x%02x%02x%02x%02x},%u"`.
fn format_pkey_wide(k: &PROPERTYKEY) -> Vec<u16> {
    let g = &k.fmtid;
    let s = format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}},{}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
        k.pid
    );
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Scalar element size for `REG_BINARY`-encoded `PROPVARIANT` payloads.
fn scalar_vt_size(vt: u16) -> Option<usize> {
    match vt {
        VT_UI1 => Some(1),
        VT_I2 | VT_UI2 | VT_BOOL => Some(2),
        VT_I4 | VT_R4 | VT_ERROR | VT_UI4 => Some(4),
        VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 | VT_FILETIME => Some(8),
        _ => None,
    }
}

/// Element size allowed inside `VT_VECTOR | base` stored in `REG_BINARY`.
fn vector_elem_size(base: u16) -> Option<usize> {
    match base {
        VT_CLSID => Some(16),
        _ => scalar_vt_size(base),
    }
}

unsafe fn read_guest_bytes_checked(src: *const u8, len: usize) -> Result<Vec<u8>, HRESULT> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if src.is_null() || len > MAX_REG_VALUE_BYTES || !guest_io_accessible(src as usize, len, false)
    {
        return Err(E_POINTER);
    }
    let mut buf = vec![0u8; len];
    if read_guest_io_bytes(src, &mut buf).is_err() {
        return Err(E_POINTER);
    }
    Ok(buf)
}

unsafe fn co_alloc_copy(bytes: &[u8]) -> Result<*mut u8, HRESULT> {
    let alloc_len = bytes.len().max(1);
    let ptr = CoTaskMemAlloc(alloc_len) as *mut u8;
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    } else {
        *ptr = 0;
    }
    Ok(ptr)
}

unsafe fn co_alloc_wide_z(units: &[u16]) -> Result<*mut u16, HRESULT> {
    let byte_len = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(E_OUTOFMEMORY)?;
    let ptr = CoTaskMemAlloc(byte_len) as *mut u16;
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, &u) in units.iter().enumerate() {
        write_unaligned(ptr.add(i), u);
    }
    write_unaligned(ptr.add(units.len()), 0);
    Ok(ptr)
}

// ---------------------------------------------------------------------------
// Ordinal #4: HKLM-backed IPropertyStore (CPropertyStore, RVA 0x25820)
// ---------------------------------------------------------------------------

struct RegPropStoreInner {
    subkey_w: Vec<u16>,
    sam_desired: u32,
    hkey: Mutex<usize>,
}

impl Drop for RegPropStoreInner {
    fn drop(&mut self) {
        let raw = *self.hkey.lock().unwrap_or_else(|e| e.into_inner());
        if raw != 0 {
            unsafe {
                let _ = RegCloseKey(raw as HANDLE);
            }
        }
        LIVE_REG_STORES.fetch_sub(1, Ordering::AcqRel);
    }
}

#[repr(C)]
struct RegPropStoreVtbl {
    qi: unsafe extern "win64" fn(*mut RegPropStoreObj, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut RegPropStoreObj) -> u32,
    release: unsafe extern "win64" fn(*mut RegPropStoreObj) -> u32,
    get_count: unsafe extern "win64" fn(*mut RegPropStoreObj, *mut u32) -> HRESULT,
    get_at: unsafe extern "win64" fn(*mut RegPropStoreObj, u32, *mut PROPERTYKEY) -> HRESULT,
    get_value: unsafe extern "win64" fn(*mut RegPropStoreObj, *const PROPERTYKEY, *mut u8) -> HRESULT,
    set_value: unsafe extern "win64" fn(*mut RegPropStoreObj, *const PROPERTYKEY, *const u8) -> HRESULT,
    commit: unsafe extern "win64" fn(*mut RegPropStoreObj) -> HRESULT,
}

type RegPropStoreObj = ComObj<RegPropStoreVtbl, RegPropStoreInner>;

unsafe fn ensure_reg_key(inner: &RegPropStoreInner) -> Result<HANDLE, HRESULT> {
    let mut guard = inner.hkey.lock().unwrap_or_else(|e| e.into_inner());
    if *guard != 0 {
        return Ok(*guard as HANDLE);
    }
    let sam = inner.sam_desired | KEY_WOW64_64KEY;
    let mut h: HANDLE = null_mut();
    let rc = if (inner.sam_desired & KEY_SET_VALUE) != 0 {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            inner.subkey_w.as_ptr(),
            0,
            null_mut(),
            0,
            sam,
            null_mut(),
            &mut h,
            null_mut(),
        )
    } else {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, inner.subkey_w.as_ptr(), 0, sam, &mut h)
    };
    if rc != err::ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    *guard = h as usize;
    Ok(h)
}

unsafe extern "win64" fn reg_store_qi(
    this: *mut RegPropStoreObj,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || !guest_writable(out, size_of::<usize>()) {
        return E_POINTER;
    }
    if guest_write(out, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let Ok(raw_iid) = guest_read::<16>(riid.cast()) else {
        return E_POINTER;
    };
    let iid = guid_from_bytes(&raw_iid);
    if iid == IID_IUnknown || iid == IID_IPropertyStore {
        RegPropStoreObj::add_ref(this);
        if guest_write(out, &(this as usize).to_le_bytes()).is_err() {
            RegPropStoreObj::release(this);
            return E_POINTER;
        }
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn reg_store_add_ref(this: *mut RegPropStoreObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    RegPropStoreObj::add_ref(this)
}

unsafe extern "win64" fn reg_store_release(this: *mut RegPropStoreObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    RegPropStoreObj::release(this)
}

unsafe extern "win64" fn reg_store_get_count(this: *mut RegPropStoreObj, out: *mut u32) -> HRESULT {
    if this.is_null() || !guest_writable(out, size_of::<u32>()) {
        return E_POINTER;
    }
    if guest_write(out, &0u32.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let hkey = match ensure_reg_key(RegPropStoreObj::inner(this)) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let mut count = 0u32;
    let mut name_buf = [0u16; 260];
    while count < MAX_ENUM_PROPS {
        let mut cch = name_buf.len() as u32;
        let rc = RegEnumValueW(
            hkey,
            count,
            name_buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc != err::ERROR_SUCCESS {
            break;
        }
        count += 1;
    }
    if guest_write(out, &count.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn reg_store_get_at(
    this: *mut RegPropStoreObj,
    index: u32,
    out_key: *mut PROPERTYKEY,
) -> HRESULT {
    if this.is_null() || !guest_writable(out_key, size_of::<PROPERTYKEY>()) {
        return E_POINTER;
    }
    let hkey = match ensure_reg_key(RegPropStoreObj::inner(this)) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let mut name_buf = [0u16; 260];
    let mut cch = name_buf.len() as u32;
    let rc = RegEnumValueW(
        hkey,
        index,
        name_buf.as_mut_ptr(),
        &mut cch,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    );
    if rc != err::ERROR_SUCCESS {
        return E_INVALIDARG;
    }
    let name_slice = &name_buf[..(cch as usize).min(name_buf.len())];
    let comma = name_slice.iter().rposition(|&u| u == b',' as u16);
    let (guid_part, pid_part) = match comma {
        Some(pos) => (&name_slice[..pos], &name_slice[pos + 1..]),
        None => (name_slice, &[][..]),
    };
    let mut guid_w = Vec::with_capacity(guid_part.len() + 1);
    guid_w.extend_from_slice(guid_part);
    guid_w.push(0);
    let mut guid_bytes = [0u8; 16];
    let hr = CLSIDFromString(guid_w.as_ptr(), guid_bytes.as_mut_ptr());
    if hr < 0 {
        return hr;
    }
    let pid = parse_decimal_u32(pid_part);
    let pkey = PROPERTYKEY {
        fmtid: guid_from_bytes(&guid_bytes),
        pid,
    };
    if guest_write(out_key, &pkey_to_bytes(&pkey)).is_err() {
        return E_POINTER;
    }
    S_OK
}

fn parse_decimal_u32(units: &[u16]) -> u32 {
    let mut i = 0usize;
    while i < units.len() && matches!(units[i], 0x20 | 0x09 | 0x0A | 0x0B | 0x0C | 0x0D) {
        i += 1;
    }
    let mut neg = false;
    if i < units.len() {
        if units[i] == b'-' as u16 {
            neg = true;
            i += 1;
        } else if units[i] == b'+' as u16 {
            i += 1;
        }
    }
    let mut acc = 0u64;
    let mut overflow = false;
    while i < units.len() {
        let u = units[i];
        if (b'0' as u16..=b'9' as u16).contains(&u) {
            let d = (u - b'0' as u16) as u64;
            acc = acc.saturating_mul(10).saturating_add(d);
            if acc > u32::MAX as u64 {
                overflow = true;
            }
            i += 1;
        } else {
            break;
        }
    }
    if overflow {
        u32::MAX
    } else if neg {
        (acc as u32).wrapping_neg()
    } else {
        acc as u32
    }
}

unsafe fn decode_reg_binary_to_pv(buf: &[u8]) -> Result<[u8; 24], HRESULT> {
    if buf.len() < 8 {
        return Err(E_INVALIDARG);
    }
    let vt = u16::from_le_bytes([buf[0], buf[1]]);
    let count = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let payload = &buf[8..];
    let mut pv = [0u8; 24];
    pv[0..2].copy_from_slice(&vt.to_le_bytes());

    if (vt & VT_VECTOR) != 0 {
        let base = vt & 0x0FFF;
        if matches!(base, VT_LPSTR | VT_LPWSTR | VT_BLOB) {
            return Err(E_INVALIDARG);
        }
        let elem_sz = vector_elem_size(base).ok_or(E_INVALIDARG)?;
        let expected = (count as usize)
            .checked_mul(elem_sz)
            .ok_or(E_INVALIDARG)?;
        if payload.len() != expected {
            return Err(E_INVALIDARG);
        }
        pv[8..12].copy_from_slice(&count.to_le_bytes());
        if count > 0 {
            let ptr = co_alloc_copy(payload)?;
            pv[16..24].copy_from_slice(&(ptr as usize).to_le_bytes());
        }
        return Ok(pv);
    }

    match vt {
        VT_BLOB => {
            let cb = payload.len() as u32;
            pv[8..12].copy_from_slice(&cb.to_le_bytes());
            if !payload.is_empty() {
                let ptr = co_alloc_copy(payload)?;
                pv[16..24].copy_from_slice(&(ptr as usize).to_le_bytes());
            }
            Ok(pv)
        }
        VT_CLSID => {
            if payload.len() != 16 {
                return Err(E_INVALIDARG);
            }
            let ptr = co_alloc_copy(payload)?;
            pv[8..16].copy_from_slice(&(ptr as usize).to_le_bytes());
            Ok(pv)
        }
        VT_LPSTR => {
            let mut s = payload.to_vec();
            if s.last().copied() != Some(0) {
                s.push(0);
            }
            let ptr = co_alloc_copy(&s)?;
            pv[8..16].copy_from_slice(&(ptr as usize).to_le_bytes());
            Ok(pv)
        }
        _ => {
            let need = scalar_vt_size(vt).ok_or(E_INVALIDARG)?;
            if payload.len() < need || payload.len() > 16 {
                return Err(E_INVALIDARG);
            }
            pv[8..8 + payload.len()].copy_from_slice(payload);
            Ok(pv)
        }
    }
}

unsafe fn decode_reg_multi_sz_to_pv(buf: &[u8]) -> Result<[u8; 24], HRESULT> {
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut strings: Vec<&[u16]> = Vec::new();
    let mut start = 0usize;
    while start < units.len() && strings.len() < MAX_MULTI_SZ_ELEMS {
        if units[start] == 0 {
            break;
        }
        let end = units[start..]
            .iter()
            .position(|&u| u == 0)
            .map(|rel| start + rel)
            .unwrap_or(units.len());
        strings.push(&units[start..end]);
        start = end.saturating_add(1);
    }

    let mut pv = [0u8; 24];
    let vt: u16 = VT_VECTOR | VT_LPWSTR;
    pv[0..2].copy_from_slice(&vt.to_le_bytes());
    pv[8..12].copy_from_slice(&(strings.len() as u32).to_le_bytes());
    if strings.is_empty() {
        return Ok(pv);
    }

    let arr_bytes = strings
        .len()
        .checked_mul(size_of::<usize>())
        .ok_or(E_OUTOFMEMORY)?;
    let arr = CoTaskMemAlloc(arr_bytes) as *mut *mut u16;
    if arr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mut allocated = 0usize;
    for (i, s) in strings.iter().enumerate() {
        match co_alloc_wide_z(s) {
            Ok(p) => {
                write_unaligned(arr.add(i), p);
                allocated += 1;
            }
            Err(hr) => {
                for j in 0..allocated {
                    CoTaskMemFree(read_unaligned(arr.add(j)).cast());
                }
                CoTaskMemFree(arr.cast());
                return Err(hr);
            }
        }
    }
    pv[16..24].copy_from_slice(&(arr as usize).to_le_bytes());
    Ok(pv)
}

unsafe extern "win64" fn reg_store_get_value(
    this: *mut RegPropStoreObj,
    pkey_ptr: *const PROPERTYKEY,
    pv_out: *mut u8,
) -> HRESULT {
    if this.is_null() || !guest_writable(pv_out, 24) {
        return E_POINTER;
    }
    if guest_write(pv_out, &[0u8; 24]).is_err() {
        return E_POINTER;
    }
    let Ok(key_bytes) = guest_read::<20>(pkey_ptr.cast()) else {
        return E_POINTER;
    };
    let key = pkey_from_bytes(&key_bytes);
    let hkey = match ensure_reg_key(RegPropStoreObj::inner(this)) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let val_name = format_pkey_wide(&key);
    let mut ty = 0u32;
    let mut cb = 0u32;
    let rc = RegQueryValueExW(hkey, val_name.as_ptr(), null_mut(), &mut ty, null_mut(), &mut cb);
    if rc == err::ERROR_ACCESS_DENIED {
        return E_ACCESSDENIED;
    }
    if rc != err::ERROR_SUCCESS && rc != err::ERROR_MORE_DATA {
        // Missing value -> S_OK with VT_EMPTY (retail 0x18000eb7c).
        return S_OK;
    }
    if cb as usize > MAX_REG_VALUE_BYTES {
        return E_OUTOFMEMORY;
    }
    let mut buf = vec![0u8; cb as usize];
    let mut cb2 = cb;
    let mut ty2 = ty;
    let rc2 = RegQueryValueExW(
        hkey,
        val_name.as_ptr(),
        null_mut(),
        &mut ty2,
        if buf.is_empty() {
            null_mut()
        } else {
            buf.as_mut_ptr()
        },
        &mut cb2,
    );
    if rc2 != err::ERROR_SUCCESS {
        return hresult_from_win32(rc2);
    }
    buf.truncate((cb2 as usize).min(buf.len()));

    let built: Result<[u8; 24], HRESULT> = match ty2 {
        REG_DWORD => {
            if buf.len() != 4 {
                Err(HRESULT_DATATYPE_MISMATCH)
            } else {
                let mut pv = [0u8; 24];
                pv[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
                pv[8..12].copy_from_slice(&buf[0..4]);
                Ok(pv)
            }
        }
        REG_SZ | REG_EXPAND_SZ => {
            let mut units: Vec<u16> = buf
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            while units.last() == Some(&0) {
                units.pop();
            }
            if units.first() == Some(&(b'@' as u16)) {
                let mut src_z = units.clone();
                src_z.push(0);
                let mut resolved = [0u16; 520];
                if SHLoadIndirectString(
                    src_z.as_ptr(),
                    resolved.as_mut_ptr(),
                    resolved.len() as u32,
                    null_mut(),
                ) == S_OK
                {
                    let len = resolved.iter().position(|&u| u == 0).unwrap_or(resolved.len());
                    units = resolved[..len].to_vec();
                }
            }
            co_alloc_wide_z(&units).map(|ptr| {
                let mut pv = [0u8; 24];
                pv[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
                pv[8..16].copy_from_slice(&(ptr as usize).to_le_bytes());
                pv
            })
        }
        REG_MULTI_SZ => decode_reg_multi_sz_to_pv(&buf),
        REG_BINARY => decode_reg_binary_to_pv(&buf),
        _ => Err(HRESULT_DATATYPE_MISMATCH),
    };

    let mut pv = match built {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if guest_write(pv_out, &pv).is_err() {
        let _ = PropVariantClear(pv.as_mut_ptr());
        return E_POINTER;
    }
    S_OK
}

unsafe fn serialize_pv_to_reg(pv: &[u8; 24]) -> Result<(u32, Vec<u8>), HRESULT> {
    let vt = u16::from_le_bytes([pv[0], pv[1]]);

    if vt == (VT_VECTOR | VT_LPWSTR) {
        let count = u32::from_le_bytes([pv[8], pv[9], pv[10], pv[11]]) as usize;
        if count > MAX_MULTI_SZ_ELEMS {
            return Err(E_INVALIDARG);
        }
        let arr_addr = usize::from_le_bytes([
            pv[16], pv[17], pv[18], pv[19], pv[20], pv[21], pv[22], pv[23],
        ]);
        let mut out = Vec::new();
        if count > 0 {
            if arr_addr == 0 {
                return Err(E_POINTER);
            }
            let ptr_bytes = read_guest_bytes_checked(arr_addr as *const u8, count * 8)?;
            for chunk in ptr_bytes.chunks_exact(8) {
                let s_addr = usize::from_le_bytes(chunk.try_into().unwrap());
                let units = guest_wide(s_addr as *const u16, MAX_PROP_STR_CHARS).map_err(|e| {
                    if e == err::ERROR_NOACCESS {
                        E_POINTER
                    } else {
                        E_INVALIDARG
                    }
                })?;
                for u in units {
                    out.extend_from_slice(&u.to_le_bytes());
                }
                out.extend_from_slice(&0u16.to_le_bytes());
                if out.len() + 2 > MAX_REG_VALUE_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        return Ok((REG_MULTI_SZ, out));
    }

    if (vt & VT_VECTOR) != 0 {
        let base = vt & 0x0FFF;
        if matches!(base, VT_LPSTR | VT_BLOB) {
            return Err(HRESULT_UNSUPPORTED_TYPE);
        }
        let elem_sz = vector_elem_size(base).ok_or(HRESULT_UNSUPPORTED_TYPE)?;
        let count = u32::from_le_bytes([pv[8], pv[9], pv[10], pv[11]]);
        let total = (count as usize)
            .checked_mul(elem_sz)
            .filter(|&n| n <= MAX_REG_VALUE_BYTES.saturating_sub(8))
            .ok_or(E_INVALIDARG)?;
        let ptr_addr = usize::from_le_bytes([
            pv[16], pv[17], pv[18], pv[19], pv[20], pv[21], pv[22], pv[23],
        ]);
        let payload = if total == 0 {
            Vec::new()
        } else {
            read_guest_bytes_checked(ptr_addr as *const u8, total)?
        };
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&vt.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&payload);
        return Ok((REG_BINARY, out));
    }

    match vt {
        VT_UI4 => Ok((REG_DWORD, pv[8..12].to_vec())),
        VT_LPWSTR => {
            let s_addr = usize::from_le_bytes([
                pv[8], pv[9], pv[10], pv[11], pv[12], pv[13], pv[14], pv[15],
            ]);
            if s_addr == 0 {
                return Err(E_POINTER);
            }
            let units = guest_wide(s_addr as *const u16, MAX_PROP_STR_CHARS).map_err(|e| {
                if e == err::ERROR_NOACCESS {
                    E_POINTER
                } else {
                    E_INVALIDARG
                }
            })?;
            let mut out = Vec::with_capacity((units.len() + 1) * 2);
            for u in units {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes());
            Ok((REG_SZ, out))
        }
        VT_BLOB => {
            let cb = u32::from_le_bytes([pv[8], pv[9], pv[10], pv[11]]) as usize;
            if cb > MAX_REG_VALUE_BYTES.saturating_sub(8) {
                return Err(E_INVALIDARG);
            }
            let ptr_addr = usize::from_le_bytes([
                pv[16], pv[17], pv[18], pv[19], pv[20], pv[21], pv[22], pv[23],
            ]);
            let payload = if cb == 0 {
                Vec::new()
            } else {
                read_guest_bytes_checked(ptr_addr as *const u8, cb)?
            };
            let mut out = Vec::with_capacity(8 + payload.len());
            out.extend_from_slice(&VT_BLOB.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&payload);
            Ok((REG_BINARY, out))
        }
        VT_CLSID => {
            let ptr_addr = usize::from_le_bytes([
                pv[8], pv[9], pv[10], pv[11], pv[12], pv[13], pv[14], pv[15],
            ]);
            let guid16 = read_guest_bytes_checked(ptr_addr as *const u8, 16)?;
            let mut out = Vec::with_capacity(24);
            out.extend_from_slice(&VT_CLSID.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&guid16);
            Ok((REG_BINARY, out))
        }
        VT_LPSTR => {
            let s_addr = usize::from_le_bytes([
                pv[8], pv[9], pv[10], pv[11], pv[12], pv[13], pv[14], pv[15],
            ]);
            if s_addr == 0 {
                return Err(E_POINTER);
            }
            let bytes = guest_ansi(s_addr as *const u8, MAX_PROP_STR_CHARS).map_err(|e| {
                if e == err::ERROR_NOACCESS {
                    E_POINTER
                } else {
                    E_INVALIDARG
                }
            })?;
            let mut out = Vec::with_capacity(8 + bytes.len() + 1);
            out.extend_from_slice(&VT_LPSTR.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&bytes);
            out.push(0);
            Ok((REG_BINARY, out))
        }
        _ => {
            let sz = scalar_vt_size(vt).ok_or(HRESULT_UNSUPPORTED_TYPE)?;
            let mut out = Vec::with_capacity(8 + sz);
            out.extend_from_slice(&vt.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&pv[8..8 + sz]);
            Ok((REG_BINARY, out))
        }
    }
}

unsafe extern "win64" fn reg_store_set_value(
    this: *mut RegPropStoreObj,
    pkey_ptr: *const PROPERTYKEY,
    pv_ptr: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let Ok(key_bytes) = guest_read::<20>(pkey_ptr.cast()) else {
        return E_POINTER;
    };
    let Ok(pv_bytes) = guest_read::<24>(pv_ptr) else {
        return E_POINTER;
    };
    let inner = RegPropStoreObj::inner(this);
    let hkey = match ensure_reg_key(inner) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    if (inner.sam_desired & KEY_SET_VALUE) == 0 {
        return E_ACCESSDENIED;
    }
    let key = pkey_from_bytes(&key_bytes);
    let val_name = format_pkey_wide(&key);
    let vt = u16::from_le_bytes([pv_bytes[0], pv_bytes[1]]);
    if vt == VT_EMPTY {
        let rc = RegDeleteValueW(hkey, val_name.as_ptr());
        if rc == err::ERROR_SUCCESS || rc == err::ERROR_FILE_NOT_FOUND {
            return S_OK;
        }
        return hresult_from_win32(rc);
    }
    let (reg_ty, data) = match serialize_pv_to_reg(&pv_bytes) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let rc = RegSetValueExW(
        hkey,
        val_name.as_ptr(),
        0,
        reg_ty,
        data.as_ptr(),
        data.len() as u32,
    );
    hresult_from_win32(rc)
}

unsafe extern "win64" fn reg_store_commit(this: *mut RegPropStoreObj) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    S_OK
}

static REG_PROP_STORE_VTBL: RegPropStoreVtbl = RegPropStoreVtbl {
    qi: reg_store_qi,
    add_ref: reg_store_add_ref,
    release: reg_store_release,
    get_count: reg_store_get_count,
    get_at: reg_store_get_at,
    get_value: reg_store_get_value,
    set_value: reg_store_set_value,
    commit: reg_store_commit,
};

/// `mmdevapi.dll` ordinal `#4` (RVA `0x25820`): creates an HKLM registry-backed
/// `IPropertyStore` for the specified subkey and `REGSAM` access mask.
pub unsafe extern "win64" fn Ord4_CreateRegistryPropertyStore(
    reg_subkey: LPCWSTR,
    sam_desired: DWORD,
    out_store: *mut *mut c_void,
) -> HRESULT {
    if !guest_writable(out_store, size_of::<usize>()) {
        return E_POINTER;
    }
    if guest_write(out_store, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let units = match guest_wide(reg_subkey, MAX_SUBKEY_CHARS) {
        Ok(u) if !u.is_empty() => u,
        Ok(_) => return E_INVALIDARG,
        Err(e) => {
            return if e == err::ERROR_NOACCESS || reg_subkey.is_null() {
                E_POINTER
            } else {
                E_INVALIDARG
            };
        }
    };
    let mut subkey_w = Vec::with_capacity(units.len() + 1);
    subkey_w.extend_from_slice(&units);
    subkey_w.push(0);

    LIVE_REG_STORES.fetch_add(1, Ordering::AcqRel);
    let obj = RegPropStoreObj::create(
        &REG_PROP_STORE_VTBL,
        RegPropStoreInner {
            subkey_w,
            sam_desired,
            hkey: Mutex::new(0),
        },
    );
    if guest_write(out_store, &(obj as usize).to_le_bytes()).is_err() {
        RegPropStoreObj::release(obj);
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Ordinal #5: Direct IMMDeviceEnumerator creation (RVA 0x189f0)
// ---------------------------------------------------------------------------

/// `mmdevapi.dll` ordinal `#5` (RVA `0x189f0`): directly instantiates
/// `CLSID_MMDeviceEnumerator` for `IID_IMMDeviceEnumerator`.
pub unsafe extern "win64" fn Ord5_GetMMDeviceEnumerator(
    out_enumerator: *mut *mut c_void,
) -> HRESULT {
    if !guest_writable(out_enumerator, size_of::<usize>()) {
        return E_POINTER;
    }
    if guest_write(out_enumerator, &0usize.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    let mut raw: *mut c_void = null_mut();
    let hr = create_enumerator(&IID_IMMDeviceEnumerator, &mut raw);
    if hr < 0 {
        return hr;
    }
    if guest_write(out_enumerator, &(raw as usize).to_le_bytes()).is_err() {
        let _ = com_call_release(raw);
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Ordinal #7 & #9: MMDevAPI Endpoint ID parsers (RVAs 0x23f50, 0x1c3c0)
// ---------------------------------------------------------------------------

/// `mmdevapi.dll` ordinal `#7` (RVA `0x23f50`): extracts the MMDevAPI endpoint
/// ID category digit `(pwstrDeviceId[1] - '0')`.
pub unsafe extern "win64" fn Ord7_GetEndpointType(device_id: LPCWSTR) -> DWORD {
    let Ok(bytes) = guest_read::<4>(device_id.cast()) else {
        return u32::MAX;
    };
    let c0 = u16::from_le_bytes([bytes[0], bytes[1]]);
    let c1 = u16::from_le_bytes([bytes[2], bytes[3]]);
    if c0 == 0 || c1 == 0 {
        return u32::MAX;
    }
    (c1 as u32).wrapping_sub(b'0' as u32)
}

fn parse_hex_wcstoul(units: &[u16]) -> u32 {
    let mut i = 0usize;
    while i < units.len() && matches!(units[i], 0x20 | 0x09 | 0x0A | 0x0B | 0x0C | 0x0D) {
        i += 1;
    }
    let mut neg = false;
    if i < units.len() {
        if units[i] == b'-' as u16 {
            neg = true;
            i += 1;
        } else if units[i] == b'+' as u16 {
            i += 1;
        }
    }
    if i + 1 < units.len()
        && units[i] == b'0' as u16
        && (units[i + 1] == b'x' as u16 || units[i + 1] == b'X' as u16)
    {
        i += 2;
    }
    let mut acc = 0u64;
    let mut overflow = false;
    while i < units.len() {
        let d = match units[i] {
            u if (b'0' as u16..=b'9' as u16).contains(&u) => (u - b'0' as u16) as u64,
            u if (b'a' as u16..=b'f' as u16).contains(&u) => (u - b'a' as u16 + 10) as u64,
            u if (b'A' as u16..=b'F' as u16).contains(&u) => (u - b'A' as u16 + 10) as u64,
            _ => break,
        };
        acc = acc.saturating_mul(16).saturating_add(d);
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

/// `mmdevapi.dll` ordinal `#9` (RVA `0x1c3c0`): parses the base-16 instance /
/// subunit field at `&pwstrDeviceId[7]` when `pwstrDeviceId[1]` is `'0'` or `'3'`.
pub unsafe extern "win64" fn Ord9_GetEndpointInstanceId(device_id: LPCWSTR) -> DWORD {
    let Ok(units) = guest_wide(device_id, MAX_ENDPOINT_ID_CHARS) else {
        return 0;
    };
    if units.len() < 8 {
        return 0;
    }
    let tag = (units[1] as u32).wrapping_sub(b'0' as u32);
    if tag != 0 && tag != 3 {
        return 0;
    }
    parse_hex_wcstoul(&units[7..])
}

// ---------------------------------------------------------------------------
// Ordinal #8: Endpoint ID -> PKEY_AudioEndpoint_GUID lookup (RVA 0x1c550)
// ---------------------------------------------------------------------------

/// `mmdevapi.dll` ordinal `#8` (RVA `0x1c550`): looks up an audio endpoint by
/// ID, reads `PKEY_AudioEndpoint_GUID` from its `IPropertyStore`, and parses it
/// into `*out_guid`.
pub unsafe extern "win64" fn Ord8_GetEndpointGuid(
    device_id: LPCWSTR,
    out_guid: *mut GUID,
) -> HRESULT {
    if !guest_writable(out_guid, size_of::<GUID>()) {
        return E_POINTER;
    }
    let units = match guest_wide(device_id, MAX_ENDPOINT_ID_CHARS) {
        Ok(u) => u,
        Err(e) => {
            return if e == err::ERROR_NOACCESS || device_id.is_null() {
                E_POINTER
            } else {
                E_INVALIDARG
            };
        }
    };
    let mut id_z = Vec::with_capacity(units.len() + 1);
    id_z.extend_from_slice(&units);
    id_z.push(0);

    let mut enumerator: *mut c_void = null_mut();
    let hr = create_enumerator(&IID_IMMDeviceEnumerator, &mut enumerator);
    if hr < 0 {
        return hr;
    }

    let mut device: *mut c_void = null_mut();
    let mut store: *mut c_void = null_mut();
    let mut pv = [0u8; 24];

    let result = (|| -> HRESULT {
        let hr = com_call_slot(
            enumerator,
            5, // IMMDeviceEnumerator::GetDevice
            id_z.as_ptr() as u64,
            std::ptr::addr_of_mut!(device) as u64,
            0,
        );
        if hr < 0 {
            return hr;
        }
        let hr = com_call_slot(
            device,
            4, // IMMDevice::OpenPropertyStore
            0, // STGM_READ
            std::ptr::addr_of_mut!(store) as u64,
            0,
        );
        if hr < 0 {
            return hr;
        }
        let pkey = PKEY_AudioEndpoint_GUID;
        let hr = com_call_slot(
            store,
            5, // IPropertyStore::GetValue
            std::ptr::addr_of!(pkey) as u64,
            pv.as_mut_ptr() as u64,
            0,
        );
        if hr < 0 {
            return hr;
        }
        let vt = u16::from_le_bytes([pv[0], pv[1]]);
        if vt != VT_LPWSTR {
            return E_NOTFOUND;
        }
        let pwsz = usize::from_le_bytes([
            pv[8], pv[9], pv[10], pv[11], pv[12], pv[13], pv[14], pv[15],
        ]) as LPCWSTR;
        if pwsz.is_null() {
            return E_NOTFOUND;
        }
        let mut parsed = [0u8; 16];
        let hr = CLSIDFromString(pwsz, parsed.as_mut_ptr());
        if hr < 0 {
            return hr;
        }
        if guest_write(out_guid, &parsed).is_err() {
            return E_POINTER;
        }
        S_OK
    })();

    let _ = PropVariantClear(pv.as_mut_ptr());
    if !store.is_null() {
        let _ = com_call_release(store);
    }
    if !device.is_null() {
        let _ = com_call_release(device);
    }
    let _ = com_call_release(enumerator);
    result
}

// ---------------------------------------------------------------------------
// Ordinals #10, #11, #12: Guest-local audio notification bus
// (RVAs 0x1cd0, 0x1c60, 0x1cc0)
// ---------------------------------------------------------------------------

unsafe fn validate_notify_client(callback: *mut c_void) -> Result<(usize, usize, usize), HRESULT> {
    if callback.is_null() {
        return Err(E_POINTER);
    }
    let add_ref_fn = validated_com_method(callback, 1).map_err(|_| E_POINTER)?;
    let release_fn = validated_com_method(callback, 2).map_err(|_| E_POINTER)?;
    let notify_fn = validated_com_method(callback, 3).map_err(|_| E_POINTER)?;
    Ok((add_ref_fn, release_fn, notify_fn))
}

/// `mmdevapi.dll` ordinal `#10` (RVA `0x1cd0`): registers a COM notification
/// callback (`AddRef` + `Release` + slot-3 `OnNotification(const void*)`) for
/// `event_mask` bitmask notifications.
pub unsafe extern "win64" fn Ord10_RegisterNotificationClient(
    event_mask: DWORD,
    callback: *mut c_void,
) -> HRESULT {
    let (add_ref_fn, release_fn, _notify_fn) = match validate_notify_client(callback) {
        Ok(fns) => fns,
        Err(hr) => return hr,
    };
    {
        let bus = NOTIFY_BUS.lock().unwrap_or_else(|e| e.into_inner());
        if bus.len() >= MAX_NOTIFY_CLIENTS {
            return E_OUTOFMEMORY;
        }
    }
    // Invoke AddRef outside the bus lock so reentrant callbacks cannot deadlock.
    let _ = crate::call_guest8(add_ref_fn, callback as u64, 0, 0, 0, 0, 0, 0, 0);
    let inserted = {
        let mut bus = NOTIFY_BUS.lock().unwrap_or_else(|e| e.into_inner());
        if bus.len() < MAX_NOTIFY_CLIENTS {
            bus.push(Arc::new(NotifyClient {
                ptr: callback as usize,
                mask: event_mask,
            }));
            true
        } else {
            false
        }
    };
    if !inserted {
        let _ = crate::call_guest8(release_fn, callback as u64, 0, 0, 0, 0, 0, 0, 0);
        return E_OUTOFMEMORY;
    }
    S_OK
}

/// `mmdevapi.dll` ordinal `#11` (RVA `0x1c60`): unregisters a notification
/// client previously registered via ordinal `#10` and releases its reference.
pub unsafe extern "win64" fn Ord11_UnregisterNotificationClient(callback: *mut c_void) -> HRESULT {
    if callback.is_null() {
        return E_POINTER;
    }
    let removed = {
        let mut bus = NOTIFY_BUS.lock().unwrap_or_else(|e| e.into_inner());
        bus.iter()
            .position(|c| c.ptr == callback as usize)
            .map(|i| bus.remove(i))
    };
    if removed.is_none() {
        return E_NOTFOUND;
    }
    drop(removed);
    S_OK
}

struct GuestHeapBuf {
    ptr: *mut u8,
}

impl Drop for GuestHeapBuf {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let _ = HeapFree(process_heap(), 0, self.ptr.cast());
            }
        }
    }
}

struct DispatchDepthGuard;

impl Drop for DispatchDepthGuard {
    fn drop(&mut self) {
        DISPATCH_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// `mmdevapi.dll` ordinal `#12` (RVA `0x1cc0`): validates a notification packet
/// (`cbSize >= 0x18`), stamps sender PID (`+0x08`) and `flags` (`+0x10`) in a
/// guest-heap copy, and delivers it to matching `#10` clients via slot 3.
pub unsafe extern "win64" fn Ord12_SendNotification(packet: *const u8, flags: DWORD) -> HRESULT {
    let Ok(len_bytes) = guest_read::<4>(packet) else {
        return E_POINTER;
    };
    let cb_size = u32::from_le_bytes(len_bytes) as usize;
    if !(MIN_NOTIFY_PACKET_BYTES..=MAX_NOTIFY_PACKET_BYTES).contains(&cb_size) {
        return E_INVALIDARG;
    }
    let mut staged = match read_guest_bytes_checked(packet, cb_size) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let pkt_mask = u32::from_le_bytes([staged[4], staged[5], staged[6], staged[7]]);
    let pid = GetCurrentProcessId() as u64;
    staged[8..16].copy_from_slice(&pid.to_le_bytes());
    staged[16..24].copy_from_slice(&(flags as u64).to_le_bytes());

    let targets: Vec<_> = {
        let bus = NOTIFY_BUS.lock().unwrap_or_else(|e| e.into_inner());
        bus.iter()
            .filter(|c| (c.mask & pkt_mask) != 0)
            .cloned()
            .collect()
    };
    if targets.is_empty() {
        return S_OK;
    }

    let depth_ok = DISPATCH_DEPTH.with(|d| {
        let cur = d.get();
        if cur >= MAX_DISPATCH_DEPTH {
            false
        } else {
            d.set(cur + 1);
            true
        }
    });
    if !depth_ok {
        return S_OK;
    }
    let _depth_guard = DispatchDepthGuard;

    let heap_ptr = HeapAlloc(process_heap(), 0, cb_size) as *mut u8;
    if heap_ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(staged.as_ptr(), heap_ptr, cb_size);
    let _heap_guard = GuestHeapBuf { ptr: heap_ptr };

    for target in targets {
        let obj = target.ptr as *mut c_void;
        let Ok((_, _, notify_fn)) = validate_notify_client(obj) else {
            continue;
        };
        let _ = crate::call_guest8(notify_fn, obj as u64, heap_ptr as u64, 0, 0, 0, 0, 0, 0);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Ordinal #16: DllCanUnloadNow (RVA 0x1aa50)
// ---------------------------------------------------------------------------

/// `mmdevapi.dll` ordinal `#16` / `DllCanUnloadNow` (RVA `0x1aa50`): returns
/// `S_OK` when no class-factory server locks, `#4` property stores, or `#10`
/// notification registrations are active, and `S_FALSE` otherwise.
pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    let locked = super::SERVER_LOCKS.load(Ordering::Acquire) != 0
        || LIVE_REG_STORES.load(Ordering::Acquire) != 0
        || !NOTIFY_BUS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
    if locked {
        S_FALSE
    } else {
        S_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_qi;
    use std::ptr::null;
    use std::sync::atomic::AtomicUsize;

    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;

    static AUDIO53_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn wbytes(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in s.encode_utf16().chain(std::iter::once(0)) {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    #[test]
    fn ord7_and_ord9_parse_endpoint_ids_unaligned_and_bounded() {
        unsafe {
            let mut buf = vec![0xAAu8];
            buf.extend_from_slice(&wbytes("{0.0.0.0000002a}.{11111111-2222-3333-4444-555555555555}"));
            let odd = buf.as_ptr().add(1).cast::<u16>();
            assert_eq!(Ord7_GetEndpointType(odd), 0);
            assert_eq!(Ord9_GetEndpointInstanceId(odd), 0x2a);

            let mut sub = vec![0xBBu8];
            sub.extend_from_slice(&wbytes("{3.0.0.00010005}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}"));
            let odd_sub = sub.as_ptr().add(1).cast::<u16>();
            assert_eq!(Ord7_GetEndpointType(odd_sub), 3);
            assert_eq!(Ord9_GetEndpointInstanceId(odd_sub), 0x10005);

            let dev = wbytes("{2}.\\\\?\\hdaudio#func_01");
            let dev_ptr = dev.as_ptr().cast::<u16>();
            assert_eq!(Ord7_GetEndpointType(dev_ptr), 2);
            assert_eq!(Ord9_GetEndpointInstanceId(dev_ptr), 0);

            // Null / empty / truncated inputs never fault.
            assert_eq!(Ord7_GetEndpointType(null()), u32::MAX);
            assert_eq!(Ord9_GetEndpointInstanceId(null()), 0);
            let empty = [0u16; 2];
            assert_eq!(Ord7_GetEndpointType(empty.as_ptr()), u32::MAX);
            assert_eq!(Ord9_GetEndpointInstanceId(empty.as_ptr()), 0);
            let short = wbytes("{0.0.");
            assert_eq!(Ord9_GetEndpointInstanceId(short.as_ptr().cast()), 0);
        }
    }

    #[test]
    fn ord5_and_ord8_resolve_native_enumerator_and_endpoint_guid() {
        let _audio_guard = crate::audio::audio_test_lock();
        let _local_guard = AUDIO53_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(Ord5_GetMMDeviceEnumerator(null_mut()), E_POINTER);

            let mut enum_raw = [0x55u8; 10];
            let enum_out = enum_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(Ord5_GetMMDeviceEnumerator(enum_out), S_OK);
            assert_eq!((enum_raw[0], enum_raw[9]), (0x55, 0x55));
            let enumerator = enum_out.read_unaligned();
            assert!(!enumerator.is_null());

            let mut device: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    enumerator,
                    4, // GetDefaultAudioEndpoint
                    0, // eRender
                    0, // eConsole
                    std::ptr::addr_of_mut!(device) as u64,
                ),
                S_OK
            );
            assert!(!device.is_null());

            let mut id_ptr: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(device, 5, std::ptr::addr_of_mut!(id_ptr) as u64, 0, 0), // GetId
                S_OK
            );
            assert!(!id_ptr.is_null());
            assert_eq!(Ord7_GetEndpointType(id_ptr), 0);
            assert_eq!(Ord9_GetEndpointInstanceId(id_ptr), 0);

            // Odd-aligned GUID output with guard sentinels.
            let mut gbuf = [0xA5u8; 18];
            let gptr = gbuf.as_mut_ptr().add(1).cast::<GUID>();
            assert_eq!(Ord8_GetEndpointGuid(id_ptr, gptr), S_OK);
            assert_eq!((gbuf[0], gbuf[17]), (0xA5, 0xA5));
            let got = gptr.read_unaligned();
            assert_ne!(guid_to_bytes(&got), [0u8; 16]);

            // Unknown endpoint ID -> E_NOTFOUND; null inputs -> E_POINTER.
            let missing = wbytes("{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}");
            assert_eq!(Ord8_GetEndpointGuid(missing.as_ptr().cast(), gptr), E_NOTFOUND);
            assert_eq!(Ord8_GetEndpointGuid(null(), gptr), E_POINTER);
            assert_eq!(Ord8_GetEndpointGuid(id_ptr, null_mut()), E_POINTER);

            CoTaskMemFree(id_ptr.cast());
            assert_eq!(com_call_release(device), 0);
            assert_eq!(com_call_release(enumerator), 0);
        }
    }

    #[test]
    fn ord4_registry_property_store_roundtrips_types_and_enforces_access() {
        let _audio_guard = crate::audio::audio_test_lock();
        let _local_guard = AUDIO53_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            let subkey = wbytes("Software\\PortFactoryTest\\MMDevApiAudio53\\Props");
            assert_eq!(
                Ord4_CreateRegistryPropertyStore(null(), KEY_ALL_ACCESS, null_mut()),
                E_POINTER
            );

            let mut store_buf = [0x33u8; 10];
            let store_out = store_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                Ord4_CreateRegistryPropertyStore(
                    subkey.as_ptr().cast(),
                    KEY_READ | KEY_WRITE,
                    store_out
                ),
                S_OK
            );
            assert_eq!((store_buf[0], store_buf[9]), (0x33, 0x33));
            let store = store_out.read_unaligned();
            assert!(!store.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // QI for IUnknown and IPropertyStore works; bogus IID fails.
            let mut again: *mut c_void = null_mut();
            let ps_iid = crate::com::Guid::from_win_guid(IID_IPropertyStore);
            assert_eq!(com_call_qi(store, &ps_iid, &mut again), S_OK);
            assert_eq!(again, store);
            assert_eq!(com_call_release(again), 1);

            let pk_u32 = PROPERTYKEY {
                fmtid: GUID::new(0x1111_2222, 0x3333, 0x4444, [1, 2, 3, 4, 5, 6, 7, 8]),
                pid: 10,
            };
            let pk_str = PROPERTYKEY { fmtid: pk_u32.fmtid, pid: 11 };
            let pk_blob = PROPERTYKEY { fmtid: pk_u32.fmtid, pid: 12 };
            let pk_guid = PROPERTYKEY { fmtid: pk_u32.fmtid, pid: 13 };
            let pk_u64 = PROPERTYKEY { fmtid: pk_u32.fmtid, pid: 14 };
            let pk_ansi = PROPERTYKEY { fmtid: pk_u32.fmtid, pid: 15 };
            let pk_multi = PROPERTYKEY { fmtid: pk_u32.fmtid, pid: 16 };

            // SetValue VT_UI4
            let mut pv_u32 = [0u8; 24];
            pv_u32[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            pv_u32[8..12].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_u32) as u64,
                    pv_u32.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // SetValue VT_LPWSTR
            let text_w = wbytes("Native Audio Endpoint");
            let mut pv_str = [0u8; 24];
            pv_str[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
            pv_str[8..16].copy_from_slice(&(text_w.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_str) as u64,
                    pv_str.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // SetValue VT_BLOB
            let blob = [0xDEu8, 0xAD, 0xBE, 0xEF, 0x42];
            let mut pv_blob = [0u8; 24];
            pv_blob[0..2].copy_from_slice(&VT_BLOB.to_le_bytes());
            pv_blob[8..12].copy_from_slice(&(blob.len() as u32).to_le_bytes());
            pv_blob[16..24].copy_from_slice(&(blob.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_blob) as u64,
                    pv_blob.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // SetValue VT_CLSID
            let sample_guid = GUID::new(0xCAFE_BABE, 0x1234, 0x5678, [9, 8, 7, 6, 5, 4, 3, 2]);
            let mut pv_guid = [0u8; 24];
            pv_guid[0..2].copy_from_slice(&VT_CLSID.to_le_bytes());
            pv_guid[8..16].copy_from_slice(&(std::ptr::addr_of!(sample_guid) as usize).to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_guid) as u64,
                    pv_guid.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // SetValue VT_UI8
            let mut pv_u64 = [0u8; 24];
            pv_u64[0..2].copy_from_slice(&VT_UI8.to_le_bytes());
            pv_u64[8..16].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_u64) as u64,
                    pv_u64.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // SetValue VT_LPSTR
            let ansi_src = b"audio-ansi\0";
            let mut pv_ansi = [0u8; 24];
            pv_ansi[0..2].copy_from_slice(&VT_LPSTR.to_le_bytes());
            pv_ansi[8..16].copy_from_slice(&(ansi_src.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_ansi) as u64,
                    pv_ansi.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // SetValue VT_VECTOR | VT_LPWSTR
            let m0 = wbytes("alpha");
            let m1 = wbytes("beta");
            let m_ptrs = [m0.as_ptr() as usize, m1.as_ptr() as usize];
            let mut pv_multi = [0u8; 24];
            pv_multi[0..2].copy_from_slice(&(VT_VECTOR | VT_LPWSTR).to_le_bytes());
            pv_multi[8..12].copy_from_slice(&2u32.to_le_bytes());
            pv_multi[16..24].copy_from_slice(&(m_ptrs.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_multi) as u64,
                    pv_multi.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // Commit
            assert_eq!(com_call_slot(store, 7, 0, 0, 0), S_OK);

            // Reopen read-only and verify persistence + read-only write denial.
            let mut ro_store: *mut c_void = null_mut();
            assert_eq!(
                Ord4_CreateRegistryPropertyStore(subkey.as_ptr().cast(), KEY_READ, &mut ro_store),
                S_OK
            );
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(ro_store, 3, std::ptr::addr_of_mut!(count) as u64, 0, 0),
                S_OK
            );
            assert!(count >= 5);

            let mut got_key = PROPERTYKEY {
                fmtid: GUID::new(0, 0, 0, [0; 8]),
                pid: 0,
            };
            assert_eq!(
                com_call_slot(ro_store, 4, 0, std::ptr::addr_of_mut!(got_key) as u64, 0),
                S_OK
            );
            assert_eq!(got_key.fmtid, pk_u32.fmtid);
            assert_eq!(
                com_call_slot(
                    ro_store,
                    4,
                    count as u64 + 10,
                    std::ptr::addr_of_mut!(got_key) as u64,
                    0
                ),
                E_INVALIDARG
            );

            // Verify GetValue for all 5 properties.
            let mut out_pv = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_u32) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_UI4);
            assert_eq!(
                u32::from_le_bytes([out_pv[8], out_pv[9], out_pv[10], out_pv[11]]),
                0x1234_5678
            );

            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_str) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_LPWSTR);
            let s_p = usize::from_le_bytes(out_pv[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(
                String::from_utf16_lossy(&guest_wide(s_p, 64).unwrap()),
                "Native Audio Endpoint"
            );
            let _ = PropVariantClear(out_pv.as_mut_ptr());

            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_u64) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_UI8);
            assert_eq!(
                u64::from_le_bytes(out_pv[8..16].try_into().unwrap()),
                0x0102_0304_0506_0708
            );

            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_ansi) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_LPSTR);
            let a_p = usize::from_le_bytes(out_pv[8..16].try_into().unwrap()) as *const u8;
            assert_eq!(guest_ansi(a_p, 64).unwrap(), b"audio-ansi");
            let _ = PropVariantClear(out_pv.as_mut_ptr());

            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_multi) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                u16::from_le_bytes([out_pv[0], out_pv[1]]),
                VT_VECTOR | VT_LPWSTR
            );
            assert_eq!(
                u32::from_le_bytes([out_pv[8], out_pv[9], out_pv[10], out_pv[11]]),
                2
            );
            let arr_p = usize::from_le_bytes(out_pv[16..24].try_into().unwrap()) as *const *const u16;
            assert_eq!(
                String::from_utf16_lossy(&guest_wide(read_unaligned(arr_p), 32).unwrap()),
                "alpha"
            );
            assert_eq!(
                String::from_utf16_lossy(&guest_wide(read_unaligned(arr_p.add(1)), 32).unwrap()),
                "beta"
            );
            let _ = PropVariantClear(out_pv.as_mut_ptr());

            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_blob) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_BLOB);
            let blob_len = u32::from_le_bytes([out_pv[8], out_pv[9], out_pv[10], out_pv[11]]);
            let blob_p = usize::from_le_bytes(out_pv[16..24].try_into().unwrap()) as *const u8;
            assert_eq!(blob_len as usize, blob.len());
            assert_eq!(std::slice::from_raw_parts(blob_p, blob.len()), &blob);
            let _ = PropVariantClear(out_pv.as_mut_ptr());

            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_guid) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_CLSID);
            let g_p = usize::from_le_bytes(out_pv[8..16].try_into().unwrap()) as *const GUID;
            assert_eq!(g_p.read_unaligned(), sample_guid);
            let _ = PropVariantClear(out_pv.as_mut_ptr());

            // Read-only store rejects SetValue with E_ACCESSDENIED.
            assert_eq!(
                com_call_slot(
                    ro_store,
                    6,
                    std::ptr::addr_of!(pk_u32) as u64,
                    pv_u32.as_ptr() as u64,
                    0
                ),
                E_ACCESSDENIED
            );

            // Delete via VT_EMPTY on writable store -> subsequent GetValue yields VT_EMPTY.
            let pv_empty = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_u32) as u64,
                    pv_empty.as_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    ro_store,
                    5,
                    std::ptr::addr_of!(pk_u32) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_EMPTY);

            // Unsupported VARTYPE returns HRESULT_UNSUPPORTED_TYPE.
            let mut pv_bad = [0u8; 24];
            pv_bad[0..2].copy_from_slice(&0x00FFu16.to_le_bytes());
            assert_eq!(
                com_call_slot(
                    store,
                    6,
                    std::ptr::addr_of!(pk_u32) as u64,
                    pv_bad.as_ptr() as u64,
                    0
                ),
                HRESULT_UNSUPPORTED_TYPE
            );

            assert_eq!(com_call_release(ro_store), 0);
            assert_eq!(com_call_release(store), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[repr(C)]
    struct TestNotifySinkVtbl {
        qi: unsafe extern "win64" fn(*mut TestNotifySink, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut TestNotifySink) -> u32,
        release: unsafe extern "win64" fn(*mut TestNotifySink) -> u32,
        on_notify: unsafe extern "win64" fn(*mut TestNotifySink, *const u8) -> HRESULT,
    }

    #[repr(C)]
    struct TestNotifySink {
        vtbl: *const TestNotifySinkVtbl,
        refs: AtomicU32,
        calls: AtomicU32,
        last_flags: AtomicU32,
        last_tag: AtomicUsize,
    }

    unsafe extern "win64" fn sink_qi(
        _this: *mut TestNotifySink,
        _riid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            write_unaligned(out, null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn sink_add_ref(this: *mut TestNotifySink) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn sink_release(this: *mut TestNotifySink) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }

    unsafe extern "win64" fn sink_on_notify(this: *mut TestNotifySink, pkt: *const u8) -> HRESULT {
        (*this).calls.fetch_add(1, Ordering::AcqRel);
        let flags = read_unaligned(pkt.add(0x10) as *const u64) as u32;
        let tag = read_unaligned(pkt.add(0x18) as *const u32) as usize;
        (*this).last_flags.store(flags, Ordering::Release);
        (*this).last_tag.store(tag, Ordering::Release);
        S_OK
    }

    static TEST_SINK_VTBL: TestNotifySinkVtbl = TestNotifySinkVtbl {
        qi: sink_qi,
        add_ref: sink_add_ref,
        release: sink_release,
        on_notify: sink_on_notify,
    };

    #[test]
    fn ord10_11_12_and_16_validate_callbacks_filter_masks_and_track_unload() {
        let _audio_guard = crate::audio::audio_test_lock();
        let _local_guard = AUDIO53_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);

            // Reject null and non-executable callback vtables.
            assert_eq!(Ord10_RegisterNotificationClient(1, null_mut()), E_POINTER);
            let bad_vtbl = [0usize, 0x1000, 0x1000, 0x1000];
            let mut bad_obj = bad_vtbl.as_ptr();
            assert_eq!(
                Ord10_RegisterNotificationClient(1, std::ptr::addr_of_mut!(bad_obj).cast()),
                E_POINTER
            );

            let mut sink_a = TestNotifySink {
                vtbl: &TEST_SINK_VTBL,
                refs: AtomicU32::new(1),
                calls: AtomicU32::new(0),
                last_flags: AtomicU32::new(0),
                last_tag: AtomicUsize::new(0),
            };
            let mut sink_b = TestNotifySink {
                vtbl: &TEST_SINK_VTBL,
                refs: AtomicU32::new(1),
                calls: AtomicU32::new(0),
                last_flags: AtomicU32::new(0),
                last_tag: AtomicUsize::new(0),
            };
            let ptr_a = std::ptr::addr_of_mut!(sink_a).cast::<c_void>();
            let ptr_b = std::ptr::addr_of_mut!(sink_b).cast::<c_void>();

            assert_eq!(Ord10_RegisterNotificationClient(0x01, ptr_a), S_OK);
            assert_eq!(Ord10_RegisterNotificationClient(0x04, ptr_b), S_OK);
            assert_eq!(sink_a.refs.load(Ordering::Acquire), 2);
            assert_eq!(sink_b.refs.load(Ordering::Acquire), 2);
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // Reject invalid / too-small packets.
            assert_eq!(Ord12_SendNotification(null(), 0), E_POINTER);
            let tiny = [0x10u8; 0x18];
            assert_eq!(Ord12_SendNotification(tiny.as_ptr(), 0), E_INVALIDARG);

            // Send odd-aligned 0x20-byte packet matching sink_a (mask 0x01) only.
            let mut pkt_raw = [0u8; 0x22];
            let pkt = pkt_raw.as_mut_ptr().add(1);
            write_unaligned(pkt as *mut u32, 0x20);
            write_unaligned(pkt.add(4) as *mut u32, 0x03);
            write_unaligned(pkt.add(0x18) as *mut u32, 0xA55A_1234);
            assert_eq!(Ord12_SendNotification(pkt, 0x77), S_OK);

            assert_eq!(sink_a.calls.load(Ordering::Acquire), 1);
            assert_eq!(sink_a.last_flags.load(Ordering::Acquire), 0x77);
            assert_eq!(sink_a.last_tag.load(Ordering::Acquire), 0xA55A_1234);
            assert_eq!(sink_b.calls.load(Ordering::Acquire), 0);

            // Unregister both; double-unregister yields E_NOTFOUND.
            assert_eq!(Ord11_UnregisterNotificationClient(ptr_a), S_OK);
            assert_eq!(Ord11_UnregisterNotificationClient(ptr_a), E_NOTFOUND);
            assert_eq!(Ord11_UnregisterNotificationClient(ptr_b), S_OK);
            assert_eq!(sink_a.refs.load(Ordering::Acquire), 1);
            assert_eq!(sink_b.refs.load(Ordering::Acquire), 1);

            // LockServer via SERVER_LOCKS also drives DllCanUnloadNow.
            super::super::SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            super::super::SERVER_LOCKS.fetch_sub(1, Ordering::AcqRel);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
