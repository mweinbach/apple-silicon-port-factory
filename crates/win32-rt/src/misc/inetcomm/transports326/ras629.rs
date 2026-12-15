//! Guest-local disconnected RAS transport COM object for `inetcomm.dll`:
//! - `CreateRASTransport` (ord #8, RVA `0x28250`)
//! - `CLSID_IRASTransport` (`fd853ce9-7f86-11d0-8252-00c04fd85ab4`, non-aggregating)
//!
//! # Retail PE verification
//! Verified via read-only static disassembly (`xcrun llvm-objdump -d --no-show-raw-insn`)
//! against retail Windows x64 `inetcomm.dll` (`ImageBase = 0x180000000`):
//!
//! - `CreateRASTransport(IRASTransport **ppTransport)` (`0x28250`):
//!   - Rejects null `ppTransport` with `E_INVALIDARG` (`0x80070057`), unwritable or
//!     overlapping destination with `E_POINTER`.
//! - Primary vtable (`0x1800da608`): 18 COM slots (`0..=17`, slot 18 is the scalar
//!   deleting destructor), `IRASTransport : IInternetTransport : IUnknown`.
//! - `QueryInterface` (`0x1800ac7c0`): supports `IID_IUnknown`,
//!   `IID_IInternetTransport` (`1f636c01-364e-11d0-81d3-00c04fd85ab4`), and
//!   `IID_IRASTransport` (`8a950001-3ccf-11d0-81df-00c04fd85ab4`).
//! - Disconnected local semantics:
//!   - Slot 3 `GetServerInfo` (`0x1800abe70`): copies zeroed `0x518`-byte `INETSERVER`.
//!   - Slot 4 `GetIXPType` (`0x1800abda0`): returns `IXP_RAS` (`4`).
//!   - Slot 5 `IsState` (`0x1800ac670`): `IXP_E_NOT_INIT` (`0x800ccc0c`) before `InitNew`
//!     (or after `HandsOffCallback`); once initialized, `IXP_IS_CONNECTED (0)` -> `S_FALSE`,
//!     `IXP_IS_BUSY | IXP_IS_READY | IXP_IS_AUTHENTICATED (1..=3)` -> `IXP_E_NOT_CONNECTED`
//!     (`0x800ccc05`), unknown -> `S_FALSE`.
//!   - Slot 6 `InetServerFromAccount` (`0x1800320a0`): `E_NOTIMPL`.
//!   - Slot 7 `Connect` (`0x1800ab560`): reads ONLY `u32` at `+0x500` (`rasconntype`);
//!     if `!= 2` returns `IXP_S_RAS_NOT_NEEDED` (`0x000cccc0`); if `== 2`, reads ONLY the
//!     connectoid at `+0x400` (bounded 256 bytes); empty/whitespace returns
//!     `IXP_E_RAS_INVALID_CONNECTOID` (`0x800cccc5`), otherwise `IXP_E_NOT_INIT` (`0x800ccc0c`)
//!     if uninitialized or `E_NOTIMPL` if initialized. Never reads credential fields
//!     (`+0x000..+0x400`) and never dials.
//!   - Slot 8 `HandsOffCallback` (`0x1800abef0`): releases held callback (`S_OK`), then `S_FALSE`.
//!   - Slots 9/10 `Disconnect` / `DropConnection` (`0x1800ab870`, `0x1800ab910`): `S_OK` when
//!     disconnected.
//!   - Slot 11 `GetStatus` (`0x1800320a0`): `E_NOTIMPL`.
//!   - Slot 12 `InitNew(this, IRASCallback *)` (`0x1800ac560`): generation-safe `AddRef` and
//!     atomic replacement of held callback outside locks.
//!   - Slot 13 `GetCurrentConnectoid` (`0x1800abce0`): validates buffer (`cchMax >= 0x100`),
//!     returns `IXP_E_NOT_CONNECTED` (`0x800ccc05`).
//!   - Slot 14 `GetRasErrorString` (`0x1800abdb0`): delegates to genuine
//!     `rasapi32::RasGetErrorStringA` with checked `OutputBatch` staging (`IXP_E_RAS_ERROR`
//!     `0x800cccc4` on non-zero RAS result).
//!   - Slot 15 populates an ordinary same-thread combo from the guest phonebook.
//!   - Slots 16/17 (`EditPhonebookEntry`, `CreatePhonebookEntry`): `E_NOTIMPL`.
//!
//! Strictly guest-local: zero networking, zero dialing, zero credential reads, zero host UI.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    overlaps_own_com_header, ModuleLease, IID_IINTERNET_TRANSPORT, INETSERVER_SIZE,
    IXP_E_NOT_CONNECTED, IXP_E_NOT_INIT, IXP_IS_AUTHENTICATED, IXP_IS_BUSY, IXP_IS_CONNECTED,
    IXP_IS_READY, MAX_LIVE_TRANSPORTS,
};
use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::kernel32::guest::{OutputBatch, RecordInput};
use crate::misc::combase::interface::MethodWatch;
use crate::misc::rasapi32::RasGetErrorStringA;
use crate::types::{
    DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, LPSTR, LPVOID, S_FALSE,
    S_OK, UINT, ULONG,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Verified CLSID, IIDs, layout offsets, and HRESULT constants
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub(in crate::misc::inetcomm) const CLSID_IRAS_TRANSPORT: Guid =
    guid("fd853ce9-7f86-11d0-8252-00c04fd85ab4");

pub const IID_IRAS_TRANSPORT: Guid = guid("8a950001-3ccf-11d0-81df-00c04fd85ab4");

const RAS_SUPPORTED_IIDS: [Guid; 2] = [IID_IINTERNET_TRANSPORT, IID_IRAS_TRANSPORT];

// `IXPTYPE::IXP_RAS` (`0x1800abda0`).
const IXP_RAS: u32 = 4;

// `RASCONNECTTYPE::RAS_CONNECT_RAS` (`imnxport.idl`).
const RAS_CONNECT_RAS: u32 = 2;

// `INETSERVER` field offsets (`0x1800ab5ac`, `0x1800ab5bf`).
const INETSERVER_CONNECTOID_OFFSET: usize = 0x400;
const INETSERVER_RASCONNTYPE_OFFSET: usize = 0x500;
const CCHMAX_CONNECTOID: usize = 0x100;

// Bounded staging capacity for `rasapi32::RasGetErrorStringA`.
const MAX_RAS_ERROR_STRING_BYTES: usize = 1024;

// Retail `inetcomm.dll` RAS HRESULTs.
const IXP_S_RAS_NOT_NEEDED: HRESULT = 0x000C_CCC0u32 as i32;
const IXP_E_RAS_ERROR: HRESULT = 0x800C_CCC4u32 as i32;
const IXP_E_RAS_INVALID_CONNECTOID: HRESULT = 0x800C_CCC5u32 as i32;

// ---------------------------------------------------------------------------
// Private COM table & checked guest I/O helpers
// ---------------------------------------------------------------------------

static LIVE_RAS: LazyLock<PrivateComTable<RasTransportState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_TRANSPORTS));

#[inline]
pub(super) fn overlaps(addr: usize, len: usize) -> bool {
    LIVE_RAS.overlaps_any(addr, len)
}

unsafe fn is_own_transport_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_RAS.contains(addr) || super::is_own_transport_object(obj) {
        return true;
    }
    if let Some(input) = RecordInput::new(addr, size_of::<usize>()) {
        let mut raw = [0u8; size_of::<usize>()];
        if input.copy(obj.cast::<u8>(), &mut raw) {
            let vt = usize::from_ne_bytes(raw) as *const usize;
            if vt == ras_vtable() {
                return true;
            }
        }
    }
    false
}

/// Generation-safe owned reference to an `IRASCallback` COM object.
///
/// Pins the object allocation, its vtable allocation, and its `AddRef` (slot 1)
/// and `Release` (slot 2) targets through [`MethodWatch`]. Rejects freed or
/// recycled memory, tampered vtables, unregistered host text, and guest x86-64
/// code on a non-executing ARM64 host.
struct RasCallbackRef {
    ptr: *mut c_void,
    watch: MethodWatch<2>,
}

unsafe impl Send for RasCallbackRef {}
unsafe impl Sync for RasCallbackRef {}

impl RasCallbackRef {
    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        if is_own_transport_object(ptr) || overlaps_own_com_header(ptr as usize, size_of::<usize>())
        {
            return Err(E_INVALIDARG);
        }
        let watch = MethodWatch::capture(ptr, [1, 2])?;
        let add_ref = watch.target(1)?;
        let _ = crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self { ptr, watch };
        // Re-validate after reentry so a callback that corrupted or freed its
        // own vtable during AddRef is rejected before ownership is published.
        let _ = guard.watch.target(1)?;
        let _ = guard.watch.target(2)?;
        Ok(guard)
    }
}

impl Drop for RasCallbackRef {
    fn drop(&mut self) {
        let p = self.ptr;
        self.ptr = null_mut();
        if !p.is_null() {
            unsafe {
                if let Ok(release) = self.watch.target(2) {
                    let _ = crate::call_guest8(release, p as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// RAS Transport state (`IRASTransport : IInternetTransport : IUnknown`)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RasInner {
    callback: Option<RasCallbackRef>,
}

struct RasTransportState {
    inner: Mutex<RasInner>,
    _module: ModuleLease,
}

impl RasTransportState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(RasInner::default()),
            _module: ModuleLease::new(),
        }
    }
}

impl Drop for RasTransportState {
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

// ---------------------------------------------------------------------------
// Vtable methods (retail `0x1800da608`, 18 COM slots: `0..=17`)
// ---------------------------------------------------------------------------

// Slot 0: IUnknown::QueryInterface (`0x1800ac7c0`)
unsafe extern "win64" fn ras_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    transport_interface(Some(this), riid, ppv)
}

// Slot 1: IUnknown::AddRef (`0x180051240`)
unsafe extern "win64" fn ras_add_ref(this: LPVOID) -> ULONG {
    LIVE_RAS.add_ref(this)
}

// Slot 2: IUnknown::Release (`0x1800ac960`)
unsafe extern "win64" fn ras_release(this: LPVOID) -> ULONG {
    let (refs, dropped) = LIVE_RAS.release(this);
    // Drop Arc<RasTransportState> outside table lock so callback Release can reenter safely.
    drop(dropped);
    refs
}

// Slot 3: IInternetTransport::GetServerInfo (`0x1800abe70`)
unsafe extern "win64" fn ras_get_server_info(this: LPVOID, p_inet_server: LPVOID) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if p_inet_server.is_null() {
        return E_INVALIDARG;
    }
    let addr = p_inet_server as usize;
    if overlaps_own_com_header(addr, INETSERVER_SIZE) {
        return E_POINTER;
    }
    let Some(output) = OutputBatch::capture([(addr, INETSERVER_SIZE)]) else {
        return E_POINTER;
    };
    let zeros = [0u8; INETSERVER_SIZE];
    if !output.publish([&zeros]) {
        return E_POINTER;
    }
    S_OK
}

// Slot 4: IInternetTransport::GetIXPType (`0x1800abda0`)
unsafe extern "win64" fn ras_get_ixp_type(this: LPVOID) -> u32 {
    if LIVE_RAS.pin(this).is_some() {
        IXP_RAS
    } else {
        u32::MAX
    }
}

// Slot 5: IInternetTransport::IsState (`0x1800ac670`)
unsafe extern "win64" fn ras_is_state(this: LPVOID, isstate: u32) -> HRESULT {
    let Some(state) = LIVE_RAS.pin(this) else {
        return E_INVALIDARG;
    };
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .callback
        .is_some();
    if !initialized {
        return IXP_E_NOT_INIT;
    }
    match isstate {
        IXP_IS_CONNECTED => S_FALSE,
        IXP_IS_BUSY | IXP_IS_READY | IXP_IS_AUTHENTICATED => IXP_E_NOT_CONNECTED,
        _ => S_FALSE,
    }
}

// Slot 6: IInternetTransport::InetServerFromAccount (`0x1800320a0`)
unsafe extern "win64" fn ras_inet_server_from_account(
    this: LPVOID,
    _p_account: LPVOID,
    _p_inet_server: LPVOID,
) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe fn connectoid_is_empty(
    input: &RecordInput,
    connectoid_addr: usize,
) -> Result<bool, HRESULT> {
    for offset in 0..CCHMAX_CONNECTOID {
        let byte_addr = connectoid_addr.checked_add(offset).ok_or(E_POINTER)?;
        let mut b = [0u8; 1];
        if !input.copy(byte_addr as *const u8, &mut b) {
            return Err(E_POINTER);
        }
        if b[0] == 0 {
            return Ok(true);
        }
        if !matches!(b[0], b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C) {
            return Ok(false);
        }
    }
    Ok(true)
}

// Slot 7: IInternetTransport::Connect (`0x1800ab560`)
unsafe extern "win64" fn ras_connect(
    this: LPVOID,
    p_inet_server: LPVOID,
    _f_authenticate: u8,
    _f_command_logging: u8,
) -> HRESULT {
    let Some(state) = LIVE_RAS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_inet_server.is_null() {
        return E_INVALIDARG;
    }
    let base = p_inet_server as usize;
    let Some(type_addr) = base.checked_add(INETSERVER_RASCONNTYPE_OFFSET) else {
        return E_POINTER;
    };
    let Some(type_input) = RecordInput::new(type_addr, size_of::<u32>()) else {
        return E_POINTER;
    };
    let mut raw_type = [0u8; 4];
    if !type_input.copy(type_addr as *const u8, &mut raw_type) {
        return E_POINTER;
    }
    if u32::from_le_bytes(raw_type) != RAS_CONNECT_RAS {
        return IXP_S_RAS_NOT_NEEDED;
    }
    let Some(connectoid_addr) = base.checked_add(INETSERVER_CONNECTOID_OFFSET) else {
        return E_POINTER;
    };
    match connectoid_is_empty(&type_input, connectoid_addr) {
        Ok(true) => return IXP_E_RAS_INVALID_CONNECTOID,
        Ok(false) => {}
        Err(hr) => return hr,
    }
    let initialized = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .callback
        .is_some();
    if !initialized {
        IXP_E_NOT_INIT
    } else {
        E_NOTIMPL
    }
}

// Slot 8: IInternetTransport::HandsOffCallback (`0x1800abef0`)
unsafe extern "win64" fn ras_hands_off_callback(this: LPVOID) -> HRESULT {
    let Some(state) = LIVE_RAS.pin(this) else {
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

// Slot 9: IInternetTransport::Disconnect (`0x1800ab870`)
unsafe extern "win64" fn ras_disconnect(this: LPVOID) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

// Slot 10: IInternetTransport::DropConnection (`0x1800ab910`)
unsafe extern "win64" fn ras_drop_connection(this: LPVOID) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

// Slot 11: IInternetTransport::GetStatus (`0x1800320a0`)
unsafe extern "win64" fn ras_get_status(this: LPVOID, _p_current_status: *mut u32) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

// Slot 12: IRASTransport::InitNew (`0x1800ac560`)
unsafe extern "win64" fn ras_init_new(this: LPVOID, p_callback: LPVOID) -> HRESULT {
    let Some(state) = LIVE_RAS.pin(this) else {
        return E_INVALIDARG;
    };
    let new_cb = match RasCallbackRef::retain(p_callback) {
        Ok(cb) => cb,
        Err(hr) => return hr,
    };
    // Re-verify `this` stayed the same live object across callback AddRef reentry.
    if !LIVE_RAS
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

// Slot 13: IRASTransport::GetCurrentConnectoid (`0x1800abce0`)
unsafe extern "win64" fn ras_get_current_connectoid(
    this: LPVOID,
    psz_connectoid: LPSTR,
    cch_max: ULONG,
) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if psz_connectoid.is_null() || (cch_max as usize) < CCHMAX_CONNECTOID {
        return E_INVALIDARG;
    }
    let addr = psz_connectoid as usize;
    let len = cch_max as usize;
    if overlaps_own_com_header(addr, len) || OutputBatch::capture([(addr, len)]).is_none() {
        return E_POINTER;
    }
    IXP_E_NOT_CONNECTED
}

// Slot 14: IRASTransport::GetRasErrorString (`0x1800abdb0`)
unsafe extern "win64" fn ras_get_ras_error_string(
    this: LPVOID,
    u_ras_error_value: UINT,
    psz_error_string: LPSTR,
    cch_max: ULONG,
    pdw_ras_result: *mut DWORD,
) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if pdw_ras_result.is_null()
        || u_ras_error_value == 0
        || psz_error_string.is_null()
        || cch_max <= 1
    {
        return E_INVALIDARG;
    }
    let str_addr = psz_error_string as usize;
    let str_cap = cch_max as usize;
    let res_addr = pdw_ras_result as usize;
    if overlaps_own_com_header(str_addr, str_cap)
        || overlaps_own_com_header(res_addr, size_of::<DWORD>())
    {
        return E_POINTER;
    }
    // Verify the full caller-claimed string buffer and result DWORD are writable
    // and disjoint before staging.
    let Some(text) = OutputBatch::capture([(str_addr, str_cap)]) else {
        return E_POINTER;
    };
    let Some(result) = OutputBatch::capture([(res_addr, size_of::<DWORD>())]) else {
        return E_POINTER;
    };
    if str_addr < res_addr + size_of::<DWORD>() && res_addr < str_addr + str_cap {
        return E_POINTER;
    }

    let stage_cap = cch_max.min(MAX_RAS_ERROR_STRING_BYTES as ULONG);
    let mut stage = [0u8; MAX_RAS_ERROR_STRING_BYTES];
    let ras_res = RasGetErrorStringA(u_ras_error_value, stage.as_mut_ptr(), stage_cap);

    if ras_res == 0 {
        let Some(nul) = stage[..stage_cap as usize].iter().position(|&b| b == 0) else {
            return IXP_E_RAS_ERROR;
        };
        let written = nul + 1;
        let Some(out) = text
            .subrange(0, written)
            .and_then(|s| OutputBatch::join([s, result]))
        else {
            return E_POINTER;
        };
        if !out.publish([&stage[..written], &ras_res.to_le_bytes()]) {
            return E_POINTER;
        }
        S_OK
    } else {
        if !result.publish([&ras_res.to_le_bytes()]) {
            return E_POINTER;
        }
        IXP_E_RAS_ERROR
    }
}

// Slot 15: inetcomm!FillConnectoidCombo (abc40) -> msoert2 26100.1150
// HrFillRasCombo (df50). No InitNew prerequisite. The result DWORD is only
// written on a RAS error, never on successful enumeration or an invalid HWND.
unsafe extern "win64" fn ras_fill_combo(
    this: LPVOID,
    hwnd: crate::types::HWND,
    update_only: u8,
    ras_error: *mut DWORD,
) -> HRESULT {
    use crate::misc::rasapi32::RasEnumEntriesW;
    use crate::types::E_OUTOFMEMORY;
    use crate::user32::{message, window, WNDPROC_HANDLE_DEFAULT_CTRL};
    const ENTRY: usize = 0x418; // RASENTRYNAMEW V2
    const MAX_ENTRIES: usize = 4096;
    let Some(_pin) = LIVE_RAS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(combo) = window::get(hwnd as usize) else {
        return E_INVALIDARG;
    };
    if combo.tid != crate::teb::thread_id()
        || !combo.class.system
        || !combo.class.name.eq_ignore_ascii_case("ComboBox")
    {
        return E_NOTIMPL;
    }
    // Hooks and parent notifications may destroy or subclass the window.
    // Don't send a subsequent message to a replacement or an owner-draw list.
    let live = || {
        window::get(hwnd as usize).is_some_and(|w| {
            Arc::ptr_eq(&w, &combo) && {
                let d = w.data();
                !d.destroying && d.wndproc == WNDPROC_HANDLE_DEFAULT_CTRL && d.style & 0x30 == 0
            }
        })
    };
    if !live() {
        return E_NOTIMPL;
    }
    let error_out = (!ras_error.is_null() && !overlaps_own_com_header(ras_error as usize, 4))
        .then(|| OutputBatch::capture([(ras_error as usize, 4)]))
        .flatten();
    if update_only == 0 {
        message::SendMessageA(hwnd, 0x14b, 0, 0); // CB_RESETCONTENT
        if !live() {
            return E_INVALIDARG;
        }
    }
    let mut bytes = ENTRY as DWORD;
    let mut count = 0;
    let mut entries = Vec::<u16>::new();
    for attempt in 0..2 {
        if bytes as usize > MAX_ENTRIES * ENTRY
            || entries
                .try_reserve_exact(bytes as usize / 2 - entries.len())
                .is_err()
        {
            return E_OUTOFMEMORY;
        }
        entries.resize(bytes as usize / 2, 0);
        entries
            .as_mut_ptr()
            .cast::<DWORD>()
            .write_unaligned(ENTRY as DWORD);
        count = 0;
        let rc = RasEnumEntriesW(
            std::ptr::null(),
            std::ptr::null(),
            entries.as_mut_ptr().cast(),
            &mut bytes,
            &mut count,
        );
        if rc == 0 {
            break;
        }
        if rc == 603 && attempt == 0 && bytes as usize > ENTRY {
            continue;
        }
        if !ras_error.is_null() && !error_out.is_some_and(|out| out.publish([&rc.to_le_bytes()])) {
            return E_POINTER;
        }
        return IXP_E_RAS_ERROR;
    }
    for entry in entries.chunks_exact(ENTRY / 2).take(count as usize) {
        let name = &entry[2..259];
        let Some(end) = name.iter().position(|&c| c == 0) else {
            return E_INVALIDARG;
        };
        let Some(text) = crate::heap::ProcessView::wide(&name[..end]) else {
            return E_OUTOFMEMORY;
        };
        let ptr = text.as_ptr() as isize;
        if update_only != 0 {
            let found = message::SendMessageW(hwnd, 0x158, 0, ptr) as i32; // CB_FINDSTRINGEXACT
            if !live() {
                return E_INVALIDARG;
            }
            if found >= 0 {
                continue;
            }
        }
        let added = message::SendMessageW(hwnd, 0x143, 0, ptr) as i32; // CB_ADDSTRING
        if !live() {
            return E_INVALIDARG;
        }
        if update_only != 0 {
            message::SendMessageA(hwnd, 0x14e, added as usize, 0); // CB_SETCURSEL
            if !live() {
                return E_INVALIDARG;
            }
        }
    }
    S_OK
}

// Slots 16..=17: unsupported phonebook editing.
unsafe extern "win64" fn ras_unsupported(this: LPVOID) -> HRESULT {
    if LIVE_RAS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

fn ras_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let unsupported = ras_unsupported as *const () as usize;
        [
            ras_qi as *const () as usize,                       // 0  QueryInterface
            ras_add_ref as *const () as usize,                  // 1  AddRef
            ras_release as *const () as usize,                  // 2  Release
            ras_get_server_info as *const () as usize,          // 3  GetServerInfo
            ras_get_ixp_type as *const () as usize,             // 4  GetIXPType
            ras_is_state as *const () as usize,                 // 5  IsState
            ras_inet_server_from_account as *const () as usize, // 6  InetServerFromAccount
            ras_connect as *const () as usize,                  // 7  Connect
            ras_hands_off_callback as *const () as usize,       // 8  HandsOffCallback
            ras_disconnect as *const () as usize,               // 9  Disconnect
            ras_drop_connection as *const () as usize,          // 10 DropConnection
            ras_get_status as *const () as usize,               // 11 GetStatus
            ras_init_new as *const () as usize,                 // 12 InitNew
            ras_get_current_connectoid as *const () as usize,   // 13 GetCurrentConnectoid
            ras_get_ras_error_string as *const () as usize,     // 14 GetRasErrorString
            ras_fill_combo as *const () as usize,               // 15 FillRasCombo
            unsupported,                                        // 16 EditPhonebookEntry
            unsupported,                                        // 17 CreatePhonebookEntry
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported factory entrypoint & class-factory constructor
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI CreateRASTransport(IRASTransport **ppTransport)`
/// (retail `inetcomm.dll` ordinal #8, RVA `0x28250`).
pub unsafe extern "win64" fn CreateRASTransport(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    create(&IID_IRAS_TRANSPORT, out)
}

/// Non-aggregating class-factory helper for `CLSID_IRASTransport`
/// (`fd853ce9-7f86-11d0-8252-00c04fd85ab4`).
pub(in crate::misc::inetcomm) unsafe fn create(
    iid: *const crate::com::Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    transport_interface(None, iid, out)
}

unsafe fn transport_interface(
    existing: Option<LPVOID>,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let out_addr = out as usize;
    if overlaps_own_com_header(out_addr, size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    let Some(output) = OutputBatch::capture([(out_addr, size_of::<*mut c_void>())]) else {
        return E_POINTER;
    };
    // Snapshot `iid` before zeroing `*out` in case `iid` and `out` alias.
    let parsed_iid = if iid.is_null() {
        None
    } else {
        RecordInput::new(iid as usize, size_of::<Guid>()).and_then(|input| {
            let mut raw = [0u8; size_of::<Guid>()];
            input
                .copy(iid.cast::<u8>(), &mut raw)
                .then(|| Guid::from_bytes(raw))
        })
    };
    if !output.publish_field(0, &0usize.to_le_bytes()) {
        return E_POINTER;
    }
    let Some(requested) = parsed_iid else {
        return E_POINTER;
    };
    if requested != IID_IUnknown && !RAS_SUPPORTED_IIDS.contains(&requested) {
        return E_NOINTERFACE;
    }
    let (ptr, state) = if let Some(this) = existing {
        let Some(state) = LIVE_RAS.pin(this) else {
            return E_INVALIDARG;
        };
        if LIVE_RAS.add_ref_pinned(this, &state) == 0 {
            return E_INVALIDARG;
        }
        (this, state)
    } else {
        let state = Arc::new(RasTransportState::new());
        match LIVE_RAS.alloc(ras_vtable(), state.clone()) {
            Ok(ptr) => (ptr, state),
            Err(hr) => return hr,
        }
    };
    if !output.publish([&(ptr as usize).to_le_bytes()]) {
        LIVE_RAS.release_pinned(ptr, &state);
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Native unit tests (must stay at end of file for `win32-rt/build.rs`)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_qi, com_call_release, com_release, ComObj};
    use crate::kernel32::guest;
    use crate::kernel32::memory::{
        ResetWriteWatch, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE,
        MEM_RESERVE, MEM_WRITE_WATCH, PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::types::{err, TRUE};
    use std::ptr;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct RasTestCbState {
        add_refs: AtomicU32,
        releases: AtomicU32,
        reenter_hands_off: Mutex<Option<LPVOID>>,
        reenter_release_obj: Mutex<Option<LPVOID>>,
        tamper_vtbl_on_addref: AtomicU32,
    }

    type RasTestCbObj = ComObj<RasTestCbState>;

    unsafe extern "win64" fn test_cb_qi(
        this: *mut RasTestCbObj,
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

    unsafe extern "win64" fn test_cb_add_ref(this: *mut RasTestCbObj) -> ULONG {
        let st = RasTestCbObj::inner(this);
        st.add_refs.fetch_add(1, Ordering::SeqCst);
        let ho = st
            .reenter_hands_off
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(transport) = ho {
            let _ = ras_hands_off_callback(transport);
        }
        let kill = st
            .reenter_release_obj
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(transport) = kill {
            let _ = com_call_release(transport);
        }
        if st.tamper_vtbl_on_addref.swap(0, Ordering::SeqCst) != 0 {
            this.cast::<usize>().write_unaligned(0x1000);
        }
        com_add_ref(this)
    }

    unsafe extern "win64" fn test_cb_release(this: *mut RasTestCbObj) -> ULONG {
        RasTestCbObj::inner(this)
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

    fn make_test_cb() -> *mut RasTestCbObj {
        ComObj::new(
            test_cb_vtable(),
            RasTestCbState {
                add_refs: AtomicU32::new(0),
                releases: AtomicU32::new(0),
                reenter_hands_off: Mutex::new(None),
                reenter_release_obj: Mutex::new(None),
                tamper_vtbl_on_addref: AtomicU32::new(0),
            },
        )
    }

    static HEAP_CB_ADDREFS: AtomicU32 = AtomicU32::new(0);
    static HEAP_CB_RELEASES: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn heap_cb_qi(
        _this: LPVOID,
        _riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn heap_cb_add_ref(_this: LPVOID) -> ULONG {
        HEAP_CB_ADDREFS.fetch_add(1, Ordering::SeqCst) + 1
    }

    unsafe extern "win64" fn heap_cb_release(_this: LPVOID) -> ULONG {
        HEAP_CB_RELEASES.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn heap_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                heap_cb_qi as *const () as usize,
                heap_cb_add_ref as *const () as usize,
                heap_cb_release as *const () as usize,
            ]
        })
    }

    #[test]
    fn ras_factory_qi_and_disconnected_lifecycle() {
        unsafe {
            assert_eq!(CreateRASTransport(null_mut()), E_INVALIDARG);
            assert_eq!(CreateRASTransport(0x1000 as *mut LPVOID), E_POINTER);

            // Class-factory `create(iid, out)` checks, including aliased iid == out.
            assert_eq!(create(&IID_IRAS_TRANSPORT, null_mut()), E_POINTER);
            let mut bad_out: LPVOID = 0x1234 as LPVOID;
            assert_eq!(
                create(&super::super::IID_IIMAP_TRANSPORT, &mut bad_out),
                E_NOINTERFACE
            );
            assert!(bad_out.is_null());
            let mut alias_iid = IID_IRAS_TRANSPORT;
            let raw_alias = ptr::addr_of_mut!(alias_iid);
            assert_eq!(
                create(raw_alias.cast_const(), raw_alias.cast::<LPVOID>()),
                S_OK
            );
            let from_create = raw_alias.cast::<LPVOID>().read_unaligned();
            assert!(!from_create.is_null());
            assert_eq!(com_call_release(from_create), 0);

            let leases_before = super::super::TRANSPORTS.load(Ordering::Acquire);
            let mut obj: LPVOID = null_mut();
            assert_eq!(CreateRASTransport(&mut obj), S_OK);
            assert!(!obj.is_null());
            assert!(super::super::in_use());
            assert_eq!(
                super::super::TRANSPORTS.load(Ordering::Acquire),
                leases_before + 1
            );

            // QI supports IUnknown, IInternetTransport, IRASTransport; rejects others.
            for iid in [IID_IUnknown, IID_IINTERNET_TRANSPORT, IID_IRAS_TRANSPORT] {
                let mut iface: LPVOID = null_mut();
                assert_eq!(com_call_qi(obj, &iid, &mut iface), S_OK);
                assert_eq!(iface, obj);
                assert!(com_call_release(iface) >= 1);
            }
            for bad_iid in [
                super::super::IID_IIMAP_TRANSPORT,
                super::super::IID_INNTP_TRANSPORT,
                Guid::ZERO,
            ] {
                let mut iface: LPVOID = 0x5678 as LPVOID;
                assert_eq!(com_call_qi(obj, &bad_iid, &mut iface), E_NOINTERFACE);
                assert!(iface.is_null());
            }

            // Slot 4: GetIXPType == IXP_RAS (4).
            assert_eq!(ras_get_ixp_type(obj), IXP_RAS);

            // Slot 3: GetServerInfo zeroes 0x518 bytes (unaligned +1).
            assert_eq!(ras_get_server_info(obj, null_mut()), E_INVALIDARG);
            assert_eq!(ras_get_server_info(obj, 0x1000 as LPVOID), E_POINTER);
            let mut srv = [0xA5u8; INETSERVER_SIZE + 3];
            assert_eq!(
                ras_get_server_info(obj, srv.as_mut_ptr().add(1).cast()),
                S_OK
            );
            assert!(srv[1..1 + INETSERVER_SIZE].iter().all(|&b| b == 0));

            // Slot 5: IsState before InitNew -> IXP_E_NOT_INIT (0x800ccc0c) for all inputs.
            for state_q in [
                IXP_IS_CONNECTED,
                IXP_IS_BUSY,
                IXP_IS_READY,
                IXP_IS_AUTHENTICATED,
                99,
            ] {
                assert_eq!(ras_is_state(obj, state_q), IXP_E_NOT_INIT);
            }

            // Slots 6, 8, 9, 10, 11, 13, 15..=17 before InitNew.
            assert_eq!(
                ras_inet_server_from_account(obj, null_mut(), null_mut()),
                E_NOTIMPL
            );
            assert_eq!(ras_hands_off_callback(obj), S_FALSE);
            assert_eq!(ras_disconnect(obj), S_OK);
            assert_eq!(ras_drop_connection(obj), S_OK);
            let mut status_sentinel: u32 = 0xDEAD_BEEF;
            assert_eq!(ras_get_status(obj, &mut status_sentinel), E_NOTIMPL);
            assert_eq!(status_sentinel, 0xDEAD_BEEF);

            let mut conn_buf = [0x5Au8; CCHMAX_CONNECTOID];
            assert_eq!(
                ras_get_current_connectoid(obj, null_mut(), 256),
                E_INVALIDARG
            );
            assert_eq!(
                ras_get_current_connectoid(obj, conn_buf.as_mut_ptr(), 255),
                E_INVALIDARG
            );
            assert_eq!(
                ras_get_current_connectoid(obj, 0x1000 as LPSTR, 256),
                E_POINTER
            );
            assert_eq!(
                ras_get_current_connectoid(obj, conn_buf.as_mut_ptr(), 256),
                IXP_E_NOT_CONNECTED
            );
            assert!(conn_buf.iter().all(|&b| b == 0x5A));
            assert_eq!(ras_unsupported(obj), E_NOTIMPL);

            // InitNew -> IsState transitions -> HandsOffCallback resets to IXP_E_NOT_INIT.
            let cb = make_test_cb();
            assert_eq!(ras_init_new(obj, cb.cast()), S_OK);
            assert_eq!(RasTestCbObj::inner(cb).add_refs.load(Ordering::SeqCst), 1);
            assert_eq!(ras_is_state(obj, IXP_IS_CONNECTED), S_FALSE);
            assert_eq!(ras_is_state(obj, IXP_IS_BUSY), IXP_E_NOT_CONNECTED);
            assert_eq!(ras_is_state(obj, IXP_IS_READY), IXP_E_NOT_CONNECTED);
            assert_eq!(ras_is_state(obj, IXP_IS_AUTHENTICATED), IXP_E_NOT_CONNECTED);
            assert_eq!(ras_is_state(obj, 42), S_FALSE);
            assert_eq!(ras_disconnect(obj), S_OK);
            assert_eq!(ras_drop_connection(obj), S_OK);

            assert_eq!(ras_hands_off_callback(obj), S_OK);
            assert_eq!(RasTestCbObj::inner(cb).releases.load(Ordering::SeqCst), 1);
            assert_eq!(ras_hands_off_callback(obj), S_FALSE);
            assert_eq!(ras_is_state(obj, IXP_IS_CONNECTED), IXP_E_NOT_INIT);

            assert_eq!(com_call_release(obj), 0);
            assert_eq!(com_call_release(cb.cast()), 0);
            assert_eq!(
                super::super::TRANSPORTS.load(Ordering::Acquire),
                leases_before
            );
        }
    }

    #[test]
    fn ras_connect_reads_only_rasconntype_and_connectoid() {
        unsafe {
            let mut obj: LPVOID = null_mut();
            assert_eq!(CreateRASTransport(&mut obj), S_OK);
            assert_eq!(ras_connect(obj, null_mut(), 0, 0), E_INVALIDARG);

            // Guard-page isolation: page 0 is PAGE_NOACCESS, page 1 is PAGE_READWRITE.
            const STRIDE: usize = 0x4000;
            let mem = VirtualAlloc(
                null_mut(),
                STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!mem.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(mem.cast(), STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            // Layout A: +0x000..+0x500 is PAGE_NOACCESS, ONLY +0x500 is readable.
            let srv_type_only = mem.add(STRIDE - INETSERVER_RASCONNTYPE_OFFSET);
            let rw_page = mem.add(STRIDE);
            rw_page.cast::<u32>().write_unaligned(0); // RAS_CONNECT_LAN
            assert_eq!(
                ras_connect(obj, srv_type_only.cast(), 1, 0),
                IXP_S_RAS_NOT_NEEDED
            );
            rw_page.cast::<u32>().write_unaligned(1); // RAS_CONNECT_MANUAL
            assert_eq!(
                ras_connect(obj, srv_type_only.cast(), 1, 0),
                IXP_S_RAS_NOT_NEEDED
            );
            rw_page.cast::<u32>().write_unaligned(RAS_CONNECT_RAS);
            // Connectoid at +0x400 lies in PAGE_NOACCESS -> E_POINTER.
            assert_eq!(ras_connect(obj, srv_type_only.cast(), 1, 0), E_POINTER);

            // Layout B: secrets (+0x000..+0x400) are PAGE_NOACCESS, +0x400..+0x518 readable.
            let srv_no_secrets = mem.add(STRIDE - INETSERVER_CONNECTOID_OFFSET);
            let conn_ptr = rw_page;
            let type_ptr = rw_page
                .add(INETSERVER_RASCONNTYPE_OFFSET - INETSERVER_CONNECTOID_OFFSET)
                .cast::<u32>();
            type_ptr.write_unaligned(RAS_CONNECT_RAS);

            // Empty and whitespace-only connectoids -> IXP_E_RAS_INVALID_CONNECTOID.
            conn_ptr.write_unaligned(0);
            assert_eq!(
                ras_connect(obj, srv_no_secrets.cast(), 0, 0),
                IXP_E_RAS_INVALID_CONNECTOID
            );
            ptr::copy_nonoverlapping(b"  \t\r\n\0".as_ptr(), conn_ptr, 6);
            assert_eq!(
                ras_connect(obj, srv_no_secrets.cast(), 0, 0),
                IXP_E_RAS_INVALID_CONNECTOID
            );

            // Non-empty connectoid: uninitialized -> IXP_E_NOT_INIT, initialized -> E_NOTIMPL.
            ptr::copy_nonoverlapping(b"OfficeRAS\0".as_ptr(), conn_ptr, 10);
            assert_eq!(
                ras_connect(obj, srv_no_secrets.cast(), 0, 0),
                IXP_E_NOT_INIT
            );

            let cb = make_test_cb();
            assert_eq!(ras_init_new(obj, cb.cast()), S_OK);
            assert_eq!(ras_connect(obj, srv_no_secrets.cast(), 0, 0), E_NOTIMPL);

            assert_ne!(VirtualFree(mem.cast(), 0, MEM_RELEASE), 0);
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(com_call_release(cb.cast()), 0);
        }
    }

    #[test]
    fn ras_get_ras_error_string_checked_io() {
        unsafe {
            let mut obj: LPVOID = null_mut();
            assert_eq!(CreateRASTransport(&mut obj), S_OK);

            let mut buf = [0xCCu8; 128];
            let mut ras_res: DWORD = 0xDEAD_BEEF;

            // Invalid arguments (retail `0x1800abdb0` rejects 0 error, null ptrs, cchMax <= 1).
            assert_eq!(
                ras_get_ras_error_string(obj, 0, buf.as_mut_ptr(), 128, &mut ras_res),
                E_INVALIDARG
            );
            assert_eq!(
                ras_get_ras_error_string(obj, 623, null_mut(), 128, &mut ras_res),
                E_INVALIDARG
            );
            assert_eq!(
                ras_get_ras_error_string(obj, 623, buf.as_mut_ptr(), 1, &mut ras_res),
                E_INVALIDARG
            );
            assert_eq!(
                ras_get_ras_error_string(obj, 623, buf.as_mut_ptr(), 128, null_mut()),
                E_INVALIDARG
            );

            // Overlapping string/result and own COM header rejected with E_POINTER.
            assert_eq!(
                ras_get_ras_error_string(
                    obj,
                    623,
                    buf.as_mut_ptr(),
                    128,
                    buf.as_mut_ptr().add(16).cast(),
                ),
                E_POINTER
            );
            assert_eq!(
                ras_get_ras_error_string(obj, 623, obj.cast(), 8, &mut ras_res),
                E_POINTER
            );
            assert_eq!(
                ras_get_ras_error_string(obj, 623, buf.as_mut_ptr(), 128, obj.cast()),
                E_POINTER
            );
            assert_eq!(ras_res, 0xDEAD_BEEF);

            // Genuine rasapi32 error string into a write-watch page + unaligned result DWORD.
            let ww = VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!ww.is_null());
            guest::write(ww, &[0xEE; 256]).unwrap();
            assert_eq!(ResetWriteWatch(ww.cast(), 0x4000), 0);

            let mut res_bytes = [0xAAu8; 7];
            let unaligned_res = res_bytes.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(
                ras_get_ras_error_string(obj, 623, ww, 128, unaligned_res),
                S_OK
            );
            assert_eq!(unaligned_res.read_unaligned(), err::ERROR_SUCCESS);

            let mut expected = [0u8; 128];
            assert_eq!(RasGetErrorStringA(623, expected.as_mut_ptr(), 128), 0);
            let exp_len = expected.iter().position(|&b| b == 0).unwrap() + 1;
            let got = std::slice::from_raw_parts(ww, exp_len);
            assert_eq!(got, &expected[..exp_len]);
            // Bytes beyond the NUL terminator remain untouched.
            assert_eq!(*ww.add(exp_len), 0xEE);

            // Insufficient buffer -> IXP_E_RAS_ERROR + ERROR_INSUFFICIENT_BUFFER, string untouched.
            buf.fill(0x77);
            assert_eq!(
                ras_get_ras_error_string(obj, 623, buf.as_mut_ptr(), 10, &mut ras_res),
                IXP_E_RAS_ERROR
            );
            assert_eq!(ras_res, err::ERROR_INSUFFICIENT_BUFFER);
            assert!(buf.iter().all(|&b| b == 0x77));

            // Unknown RAS error -> IXP_E_RAS_ERROR + ERROR_INVALID_PARAMETER.
            assert_eq!(
                ras_get_ras_error_string(obj, 99_999, buf.as_mut_ptr(), 128, &mut ras_res),
                IXP_E_RAS_ERROR
            );
            assert_eq!(ras_res, err::ERROR_INVALID_PARAMETER);

            assert_ne!(VirtualFree(ww.cast(), 0, MEM_RELEASE), 0);
            assert_eq!(com_call_release(obj), 0);
        }
    }

    #[test]
    fn ras_callback_ownership_reentrancy_and_non_executing_host() {
        unsafe {
            let mut obj: LPVOID = null_mut();
            assert_eq!(CreateRASTransport(&mut obj), S_OK);

            // Null, self, and bogus vtable callbacks rejected.
            assert_eq!(ras_init_new(obj, null_mut()), E_INVALIDARG);
            assert_eq!(ras_init_new(obj, obj), E_INVALIDARG);
            let mut bogus_vtbl = [0x1000usize; 3];
            let mut bogus_cb = bogus_vtbl.as_mut_ptr() as usize;
            assert_eq!(
                ras_init_new(obj, ptr::addr_of_mut!(bogus_cb).cast()),
                E_POINTER
            );

            // Non-executing host rejects guest executable VM code when no dispatcher is installed.
            #[cfg(not(target_arch = "x86_64"))]
            if !crate::has_guest_dispatcher() {
                use crate::kernel32::memory::PAGE_EXECUTE_READ;
                let code_page = VirtualAlloc(
                    null_mut(),
                    0x4000,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READ,
                );
                assert!(!code_page.is_null());
                let mut guest_vtbl = [code_page as usize; 3];
                let mut guest_cb = guest_vtbl.as_mut_ptr() as usize;
                assert_eq!(
                    ras_init_new(obj, ptr::addr_of_mut!(guest_cb).cast()),
                    E_POINTER
                );
                assert_ne!(VirtualFree(code_page, 0, MEM_RELEASE), 0);
            }

            // Self-replace (AddRef before Release) & reentrant HandsOffCallback during AddRef.
            let cb1 = make_test_cb();
            let cb2 = make_test_cb();
            assert_eq!(ras_init_new(obj, cb1.cast()), S_OK);
            assert_eq!(ras_init_new(obj, cb1.cast()), S_OK);
            assert_eq!(RasTestCbObj::inner(cb1).add_refs.load(Ordering::SeqCst), 2);
            assert_eq!(RasTestCbObj::inner(cb1).releases.load(Ordering::SeqCst), 1);

            *RasTestCbObj::inner(cb2).reenter_hands_off.lock().unwrap() = Some(obj);
            assert_eq!(ras_init_new(obj, cb2.cast()), S_OK);
            assert_eq!(RasTestCbObj::inner(cb1).releases.load(Ordering::SeqCst), 2);
            assert_eq!(RasTestCbObj::inner(cb2).add_refs.load(Ordering::SeqCst), 1);
            assert_eq!(ras_hands_off_callback(obj), S_OK);
            assert_eq!(RasTestCbObj::inner(cb2).releases.load(Ordering::SeqCst), 1);
            assert_eq!(ras_hands_off_callback(obj), S_FALSE);

            // Mid-AddRef vtable corruption caught on post-reentry validation.
            let bad_cb = make_test_cb();
            let saved_cb_vtbl = bad_cb.cast::<usize>().read_unaligned();
            RasTestCbObj::inner(bad_cb)
                .tamper_vtbl_on_addref
                .store(1, Ordering::SeqCst);
            assert_eq!(ras_init_new(obj, bad_cb.cast()), E_POINTER);
            bad_cb.cast::<usize>().write_unaligned(saved_cb_vtbl);
            assert_eq!(com_call_release(bad_cb.cast()), 1);
            assert_eq!(com_call_release(bad_cb.cast()), 0);

            // Generation-safe retirement: freeing a heap callback before HandsOffCallback
            // prevents Release from invoking the retired allocation.
            let add_before = HEAP_CB_ADDREFS.load(Ordering::SeqCst);
            let rel_before = HEAP_CB_RELEASES.load(Ordering::SeqCst);
            let heap_cb = crate::heap::alloc(size_of::<usize>(), true);
            assert!(!heap_cb.is_null());
            heap_cb
                .cast::<*const usize>()
                .write_unaligned(heap_cb_vtable());
            assert_eq!(ras_init_new(obj, heap_cb), S_OK);
            assert_eq!(HEAP_CB_ADDREFS.load(Ordering::SeqCst), add_before + 1);
            assert!(crate::heap::free(heap_cb));
            assert_eq!(ras_hands_off_callback(obj), S_OK);
            assert_eq!(HEAP_CB_RELEASES.load(Ordering::SeqCst), rel_before);

            // Own COM header tamper invalidates calls safely.
            let saved_vtbl = obj.cast::<usize>().read_unaligned();
            obj.cast::<usize>().write_unaligned(0xDEAD_BEEF);
            assert_eq!(ras_get_ixp_type(obj), u32::MAX);
            assert_eq!(ras_is_state(obj, IXP_IS_CONNECTED), E_INVALIDARG);
            assert_eq!(ras_add_ref(obj), 0);
            obj.cast::<usize>().write_unaligned(saved_vtbl);

            // Reentrant final Release of `obj` during callback AddRef drops new_cb cleanly.
            let cb_kill = make_test_cb();
            *RasTestCbObj::inner(cb_kill)
                .reenter_release_obj
                .lock()
                .unwrap() = Some(obj);
            assert_eq!(ras_init_new(obj, cb_kill.cast()), E_INVALIDARG);
            assert_eq!(
                RasTestCbObj::inner(cb_kill).add_refs.load(Ordering::SeqCst),
                1
            );
            assert_eq!(
                RasTestCbObj::inner(cb_kill).releases.load(Ordering::SeqCst),
                1
            );

            assert_eq!(com_call_release(cb1.cast()), 0);
            assert_eq!(com_call_release(cb2.cast()), 0);
            assert_eq!(com_call_release(cb_kill.cast()), 0);
        }
    }
}
