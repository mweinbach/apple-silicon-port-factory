//! Verified retail Windows x64 `shdocvw.dll` ordinal-only (`-noname`) browser
//! automation, IE DDE server lifecycle, and `CShellUIHelper` exports:
//! - `#152` `CShellUIHelper_CreateInstance2`
//! - `#194` `IECleanUpAutomationObject`
//! - `#195` `IEOnFirstBrowserCreation`
//! - `#196` `IEDDE_WindowDestroyed`
//! - `#197` `IEDDE_NewWindow`
//!
//! # Retail PE/PDB verification
//! Verified via read-only static disassembly (`llvm-objdump -p -d --no-show-raw-insn`)
//! and CodeView RSDS `S_PUB32` symbol matching against retail Windows 10 x64
//! `ieframe.dll` (`SHA-256 0072bca088382edc764d9babdca6baaeb9ca4a31abfbb745ed5b740cd2f0377c`,
//! ImageBase `0x180000000`, `ieframe.pdb` SHA-256
//! `2c097790b96d7ae5f290670707aed01830559f8d38e07df32d272353a81e7e41`) and
//! `shdocvw.dll` (`SHA-256 2ff99695792793e0c7967a3d2a3de3ba650e7e6b17f12beacb90e918b04535a6`,
//! `shdocvw.pdb` SHA-256
//! `47fdd16858aee60870810e0c838c00c2b4932b2fdde104b1040d33613e1830bf`):
//!
//! - `#195` `IEOnFirstBrowserCreation` (Wine 12 `shdocvw.spec`:
//!   `195 stub -noname IEOnFirstBrowserCreation`; retired to `SHUNIMPL.#302` in
//!   Win10 `shdocvw.dll`; implemented in `ieframe.dll` at RVA `0x082bc4`):
//!   - Signature: `void WINAPI IEOnFirstBrowserCreation(IUnknown *punk)`
//!   - Calls `IEInitializeClassFactoryObject(punk)` (`0x082f48`), registering
//!     `CIEFrameClassFactory` (`IClassFactory`, QITAB `0x5911f0`) for
//!     `CLSID_InternetExplorer` (`{0002DF01-0000-0000-C000-000000000046}`) and
//!     `CLSID_InternetExplorerMedium` (`{D5E8041D-920F-45E9-B8FB-B1DEB82C6E5E}`)
//!     via `CoRegisterClassObject(..., CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE)`.
//!     `CreateInstance` (`0x191710` -> `CreateInstanceInIESession` `0x1917b8`)
//!     performs a one-shot same-thread `QueryInterface` handoff of the retained
//!     `m_punk` and releases/nulls it; without a retained object it returns
//!     `E_FAIL` (no out-of-process `iexplore.exe` launcher exists).
//!   - Calls `IEDDE_AutomationStarted()` (`0x082bf8`, cold `0x12c0da`), marking
//!     automation started and posting `WM_USER + 0x30B` (`0x070B`) if a delayed
//!     DDE execute was queued before first browser creation.
//! - `#194` `IECleanUpAutomationObject` (Wine 12 `shdocvw.spec`:
//!   `194 stub -noname IECleanUpAutomationObject`; retired to `SHUNIMPL.#229`
//!   in Win10 `shdocvw.dll`; implemented in `ieframe.dll` at RVA `0x19f074`):
//!   - Signature: `void WINAPI IECleanUpAutomationObject(void)`
//!   - Releases and nulls any retained `m_punk` on the active automation class
//!     factories and revokes their `CoRegisterClassObject` registrations cleanly.
//! - `#197` `IEDDE_NewWindow` (Wine 12 `shdocvw.spec`:
//!   `197 stub -noname IEDDE_NewWindow`; retired to `SHUNIMPL.#197` in Win10
//!   `shdocvw.dll`; implemented in `ieframe.dll` at RVA `0x0c0c60` ->
//!   `CIEDDE::_NewWindow` `0x0c0cb0` + `_CreateDdeThreadInfo` `0x0c0ea0`):
//!   - Signature: `BOOL WINAPI IEDDE_NewWindow(HWND hwnd)`
//!   - Rejects invalid or duplicate HWNDs (`FALSE`). Initializes a per-thread
//!     DDEML server (`0x0018_4000` flags: `CBF_FAIL_ADVISES | CBF_SKIP_REGISTRATIONS |
//!     CBF_SKIP_UNREGISTRATIONS`), creates `"Return"` and `"IEXPLORE"` Unicode
//!     string handles, registers `"IEXPLORE"` via `DdeNameService(..., DNS_REGISTER)`,
//!     assigns monotonic `dwWindowID` (initial `1`, `0x665c64`), and serves
//!     `WWW_ListWindows`, `WWW_GetWindowInfo`, `WWW_Activate`, `WWW_OpenURL`,
//!     `WWW_OpenURLNewWindow`, and `WWW_Exit` against live guest browser HWNDs
//!     (`WM_USER + 0x305` = `0x0705` and `CDDEAuto_Navigate`).
//! - `#196` `IEDDE_WindowDestroyed` (Wine 12 `shdocvw.spec`:
//!   `196 stub -noname IEDDE_WindowDestroyed`; retired to `SHUNIMPL.#196` in
//!   Win10 `shdocvw.dll`; implemented in `ieframe.dll` at RVA `0x215568` ->
//!   `CIEDDE::_WindowDestroyed` `0x21541c` + `_DestroyDdeThreadInfo` `0x215098`):
//!   - Signature: `BOOL WINAPI IEDDE_WindowDestroyed(HWND hwnd)`
//!   - Removes `hwnd` from `CIEDDE`. When it was the last window on the owning
//!     thread, unregisters `"IEXPLORE"` (`DNS_UNREGISTER`), frees string handles,
//!     and calls `DdeUninitialize` outside locks (deferring `DdeUninitialize`
//!     cleanly if invoked re-entrantly from inside a DDEML callback or from
//!     another thread).
//! - `#152` `CShellUIHelper_CreateInstance2` (Wine 12 `shdocvw.spec`:
//!   `152 stub -noname CShellUIHelper_CreateInstance2`; retired to `SHUNIMPL.#195`
//!   in Win10 `shdocvw.dll`; exported at `ieframe.#152`, RVA `0x16fbf0`):
//!   - Exact Win64 signature (`ppv` first, `riid` second):
//!     `HRESULT WINAPI CShellUIHelper_CreateInstance2(void **ppv, REFIID riid, IUnknown *pSite, IDispatch *pExternalDisp)`
//!   - Creates a hardened 4-interface COM `CShellUIHelper` backed by
//!     `PrivateComTable<ShellUiHelperState, 4>` with exact tear-off offsets:
//!     `+0x00` (`IUnknown`, `IDispatch`, `IShellUIHelper`, complete 20-slot vtable),
//!     `+0x08` (`IObjectWithSite`, 5-slot vtable),
//!     `+0x10` (`IObjectSafety`, 5-slot vtable), and
//!     `+0x18` (`IDispatchEx`, 15-slot vtable).
//!     `IShellUIHelper2..9` are intentionally withheld (`E_NOINTERFACE`) because
//!     vtable slots beyond slot 19 are not implemented.
//!   - Connects/disconnects `DIID_DWebBrowserEvents2` via `SetSite` (`0x16d000`,
//!     `0x16d640`), enforces retail `IObjectSafety` (`0x16bdf0`, `0x16cf00`) on
//!     `IID_IDispatch`, forwards external `IDispatch`/`IDispatchEx` DISPIDs with
//!     the retail `+0x68` offset (`0x16bd40`, `0x16bb50`, `0x16c2f0`, `0x16c410`),
//!     supports `"msIsMetaReferrerAvailable"` (`0x53`), and delegates
//!     `NavigateAndFind` (`0x16cc40`) through `IServiceProvider` ->
//!     `IWebBrowser2::Navigate`.
//!
//! # Hardening, scope, and limits
//! - Both `CIEFrameClassFactory` (`PrivateComTable<IeFrameClassFactoryState, 1>`)
//!   and `CShellUIHelper` (`PrivateComTable<ShellUiHelperState, 4>`) publish
//!   only vtable pointer headers to guest memory; all Rust state remains private.
//! - Copied headers, tampered headers, wrong tear-off offsets, stale handles,
//!   and output pointers overlapping live private COM headers are rejected.
//! - Objects are pinned via `Arc` during callbacks, guest COM references are
//!   released strictly outside internal locks, guest inputs are staged before
//!   callbacks, and guest outputs are revalidated after callbacks.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use super::{ie107, lock_module, unlock_module};
use crate::com::private::PrivateComTable;
use crate::com::{
    guid, register_vtable_once, Guid, IID_IClassFactory, IID_IConnectionPointContainer,
    IID_IDispatch, IID_IUnknown,
};
use crate::kernel32::guest::{
    read as guest_read, wide as guest_wide, writable as guest_writable, write as guest_write,
};
use crate::kernel32::process::GetCurrentProcessId;
use crate::kernel32::string::{wide_to_mb, GetSystemDefaultLCID};
use crate::kernel32::threads::{CloseHandle, CreateEventW, GetCurrentThreadId, SetEvent};
use crate::misc::combase::interface::method;
use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
use crate::misc::oleaut32::{SysAllocString, SysFreeString};
use crate::misc::shlwapi::ConnectToConnectionPoint;
use crate::strings::to_wide_z;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT,
    HWND, LPVOID, S_FALSE, S_OK, TRUE,
};
use crate::user32::dde;
use crate::user32::input::{GetForegroundWindow, SetForegroundWindow};
use crate::user32::message::{PostMessageW, SendMessageTimeoutA};
use crate::user32::window::{
    FindWindowExW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowEnabled, IsWindowVisible,
    ShowWindow,
};
use crate::user32::LPARAM;

// ---------------------------------------------------------------------------
// Constants & Retail GUIDs
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as HRESULT;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as HRESULT;
const DISP_E_BADINDEX: HRESULT = 0x8002_000Bu32 as HRESULT;
const HRESULT_ERROR_BUSY: HRESULT = 0x8007_00AAu32 as HRESULT;

const DISPID_UNKNOWN: i32 = -1;
const DISPID_MS_IS_META_REFERRER_AVAILABLE: i32 = 0x53;
const MAX_BUILTIN_SHELLUIHELPER_DISPID: i32 = 0x68;
const EXT_DISPID_OFFSET: i32 = 0x68;

const INTERFACESAFE_FOR_UNTRUSTED_CALLER: u32 = 0x0000_0001;

const CLSCTX_LOCAL_SERVER: u32 = 0x0000_0004;
const REGCLS_MULTIPLEUSE: u32 = 0x0000_0001;

const CP_WINUNICODE: i32 = 1200;
const CF_TEXT: u32 = 1;
const DNS_REGISTER: u32 = 1;
const DNS_UNREGISTER: u32 = 2;
const XTYP_CONNECT: u32 = 0x1062;
const XTYP_REQUEST: u32 = 0x20B0;
const XTYP_EXECUTE: u32 = 0x4050;
const XTYP_POKE: u32 = 0x4090;
const DDE_FACK: usize = 0x8000;
/// Exact retail `_CreateDdeThreadInfo` (`0x0c0ed0`) flags:
/// `CBF_FAIL_ADVISES (0x4000) | CBF_SKIP_REGISTRATIONS (0x80000) | CBF_SKIP_UNREGISTRATIONS (0x100000)`.
const IEDDE_CALLBACK_FLAGS: u32 = 0x0018_4000;

const WM_IEDDE_DISPATCH: u32 = 0x0705;
const WM_IEDDE_DELAYED_EXECUTE: u32 = 0x070B;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
const SW_RESTORE: i32 = 9;
const INVALID_HWND: HWND = usize::MAX as HWND;

const VT_EMPTY: u16 = 0;
const VT_I2: u16 = 2;
const VT_BSTR: u16 = 8;
const EXCEPINFO_SIZE: usize = 64;

const MAX_LIVE_CLASS_FACTORIES: usize = 256;
const MAX_LIVE_SHELL_UI_HELPERS: usize = 256;
const MAX_DDE_WINDOWS: usize = 1024;
const MAX_DISPID_NAMES: u32 = 256;
const MAX_DISP_ARGS: u32 = 64;
const MAX_WIDE_CCH: usize = 0x0824; // INTERNET_MAX_URL_LENGTH (2084)
const MAX_DDE_ITEM_CCH: usize = 0x03E8; // retail 1000 WCHARs (`0x213bb0`)
const MAX_DDE_TOPIC_CCH: usize = 0x0064; // retail 100 WCHARs (`0x213b98`)

const CLSID_INTERNET_EXPLORER: Guid = guid("0002df01-0000-0000-c000-000000000046");
const CLSID_INTERNET_EXPLORER_MEDIUM: Guid = guid("d5e8041d-920f-45e9-b8fb-b1deb82c6e5e");

const IID_ISERVICEPROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
const SID_STOPLEVELBROWSER: Guid = guid("a9227c3c-7f8e-11d0-8cb0-00a0c92dbfe8");
const IID_IWEBBROWSERAPP: Guid = guid("0002df05-0000-0000-c000-000000000046");
const IID_IWEBBROWSER2: Guid = guid("d30c1661-cdaf-11d0-8a3e-00c04fc9e26e");
const DIID_DWEBBROWSEREVENTS2: Guid = guid("34a715a0-6587-11d0-924a-0020afc7ac4d");

const IID_IOBJECTWITHSITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const IID_IOBJECTSAFETY: Guid = guid("cb5bdc81-93c1-11cf-8f20-00805f2cd064");
const IID_IDISPATCHEX: Guid = guid("a6ef9860-c720-11d0-9337-00a0c90dcaa9");
const IID_ISHELLUIHELPER: Guid = guid("729fe2f8-1ea8-11d1-8f85-00c04fc2fbe1");

#[repr(C)]
#[derive(Clone, Copy)]
struct VariantRaw {
    vt: u16,
    w_reserved1: u16,
    w_reserved2: u16,
    w_reserved3: u16,
    data0: u64,
    data1: u64,
}

impl VariantRaw {
    const fn empty() -> Self {
        Self {
            vt: VT_EMPTY,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            data0: 0,
            data1: 0,
        }
    }

    const fn i2(v: i16) -> Self {
        Self {
            vt: VT_I2,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            data0: (v as u16) as u64,
            data1: 0,
        }
    }

    fn from_bytes(b: [u8; 24]) -> Self {
        Self {
            vt: u16::from_le_bytes([b[0], b[1]]),
            w_reserved1: u16::from_le_bytes([b[2], b[3]]),
            w_reserved2: u16::from_le_bytes([b[4], b[5]]),
            w_reserved3: u16::from_le_bytes([b[6], b[7]]),
            data0: u64::from_le_bytes([b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]),
            data1: u64::from_le_bytes([
                b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23],
            ]),
        }
    }

    fn to_bytes(self) -> [u8; 24] {
        let mut b = [0u8; 24];
        b[0..2].copy_from_slice(&self.vt.to_le_bytes());
        b[2..4].copy_from_slice(&self.w_reserved1.to_le_bytes());
        b[4..6].copy_from_slice(&self.w_reserved2.to_le_bytes());
        b[6..8].copy_from_slice(&self.w_reserved3.to_le_bytes());
        b[8..16].copy_from_slice(&self.data0.to_le_bytes());
        b[16..24].copy_from_slice(&self.data1.to_le_bytes());
        b
    }
}

const _: () = assert!(size_of::<VariantRaw>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
struct DispParams {
    rgvarg: *mut VariantRaw,
    rgdispid_named_args: *mut i32,
    c_args: u32,
    c_named_args: u32,
}

impl DispParams {
    fn from_bytes(b: [u8; 24]) -> Self {
        Self {
            rgvarg: u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
                as *mut VariantRaw,
            rgdispid_named_args: u64::from_le_bytes([
                b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15],
            ]) as *mut i32,
            c_args: u32::from_le_bytes([b[16], b[17], b[18], b[19]]),
            c_named_args: u32::from_le_bytes([b[20], b[21], b[22], b[23]]),
        }
    }
}

const _: () = assert!(size_of::<DispParams>() == 24);

struct StagedDispParams {
    args: Vec<VariantRaw>,
    named: Vec<i32>,
}

impl StagedDispParams {
    unsafe fn stage(p: *mut DispParams) -> Result<Option<Self>, HRESULT> {
        if p.is_null() {
            return Ok(None);
        }
        if (p as usize) <= u16::MAX as usize {
            return Err(E_POINTER);
        }
        let raw = guest_read::<24>(p.cast()).map_err(|_| E_POINTER)?;
        let dp = DispParams::from_bytes(raw);
        if dp.c_args > MAX_DISP_ARGS || dp.c_named_args > dp.c_args {
            return Err(E_INVALIDARG);
        }
        let mut args = Vec::with_capacity(dp.c_args as usize);
        if dp.c_args > 0 {
            let base = dp.rgvarg as usize;
            if base <= u16::MAX as usize {
                return Err(E_POINTER);
            }
            for i in 0..dp.c_args as usize {
                let addr = base
                    .checked_add(i.checked_mul(size_of::<VariantRaw>()).ok_or(E_INVALIDARG)?)
                    .ok_or(E_POINTER)?;
                let vb = guest_read::<24>(addr as *const u8).map_err(|_| E_POINTER)?;
                args.push(VariantRaw::from_bytes(vb));
            }
        }
        let mut named = Vec::with_capacity(dp.c_named_args as usize);
        if dp.c_named_args > 0 {
            let base = dp.rgdispid_named_args as usize;
            if base <= u16::MAX as usize {
                return Err(E_POINTER);
            }
            for i in 0..dp.c_named_args as usize {
                let addr = base
                    .checked_add(i.checked_mul(size_of::<i32>()).ok_or(E_INVALIDARG)?)
                    .ok_or(E_POINTER)?;
                let ib = guest_read::<4>(addr as *const u8).map_err(|_| E_POINTER)?;
                named.push(i32::from_le_bytes(ib));
            }
        }
        Ok(Some(Self { args, named }))
    }

    fn as_raw(&mut self) -> DispParams {
        DispParams {
            rgvarg: if self.args.is_empty() {
                null_mut()
            } else {
                self.args.as_mut_ptr()
            },
            rgdispid_named_args: if self.named.is_empty() {
                null_mut()
            } else {
                self.named.as_mut_ptr()
            },
            c_args: self.args.len() as u32,
            c_named_args: self.named.len() as u32,
        }
    }
}

// ---------------------------------------------------------------------------
// Private COM tables & checked guest-memory / validated-callback helpers
// ---------------------------------------------------------------------------

static IE_CLASS_FACTORIES: LazyLock<PrivateComTable<IeFrameClassFactoryState, 1>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_CLASS_FACTORIES));

static SHELL_UI_HELPERS: LazyLock<PrivateComTable<ShellUiHelperState, 4>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_SHELL_UI_HELPERS));

#[inline]
fn valid_out_bytes(out: *mut c_void, len: usize) -> bool {
    let addr = out as usize;
    addr > u16::MAX as usize
        && len > 0
        && guest_writable(out, len)
        && !IE_CLASS_FACTORIES.overlaps_any(addr, len)
        && !SHELL_UI_HELPERS.overlaps_any(addr, len)
}

#[inline]
fn valid_out<T>(out: *mut T) -> bool {
    valid_out_bytes(out.cast(), size_of::<T>())
}

unsafe fn read_guid_checked(p: *const Guid) -> Option<Guid> {
    if (p as usize) <= u16::MAX as usize {
        return None;
    }
    guest_read::<16>(p.cast()).ok().map(Guid::from_bytes)
}

unsafe fn write_out_ptr_checked(ppv: *mut *mut c_void, val: *mut c_void) -> Result<(), HRESULT> {
    if !valid_out(ppv) {
        return Err(E_POINTER);
    }
    guest_write(ppv, &(val as usize).to_le_bytes()).map_err(|_| E_POINTER)
}

unsafe fn write_out_u32_checked(out: *mut u32, val: u32) -> Result<(), HRESULT> {
    if !valid_out(out) {
        return Err(E_POINTER);
    }
    guest_write(out, &val.to_le_bytes()).map_err(|_| E_POINTER)
}

unsafe fn write_out_i32_checked(out: *mut i32, val: i32) -> Result<(), HRESULT> {
    if !valid_out(out) {
        return Err(E_POINTER);
    }
    guest_write(out, &val.to_le_bytes()).map_err(|_| E_POINTER)
}

unsafe fn read_guest_wide_bounded(ptr: *const u16, max_units: usize) -> Option<Vec<u16>> {
    if (ptr as usize) <= u16::MAX as usize {
        return None;
    }
    let limit = max_units.checked_add(1)?;
    guest_wide(ptr, limit).ok()
}

unsafe fn safe_sys_free_string(b: *mut u16) {
    let addr = b as usize;
    if addr > u16::MAX as usize {
        if let Some(base) = addr.checked_sub(4) {
            if crate::heap::size(base as *mut c_void).is_some() {
                SysFreeString(b);
            }
        }
    }
}

unsafe fn checked_call8(obj: *mut c_void, slot: usize, args: &[u64]) -> Result<u64, HRESULT> {
    if (obj as usize) <= u16::MAX as usize || args.len() > 7 {
        return Err(E_POINTER);
    }
    let target = method(obj, slot)?;
    let mut a = [0u64; 7];
    a[..args.len()].copy_from_slice(args);
    Ok(crate::call_guest8(
        target, obj as u64, a[0], a[1], a[2], a[3], a[4], a[5], a[6],
    ))
}

unsafe fn checked_qi(obj: *mut c_void, iid: &Guid, out: &mut *mut c_void) -> HRESULT {
    *out = null_mut();
    match checked_call8(
        obj,
        0,
        &[iid as *const Guid as u64, out as *mut *mut c_void as u64],
    ) {
        Ok(v) => v as HRESULT,
        Err(hr) => hr,
    }
}

unsafe fn checked_add_ref(obj: *mut c_void) -> Result<u32, HRESULT> {
    checked_call8(obj, 1, &[]).map(|v| v as u32)
}

unsafe fn checked_release(obj: *mut c_void) {
    let _ = checked_call8(obj, 2, &[]);
}

unsafe fn checked_slot_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    match checked_call8(obj, slot, args) {
        Ok(v) => v as HRESULT,
        Err(hr) => hr,
    }
}

unsafe fn checked_slot9_hr(obj: *mut c_void, slot: usize, args8: [u64; 8]) -> HRESULT {
    if (obj as usize) <= u16::MAX as usize {
        return E_POINTER;
    }
    let target = match method(obj, slot) {
        Ok(addr) => addr,
        Err(hr) => return hr,
    };
    let full = [
        obj as u64, args8[0], args8[1], args8[2], args8[3], args8[4], args8[5], args8[6], args8[7],
    ];
    crate::call_guest9(target, full).map_or(E_NOTIMPL, |v| v as HRESULT)
}

unsafe fn query_service_checked(
    obj: *mut c_void,
    sid: &Guid,
    iid: &Guid,
) -> Result<*mut c_void, HRESULT> {
    let mut sp: *mut c_void = null_mut();
    let hr = checked_qi(obj, &IID_ISERVICEPROVIDER, &mut sp);
    if hr < 0 || sp.is_null() {
        return Err(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    if method(sp, 2).is_err() {
        return Err(E_POINTER);
    }
    let mut out: *mut c_void = null_mut();
    let qs_hr = checked_slot_hr(
        sp,
        3,
        &[
            sid as *const Guid as u64,
            iid as *const Guid as u64,
            &mut out as *mut *mut c_void as u64,
        ],
    );
    checked_release(sp);
    if qs_hr < 0 || out.is_null() {
        Err(if qs_hr < 0 { qs_hr } else { E_NOINTERFACE })
    } else if method(out, 2).is_err() {
        Err(E_POINTER)
    } else {
        Ok(out)
    }
}

/// Owned guest COM reference. Must ONLY be dropped outside internal locks so
/// the final `Release` callback never runs with any mutex held.
struct HeldGuestCom(usize);

impl HeldGuestCom {
    #[inline]
    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for HeldGuestCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                checked_release(self.0 as *mut c_void);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// #195 IEOnFirstBrowserCreation & #194 IECleanUpAutomationObject
// ---------------------------------------------------------------------------

struct HeldAutomation {
    punk: Arc<HeldGuestCom>,
    owner_tid: u32,
}

struct IeFrameClassFactoryState {
    held: Mutex<Option<HeldAutomation>>,
}

impl IeFrameClassFactoryState {
    fn new(held: Option<HeldAutomation>) -> Self {
        Self {
            held: Mutex::new(held),
        }
    }

    fn take_held(&self, require_owner_tid: Option<u32>) -> Option<Arc<HeldGuestCom>> {
        let mut g = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let matches = match (g.as_ref(), require_owner_tid) {
            (Some(h), Some(tid)) => h.owner_tid == tid,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if matches {
            g.take().map(|h| h.punk)
        } else {
            None
        }
    }

    fn replace_held(&self, next: Option<HeldAutomation>) -> Option<Arc<HeldGuestCom>> {
        let mut g = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let prev = g.take().map(|h| h.punk);
        *g = next;
        prev
    }
}

static IE_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn ie_cf_vtbl() -> *const usize {
    register_vtable_once(&IE_CF_VTBL, || {
        [
            ie_cf_qi as *const () as usize,
            ie_cf_add_ref as *const () as usize,
            ie_cf_release as *const () as usize,
            ie_cf_create_instance as *const () as usize,
            ie_cf_lock_server as *const () as usize,
        ]
    })
}

unsafe fn release_ie_cf(this: *mut c_void) -> u32 {
    let (rem, dropped) = IE_CLASS_FACTORIES.release(this);
    if let Some(state) = dropped {
        let leftover = state.take_held(None);
        drop(leftover);
        drop(state);
    }
    rem
}

unsafe extern "win64" fn ie_cf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_opt = read_guid_checked(riid);
    if write_out_ptr_checked(ppv, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(_cf) = IE_CLASS_FACTORIES.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    if IE_CLASS_FACTORIES.add_ref(this) == 0 {
        return E_INVALIDARG;
    }
    if write_out_ptr_checked(ppv, this).is_err() {
        let _ = release_ie_cf(this);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ie_cf_add_ref(this: *mut c_void) -> u32 {
    IE_CLASS_FACTORIES.add_ref(this)
}

unsafe extern "win64" fn ie_cf_release(this: *mut c_void) -> u32 {
    release_ie_cf(this)
}

unsafe extern "win64" fn ie_cf_create_instance(
    this: *mut c_void,
    p_unk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_opt = read_guid_checked(riid);
    if write_out_ptr_checked(ppv, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(cf) = IE_CLASS_FACTORIES.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    // Retail `CIEFrameClassFactory::CreateInstanceInIESession` (`0x1917d0..0x191810`):
    // one-shot same-thread QI handoff of retained first-browser automation object,
    // releasing and nulling `m_punk` immediately after QI.
    let tid = GetCurrentThreadId();
    if let Some(held) = cf.take_held(Some(tid)) {
        let mut local_out: *mut c_void = null_mut();
        let hr = checked_qi(held.ptr(), &iid, &mut local_out);
        drop(held); // release retained automation ref strictly outside locks
        if hr >= 0 {
            if local_out.is_null() {
                return E_NOINTERFACE;
            }
            if write_out_ptr_checked(ppv, local_out).is_err() {
                checked_release(local_out);
                return E_POINTER;
            }
        }
        return hr;
    }
    // No out-of-process `iexplore.exe` browser frame spawner exists.
    E_FAIL
}

unsafe extern "win64" fn ie_cf_lock_server(this: *mut c_void, f_lock: BOOL) -> HRESULT {
    if IE_CLASS_FACTORIES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if f_lock != FALSE {
        lock_module();
    } else {
        unlock_module();
    }
    S_OK
}

struct RegisteredFactory {
    ptr: usize,
    state: Arc<IeFrameClassFactoryState>,
    cookie: u32,
}

#[derive(Default)]
struct AutomationClassState {
    ie: Option<RegisteredFactory>,
    med: Option<RegisteredFactory>,
}

static AUTO_STATE: LazyLock<Mutex<AutomationClassState>> =
    LazyLock::new(|| Mutex::new(AutomationClassState::default()));

/// `SHDOCVW.#195` (`IEOnFirstBrowserCreation`, retail Win10 x64 `ieframe.dll`
/// RVA `0x082bc4`).
///
/// Retains `punk` (when non-null and valid), registers `CLSID_InternetExplorer`
/// and `CLSID_InternetExplorerMedium` local-server class factories via
/// `CoRegisterClassObject`, and marks `CIEDDE` automation started (posting
/// `WM_USER + 0x30B` if a delayed DDE execute was queued).
pub(super) unsafe extern "win64" fn ie_on_first_browser_creation(punk: *mut c_void) {
    let tid = GetCurrentThreadId();
    drain_deferred_dde_uninit(tid);

    let retained = if (punk as usize) > u16::MAX as usize
        && method(punk, 0).is_ok()
        && method(punk, 1).is_ok()
        && method(punk, 2).is_ok()
    {
        if checked_add_ref(punk).is_ok() {
            Some(HeldAutomation {
                punk: Arc::new(HeldGuestCom(punk as usize)),
                owner_tid: tid,
            })
        } else {
            None
        }
    } else {
        None
    };

    let mut retained_opt = retained;
    let (need_register, old_held) = {
        let state = AUTO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref ie) = state.ie {
            if ie.cookie != 0 && IE_CLASS_FACTORIES.contains(ie.ptr) {
                let prev = ie.state.replace_held(retained_opt.take());
                (false, prev)
            } else {
                (true, None)
            }
        } else {
            (true, None)
        }
    };

    drop(old_held);

    if need_register {
        let ie_state = Arc::new(IeFrameClassFactoryState::new(retained_opt.take()));
        let Ok(ie_cf) = IE_CLASS_FACTORIES.alloc(ie_cf_vtbl(), Arc::clone(&ie_state)) else {
            let leftover = ie_state.take_held(None);
            drop(leftover);
            drop(ie_state);
            iedde_automation_started();
            return;
        };
        let med_state = Arc::new(IeFrameClassFactoryState::new(None));
        let Ok(med_cf) = IE_CLASS_FACTORIES.alloc(ie_cf_vtbl(), Arc::clone(&med_state)) else {
            let _ = release_ie_cf(ie_cf);
            drop(ie_state);
            drop(med_state);
            iedde_automation_started();
            return;
        };

        let ie_clsid = CLSID_INTERNET_EXPLORER.to_bytes();
        let med_clsid = CLSID_INTERNET_EXPLORER_MEDIUM.to_bytes();
        let mut ie_cookie: u32 = 0;
        let mut med_cookie: u32 = 0;

        let hr_ie = CoRegisterClassObject(
            ie_clsid.as_ptr(),
            ie_cf,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
            &mut ie_cookie,
        );
        let hr_med = CoRegisterClassObject(
            med_clsid.as_ptr(),
            med_cf,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
            &mut med_cookie,
        );

        let mut loser_cookies = Vec::new();
        let mut loser_factories: Vec<(*mut c_void, Arc<IeFrameClassFactoryState>)> = Vec::new();
        {
            let mut state = AUTO_STATE.lock().unwrap_or_else(|e| e.into_inner());
            if state.ie.is_none() && hr_ie >= 0 && ie_cookie != 0 {
                state.ie = Some(RegisteredFactory {
                    ptr: ie_cf as usize,
                    state: ie_state,
                    cookie: ie_cookie,
                });
            } else {
                if hr_ie >= 0 && ie_cookie != 0 {
                    loser_cookies.push(ie_cookie);
                }
                loser_factories.push((ie_cf, ie_state));
            }
            if state.med.is_none() && hr_med >= 0 && med_cookie != 0 {
                state.med = Some(RegisteredFactory {
                    ptr: med_cf as usize,
                    state: med_state,
                    cookie: med_cookie,
                });
            } else {
                if hr_med >= 0 && med_cookie != 0 {
                    loser_cookies.push(med_cookie);
                }
                loser_factories.push((med_cf, med_state));
            }
        }

        for c in loser_cookies {
            let _ = CoRevokeClassObject(c);
        }
        for (f, st) in loser_factories {
            let leftover = st.take_held(None);
            drop(leftover);
            let _ = release_ie_cf(f);
            drop(st);
        }
    }

    iedde_automation_started();
}

/// `SHDOCVW.#194` (`IECleanUpAutomationObject`, retail Win10 x64 `ieframe.dll`
/// RVA `0x19f074`).
///
/// Releases and nulls any retained automation `IUnknown` on the registered
/// `CIEFrameClassFactory` objects and revokes their `CoRegisterClassObject`
/// registrations strictly outside internal locks.
pub(super) unsafe extern "win64" fn ie_clean_up_automation_object() {
    drain_deferred_dde_uninit(GetCurrentThreadId());

    let (ie_reg, med_reg) = {
        let mut state = AUTO_STATE.lock().unwrap_or_else(|e| e.into_inner());
        (state.ie.take(), state.med.take())
    };

    for reg in [ie_reg, med_reg].into_iter().flatten() {
        let held = reg.state.take_held(None);
        drop(held);
        if reg.cookie != 0 {
            let _ = CoRevokeClassObject(reg.cookie);
        }
        let _ = release_ie_cf(reg.ptr as *mut c_void);
        drop(reg);
    }
}

// ---------------------------------------------------------------------------
// #197 IEDDE_NewWindow & #196 IEDDE_WindowDestroyed (CIEDDE on user32::dde)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct DdeThreadInfo {
    id_inst: u32,
    hsz_service: usize,
    hsz_return: usize,
    registered: bool,
    retired: bool,
}

#[derive(Clone, Copy)]
struct WinItem {
    window_id: u32,
    hwnd: usize,
    tid: u32,
}

#[derive(Clone, Copy)]
enum DelayedExecute {
    Exit,
}

struct IeDdeState {
    automation_started: bool,
    next_window_id: u32,
    windows: Vec<WinItem>,
    threads: HashMap<u32, DdeThreadInfo>,
    deferred_uninit: Vec<(u32, u32)>,
    delayed_tid: u32,
    delayed_exec: Option<DelayedExecute>,
}

impl Default for IeDdeState {
    fn default() -> Self {
        Self {
            automation_started: false,
            next_window_id: 1, // retail `0x665c64` initialized to 1
            windows: Vec::new(),
            threads: HashMap::new(),
            deferred_uninit: Vec::new(),
            delayed_tid: 0,
            delayed_exec: None,
        }
    }
}

impl IeDdeState {
    fn alloc_window_id(&mut self) -> u32 {
        loop {
            let id = self.next_window_id;
            self.next_window_id = self.next_window_id.wrapping_add(1);
            if id != 0
                && id != u32::MAX
                && !self.windows.iter().any(|w| w.window_id == id)
            {
                return id;
            }
        }
    }
}

static IEDDE_STATE: LazyLock<Mutex<IeDdeState>> =
    LazyLock::new(|| Mutex::new(IeDdeState::default()));

/// Tears down a `DdeThreadInfo` on its owning thread strictly outside locks.
/// Returns `Some(id_inst)` if `DdeUninitialize` was rejected due to active
/// callback reentrancy (`DMLERR_REENTRANCY`) so it can be drained later on the
/// same thread once the callback unwinds.
unsafe fn destroy_dde_thread_info(mut dti: DdeThreadInfo) -> Option<u32> {
    if dti.registered && dti.hsz_service != 0 && dti.id_inst != 0 {
        let _ = dde::DdeNameService(dti.id_inst, dti.hsz_service, 0, DNS_UNREGISTER);
        dti.registered = false;
    }
    if dti.hsz_service != 0 && dti.id_inst != 0 {
        let _ = dde::DdeFreeStringHandle(dti.id_inst, dti.hsz_service);
    }
    if dti.hsz_return != 0 && dti.id_inst != 0 {
        let _ = dde::DdeFreeStringHandle(dti.id_inst, dti.hsz_return);
    }
    if dti.id_inst != 0 && dde::DdeUninitialize(dti.id_inst) == FALSE {
        return Some(dti.id_inst);
    }
    None
}

unsafe fn drain_deferred_dde_uninit(cur_tid: u32) {
    let (retired_dti, pending_ids) = {
        let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let retired = if st
            .threads
            .get(&cur_tid)
            .is_some_and(|d| d.retired && !st.windows.iter().any(|w| w.tid == cur_tid))
        {
            st.threads.remove(&cur_tid)
        } else {
            None
        };
        let mut mine = Vec::new();
        st.deferred_uninit.retain(|&(tid, id_inst)| {
            if tid == cur_tid {
                mine.push(id_inst);
                false
            } else {
                true
            }
        });
        (retired, mine)
    };

    let mut still_busy = Vec::new();
    if let Some(dti) = retired_dti {
        if let Some(id_inst) = destroy_dde_thread_info(dti) {
            still_busy.push((cur_tid, id_inst));
        }
    }
    for id_inst in pending_ids {
        if dde::DdeUninitialize(id_inst) == FALSE {
            still_busy.push((cur_tid, id_inst));
        }
    }
    if !still_busy.is_empty() {
        let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.deferred_uninit.extend(still_busy);
    }
}

unsafe fn create_dde_thread_info() -> Option<DdeThreadInfo> {
    let id_inst = dde::initialize_service(iedde_callback, IEDDE_CALLBACK_FLAGS).ok()?;
    let ret_w = to_wide_z("Return");
    let svc_w = to_wide_z("IEXPLORE");
    let hsz_return = dde::DdeCreateStringHandleW(id_inst, ret_w.as_ptr(), CP_WINUNICODE);
    if hsz_return == 0 {
        let _ = dde::DdeUninitialize(id_inst);
        return None;
    }
    let hsz_service = dde::DdeCreateStringHandleW(id_inst, svc_w.as_ptr(), CP_WINUNICODE);
    if hsz_service == 0 {
        let _ = dde::DdeFreeStringHandle(id_inst, hsz_return);
        let _ = dde::DdeUninitialize(id_inst);
        return None;
    }
    let reg = dde::DdeNameService(id_inst, hsz_service, 0, DNS_REGISTER);
    if reg == 0 {
        let _ = dde::DdeFreeStringHandle(id_inst, hsz_service);
        let _ = dde::DdeFreeStringHandle(id_inst, hsz_return);
        let _ = dde::DdeUninitialize(id_inst);
        return None;
    }
    Some(DdeThreadInfo {
        id_inst,
        hsz_service,
        hsz_return,
        registered: true,
        retired: false,
    })
}

unsafe fn iedde_automation_started() {
    let target_hwnd = {
        let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let pending = if !st.automation_started && st.delayed_exec.is_some() {
            let tid = st.delayed_tid;
            st.delayed_exec = None;
            st.delayed_tid = 0;
            st.windows
                .iter()
                .find(|w| w.tid == tid)
                .or_else(|| st.windows.first())
                .map(|w| w.hwnd as HWND)
        } else {
            None
        };
        st.automation_started = true;
        pending
    };

    if let Some(hwnd) = target_hwnd {
        if !hwnd.is_null() && IsWindow(hwnd) != FALSE {
            let _ = PostMessageW(hwnd, WM_IEDDE_DELAYED_EXECUTE, 0, 0);
        }
    }
}

fn query_hsz(id_inst: u32, hsz: usize, max_cch: usize) -> Option<String> {
    if hsz == 0 {
        return None;
    }
    let mut buf = vec![0u16; max_cch + 1];
    let len = unsafe {
        dde::DdeQueryStringW(id_inst, hsz, buf.as_mut_ptr(), buf.len() as u32, CP_WINUNICODE)
    } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    String::from_utf16(&buf[..len]).ok()
}

unsafe fn send_dde_dispatch(hwnd: HWND, cmd: u32, lparam: LPARAM) -> HRESULT {
    let mut pid: u32 = 0;
    let tid = GetWindowThreadProcessId(hwnd, &mut pid);
    if tid == 0 || pid != GetCurrentProcessId() {
        return HRESULT_ERROR_BUSY;
    }
    if IsWindowEnabled(hwnd) == FALSE || IsWindowVisible(hwnd) == FALSE {
        return HRESULT_ERROR_BUSY;
    }
    let mut result: usize = 0;
    let sent = SendMessageTimeoutA(
        hwnd,
        WM_IEDDE_DISPATCH,
        cmd as usize,
        lparam,
        SMTO_ABORTIFHUNG,
        400,
        &mut result,
    );
    if sent != 0 {
        result as i32
    } else {
        HRESULT_ERROR_BUSY
    }
}

unsafe fn dispatch_browser_common(
    cmd: u32,
    lparam: LPARAM,
    target: Option<HWND>,
) -> (HRESULT, HWND) {
    if let Some(hwnd) = target {
        if !hwnd.is_null() && hwnd != INVALID_HWND {
            let hr = send_dde_dispatch(hwnd, cmd, lparam);
            if hr != HRESULT_ERROR_BUSY {
                return (hr, hwnd);
            }
        }
    }
    // Check registered CIEDDE windows first (most recent first), then IEFrame / CabinetWClass.
    let registered: Vec<HWND> = {
        let st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.windows.iter().rev().map(|w| w.hwnd as HWND).collect()
    };
    for hwnd in registered {
        let hr = send_dde_dispatch(hwnd, cmd, lparam);
        if hr >= 0 {
            return (hr, hwnd);
        }
    }
    for cls in ["IEFrame", "CabinetWClass"] {
        let cls_w = to_wide_z(cls);
        let mut prev: HWND = null_mut();
        for _ in 0..256 {
            let hwnd = FindWindowExW(null_mut(), prev, cls_w.as_ptr(), null());
            if hwnd.is_null() {
                break;
            }
            let hr = send_dde_dispatch(hwnd, cmd, lparam);
            if hr >= 0 {
                return (hr, hwnd);
            }
            prev = hwnd;
        }
    }
    (E_FAIL, null_mut())
}

fn parse_dde_field<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let s = *rest;
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut in_quotes = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                in_quotes = !in_quotes;
                i += 1;
            }
            b',' if !in_quotes => {
                let field = &s[..i];
                *rest = &s[i + 1..];
                return Some(field);
            }
            _ => i += 1,
        }
    }
    *rest = "";
    Some(s)
}

fn parse_dde_qstring<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let field = parse_dde_field(rest)?.trim();
    if field.len() >= 2 && field.starts_with('"') && field.ends_with('"') {
        Some(&field[1..field.len() - 1])
    } else {
        Some(field)
    }
}

fn parse_int_ex(s: &str) -> Option<i32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok().map(|v| v as i32)
    } else {
        trimmed.parse::<i32>().ok()
    }
}

enum ParsedWinTarget {
    Window(WinItem),
    ActiveSentinel,
    ZeroSentinel,
}

fn parse_winitem(rest: &mut &str) -> Option<ParsedWinTarget> {
    let field = parse_dde_field(rest)?;
    let raw = parse_int_ex(field)?;
    if raw == 0 {
        return Some(ParsedWinTarget::ZeroSentinel);
    }
    if raw == -1 {
        return Some(ParsedWinTarget::ActiveSentinel);
    }
    let id = raw as u32;
    let st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.windows
        .iter()
        .find(|w| w.window_id == id)
        .copied()
        .map(ParsedWinTarget::Window)
}

fn make_quoted_string(units: &[u16]) -> Vec<u16> {
    if units.is_empty() {
        return vec![b'"' as u16, b'"' as u16];
    }
    let mut out = Vec::with_capacity(units.len() + 4);
    out.push(b'"' as u16);
    for &u in units.iter().take(MAX_WIDE_CCH) {
        if u == b'"' as u16 {
            out.push(b'\\' as u16);
        }
        out.push(u);
    }
    out.push(b'"' as u16);
    out
}

unsafe fn create_return_string_object(id_inst: u32, hsz_return: usize, wide: &[u16]) -> usize {
    let ansi = match wide_to_mb(0, 0, wide, None) {
        Ok((mut bytes, _)) => {
            if bytes.last() != Some(&0) {
                bytes.push(0);
            }
            bytes
        }
        Err(_) => vec![0u8],
    };
    dde::DdeCreateDataHandle(
        id_inst,
        ansi.as_ptr(),
        ansi.len() as u32,
        0,
        hsz_return,
        CF_TEXT,
        0,
    )
}

unsafe fn signal_iedde_execute_event() {
    let name = to_wide_z(r"Local\IEDDEExecuteEvent");
    let h = CreateEventW(null_mut(), FALSE, FALSE, name.as_ptr());
    if !h.is_null() {
        let _ = SetEvent(h);
        let _ = CloseHandle(h);
    }
}

unsafe fn handle_www_list_windows(id_inst: u32, hsz_return: usize) -> usize {
    let ids: Vec<u32> = {
        let st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.windows.iter().map(|w| w.window_id).collect()
    };
    let mut bytes = Vec::with_capacity((ids.len() + 1) * 4);
    for id in ids {
        bytes.extend_from_slice(&id.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    dde::DdeCreateDataHandle(
        id_inst,
        bytes.as_ptr(),
        bytes.len() as u32,
        0,
        hsz_return,
        CF_TEXT,
        0,
    )
}

unsafe fn handle_www_get_window_info(id_inst: u32, hsz_return: usize, mut item: &str) -> usize {
    let target_hwnd = match parse_winitem(&mut item) {
        Some(ParsedWinTarget::Window(w)) => Some(w.hwnd as HWND),
        Some(ParsedWinTarget::ActiveSentinel) => None,
        Some(ParsedWinTarget::ZeroSentinel) | None => return 0,
    };

    let mut bstr_url: *mut u16 = null_mut();
    let (hr_url, resolved_hwnd) = dispatch_browser_common(
        2,
        &mut bstr_url as *mut *mut u16 as LPARAM,
        target_hwnd,
    );
    if hr_url < 0 || bstr_url as usize == usize::MAX {
        return 0;
    }

    let mut bstr_title: *mut u16 = null_mut();
    let (hr_title, _) = dispatch_browser_common(
        3,
        &mut bstr_title as *mut *mut u16 as LPARAM,
        if resolved_hwnd.is_null() {
            target_hwnd
        } else {
            Some(resolved_hwnd)
        },
    );

    let out_handle = if hr_title >= 0
        && bstr_title as usize != usize::MAX
        && !bstr_url.is_null()
        && !bstr_title.is_null()
    {
        let url_units = read_guest_wide_bounded(bstr_url, MAX_WIDE_CCH);
        let title_units = read_guest_wide_bounded(bstr_title, MAX_WIDE_CCH);
        if let (Some(u), Some(t)) = (url_units, title_units) {
            let mut combined = make_quoted_string(&u);
            combined.push(b',' as u16);
            combined.extend_from_slice(&make_quoted_string(&t));
            create_return_string_object(id_inst, hsz_return, &combined)
        } else {
            0
        }
    } else {
        0
    };

    if hr_title >= 0 && bstr_title as usize != usize::MAX {
        safe_sys_free_string(bstr_title);
    }
    safe_sys_free_string(bstr_url);
    out_handle
}

unsafe fn handle_www_activate(id_inst: u32, hsz_return: usize, mut item: &str) -> (usize, bool) {
    let resolved = match parse_winitem(&mut item) {
        Some(ParsedWinTarget::Window(w)) => Some(w),
        Some(ParsedWinTarget::ActiveSentinel) => {
            let mut active_hwnd: HWND = null_mut();
            let (hr, _) = dispatch_browser_common(
                4,
                &mut active_hwnd as *mut HWND as LPARAM,
                None,
            );
            let st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
            if hr >= 0 && !active_hwnd.is_null() {
                st.windows.iter().find(|w| w.hwnd == active_hwnd as usize).copied()
            } else {
                st.windows.last().copied()
            }
        }
        Some(ParsedWinTarget::ZeroSentinel) | None => None,
    };

    let Some(wi) = resolved else {
        return (0, false);
    };
    let hwnd = wi.hwnd as HWND;
    if IsWindow(hwnd) == FALSE {
        return (0, false);
    }
    if GetForegroundWindow() != hwnd {
        let _ = SetForegroundWindow(hwnd);
    }
    if IsIconic(hwnd) != FALSE {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    }
    let bytes = wi.window_id.to_le_bytes();
    let h = dde::DdeCreateDataHandle(
        id_inst,
        bytes.as_ptr(),
        bytes.len() as u32,
        0,
        hsz_return,
        CF_TEXT,
        0,
    );
    (h, h != 0)
}

unsafe fn handle_www_open_url(
    id_inst: u32,
    hsz_return: usize,
    mut item: &str,
    new_window: bool,
) -> (usize, bool) {
    if item.is_empty() || item.starts_with('*') {
        return (0, false);
    }
    let Some(url) = parse_dde_qstring(&mut item) else {
        return (0, false);
    };
    if url.is_empty() {
        return (0, false);
    }
    // Retail `WWW_OpenURL` / `WWW_OpenURLNewWindow` require second field (file spec)
    // to be present (may be empty, e.g. `"https://host",,1`).
    if parse_dde_qstring(&mut item).is_none() {
        return (0, false);
    }
    let mut target_hwnd: HWND = if new_window {
        null_mut()
    } else {
        match parse_winitem(&mut item) {
            Some(ParsedWinTarget::Window(w)) => w.hwnd as HWND,
            Some(ParsedWinTarget::ActiveSentinel) => INVALID_HWND,
            Some(ParsedWinTarget::ZeroSentinel) => null_mut(),
            None => INVALID_HWND,
        }
    };
    let url_w = to_wide_z(url);
    let hr = ie107::cdde_auto_navigate(url_w.as_ptr(), &mut target_hwnd, 0);
    // Retail `DoNavigate` (`0x2136ee..0x213703`): `SUCCEEDED` => `-2`, `FAILED` => `-3`.
    let code: i32 = if hr >= 0 { -2 } else { -3 };
    let bytes = code.to_le_bytes();
    let h = dde::DdeCreateDataHandle(
        id_inst,
        bytes.as_ptr(),
        bytes.len() as u32,
        0,
        hsz_return,
        CF_TEXT,
        0,
    );
    (h, hr >= 0)
}

fn iedde_callback(id_inst: u32, kind: u32, format: u32, first: usize, second: usize) -> usize {
    let tid = unsafe { GetCurrentThreadId() };
    let (dti, has_windows) = {
        let st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        (st.threads.get(&tid).copied(), !st.windows.is_empty())
    };
    let Some(dti) = dti else {
        return 0;
    };
    if dti.id_inst != id_inst || dti.retired {
        return 0;
    }

    match kind {
        XTYP_CONNECT => {
            if !has_windows {
                return 0;
            }
            if second == dti.hsz_service {
                return 1;
            }
            query_hsz(id_inst, second, MAX_DDE_TOPIC_CCH)
                .is_some_and(|s| s.eq_ignore_ascii_case("IEXPLORE")) as usize
        }
        XTYP_REQUEST => {
            if format != CF_TEXT {
                return 0;
            }
            let Some(topic) = query_hsz(id_inst, first, MAX_DDE_TOPIC_CCH) else {
                return 0;
            };
            let item = query_hsz(id_inst, second, MAX_DDE_ITEM_CCH).unwrap_or_default();
            unsafe {
                if topic.eq_ignore_ascii_case("WWW_ListWindows") {
                    handle_www_list_windows(id_inst, dti.hsz_return)
                } else if topic.eq_ignore_ascii_case("WWW_GetWindowInfo") {
                    handle_www_get_window_info(id_inst, dti.hsz_return, &item)
                } else if topic.eq_ignore_ascii_case("WWW_Activate") {
                    handle_www_activate(id_inst, dti.hsz_return, &item).0
                } else if topic.eq_ignore_ascii_case("WWW_OpenURL") {
                    handle_www_open_url(id_inst, dti.hsz_return, &item, false).0
                } else if topic.eq_ignore_ascii_case("WWW_OpenURLNewWindow") {
                    handle_www_open_url(id_inst, dti.hsz_return, &item, true).0
                } else {
                    0
                }
            }
        }
        XTYP_POKE => {
            let Some(topic) = query_hsz(id_inst, first, MAX_DDE_TOPIC_CCH) else {
                return 0;
            };
            let item = query_hsz(id_inst, second, MAX_DDE_ITEM_CCH).unwrap_or_default();
            unsafe {
                if topic.eq_ignore_ascii_case("WWW_Exit") {
                    let (hr, _) = dispatch_browser_common(6, 0, None);
                    if hr >= 0 { DDE_FACK } else { 0 }
                } else if topic.eq_ignore_ascii_case("WWW_Activate") {
                    let (h, ok) = handle_www_activate(id_inst, dti.hsz_return, &item);
                    if h != 0 {
                        let _ = dde::DdeFreeDataHandle(h);
                    }
                    if ok { DDE_FACK } else { 0 }
                } else if topic.eq_ignore_ascii_case("WWW_OpenURL") {
                    let (h, ok) = handle_www_open_url(id_inst, dti.hsz_return, &item, false);
                    if h != 0 {
                        let _ = dde::DdeFreeDataHandle(h);
                    }
                    if ok { DDE_FACK } else { 0 }
                } else {
                    0
                }
            }
        }
        XTYP_EXECUTE => {
            let Some(topic) = query_hsz(id_inst, first, MAX_DDE_TOPIC_CCH) else {
                return 0;
            };
            if !topic.eq_ignore_ascii_case("WWW_Exit") {
                // `user32::dde::Service` does not forward `HDDEDATA` execute buffers;
                // do not fake `DDE_FACK` for topics requiring command payloads.
                return 0;
            }
            let started = {
                let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
                if !st.automation_started {
                    st.delayed_exec = Some(DelayedExecute::Exit);
                    st.delayed_tid = tid;
                    false
                } else {
                    true
                }
            };
            let ack = if !started {
                DDE_FACK
            } else {
                let (hr, _) = unsafe { dispatch_browser_common(6, 0, None) };
                if hr >= 0 { DDE_FACK } else { 0 }
            };
            if ack != 0 {
                unsafe { signal_iedde_execute_event() };
            }
            ack
        }
        _ => 0,
    }
}

/// `SHDOCVW.#197` (`IEDDE_NewWindow`, retail Win10 x64 `ieframe.dll` RVA
/// `0x0c0c60` -> `CIEDDE::_NewWindow` `0x0c0cb0`).
pub(super) unsafe extern "win64" fn iedde_new_window(hwnd: HWND) -> BOOL {
    if hwnd.is_null() || IsWindow(hwnd) == FALSE {
        return FALSE;
    }
    let mut win_pid: u32 = 0;
    let win_tid = GetWindowThreadProcessId(hwnd, &mut win_pid);
    if win_tid == 0 || win_pid != GetCurrentProcessId() {
        return FALSE;
    }

    let tid = GetCurrentThreadId();
    drain_deferred_dde_uninit(tid);
    let hwnd_raw = hwnd as usize;

    {
        let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if st.windows.len() >= MAX_DDE_WINDOWS
            || st.windows.iter().any(|w| w.hwnd == hwnd_raw)
        {
            return FALSE;
        }
        if st.threads.get(&tid).is_some_and(|d| !d.retired) {
            let window_id = st.alloc_window_id();
            st.windows.push(WinItem {
                window_id,
                hwnd: hwnd_raw,
                tid,
            });
            return TRUE;
        }
    }

    let Some(new_dti) = create_dde_thread_info() else {
        return FALSE;
    };

    let (inserted, discard_dti) = {
        let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if st.windows.len() >= MAX_DDE_WINDOWS
            || st.windows.iter().any(|w| w.hwnd == hwnd_raw)
        {
            (false, Some(new_dti))
        } else {
            let extra = if st.threads.get(&tid).is_some_and(|d| !d.retired) {
                Some(new_dti)
            } else {
                st.threads.insert(tid, new_dti)
            };
            let window_id = st.alloc_window_id();
            st.windows.push(WinItem {
                window_id,
                hwnd: hwnd_raw,
                tid,
            });
            (true, extra)
        }
    };

    if let Some(dti) = discard_dti {
        if let Some(busy_id) = destroy_dde_thread_info(dti) {
            let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.deferred_uninit.push((tid, busy_id));
        }
    }
    if inserted { TRUE } else { FALSE }
}

/// `SHDOCVW.#196` (`IEDDE_WindowDestroyed`, retail Win10 x64 `ieframe.dll`
/// RVA `0x215568` -> `CIEDDE::_WindowDestroyed` `0x21541c`).
pub(super) unsafe extern "win64" fn iedde_window_destroyed(hwnd: HWND) -> BOOL {
    let cur_tid = GetCurrentThreadId();
    drain_deferred_dde_uninit(cur_tid);
    if hwnd.is_null() {
        return FALSE;
    }
    let hwnd_raw = hwnd as usize;

    let (found, destroy_dti) = {
        let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = st.windows.iter().position(|w| w.hwnd == hwnd_raw) else {
            return FALSE;
        };
        let removed = st.windows.remove(pos);
        let any_left_on_tid = st.windows.iter().any(|w| w.tid == removed.tid);
        let dti = if !any_left_on_tid {
            if removed.tid == cur_tid {
                st.threads.remove(&cur_tid)
            } else {
                if let Some(info) = st.threads.get_mut(&removed.tid) {
                    info.retired = true;
                }
                None
            }
        } else {
            None
        };
        if st.windows.is_empty() || (!any_left_on_tid && st.delayed_tid == removed.tid) {
            st.delayed_exec = None;
            st.delayed_tid = 0;
        }
        (true, dti)
    };

    if let Some(dti) = destroy_dti {
        if let Some(busy_id) = destroy_dde_thread_info(dti) {
            let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.deferred_uninit.push((cur_tid, busy_id));
        }
    }
    if found { TRUE } else { FALSE }
}

// ---------------------------------------------------------------------------
// #152 CShellUIHelper_CreateInstance2
// ---------------------------------------------------------------------------

const SUH_IFACE_PRIMARY: usize = 0; // +0x00: IUnknown, IDispatch, IShellUIHelper
const SUH_IFACE_SITE: usize = 1; // +0x08: IObjectWithSite
const SUH_IFACE_SAFETY: usize = 2; // +0x10: IObjectSafety
const SUH_IFACE_DISPEX: usize = 3; // +0x18: IDispatchEx

struct ShellUiHelperInner {
    site: Option<Arc<HeldGuestCom>>,
    cp_cookie: u32,
    safety_options: u32,
    find_query: Option<Vec<u16>>,
}

struct ShellUiHelperState {
    ext_dispex: Option<Arc<HeldGuestCom>>,
    ext_disp: Option<Arc<HeldGuestCom>>,
    inner: Mutex<ShellUiHelperInner>,
}

impl ShellUiHelperState {
    fn new(
        ext_dispex: Option<Arc<HeldGuestCom>>,
        ext_disp: Option<Arc<HeldGuestCom>>,
    ) -> Arc<Self> {
        lock_module();
        Arc::new(Self {
            ext_dispex,
            ext_disp,
            inner: Mutex::new(ShellUiHelperInner {
                site: None,
                cp_cookie: 0,
                safety_options: 0,
                find_query: None,
            }),
        })
    }

    fn external_pair(&self) -> (Option<Arc<HeldGuestCom>>, Option<Arc<HeldGuestCom>>) {
        (self.ext_dispex.clone(), self.ext_disp.clone())
    }
}

impl Drop for ShellUiHelperState {
    fn drop(&mut self) {
        let (site, mut cp_cookie) = {
            let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
            let s = inner.site.take();
            let c = inner.cp_cookie;
            inner.cp_cookie = 0;
            inner.find_query = None;
            (s, c)
        };
        if let Some(ref s) = site {
            if cp_cookie != 0 {
                unsafe {
                    connect_top_level_cp(null_mut(), false, s.ptr(), &mut cp_cookie);
                }
            }
        }
        drop(site);
        drop(self.ext_dispex.take());
        drop(self.ext_disp.take());
        unlock_module();
    }
}

static SUH_HELPER_VTBL: OnceLock<[usize; 20]> = OnceLock::new();
static SUH_SITE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static SUH_SAFETY_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static SUH_DISPEX_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

fn suh_helper_vtbl() -> *const usize {
    register_vtable_once(&SUH_HELPER_VTBL, || {
        [
            suh_helper_qi as *const () as usize,                // 0: QueryInterface
            suh_helper_add_ref as *const () as usize,           // 1: AddRef
            suh_helper_release as *const () as usize,           // 2: Release
            suh_get_type_info_count as *const () as usize,      // 3: GetTypeInfoCount
            suh_get_type_info as *const () as usize,            // 4: GetTypeInfo
            suh_get_ids_of_names as *const () as usize,         // 5: GetIDsOfNames
            suh_invoke as *const () as usize,                   // 6: Invoke
            suh_notimpl_0 as *const () as usize,                // 7: ResetFirstBootMode
            suh_notimpl_0 as *const () as usize,                // 8: ResetSafeMode
            suh_notimpl_0 as *const () as usize,                // 9: RefreshOfflineDesktop
            suh_notimpl_2 as *const () as usize,                // 10: AddFavorite
            suh_notimpl_1 as *const () as usize,                // 11: AddChannel
            suh_notimpl_6 as *const () as usize,                // 12: AddDesktopComponent
            suh_notimpl_2 as *const () as usize,                // 13: IsSubscribed
            suh_navigate_and_find as *const () as usize,        // 14: NavigateAndFind
            suh_notimpl_2 as *const () as usize,                // 15: ImportExportFavorites
            suh_notimpl_1 as *const () as usize,                // 16: AutoCompleteSaveForm
            suh_notimpl_3 as *const () as usize,                // 17: AutoScan
            suh_notimpl_1 as *const () as usize,                // 18: AutoCompleteAttach
            suh_notimpl_3 as *const () as usize,                // 19: ShowBrowserUI
        ]
    })
}

fn suh_site_vtbl() -> *const usize {
    register_vtable_once(&SUH_SITE_VTBL, || {
        [
            suh_site_qi as *const () as usize,
            suh_site_add_ref as *const () as usize,
            suh_site_release as *const () as usize,
            suh_set_site as *const () as usize,
            suh_get_site as *const () as usize,
        ]
    })
}

fn suh_safety_vtbl() -> *const usize {
    register_vtable_once(&SUH_SAFETY_VTBL, || {
        [
            suh_safety_qi as *const () as usize,
            suh_safety_add_ref as *const () as usize,
            suh_safety_release as *const () as usize,
            suh_get_interface_safety_options as *const () as usize,
            suh_set_interface_safety_options as *const () as usize,
        ]
    })
}

fn suh_dispex_vtbl() -> *const usize {
    register_vtable_once(&SUH_DISPEX_VTBL, || {
        [
            suh_dispex_qi as *const () as usize,                  // 0
            suh_dispex_add_ref as *const () as usize,             // 1
            suh_dispex_release as *const () as usize,             // 2
            suh_dispex_get_type_info_count as *const () as usize, // 3
            suh_dispex_get_type_info as *const () as usize,       // 4
            suh_dispex_get_ids_of_names as *const () as usize,    // 5
            suh_dispex_invoke as *const () as usize,              // 6
            suh_dispex_get_disp_id as *const () as usize,         // 7
            suh_dispex_invoke_ex as *const () as usize,           // 8
            suh_dispex_delete_by_name as *const () as usize,      // 9
            suh_dispex_delete_by_dispid as *const () as usize,    // 10
            suh_dispex_get_member_props as *const () as usize,    // 11
            suh_dispex_get_member_name as *const () as usize,     // 12
            suh_dispex_get_next_dispid as *const () as usize,     // 13
            suh_dispex_get_ns_parent as *const () as usize,       // 14
        ]
    })
}

#[inline]
fn suh_base_from_iface(iface: *mut c_void, iface_index: usize) -> Option<*mut c_void> {
    let addr = iface as usize;
    if addr <= u16::MAX as usize {
        return None;
    }
    let offset = iface_index.checked_mul(size_of::<usize>())?;
    let base = addr.checked_sub(offset)?;
    if base <= u16::MAX as usize {
        return None;
    }
    Some(base as *mut c_void)
}

#[inline]
unsafe fn pin_suh_iface(
    iface: *mut c_void,
    iface_index: usize,
) -> Option<(*mut c_void, Arc<ShellUiHelperState>)> {
    let base = suh_base_from_iface(iface, iface_index)?;
    SHELL_UI_HELPERS.pin(base).map(|st| (base, st))
}

#[inline]
fn suh_iface_index_for_iid(iid: &Guid) -> Option<usize> {
    if *iid == IID_IUnknown || *iid == IID_IDispatch || *iid == IID_ISHELLUIHELPER {
        Some(SUH_IFACE_PRIMARY)
    } else if *iid == IID_IOBJECTWITHSITE {
        Some(SUH_IFACE_SITE)
    } else if *iid == IID_IOBJECTSAFETY {
        Some(SUH_IFACE_SAFETY)
    } else if *iid == IID_IDISPATCHEX {
        Some(SUH_IFACE_DISPEX)
    } else {
        None
    }
}

unsafe fn suh_qi_iface(
    iface: *mut c_void,
    iface_index: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_opt = read_guid_checked(riid);
    if write_out_ptr_checked(ppv, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some((base, _pinned)) = pin_suh_iface(iface, iface_index) else {
        return E_INVALIDARG;
    };
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    let Some(target_idx) = suh_iface_index_for_iid(&iid) else {
        return E_NOINTERFACE;
    };
    let target = (base as *mut u8).add(target_idx * size_of::<usize>()) as *mut c_void;
    if SHELL_UI_HELPERS.add_ref(base) == 0 {
        return E_INVALIDARG;
    }
    if write_out_ptr_checked(ppv, target).is_err() {
        let (_, dropped) = SHELL_UI_HELPERS.release(base);
        drop(dropped);
        return E_POINTER;
    }
    S_OK
}

unsafe fn suh_add_ref_iface(iface: *mut c_void, iface_index: usize) -> u32 {
    let Some(base) = suh_base_from_iface(iface, iface_index) else {
        return 0;
    };
    SHELL_UI_HELPERS.add_ref(base)
}

unsafe fn suh_release_iface(iface: *mut c_void, iface_index: usize) -> u32 {
    let Some(base) = suh_base_from_iface(iface, iface_index) else {
        return 0;
    };
    let (rem, dropped) = SHELL_UI_HELPERS.release(base);
    drop(dropped);
    rem
}

unsafe fn connect_top_level_cp(
    sink_base: *mut c_void,
    connect: bool,
    site: *mut c_void,
    cookie_inout: &mut u32,
) {
    if (site as usize) <= u16::MAX as usize {
        return;
    }
    let Ok(top_sp) = query_service_checked(site, &SID_STOPLEVELBROWSER, &IID_ISERVICEPROVIDER)
    else {
        return;
    };
    let cpc_res = query_service_checked(top_sp, &IID_IWEBBROWSERAPP, &IID_IConnectionPointContainer);
    checked_release(top_sp);
    let Ok(cpc) = cpc_res else {
        return;
    };
    let sink: LPVOID = if connect {
        // Reverify our own private COM header is still live & untampered before
        // publishing `sink_base` to an external `Advise` callback.
        if SHELL_UI_HELPERS.pin(sink_base).is_none() {
            checked_release(cpc);
            return;
        }
        sink_base
    } else {
        null_mut()
    };
    let _ = ConnectToConnectionPoint(
        sink,
        &DIID_DWEBBROWSEREVENTS2,
        if connect { TRUE } else { FALSE },
        cpc,
        cookie_inout,
        null_mut(),
    );
    checked_release(cpc);
}

unsafe fn suh_set_site_state(
    base: *mut c_void,
    state: &ShellUiHelperState,
    new_site: *mut c_void,
) -> HRESULT {
    let new_held = if !new_site.is_null() {
        if (new_site as usize) <= u16::MAX as usize
            || method(new_site, 0).is_err()
            || method(new_site, 1).is_err()
            || method(new_site, 2).is_err()
        {
            return E_POINTER;
        }
        if checked_add_ref(new_site).is_err() {
            return E_POINTER;
        }
        Some(Arc::new(HeldGuestCom(new_site as usize)))
    } else {
        None
    };

    let (old_site, mut old_cookie) = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let old_s = inner.site.take();
        let old_c = inner.cp_cookie;
        inner.site = new_held.clone();
        inner.cp_cookie = 0;
        (old_s, old_c)
    };

    if let Some(old) = old_site {
        if old_cookie != 0 {
            connect_top_level_cp(null_mut(), false, old.ptr(), &mut old_cookie);
        }
        drop(old); // release guest ref strictly outside locks
    }

    if let Some(new_s) = new_held {
        let mut new_cookie: u32 = 0;
        connect_top_level_cp(base, true, new_s.ptr(), &mut new_cookie);
        if new_cookie != 0 {
            let still_same = {
                let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.site.as_ref().is_some_and(|s| Arc::ptr_eq(s, &new_s)) {
                    inner.cp_cookie = new_cookie;
                    true
                } else {
                    false
                }
            };
            if !still_same {
                connect_top_level_cp(null_mut(), false, new_s.ptr(), &mut new_cookie);
            }
        }
        drop(new_s);
    }
    S_OK
}

fn lookup_builtin_dispid(name: &str) -> Option<i32> {
    if name.eq_ignore_ascii_case("ResetFirstBootMode") {
        Some(1)
    } else if name.eq_ignore_ascii_case("ResetSafeMode") {
        Some(2)
    } else if name.eq_ignore_ascii_case("RefreshOfflineDesktop") {
        Some(3)
    } else if name.eq_ignore_ascii_case("AddFavorite") {
        Some(4)
    } else if name.eq_ignore_ascii_case("AddChannel") {
        Some(5)
    } else if name.eq_ignore_ascii_case("AddDesktopComponent") {
        Some(6)
    } else if name.eq_ignore_ascii_case("IsSubscribed") {
        Some(7)
    } else if name.eq_ignore_ascii_case("NavigateAndFind") {
        Some(8)
    } else if name.eq_ignore_ascii_case("ImportExportFavorites") {
        Some(9)
    } else if name.eq_ignore_ascii_case("AutoCompleteSaveForm") {
        Some(10)
    } else if name.eq_ignore_ascii_case("AutoScan") {
        Some(11)
    } else if name.eq_ignore_ascii_case("AutoCompleteAttach") {
        Some(12)
    } else if name.eq_ignore_ascii_case("ShowBrowserUI") {
        Some(13)
    } else {
        None
    }
}

unsafe fn suh_get_type_info_count_iface(
    iface: *mut c_void,
    iface_index: usize,
    pctinfo: *mut u32,
) -> HRESULT {
    if !valid_out(pctinfo) {
        return E_POINTER;
    }
    if pin_suh_iface(iface, iface_index).is_none() {
        return E_INVALIDARG;
    }
    if write_out_u32_checked(pctinfo, 0).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe fn suh_get_type_info_iface(
    iface: *mut c_void,
    iface_index: usize,
    _itinfo: u32,
    _lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr_checked(pptinfo, null_mut()).is_err() {
        return E_POINTER;
    }
    if pin_suh_iface(iface, iface_index).is_none() {
        return E_INVALIDARG;
    }
    DISP_E_BADINDEX
}

unsafe fn suh_get_ids_of_names_iface(
    iface: *mut c_void,
    iface_index: usize,
    riid: *const Guid,
    rgsz_names: *const *const u16,
    c_names: u32,
    lcid: u32,
    rg_disp_id: *mut i32,
) -> HRESULT {
    let iid_opt = read_guid_checked(riid);
    if c_names == 0 || c_names > MAX_DISPID_NAMES {
        return E_INVALIDARG;
    }
    let Some(ids_bytes) = (c_names as usize).checked_mul(size_of::<i32>()) else {
        return E_INVALIDARG;
    };
    if !valid_out_bytes(rg_disp_id.cast(), ids_bytes) {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, iface_index) else {
        return E_INVALIDARG;
    };
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    if (rgsz_names as usize) <= u16::MAX as usize {
        return E_POINTER;
    }

    // Stage all guest name strings before dispatching any external callback.
    let mut staged_bufs: Vec<Vec<u16>> = Vec::with_capacity(c_names as usize);
    for i in 0..c_names as usize {
        let elem_addr = match (rgsz_names as usize)
            .checked_add(i.checked_mul(size_of::<*const u16>()).unwrap_or(usize::MAX))
        {
            Some(a) => a,
            None => return E_POINTER,
        };
        let Ok(ptr_bytes) = guest_read::<8>(elem_addr as *const u8) else {
            return E_POINTER;
        };
        let name_ptr = u64::from_le_bytes(ptr_bytes) as *const u16;
        let Some(mut units) = read_guest_wide_bounded(name_ptr, 256) else {
            return E_POINTER;
        };
        units.push(0);
        staged_bufs.push(units);
    }
    let staged_ptrs: Vec<*const u16> = staged_bufs.iter().map(|b| b.as_ptr()).collect();
    let mut local_ids = vec![DISPID_UNKNOWN; c_names as usize];

    let (r_dex, r_disp) = pinned.external_pair();
    if let Some(target) = r_dex.or(r_disp) {
        let hr = checked_slot_hr(
            target.ptr(),
            5,
            &[
                &iid as *const Guid as u64,
                staged_ptrs.as_ptr() as u64,
                c_names as u64,
                lcid as u64,
                local_ids.as_mut_ptr() as u64,
            ],
        );
        drop(target);
        if hr >= 0 {
            if local_ids[0] > 0 {
                let Some(shifted) = local_ids[0].checked_add(EXT_DISPID_OFFSET) else {
                    return DISP_E_UNKNOWNNAME;
                };
                local_ids[0] = shifted;
            }
            if !valid_out_bytes(rg_disp_id.cast(), ids_bytes) {
                return E_POINTER;
            }
            let mut raw = Vec::with_capacity(ids_bytes);
            for id in &local_ids {
                raw.extend_from_slice(&id.to_le_bytes());
            }
            if guest_write(rg_disp_id, &raw).is_err() {
                return E_POINTER;
            }
            return hr;
        }
    }

    // Fallback to built-in IShellUIHelper member table.
    local_ids.fill(DISPID_UNKNOWN);
    let name0_slice = &staged_bufs[0][..staged_bufs[0].len().saturating_sub(1)];
    let name0 = String::from_utf16_lossy(name0_slice);
    let found = lookup_builtin_dispid(&name0);
    if let Some(dispid) = found {
        local_ids[0] = dispid;
    }
    if !valid_out_bytes(rg_disp_id.cast(), ids_bytes) {
        return E_POINTER;
    }
    let mut raw = Vec::with_capacity(ids_bytes);
    for id in &local_ids {
        raw.extend_from_slice(&id.to_le_bytes());
    }
    if guest_write(rg_disp_id, &raw).is_err() {
        return E_POINTER;
    }
    if found.is_some() && c_names == 1 {
        S_OK
    } else {
        DISP_E_UNKNOWNNAME
    }
}

unsafe fn suh_invoke_iface(
    iface: *mut c_void,
    iface_index: usize,
    disp_id: i32,
    riid: *const Guid,
    lcid: u32,
    w_flags: u16,
    p_disp_params: *mut DispParams,
    p_var_result: *mut VariantRaw,
    p_excep_info: *mut c_void,
    pu_arg_err: *mut u32,
) -> HRESULT {
    let iid_opt = read_guid_checked(riid);
    if !p_var_result.is_null() && !valid_out(p_var_result) {
        return E_POINTER;
    }
    if !p_excep_info.is_null() && !valid_out_bytes(p_excep_info, EXCEPINFO_SIZE) {
        return E_POINTER;
    }
    if !pu_arg_err.is_null() && !valid_out(pu_arg_err) {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, iface_index) else {
        return E_INVALIDARG;
    };
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    let mut staged_dp = match StagedDispParams::stage(p_disp_params) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (1..=MAX_BUILTIN_SHELLUIHELPER_DISPID).contains(&disp_id) {
        if disp_id == DISPID_MS_IS_META_REFERRER_AVAILABLE {
            return DISP_E_MEMBERNOTFOUND;
        }
        return E_NOTIMPL;
    }
    let (r_dex, r_disp) = pinned.external_pair();
    let Some(target) = r_dex.or(r_disp) else {
        return DISP_E_MEMBERNOTFOUND;
    };
    let fwd_id = if disp_id > MAX_BUILTIN_SHELLUIHELPER_DISPID {
        disp_id - EXT_DISPID_OFFSET
    } else {
        disp_id
    };
    let mut raw_dp = staged_dp.as_mut().map(StagedDispParams::as_raw);
    let dp_arg = raw_dp
        .as_mut()
        .map_or(0u64, |d| d as *mut DispParams as u64);
    let mut local_var = VariantRaw::empty();
    let var_arg = if p_var_result.is_null() {
        0u64
    } else {
        &mut local_var as *mut VariantRaw as u64
    };
    let mut local_ei = [0u8; EXCEPINFO_SIZE];
    let ei_arg = if p_excep_info.is_null() {
        0u64
    } else {
        local_ei.as_mut_ptr() as u64
    };
    let mut local_arg_err: u32 = 0;
    let err_arg = if pu_arg_err.is_null() {
        0u64
    } else {
        &mut local_arg_err as *mut u32 as u64
    };

    let hr = checked_slot9_hr(
        target.ptr(),
        6,
        [
            fwd_id as i64 as u64,
            &iid as *const Guid as u64,
            lcid as u64,
            w_flags as u64,
            dp_arg,
            var_arg,
            ei_arg,
            err_arg,
        ],
    );
    drop(target);

    if hr >= 0 && !p_var_result.is_null() {
        if !valid_out(p_var_result) || guest_write(p_var_result, &local_var.to_bytes()).is_err() {
            if local_var.vt == VT_BSTR {
                safe_sys_free_string(local_var.data0 as *mut u16);
            }
            return E_POINTER;
        }
    } else if local_var.vt == VT_BSTR {
        safe_sys_free_string(local_var.data0 as *mut u16);
    }
    if !p_excep_info.is_null() && local_ei.iter().any(|&b| b != 0) {
        if !valid_out_bytes(p_excep_info, EXCEPINFO_SIZE)
            || guest_write(p_excep_info, &local_ei).is_err()
        {
            return E_POINTER;
        }
    }
    if !pu_arg_err.is_null()
        && (hr >= 0 || local_arg_err != 0)
        && write_out_u32_checked(pu_arg_err, local_arg_err).is_err()
    {
        return E_POINTER;
    }
    hr
}

// --- Primary vtable (offset +0x00: IUnknown + IDispatch + IShellUIHelper) ---

unsafe extern "win64" fn suh_helper_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    suh_qi_iface(this, SUH_IFACE_PRIMARY, riid, ppv)
}

unsafe extern "win64" fn suh_helper_add_ref(this: *mut c_void) -> u32 {
    suh_add_ref_iface(this, SUH_IFACE_PRIMARY)
}

unsafe extern "win64" fn suh_helper_release(this: *mut c_void) -> u32 {
    suh_release_iface(this, SUH_IFACE_PRIMARY)
}

unsafe extern "win64" fn suh_get_type_info_count(this: *mut c_void, pctinfo: *mut u32) -> HRESULT {
    suh_get_type_info_count_iface(this, SUH_IFACE_PRIMARY, pctinfo)
}

unsafe extern "win64" fn suh_get_type_info(
    this: *mut c_void,
    itinfo: u32,
    lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    suh_get_type_info_iface(this, SUH_IFACE_PRIMARY, itinfo, lcid, pptinfo)
}

unsafe extern "win64" fn suh_get_ids_of_names(
    this: *mut c_void,
    riid: *const Guid,
    rgsz_names: *const *const u16,
    c_names: u32,
    lcid: u32,
    rg_disp_id: *mut i32,
) -> HRESULT {
    suh_get_ids_of_names_iface(
        this,
        SUH_IFACE_PRIMARY,
        riid,
        rgsz_names,
        c_names,
        lcid,
        rg_disp_id,
    )
}

unsafe extern "win64" fn suh_invoke(
    this: *mut c_void,
    disp_id: i32,
    riid: *const Guid,
    lcid: u32,
    w_flags: u16,
    p_disp_params: *mut DispParams,
    p_var_result: *mut VariantRaw,
    p_excep_info: *mut c_void,
    pu_arg_err: *mut u32,
) -> HRESULT {
    suh_invoke_iface(
        this,
        SUH_IFACE_PRIMARY,
        disp_id,
        riid,
        lcid,
        w_flags,
        p_disp_params,
        p_var_result,
        p_excep_info,
        pu_arg_err,
    )
}

unsafe extern "win64" fn suh_navigate_and_find(
    this: *mut c_void,
    bstr_url: *const u16,
    bstr_query: *const u16,
    pvar_target_frame: *mut VariantRaw,
) -> HRESULT {
    let Some((_base, pinned)) = pin_suh_iface(this, SUH_IFACE_PRIMARY) else {
        return E_INVALIDARG;
    };
    let Some(mut url_units) = read_guest_wide_bounded(bstr_url, MAX_WIDE_CCH) else {
        return S_FALSE;
    };
    if url_units.is_empty() {
        return S_FALSE;
    }
    let staged_target = if !pvar_target_frame.is_null() {
        if (pvar_target_frame as usize) <= u16::MAX as usize {
            return E_POINTER;
        }
        let Ok(vb) = guest_read::<24>(pvar_target_frame.cast()) else {
            return E_POINTER;
        };
        Some(VariantRaw::from_bytes(vb))
    } else {
        None
    };
    let query_units = if !bstr_query.is_null() {
        match read_guest_wide_bounded(bstr_query, MAX_WIDE_CCH) {
            Some(q) => Some(q),
            None => return E_POINTER,
        }
    } else {
        None
    };

    let site_opt = {
        let mut inner = pinned.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.find_query = query_units;
        inner.site.clone()
    };
    let Some(site_ref) = site_opt else {
        return S_FALSE;
    };
    let wb2_res = query_service_checked(site_ref.ptr(), &IID_IWEBBROWSERAPP, &IID_IWEBBROWSER2);
    drop(site_ref);
    let Ok(wb2) = wb2_res else {
        return S_FALSE;
    };

    url_units.push(0);
    let url_bstr = SysAllocString(url_units.as_ptr());
    if url_bstr.is_null() {
        checked_release(wb2);
        return E_OUTOFMEMORY;
    }
    let mut flags_var = VariantRaw::i2(0x0300);
    let mut empty_var = VariantRaw::empty();
    let mut target_var = staged_target.unwrap_or_else(VariantRaw::empty);
    // Retail `0x16cd2f`: `IWebBrowser::Navigate` is vtable slot 11 (`0x58 / 8`).
    let hr = checked_slot_hr(
        wb2,
        11,
        &[
            url_bstr as u64,
            &mut flags_var as *mut VariantRaw as u64,
            &mut target_var as *mut VariantRaw as u64,
            &mut empty_var as *mut VariantRaw as u64,
            &mut empty_var as *mut VariantRaw as u64,
        ],
    );
    SysFreeString(url_bstr);
    checked_release(wb2);
    if hr >= 0 { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn suh_notimpl_0(this: *mut c_void) -> HRESULT {
    if pin_suh_iface(this, SUH_IFACE_PRIMARY).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn suh_notimpl_1(this: *mut c_void, _a1: usize) -> HRESULT {
    if pin_suh_iface(this, SUH_IFACE_PRIMARY).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn suh_notimpl_2(this: *mut c_void, _a1: usize, _a2: usize) -> HRESULT {
    if pin_suh_iface(this, SUH_IFACE_PRIMARY).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn suh_notimpl_3(
    this: *mut c_void,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    if pin_suh_iface(this, SUH_IFACE_PRIMARY).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn suh_notimpl_6(
    this: *mut c_void,
    _a1: usize,
    _a2: usize,
    _a3: usize,
    _a4: usize,
    _a5: usize,
    _a6: usize,
) -> HRESULT {
    if pin_suh_iface(this, SUH_IFACE_PRIMARY).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

// --- IObjectWithSite tearoff (offset +0x08) ---

unsafe extern "win64" fn suh_site_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    suh_qi_iface(iface, SUH_IFACE_SITE, riid, ppv)
}

unsafe extern "win64" fn suh_site_add_ref(iface: *mut c_void) -> u32 {
    suh_add_ref_iface(iface, SUH_IFACE_SITE)
}

unsafe extern "win64" fn suh_site_release(iface: *mut c_void) -> u32 {
    suh_release_iface(iface, SUH_IFACE_SITE)
}

unsafe extern "win64" fn suh_set_site(iface: *mut c_void, p_unk_site: *mut c_void) -> HRESULT {
    let Some((base, pinned)) = pin_suh_iface(iface, SUH_IFACE_SITE) else {
        return E_INVALIDARG;
    };
    suh_set_site_state(base, &pinned, p_unk_site)
}

unsafe extern "win64" fn suh_get_site(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let iid_opt = read_guid_checked(riid);
    if write_out_ptr_checked(ppv, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_SITE) else {
        return E_INVALIDARG;
    };
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    let site_opt = {
        let inner = pinned.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.site.clone()
    };
    let Some(site_ref) = site_opt else {
        return E_FAIL;
    };
    let mut local_out: *mut c_void = null_mut();
    let hr = checked_qi(site_ref.ptr(), &iid, &mut local_out);
    drop(site_ref);
    if hr >= 0 {
        if local_out.is_null() {
            return E_NOINTERFACE;
        }
        if write_out_ptr_checked(ppv, local_out).is_err() {
            checked_release(local_out);
            return E_POINTER;
        }
    }
    hr
}

// --- IObjectSafety tearoff (offset +0x10) ---

unsafe extern "win64" fn suh_safety_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    suh_qi_iface(iface, SUH_IFACE_SAFETY, riid, ppv)
}

unsafe extern "win64" fn suh_safety_add_ref(iface: *mut c_void) -> u32 {
    suh_add_ref_iface(iface, SUH_IFACE_SAFETY)
}

unsafe extern "win64" fn suh_safety_release(iface: *mut c_void) -> u32 {
    suh_release_iface(iface, SUH_IFACE_SAFETY)
}

unsafe extern "win64" fn suh_get_interface_safety_options(
    iface: *mut c_void,
    riid: *const Guid,
    pdw_supported: *mut u32,
    pdw_enabled: *mut u32,
) -> HRESULT {
    let iid_opt = read_guid_checked(riid);
    if !valid_out(pdw_supported) || !valid_out(pdw_enabled) {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_SAFETY) else {
        return E_INVALIDARG;
    };
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    if iid == IID_IDispatch {
        let enabled = {
            let inner = pinned.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.safety_options & INTERFACESAFE_FOR_UNTRUSTED_CALLER
        };
        if write_out_u32_checked(pdw_supported, INTERFACESAFE_FOR_UNTRUSTED_CALLER).is_err()
            || write_out_u32_checked(pdw_enabled, enabled).is_err()
        {
            return E_POINTER;
        }
        S_OK
    } else {
        if write_out_u32_checked(pdw_supported, 0).is_err()
            || write_out_u32_checked(pdw_enabled, 0).is_err()
        {
            return E_POINTER;
        }
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn suh_set_interface_safety_options(
    iface: *mut c_void,
    riid: *const Guid,
    dw_option_set_mask: u32,
    dw_enabled_options: u32,
) -> HRESULT {
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_SAFETY) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid != IID_IDispatch {
        return E_NOINTERFACE;
    }
    if (dw_option_set_mask & !INTERFACESAFE_FOR_UNTRUSTED_CALLER) != 0 {
        return E_FAIL;
    }
    let mut inner = pinned.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.safety_options =
        (inner.safety_options & !dw_option_set_mask) | (dw_option_set_mask & dw_enabled_options);
    S_OK
}

// --- IDispatchEx tearoff (offset +0x18) ---

unsafe extern "win64" fn suh_dispex_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    suh_qi_iface(iface, SUH_IFACE_DISPEX, riid, ppv)
}

unsafe extern "win64" fn suh_dispex_add_ref(iface: *mut c_void) -> u32 {
    suh_add_ref_iface(iface, SUH_IFACE_DISPEX)
}

unsafe extern "win64" fn suh_dispex_release(iface: *mut c_void) -> u32 {
    suh_release_iface(iface, SUH_IFACE_DISPEX)
}

unsafe extern "win64" fn suh_dispex_get_type_info_count(
    iface: *mut c_void,
    pctinfo: *mut u32,
) -> HRESULT {
    suh_get_type_info_count_iface(iface, SUH_IFACE_DISPEX, pctinfo)
}

unsafe extern "win64" fn suh_dispex_get_type_info(
    iface: *mut c_void,
    itinfo: u32,
    lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    suh_get_type_info_iface(iface, SUH_IFACE_DISPEX, itinfo, lcid, pptinfo)
}

unsafe extern "win64" fn suh_dispex_get_ids_of_names(
    iface: *mut c_void,
    riid: *const Guid,
    rgsz_names: *const *const u16,
    c_names: u32,
    lcid: u32,
    rg_disp_id: *mut i32,
) -> HRESULT {
    suh_get_ids_of_names_iface(
        iface,
        SUH_IFACE_DISPEX,
        riid,
        rgsz_names,
        c_names,
        lcid,
        rg_disp_id,
    )
}

unsafe extern "win64" fn suh_dispex_invoke(
    iface: *mut c_void,
    disp_id: i32,
    riid: *const Guid,
    lcid: u32,
    w_flags: u16,
    p_disp_params: *mut DispParams,
    p_var_result: *mut VariantRaw,
    p_excep_info: *mut c_void,
    pu_arg_err: *mut u32,
) -> HRESULT {
    suh_invoke_iface(
        iface,
        SUH_IFACE_DISPEX,
        disp_id,
        riid,
        lcid,
        w_flags,
        p_disp_params,
        p_var_result,
        p_excep_info,
        pu_arg_err,
    )
}

unsafe extern "win64" fn suh_dispex_get_disp_id(
    iface: *mut c_void,
    bstr_name: *const u16,
    grfdex: u32,
    pid: *mut i32,
) -> HRESULT {
    if !valid_out(pid) {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let Some(mut units) = read_guest_wide_bounded(bstr_name, 256) else {
        return E_POINTER;
    };
    let name = String::from_utf16_lossy(&units);
    units.push(0);

    let lcid = GetSystemDefaultLCID();
    let (r_dex, r_disp) = pinned.external_pair();
    let mut ext_id: i32 = DISPID_UNKNOWN;

    let ext_hr = if let Some(dex) = r_dex {
        let staged_bstr = SysAllocString(units.as_ptr());
        if staged_bstr.is_null() {
            return E_OUTOFMEMORY;
        }
        let hr = checked_slot_hr(
            dex.ptr(),
            7,
            &[
                staged_bstr as u64,
                grfdex as u64,
                &mut ext_id as *mut i32 as u64,
            ],
        );
        SysFreeString(staged_bstr);
        drop(dex);
        Some(hr)
    } else if let Some(disp) = r_disp {
        let mut name_ptr = units.as_ptr();
        let hr = checked_slot_hr(
            disp.ptr(),
            5,
            &[
                &Guid::ZERO as *const Guid as u64,
                &mut name_ptr as *mut *const u16 as u64,
                1u64,
                lcid as u64,
                &mut ext_id as *mut i32 as u64,
            ],
        );
        drop(disp);
        Some(hr)
    } else {
        None
    };

    if let Some(hr) = ext_hr {
        if hr >= 0 {
            let final_id = if ext_id > 0 {
                match ext_id.checked_add(EXT_DISPID_OFFSET) {
                    Some(v) => v,
                    None => return DISP_E_UNKNOWNNAME,
                }
            } else {
                ext_id
            };
            if write_out_i32_checked(pid, final_id).is_err() {
                return E_POINTER;
            }
            return hr;
        }
    }

    if let Some(id) = lookup_builtin_dispid(&name) {
        if write_out_i32_checked(pid, id).is_err() {
            return E_POINTER;
        }
        return S_OK;
    }
    // Retail `0x16bc1d..0x16bc38`: exact case-sensitive match for `"msIsMetaReferrerAvailable"` (len 25).
    if name == "msIsMetaReferrerAvailable" {
        if write_out_i32_checked(pid, DISPID_MS_IS_META_REFERRER_AVAILABLE).is_err() {
            return E_POINTER;
        }
        return S_OK;
    }
    if write_out_i32_checked(pid, DISPID_UNKNOWN).is_err() {
        return E_POINTER;
    }
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn suh_dispex_invoke_ex(
    iface: *mut c_void,
    id: i32,
    lcid: u32,
    w_flags: u16,
    pdp: *mut DispParams,
    pvar_res: *mut VariantRaw,
    pei: *mut c_void,
    psp_caller: *mut c_void,
) -> HRESULT {
    if !pvar_res.is_null() && !valid_out(pvar_res) {
        return E_POINTER;
    }
    if !pei.is_null() && !valid_out_bytes(pei, EXCEPINFO_SIZE) {
        return E_POINTER;
    }
    if !psp_caller.is_null()
        && ((psp_caller as usize) <= u16::MAX as usize
            || method(psp_caller, 0).is_err()
            || method(psp_caller, 1).is_err()
            || method(psp_caller, 2).is_err())
    {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let mut staged_dp = match StagedDispParams::stage(pdp) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (1..=MAX_BUILTIN_SHELLUIHELPER_DISPID).contains(&id) {
        if id == DISPID_MS_IS_META_REFERRER_AVAILABLE {
            return DISP_E_MEMBERNOTFOUND;
        }
        return E_NOTIMPL;
    }
    let fwd_id = if id > MAX_BUILTIN_SHELLUIHELPER_DISPID {
        id - EXT_DISPID_OFFSET
    } else {
        id
    };
    let (r_dex, r_disp) = pinned.external_pair();
    if r_dex.is_none() && r_disp.is_none() {
        return DISP_E_MEMBERNOTFOUND;
    }

    let mut raw_dp = staged_dp.as_mut().map(StagedDispParams::as_raw);
    let dp_arg = raw_dp
        .as_mut()
        .map_or(0u64, |d| d as *mut DispParams as u64);
    let mut local_var = VariantRaw::empty();
    let var_arg = if pvar_res.is_null() {
        0u64
    } else {
        &mut local_var as *mut VariantRaw as u64
    };
    let mut local_ei = [0u8; EXCEPINFO_SIZE];
    let ei_arg = if pei.is_null() {
        0u64
    } else {
        local_ei.as_mut_ptr() as u64
    };

    let hr = if let Some(dex) = r_dex {
        let h = checked_slot_hr(
            dex.ptr(),
            8,
            &[
                fwd_id as i64 as u64,
                lcid as u64,
                w_flags as u64,
                dp_arg,
                var_arg,
                ei_arg,
                psp_caller as u64,
            ],
        );
        drop(dex);
        h
    } else if let Some(disp) = r_disp {
        let mut arg_err: u32 = 0;
        let h = checked_slot9_hr(
            disp.ptr(),
            6,
            [
                fwd_id as i64 as u64,
                &Guid::ZERO as *const Guid as u64,
                lcid as u64,
                w_flags as u64,
                dp_arg,
                var_arg,
                ei_arg,
                &mut arg_err as *mut u32 as u64,
            ],
        );
        drop(disp);
        h
    } else {
        DISP_E_MEMBERNOTFOUND
    };

    if hr >= 0 && !pvar_res.is_null() {
        if !valid_out(pvar_res) || guest_write(pvar_res, &local_var.to_bytes()).is_err() {
            if local_var.vt == VT_BSTR {
                safe_sys_free_string(local_var.data0 as *mut u16);
            }
            return E_POINTER;
        }
    } else if local_var.vt == VT_BSTR {
        safe_sys_free_string(local_var.data0 as *mut u16);
    }
    if !pei.is_null() && local_ei.iter().any(|&b| b != 0) {
        if !valid_out_bytes(pei, EXCEPINFO_SIZE) || guest_write(pei, &local_ei).is_err() {
            return E_POINTER;
        }
    }
    hr
}

unsafe extern "win64" fn suh_dispex_delete_by_name(
    iface: *mut c_void,
    bstr_name: *const u16,
    grfdex: u32,
) -> HRESULT {
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let Some(mut units) = read_guest_wide_bounded(bstr_name, 256) else {
        return E_POINTER;
    };
    let Some(dex) = pinned.ext_dispex.clone() else {
        return E_NOTIMPL;
    };
    units.push(0);
    let staged_bstr = SysAllocString(units.as_ptr());
    if staged_bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = checked_slot_hr(dex.ptr(), 9, &[staged_bstr as u64, grfdex as u64]);
    SysFreeString(staged_bstr);
    drop(dex);
    hr
}

unsafe extern "win64" fn suh_dispex_delete_by_dispid(iface: *mut c_void, id: i32) -> HRESULT {
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let Some(dex) = pinned.ext_dispex.clone() else {
        return E_NOTIMPL;
    };
    let hr = checked_slot_hr(dex.ptr(), 10, &[id as i64 as u64]);
    drop(dex);
    hr
}

unsafe extern "win64" fn suh_dispex_get_member_props(
    iface: *mut c_void,
    id: i32,
    grfdex_fetch: u32,
    pgrfdex: *mut u32,
) -> HRESULT {
    if !valid_out(pgrfdex) {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let Some(dex) = pinned.ext_dispex.clone() else {
        return E_NOTIMPL;
    };
    let mut local_props: u32 = 0;
    let hr = checked_slot_hr(
        dex.ptr(),
        11,
        &[
            id as i64 as u64,
            grfdex_fetch as u64,
            &mut local_props as *mut u32 as u64,
        ],
    );
    drop(dex);
    if hr >= 0 && write_out_u32_checked(pgrfdex, local_props).is_err() {
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn suh_dispex_get_member_name(
    iface: *mut c_void,
    id: i32,
    pbstr_name: *mut *mut u16,
) -> HRESULT {
    if write_out_ptr_checked(pbstr_name.cast(), null_mut()).is_err() {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let Some(dex) = pinned.ext_dispex.clone() else {
        return E_NOTIMPL;
    };
    let mut local_bstr: *mut u16 = null_mut();
    let hr = checked_slot_hr(
        dex.ptr(),
        12,
        &[id as i64 as u64, &mut local_bstr as *mut *mut u16 as u64],
    );
    drop(dex);
    if hr >= 0 && write_out_ptr_checked(pbstr_name.cast(), local_bstr.cast()).is_err() {
        safe_sys_free_string(local_bstr);
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn suh_dispex_get_next_dispid(
    iface: *mut c_void,
    grfdex: u32,
    id: i32,
    pid: *mut i32,
) -> HRESULT {
    if !valid_out(pid) {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let Some(dex) = pinned.ext_dispex.clone() else {
        return E_NOTIMPL;
    };
    let mut local_pid: i32 = DISPID_UNKNOWN;
    let hr = checked_slot_hr(
        dex.ptr(),
        13,
        &[
            grfdex as u64,
            id as i64 as u64,
            &mut local_pid as *mut i32 as u64,
        ],
    );
    drop(dex);
    if hr >= 0 && write_out_i32_checked(pid, local_pid).is_err() {
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn suh_dispex_get_ns_parent(
    iface: *mut c_void,
    ppunk: *mut *mut c_void,
) -> HRESULT {
    if write_out_ptr_checked(ppunk, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some((_base, pinned)) = pin_suh_iface(iface, SUH_IFACE_DISPEX) else {
        return E_INVALIDARG;
    };
    let Some(dex) = pinned.ext_dispex.clone() else {
        return E_NOTIMPL;
    };
    let mut local_unk: *mut c_void = null_mut();
    let hr = checked_slot_hr(dex.ptr(), 14, &[&mut local_unk as *mut *mut c_void as u64]);
    drop(dex);
    if hr >= 0 && write_out_ptr_checked(ppunk, local_unk).is_err() {
        checked_release(local_unk);
        return E_POINTER;
    }
    hr
}

/// `SHDOCVW.#152` (`CShellUIHelper_CreateInstance2`, retail Win10 x64
/// `ieframe.dll` RVA `0x16fbf0`, exported as `ieframe.#152`).
///
/// Note retail Win64 parameter order: `ppv` is parameter 1 (`%rcx`), `riid` is
/// parameter 2 (`%rdx`), `p_site` is parameter 3 (`%r8`), and `p_external_disp`
/// is parameter 4 (`%r9`).
pub(super) unsafe extern "win64" fn cshell_ui_helper_create_instance2(
    ppv: *mut *mut c_void,
    riid: *const Guid,
    p_site: *mut c_void,
    p_external_disp: *mut c_void,
) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_opt = read_guid_checked(riid);
    if write_out_ptr_checked(ppv, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(iid) = iid_opt else {
        return E_POINTER;
    };
    if !p_site.is_null()
        && ((p_site as usize) <= u16::MAX as usize
            || method(p_site, 0).is_err()
            || method(p_site, 1).is_err()
            || method(p_site, 2).is_err())
    {
        return E_POINTER;
    }
    if !p_external_disp.is_null()
        && ((p_external_disp as usize) <= u16::MAX as usize
            || method(p_external_disp, 0).is_err()
            || method(p_external_disp, 1).is_err()
            || method(p_external_disp, 2).is_err())
    {
        return E_POINTER;
    }

    let Some(iface_idx) = suh_iface_index_for_iid(&iid) else {
        return E_NOINTERFACE;
    };

    let (ext_dispex, ext_disp) = if !p_external_disp.is_null() {
        let mut p_dex: *mut c_void = null_mut();
        let hr = checked_qi(p_external_disp, &IID_IDISPATCHEX, &mut p_dex);
        if hr >= 0 && !p_dex.is_null() {
            if method(p_dex, 2).is_err() {
                return E_POINTER;
            }
            (Some(Arc::new(HeldGuestCom(p_dex as usize))), None)
        } else {
            if checked_add_ref(p_external_disp).is_err() {
                return E_POINTER;
            }
            (None, Some(Arc::new(HeldGuestCom(p_external_disp as usize))))
        }
    } else {
        (None, None)
    };

    let state = ShellUiHelperState::new(ext_dispex, ext_disp);
    let base = match SHELL_UI_HELPERS.alloc_interfaces(
        [
            suh_helper_vtbl(),
            suh_site_vtbl(),
            suh_safety_vtbl(),
            suh_dispex_vtbl(),
        ],
        Arc::clone(&state),
    ) {
        Ok(b) => b,
        Err(hr) => {
            drop(state);
            return hr;
        }
    };

    if !p_site.is_null() {
        let hr_site = suh_set_site_state(base, &state, p_site);
        if hr_site < 0 {
            let (_, dropped) = SHELL_UI_HELPERS.release(base);
            drop(dropped);
            drop(state);
            return hr_site;
        }
    }

    let target = (base as *mut u8).add(iface_idx * size_of::<usize>()) as *mut c_void;
    if write_out_ptr_checked(ppv, target).is_err() {
        let (_, dropped) = SHELL_UI_HELPERS.release(base);
        drop(dropped);
        drop(state);
        return E_POINTER;
    }
    drop(state);
    S_OK
}

// ---------------------------------------------------------------------------
// Native unit tests (must remain at bottom for win32-rt/build.rs scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, register_vtable_ptrs, ComObj, IID_IConnectionPoint};
    use crate::misc::ole32::{CoCreateInstance, CoGetClassObject};
    use crate::user32::class::{RegisterClassW, UnregisterClassW, WNDCLASS};
    use crate::user32::defproc::DefWindowProcW;
    use crate::user32::message::PeekMessageW;
    use crate::user32::window::{CreateWindowExW, DestroyWindow};
    use crate::user32::{guest, ws, LRESULT, MSG, WPARAM};
    use std::ptr::{read_unaligned, write_unaligned};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    const SW_MINIMIZE: i32 = 6;
    const IID_ISHELLUIHELPER2: Guid = guid("a7fe6eda-1932-4281-b881-87b31b8bc52c");

    static AUTO_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    #[test]
    fn export_visibility_matches_wine12_noname_spec() {
        let _: unsafe extern "win64" fn(
            *mut *mut c_void,
            *const Guid,
            *mut c_void,
            *mut c_void,
        ) -> HRESULT = cshell_ui_helper_create_instance2;
        let _: unsafe extern "win64" fn() = ie_clean_up_automation_object;
        let _: unsafe extern "win64" fn(*mut c_void) = ie_on_first_browser_creation;
        let _: unsafe extern "win64" fn(HWND) -> BOOL = iedde_window_destroyed;
        let _: unsafe extern "win64" fn(HWND) -> BOOL = iedde_new_window;

        for (ord, ptr, hidden) in [
            (
                152u16,
                cshell_ui_helper_create_instance2 as *const (),
                "CShellUIHelper_CreateInstance2",
            ),
            (
                194u16,
                ie_clean_up_automation_object as *const (),
                "IECleanUpAutomationObject",
            ),
            (
                195u16,
                ie_on_first_browser_creation as *const (),
                "IEOnFirstBrowserCreation",
            ),
            (
                196u16,
                iedde_window_destroyed as *const (),
                "IEDDE_WindowDestroyed",
            ),
            (197u16, iedde_new_window as *const (), "IEDDE_NewWindow"),
        ] {
            assert_eq!(crate::lookup_ordinal("shdocvw.dll", ord), Some(ptr));
            assert!(crate::lookup("shdocvw.dll", hidden).is_none());
            assert!(crate::lookup("shdocvw.dll", &format!("#{ord}")).is_none());
        }
    }

    // --- Mock COM automation browser producer ---

    struct MockAutomationBrowser {
        qi_calls: AtomicU32,
        marker: u32,
    }

    unsafe extern "win64" fn mock_auto_qi(
        this: *mut ComObj<MockAutomationBrowser>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_unaligned(ppv, null_mut());
        let Some(iid) = read_guid_checked(riid) else {
            return E_POINTER;
        };
        (*this).inner.qi_calls.fetch_add(1, Ordering::SeqCst);
        if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IWEBBROWSER2 {
            com_add_ref(this);
            write_unaligned(ppv, this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    static MOCK_AUTO_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

    fn mock_auto_vtbl() -> *const usize {
        register_vtable_once(&MOCK_AUTO_VTBL, || {
            [
                mock_auto_qi as *const () as usize,
                com_add_ref::<MockAutomationBrowser> as *const () as usize,
                com_release::<MockAutomationBrowser> as *const () as usize,
            ]
        })
    }

    #[test]
    fn first_browser_creation_and_cleanup_roundtrip_and_hardening() {
        let _guard = AUTO_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            ie_clean_up_automation_object();

            let prod1 = ComObj::new(
                mock_auto_vtbl(),
                MockAutomationBrowser {
                    qi_calls: AtomicU32::new(0),
                    marker: 0x1951,
                },
            );
            assert_eq!(ComObj::ref_count(prod1), 1);

            // Register first browser automation producer.
            ie_on_first_browser_creation(prod1.cast());
            assert_eq!(ComObj::ref_count(prod1), 2);

            // Consume via CoGetClassObject + IClassFactory::CreateInstance (one-shot).
            let ie_clsid = CLSID_INTERNET_EXPLORER.to_bytes();
            let cf_iid = IID_IClassFactory.to_bytes();
            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                CoGetClassObject(
                    ie_clsid.as_ptr(),
                    CLSCTX_LOCAL_SERVER,
                    null_mut(),
                    cf_iid.as_ptr(),
                    &mut cf,
                ),
                S_OK
            );
            assert!(!cf.is_null());

            // Output pointer overlapping live class factory header is rejected without corrupting it.
            assert_eq!(
                checked_slot_hr(
                    cf,
                    0,
                    &[&IID_IUnknown as *const Guid as u64, cf as u64],
                ),
                E_POINTER
            );
            assert_eq!(
                checked_slot_hr(
                    cf,
                    3,
                    &[0, &IID_IWEBBROWSER2 as *const Guid as u64, cf as u64],
                ),
                E_POINTER
            );
            assert_eq!(ComObj::ref_count(prod1), 2);

            // Copied class factory header is rejected on all 5 IClassFactory slots without consuming prod1.
            let mut copied_cf = [(cf as *const usize).read_unaligned()];
            let copied_cf_ptr = copied_cf.as_mut_ptr().cast::<c_void>();
            let mut copied_out: *mut c_void = 0x55usize as *mut c_void;
            assert_eq!(
                checked_slot_hr(
                    copied_cf_ptr,
                    0,
                    &[
                        &IID_IClassFactory as *const Guid as u64,
                        &mut copied_out as *mut *mut c_void as u64,
                    ],
                ),
                E_INVALIDARG
            );
            assert!(copied_out.is_null());
            assert_eq!(checked_call8(copied_cf_ptr, 1, &[]).unwrap(), 0);
            assert_eq!(checked_call8(copied_cf_ptr, 2, &[]).unwrap(), 0);
            copied_out = 0x55usize as *mut c_void;
            assert_eq!(
                checked_slot_hr(
                    copied_cf_ptr,
                    3,
                    &[
                        0,
                        &IID_IWEBBROWSER2 as *const Guid as u64,
                        &mut copied_out as *mut *mut c_void as u64,
                    ],
                ),
                E_INVALIDARG
            );
            assert!(copied_out.is_null());
            assert_eq!(checked_slot_hr(copied_cf_ptr, 4, &[1]), E_INVALIDARG);
            assert_eq!(ComObj::ref_count(prod1), 2);

            // Tampered live class factory header is rejected until restored.
            let orig_cf_vtbl = (cf as *const usize).read_unaligned();
            let cf_vtbl_ptr = orig_cf_vtbl as *const usize;
            (cf as *mut usize).write_unaligned(0xDEAD_BEEFusize);
            let call_raw_cf = |slot: usize, a1: u64, a2: u64, a3: u64| -> u64 {
                let target = cf_vtbl_ptr.add(slot).read_unaligned();
                crate::call_guest8(target, cf as u64, a1, a2, a3, 0, 0, 0, 0)
            };
            copied_out = 0x66usize as *mut c_void;
            assert_eq!(
                call_raw_cf(
                    0,
                    &IID_IUnknown as *const Guid as u64,
                    &mut copied_out as *mut *mut c_void as u64,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert!(copied_out.is_null());
            assert_eq!(call_raw_cf(1, 0, 0, 0), 0);
            assert_eq!(call_raw_cf(2, 0, 0, 0), 0);
            assert_eq!(
                call_raw_cf(
                    3,
                    0,
                    &IID_IWEBBROWSER2 as *const Guid as u64,
                    &mut copied_out as *mut *mut c_void as u64,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(call_raw_cf(4, 1, 0, 0) as HRESULT, E_INVALIDARG);
            assert_eq!(ComObj::ref_count(prod1), 2);
            (cf as *mut usize).write_unaligned(orig_cf_vtbl);

            // Aliasing riid == ppv on QI succeeds cleanly.
            let mut alias_buf = IID_IClassFactory.to_bytes();
            assert_eq!(
                checked_slot_hr(
                    cf,
                    0,
                    &[alias_buf.as_ptr() as u64, alias_buf.as_mut_ptr() as u64],
                ),
                S_OK
            );
            let aliased_cf = usize::from_le_bytes(alias_buf[0..8].try_into().unwrap()) as *mut c_void;
            assert_eq!(aliased_cf, cf);
            checked_release(aliased_cf);

            // Aggregation must fail with CLASS_E_NOAGGREGATION without consuming m_punk.
            let mut dummy: *mut c_void = null_mut();
            assert_eq!(
                checked_slot_hr(
                    cf,
                    3,
                    &[
                        prod1 as u64,
                        &IID_IWEBBROWSER2 as *const Guid as u64,
                        &mut dummy as *mut *mut c_void as u64,
                    ],
                ),
                CLASS_E_NOAGGREGATION
            );
            assert_eq!(ComObj::ref_count(prod1), 2);

            // Positive consumption via CoCreateInstance -> QI handoff + release of retained slot.
            let wb2_iid = IID_IWEBBROWSER2.to_bytes();
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    ie_clsid.as_ptr(),
                    null_mut(),
                    CLSCTX_LOCAL_SERVER,
                    wb2_iid.as_ptr(),
                    &mut out,
                ),
                S_OK
            );
            assert_eq!(out, prod1.cast());
            assert_eq!((*prod1).inner.marker, 0x1951);
            assert_eq!((*prod1).inner.qi_calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::ref_count(prod1), 2);
            checked_release(out);
            assert_eq!(ComObj::ref_count(prod1), 1);

            // Second CreateInstance must honestly fail (one-shot already consumed).
            let mut out2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    ie_clsid.as_ptr(),
                    null_mut(),
                    CLSCTX_LOCAL_SERVER,
                    wb2_iid.as_ptr(),
                    &mut out2,
                ),
                E_FAIL
            );
            assert!(out2.is_null());

            // Register a second producer, then invoke #194 IECleanUpAutomationObject.
            let prod2 = ComObj::new(
                mock_auto_vtbl(),
                MockAutomationBrowser {
                    qi_calls: AtomicU32::new(0),
                    marker: 0x1942,
                },
            );
            ie_on_first_browser_creation(prod2.cast());
            assert_eq!(ComObj::ref_count(prod2), 2);

            // LockServer(TRUE/FALSE) succeeds.
            assert_eq!(checked_slot_hr(cf, 4, &[1]), S_OK);
            assert_eq!(checked_slot_hr(cf, 4, &[0]), S_OK);

            ie_clean_up_automation_object();
            assert_eq!(ComObj::ref_count(prod2), 1);

            // Existing factory is empty; fresh activation falls back to IEFRAME.
            let mut after: *mut c_void = null_mut();
            assert_eq!(
                checked_slot_hr(
                    cf,
                    3,
                    &[
                        0,
                        &IID_IDispatch as *const Guid as u64,
                        &mut after as *mut *mut c_void as u64,
                    ],
                ),
                E_FAIL
            );
            assert_eq!(
                CoCreateInstance(
                    ie_clsid.as_ptr(),
                    null_mut(),
                    CLSCTX_LOCAL_SERVER,
                    wb2_iid.as_ptr(),
                    &mut after,
                ),
                S_OK
            );
            assert!(!after.is_null() && after != prod2.cast());
            checked_release(after);
            assert_eq!(ComObj::ref_count(prod2), 1);

            // Release cf -> stale pointer is rejected across all 5 slots.
            assert_eq!(checked_call8(cf, 2, &[]).unwrap(), 0);
            copied_out = 0x77usize as *mut c_void;
            assert_eq!(
                call_raw_cf(
                    0,
                    &IID_IUnknown as *const Guid as u64,
                    &mut copied_out as *mut *mut c_void as u64,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert!(copied_out.is_null());
            assert_eq!(call_raw_cf(1, 0, 0, 0), 0);
            assert_eq!(call_raw_cf(2, 0, 0, 0), 0);
            assert_eq!(
                call_raw_cf(
                    3,
                    0,
                    &IID_IDispatch as *const Guid as u64,
                    &mut copied_out as *mut *mut c_void as u64,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(call_raw_cf(4, 1, 0, 0) as HRESULT, E_INVALIDARG);

            // Bogus pointer is safely ignored.
            ie_on_first_browser_creation(0x1234usize as *mut c_void);
            ie_clean_up_automation_object();

            com_release(prod1);
            com_release(prod2);
        }
    }

    // --- Native IEDDE_NewWindow / IEDDE_WindowDestroyed + DDEML consumption tests ---

    static DDE_NAV_COUNT: AtomicU32 = AtomicU32::new(0);
    static DDE_EXIT_COUNT: AtomicU32 = AtomicU32::new(0);
    static DDE_LAST_URL_LEN: AtomicUsize = AtomicUsize::new(0);
    static DDE_EXIT_DESTROY_SELF: AtomicBool = AtomicBool::new(false);
    static DDE_BAD_BSTR_MODE: AtomicBool = AtomicBool::new(false);

    unsafe extern "win64" fn test_browser_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_IEDDE_DISPATCH {
            match wp {
                1 => {
                    if lp != 0 && guest::valid(lp as usize, size_of::<usize>(), false) {
                        let url_ptr = read_unaligned(lp as *const *const u16);
                        if let Some(u) = read_guest_wide_bounded(url_ptr, 256) {
                            DDE_LAST_URL_LEN.store(u.len(), Ordering::SeqCst);
                            DDE_NAV_COUNT.fetch_add(1, Ordering::SeqCst);
                            return S_OK as LRESULT;
                        }
                    }
                    return E_FAIL as LRESULT;
                }
                2 => {
                    if lp != 0 && guest::valid(lp as usize, size_of::<*mut u16>(), true) {
                        if DDE_BAD_BSTR_MODE.load(Ordering::SeqCst) {
                            write_unaligned(lp as *mut *mut u16, 0x1234usize as *mut u16);
                            return S_OK as LRESULT;
                        }
                        let b = SysAllocString(to_wide_z("https://auto296.test/doc").as_ptr());
                        write_unaligned(lp as *mut *mut u16, b);
                        return S_OK as LRESULT;
                    }
                    return E_FAIL as LRESULT;
                }
                3 => {
                    if lp != 0 && guest::valid(lp as usize, size_of::<*mut u16>(), true) {
                        let b = SysAllocString(to_wide_z("Title \"296\"").as_ptr());
                        write_unaligned(lp as *mut *mut u16, b);
                        return S_OK as LRESULT;
                    }
                    return E_FAIL as LRESULT;
                }
                6 => {
                    DDE_EXIT_COUNT.fetch_add(1, Ordering::SeqCst);
                    if DDE_EXIT_DESTROY_SELF.swap(false, Ordering::SeqCst) {
                        let _ = iedde_window_destroyed(hwnd);
                    }
                    return S_OK as LRESULT;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    #[test]
    fn iedde_new_window_and_window_destroyed_drive_real_ddeml_topics_and_teardown() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = AUTO_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            ie_clean_up_automation_object();
            {
                let mut st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
                st.automation_started = false;
                st.delayed_exec = None;
            }
            DDE_NAV_COUNT.store(0, Ordering::SeqCst);
            DDE_EXIT_COUNT.store(0, Ordering::SeqCst);
            DDE_LAST_URL_LEN.store(0, Ordering::SeqCst);
            DDE_EXIT_DESTROY_SELF.store(false, Ordering::SeqCst);
            DDE_BAD_BSTR_MODE.store(false, Ordering::SeqCst);

            // Invalid HWNDs rejected.
            assert_eq!(iedde_new_window(null_mut()), FALSE);
            assert_eq!(iedde_new_window(0xDEADusize as HWND), FALSE);
            assert_eq!(iedde_window_destroyed(null_mut()), FALSE);

            let class_w = to_wide_z("Auto296DdeBrowserWnd");
            let wndproc = crate::user32::register_typed_host_wndproc(test_browser_wndproc);
            let wc = WNDCLASS {
                style: 0,
                wndproc,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: class_w.as_ptr() as usize,
            };
            let _ = RegisterClassW(&wc);
            let w1 = CreateWindowExW(
                0,
                class_w.as_ptr(),
                to_wide_z("B1").as_ptr(),
                ws::POPUP | ws::VISIBLE,
                0,
                0,
                64,
                64,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            let w2 = CreateWindowExW(
                0,
                class_w.as_ptr(),
                to_wide_z("B2").as_ptr(),
                ws::POPUP | ws::VISIBLE,
                0,
                0,
                64,
                64,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!w1.is_null() && !w2.is_null());

            assert_eq!(iedde_new_window(w1), TRUE);
            assert_eq!(iedde_new_window(w1), FALSE); // duplicate rejected
            assert_eq!(iedde_new_window(w2), TRUE);

            let client = dde::initialize_service(|_, _, _, _, _| 0, 0x10).unwrap();
            let mk_hsz = |s: &str| {
                dde::DdeCreateStringHandleW(client, to_wide_z(s).as_ptr(), CP_WINUNICODE)
            };
            let h_svc = mk_hsz("IEXPLORE");

            // 1. WWW_ListWindows returns [id1, id2, 0].
            let h_list = mk_hsz("WWW_ListWindows");
            let h_all = mk_hsz("0xFFFFFFFF");
            let conv = dde::DdeConnect(client, h_svc, h_list, null());
            assert_ne!(conv, 0);
            let data = dde::DdeClientTransaction(
                null(),
                0,
                conv,
                h_all,
                CF_TEXT,
                XTYP_REQUEST,
                5000,
                null_mut(),
            );
            assert_ne!(data, 0);
            let mut raw = [0u8; 32];
            let got = dde::DdeGetData(data, raw.as_mut_ptr(), raw.len() as u32, 0) as usize;
            assert_eq!(got, 12);
            let id1 = u32::from_le_bytes(raw[0..4].try_into().unwrap());
            let id2 = u32::from_le_bytes(raw[4..8].try_into().unwrap());
            let term = u32::from_le_bytes(raw[8..12].try_into().unwrap());
            assert!(id1 != 0 && id2 != 0 && id1 != id2 && term == 0);
            assert_eq!(dde::DdeFreeDataHandle(data), TRUE);
            assert_eq!(dde::DdeDisconnect(conv), TRUE);

            // 2. WWW_GetWindowInfo queries 0x705 wParam=2/3 and quotes output.
            let h_info = mk_hsz("WWW_GetWindowInfo");
            let h_id1 = mk_hsz(&format!("{id1}"));
            let conv_info = dde::DdeConnect(client, h_svc, h_info, null());
            assert_ne!(conv_info, 0);
            let info_data = dde::DdeClientTransaction(
                null(),
                0,
                conv_info,
                h_id1,
                CF_TEXT,
                XTYP_REQUEST,
                5000,
                null_mut(),
            );
            assert_ne!(info_data, 0);
            let mut info_buf = [0u8; 128];
            let info_len =
                dde::DdeGetData(info_data, info_buf.as_mut_ptr(), info_buf.len() as u32, 0) as usize;
            let info_str = std::str::from_utf8(&info_buf[..info_len.saturating_sub(1)]).unwrap();
            assert_eq!(info_str, "\"https://auto296.test/doc\",\"Title \\\"296\\\"\"");
            assert_eq!(dde::DdeFreeDataHandle(info_data), TRUE);

            // Bogus BSTR returned by WndProc is rejected without invalid SysFreeString.
            DDE_BAD_BSTR_MODE.store(true, Ordering::SeqCst);
            assert_eq!(
                dde::DdeClientTransaction(
                    null(),
                    0,
                    conv_info,
                    h_id1,
                    CF_TEXT,
                    XTYP_REQUEST,
                    5000,
                    null_mut(),
                ),
                0
            );
            DDE_BAD_BSTR_MODE.store(false, Ordering::SeqCst);
            assert_eq!(dde::DdeDisconnect(conv_info), TRUE);

            // 2b. WWW_Activate restores minimized w2 and returns id2.
            let _ = ShowWindow(w2, SW_MINIMIZE);
            assert_ne!(IsIconic(w2), FALSE);
            let h_act = mk_hsz("WWW_Activate");
            let h_id2 = mk_hsz(&format!("{id2}"));
            let conv_act = dde::DdeConnect(client, h_svc, h_act, null());
            assert_ne!(conv_act, 0);
            let act_data = dde::DdeClientTransaction(
                null(),
                0,
                conv_act,
                h_id2,
                CF_TEXT,
                XTYP_REQUEST,
                5000,
                null_mut(),
            );
            assert_ne!(act_data, 0);
            let mut act_ret = [0u8; 4];
            assert_eq!(dde::DdeGetData(act_data, act_ret.as_mut_ptr(), 4, 0), 4);
            assert_eq!(u32::from_le_bytes(act_ret), id2);
            assert_eq!(IsIconic(w2), FALSE);
            assert_eq!(dde::DdeFreeDataHandle(act_data), TRUE);
            assert_eq!(dde::DdeDisconnect(conv_act), TRUE);

            // 3. WWW_OpenURL dispatches to guest WndProc via CDDEAuto_Navigate and returns -2.
            let h_open = mk_hsz("WWW_OpenURL");
            let h_open_arg = mk_hsz(&format!("\"https://auto296.test/go\",,{id1}"));
            let conv_open = dde::DdeConnect(client, h_svc, h_open, null());
            assert_ne!(conv_open, 0);
            let open_data = dde::DdeClientTransaction(
                null(),
                0,
                conv_open,
                h_open_arg,
                CF_TEXT,
                XTYP_REQUEST,
                5000,
                null_mut(),
            );
            assert_ne!(open_data, 0);
            let mut open_ret = [0u8; 4];
            assert_eq!(dde::DdeGetData(open_data, open_ret.as_mut_ptr(), 4, 0), 4);
            assert_eq!(i32::from_le_bytes(open_ret), -2);
            assert_eq!(DDE_NAV_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(
                DDE_LAST_URL_LEN.load(Ordering::SeqCst),
                "https://auto296.test/go".len()
            );
            assert_eq!(dde::DdeFreeDataHandle(open_data), TRUE);
            assert_eq!(dde::DdeDisconnect(conv_open), TRUE);

            // 4. Delayed XTYP_EXECUTE WWW_Exit before IEOnFirstBrowserCreation -> posts 0x70B on #195.
            let h_exit = mk_hsz("WWW_Exit");
            let conv_exit = dde::DdeConnect(client, h_svc, h_exit, null());
            assert_ne!(conv_exit, 0);
            let exec_cmd = b"\0";
            let mut res_flags: u32 = 0;
            let exec_ret = dde::DdeClientTransaction(
                exec_cmd.as_ptr(),
                exec_cmd.len() as u32,
                conv_exit,
                0,
                0,
                XTYP_EXECUTE,
                5000,
                &mut res_flags,
            );
            assert_ne!(exec_ret, 0);
            assert_eq!(DDE_EXIT_COUNT.load(Ordering::SeqCst), 0);

            ie_on_first_browser_creation(null_mut());
            let mut msg: MSG = std::mem::zeroed();
            let mut saw_delayed = false;
            while PeekMessageW(
                &mut msg,
                w1,
                WM_IEDDE_DELAYED_EXECUTE,
                WM_IEDDE_DELAYED_EXECUTE,
                1,
            ) != FALSE
            {
                if msg.message == WM_IEDDE_DELAYED_EXECUTE {
                    saw_delayed = true;
                }
            }
            assert!(saw_delayed);

            // After #195, WWW_Exit dispatches 0x705 wParam=6 directly.
            let exec_ret2 = dde::DdeClientTransaction(
                exec_cmd.as_ptr(),
                exec_cmd.len() as u32,
                conv_exit,
                0,
                0,
                XTYP_EXECUTE,
                5000,
                &mut res_flags,
            );
            assert_ne!(exec_ret2, 0);
            assert_eq!(DDE_EXIT_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(dde::DdeDisconnect(conv_exit), TRUE);

            // 5. Destroy w1 -> w2 still served; re-entrant destroy of last window w2 inside WWW_Exit
            // unregisters IEXPLORE immediately and defers DdeUninitialize cleanly until next call.
            assert_eq!(iedde_window_destroyed(w1), TRUE);
            assert_eq!(iedde_window_destroyed(w1), FALSE);
            let conv_exit2 = dde::DdeConnect(client, h_svc, h_exit, null());
            assert_ne!(conv_exit2, 0);
            DDE_EXIT_DESTROY_SELF.store(true, Ordering::SeqCst);
            let exec_ret3 = dde::DdeClientTransaction(
                exec_cmd.as_ptr(),
                exec_cmd.len() as u32,
                conv_exit2,
                0,
                0,
                XTYP_EXECUTE,
                5000,
                &mut res_flags,
            );
            assert_ne!(exec_ret3, 0);
            assert_eq!(dde::DdeDisconnect(conv_exit2), TRUE);
            assert_eq!(dde::DdeConnect(client, h_svc, h_list, null()), 0);

            // Re-registering w1 drains deferred uninit and re-exposes IEXPLORE cleanly.
            assert_eq!(iedde_new_window(w1), TRUE);
            {
                let st = IEDDE_STATE.lock().unwrap_or_else(|e| e.into_inner());
                assert!(st.deferred_uninit.is_empty());
            }
            let conv_reborn = dde::DdeConnect(client, h_svc, h_list, null());
            assert_ne!(conv_reborn, 0);
            assert_eq!(dde::DdeDisconnect(conv_reborn), TRUE);
            assert_eq!(iedde_window_destroyed(w1), TRUE);
            assert_eq!(dde::DdeConnect(client, h_svc, h_list, null()), 0);

            assert_eq!(dde::DdeUninitialize(client), TRUE);
            ie_clean_up_automation_object();
            assert_eq!(DestroyWindow(w1), TRUE);
            assert_eq!(DestroyWindow(w2), TRUE);
            let _ = UnregisterClassW(class_w.as_ptr(), null_mut());
        }
    }

    // --- Native CShellUIHelper_CreateInstance2 tests ---

    struct MockExtDispatch {
        invoke_calls: AtomicU32,
        last_dispid: Mutex<i32>,
    }

    unsafe extern "win64" fn mock_ext_qi(
        this: *mut ComObj<MockExtDispatch>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if write_out_ptr_checked(ppv, null_mut()).is_err() {
            return E_POINTER;
        }
        let Some(iid) = read_guid_checked(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IDISPATCHEX {
            com_add_ref(this);
            write_unaligned(ppv, this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_ext_get_type_info_count(
        _this: *mut ComObj<MockExtDispatch>,
        pct: *mut u32,
    ) -> HRESULT {
        if !pct.is_null() {
            write_unaligned(pct, 0);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_ext_get_type_info(
        _this: *mut ComObj<MockExtDispatch>,
        _i: u32,
        _l: u32,
        pp: *mut *mut c_void,
    ) -> HRESULT {
        let _ = write_out_ptr_checked(pp, null_mut());
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_ext_get_ids_of_names(
        _this: *mut ComObj<MockExtDispatch>,
        _riid: *const Guid,
        names: *const *const u16,
        c_names: u32,
        _lcid: u32,
        ids: *mut i32,
    ) -> HRESULT {
        if c_names == 0 || names.is_null() || ids.is_null() {
            return E_INVALIDARG;
        }
        let p = read_unaligned(names);
        if let Some(u) = read_guest_wide_bounded(p, 64) {
            if String::from_utf16_lossy(&u) == "CustomHostMethod" {
                write_unaligned(ids, 7);
                return S_OK;
            }
        }
        write_unaligned(ids, DISPID_UNKNOWN);
        DISP_E_UNKNOWNNAME
    }

    unsafe extern "win64" fn mock_ext_invoke(
        this: *mut ComObj<MockExtDispatch>,
        dispid: i32,
        _riid: *const Guid,
        _lcid: u32,
        _flags: u16,
        _dp: *mut DispParams,
        res: *mut VariantRaw,
        _ei: *mut c_void,
        _err: *mut u32,
    ) -> HRESULT {
        (*this).inner.invoke_calls.fetch_add(1, Ordering::SeqCst);
        *(*this).inner.last_dispid.lock().unwrap() = dispid;
        if !res.is_null() {
            write_unaligned(res, VariantRaw::i2((dispid * 10) as i16));
        }
        S_OK
    }

    unsafe extern "win64" fn mock_ext_get_disp_id(
        _this: *mut ComObj<MockExtDispatch>,
        name: *const u16,
        _grf: u32,
        pid: *mut i32,
    ) -> HRESULT {
        if let Some(u) = read_guest_wide_bounded(name, 64) {
            if String::from_utf16_lossy(&u) == "CustomHostMethod" {
                write_unaligned(pid, 7);
                return S_OK;
            }
        }
        DISP_E_UNKNOWNNAME
    }

    unsafe extern "win64" fn mock_ext_invoke_ex(
        this: *mut ComObj<MockExtDispatch>,
        dispid: i32,
        _lcid: u32,
        _flags: u16,
        _dp: *mut DispParams,
        res: *mut VariantRaw,
        _ei: *mut c_void,
        _sp: *mut c_void,
    ) -> HRESULT {
        (*this).inner.invoke_calls.fetch_add(1, Ordering::SeqCst);
        *(*this).inner.last_dispid.lock().unwrap() = dispid;
        if !res.is_null() {
            write_unaligned(res, VariantRaw::i2((dispid + 100) as i16));
        }
        S_OK
    }

    unsafe extern "win64" fn mock_ext_member_name(
        _this: *mut ComObj<MockExtDispatch>,
        _id: i32,
        pbstr: *mut *mut u16,
    ) -> HRESULT {
        if pbstr.is_null() {
            return E_POINTER;
        }
        write_unaligned(
            pbstr,
            SysAllocString(to_wide_z("CustomHostMethod").as_ptr()),
        );
        S_OK
    }

    unsafe extern "win64" fn mock_ext_notimpl_1(_this: *mut c_void, _a1: usize) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_ext_notimpl_2(
        _this: *mut c_void,
        _a1: usize,
        _a2: usize,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_ext_notimpl_3(
        _this: *mut c_void,
        _a1: usize,
        _a2: usize,
        _a3: usize,
    ) -> HRESULT {
        E_NOTIMPL
    }

    static MOCK_EXT_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

    fn mock_ext_vtbl() -> *const usize {
        register_vtable_once(&MOCK_EXT_VTBL, || {
            [
                mock_ext_qi as *const () as usize,
                com_add_ref::<MockExtDispatch> as *const () as usize,
                com_release::<MockExtDispatch> as *const () as usize,
                mock_ext_get_type_info_count as *const () as usize,
                mock_ext_get_type_info as *const () as usize,
                mock_ext_get_ids_of_names as *const () as usize,
                mock_ext_invoke as *const () as usize,
                mock_ext_get_disp_id as *const () as usize,
                mock_ext_invoke_ex as *const () as usize,
                mock_ext_notimpl_2 as *const () as usize,
                mock_ext_notimpl_1 as *const () as usize,
                mock_ext_notimpl_3 as *const () as usize,
                mock_ext_member_name as *const () as usize,
                mock_ext_notimpl_3 as *const () as usize,
                mock_ext_notimpl_1 as *const () as usize,
            ]
        })
    }

    struct MockSiteAndCp {
        advise_calls: AtomicU32,
        unadvise_calls: AtomicU32,
        nav_calls: AtomicU32,
    }

    unsafe extern "win64" fn mock_site_qi(
        this: *mut ComObj<MockSiteAndCp>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if write_out_ptr_checked(ppv, null_mut()).is_err() {
            return E_POINTER;
        }
        let Some(iid) = read_guid_checked(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown
            || iid == IID_ISERVICEPROVIDER
            || iid == IID_IConnectionPointContainer
            || iid == IID_IConnectionPoint
            || iid == IID_IWEBBROWSER2
        {
            com_add_ref(this);
            write_unaligned(ppv, this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_site_qs(
        this: *mut ComObj<MockSiteAndCp>,
        _sid: *const Guid,
        iid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        mock_site_qi(this, iid, ppv)
    }

    unsafe extern "win64" fn mock_site_find_cp(
        this: *mut ComObj<MockSiteAndCp>,
        iid: *const Guid,
        ppcp: *mut *mut c_void,
    ) -> HRESULT {
        if write_out_ptr_checked(ppcp, null_mut()).is_err() {
            return E_POINTER;
        }
        if read_guid_checked(iid) == Some(DIID_DWEBBROWSEREVENTS2) {
            com_add_ref(this);
            write_unaligned(ppcp, this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_site_advise(
        this: *mut ComObj<MockSiteAndCp>,
        _sink: *mut c_void,
        cookie: *mut u32,
    ) -> HRESULT {
        (*this).inner.advise_calls.fetch_add(1, Ordering::SeqCst);
        if !cookie.is_null() {
            write_unaligned(cookie, 0x55AA);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_site_unadvise(
        this: *mut ComObj<MockSiteAndCp>,
        cookie: u32,
    ) -> HRESULT {
        assert_eq!(cookie, 0x55AA);
        (*this).inner.unadvise_calls.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "win64" fn mock_site_navigate(
        this: *mut ComObj<MockSiteAndCp>,
        url: *const u16,
        flags: *const VariantRaw,
        _target: *const VariantRaw,
        _post: *const VariantRaw,
        _hdr: *const VariantRaw,
    ) -> HRESULT {
        assert!(read_guest_wide_bounded(url, 128).is_some());
        assert_eq!(read_unaligned(flags).vt, VT_I2);
        assert_eq!(read_unaligned(flags).data0, 0x0300);
        (*this).inner.nav_calls.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    static MOCK_SITE_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

    fn mock_site_vtbl() -> *const usize {
        register_vtable_once(&MOCK_SITE_VTBL, || {
            [
                mock_site_qi as *const () as usize,
                com_add_ref::<MockSiteAndCp> as *const () as usize,
                com_release::<MockSiteAndCp> as *const () as usize,
                mock_site_qs as *const () as usize,
                mock_site_find_cp as *const () as usize,
                mock_site_advise as *const () as usize,
                mock_site_unadvise as *const () as usize,
                0,
                0,
                0,
                0,
                mock_site_navigate as *const () as usize,
            ]
        })
    }

    #[test]
    fn cshell_ui_helper_create_instance2_com_site_safety_dispex_and_hardening() {
        unsafe {
            // Parameter validation & unverified IShellUIHelper2 rejected.
            let mut out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                cshell_ui_helper_create_instance2(
                    null_mut(),
                    &IID_ISHELLUIHELPER,
                    null_mut(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                cshell_ui_helper_create_instance2(&mut out, null(), null_mut(), null_mut()),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(
                cshell_ui_helper_create_instance2(
                    &mut out,
                    &IID_ISHELLUIHELPER,
                    0x1234usize as *mut c_void,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                cshell_ui_helper_create_instance2(
                    &mut out,
                    &IID_ISHELLUIHELPER,
                    null_mut(),
                    0x1234usize as *mut c_void,
                ),
                E_POINTER
            );
            assert_eq!(
                cshell_ui_helper_create_instance2(
                    &mut out,
                    &CLSID_INTERNET_EXPLORER,
                    null_mut(),
                    null_mut(),
                ),
                E_NOINTERFACE
            );
            assert_eq!(
                cshell_ui_helper_create_instance2(
                    &mut out,
                    &IID_ISHELLUIHELPER2,
                    null_mut(),
                    null_mut(),
                ),
                E_NOINTERFACE
            );

            // Positive creation with site + external IDispatchEx using unaligned riid (+1) & ppv (+1).
            let site = ComObj::new(
                mock_site_vtbl(),
                MockSiteAndCp {
                    advise_calls: AtomicU32::new(0),
                    unadvise_calls: AtomicU32::new(0),
                    nav_calls: AtomicU32::new(0),
                },
            );
            let ext = ComObj::new(
                mock_ext_vtbl(),
                MockExtDispatch {
                    invoke_calls: AtomicU32::new(0),
                    last_dispid: Mutex::new(-99),
                },
            );

            let mut unaligned_iid_buf = [0xAAu8; 24];
            unaligned_iid_buf[1..17].copy_from_slice(&IID_ISHELLUIHELPER.to_bytes());
            let mut unaligned_ppv_buf = [0xBBu8; 16];
            let hr = cshell_ui_helper_create_instance2(
                unaligned_ppv_buf.as_mut_ptr().add(1).cast(),
                unaligned_iid_buf.as_ptr().add(1).cast(),
                site.cast(),
                ext.cast(),
            );
            assert_eq!(hr, S_OK);
            let helper = read_unaligned(unaligned_ppv_buf.as_ptr().add(1) as *const *mut c_void);
            assert!(!helper.is_null());
            assert_eq!((*site).inner.advise_calls.load(Ordering::SeqCst), 1);

            // Canonical COM identity & exact tear-off offsets (+0x08, +0x10, +0x18).
            let mut unk_a: *mut c_void = null_mut();
            let mut ows: *mut c_void = null_mut();
            let mut osf: *mut c_void = null_mut();
            let mut dex: *mut c_void = null_mut();
            let mut unk_b: *mut c_void = null_mut();
            let mut bad_suh2: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(checked_qi(helper, &IID_IUnknown, &mut unk_a), S_OK);
            assert_eq!(checked_qi(helper, &IID_IOBJECTWITHSITE, &mut ows), S_OK);
            assert_eq!(checked_qi(helper, &IID_IOBJECTSAFETY, &mut osf), S_OK);
            assert_eq!(checked_qi(helper, &IID_IDISPATCHEX, &mut dex), S_OK);
            assert_eq!(checked_qi(dex, &IID_IUnknown, &mut unk_b), S_OK);
            assert_eq!(checked_qi(helper, &IID_ISHELLUIHELPER2, &mut bad_suh2), E_NOINTERFACE);
            assert!(bad_suh2.is_null());
            assert_eq!(unk_a, unk_b);
            assert_eq!(ows as usize - unk_a as usize, size_of::<usize>());
            assert_eq!(osf as usize - unk_a as usize, 2 * size_of::<usize>());
            assert_eq!(dex as usize - unk_a as usize, 3 * size_of::<usize>());
            checked_release(unk_a);
            checked_release(unk_b);

            // Output pointers overlapping live ShellUIHelper header are rejected without corruption.
            assert_eq!(
                cshell_ui_helper_create_instance2(
                    helper.cast(),
                    &IID_ISHELLUIHELPER,
                    null_mut(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                checked_slot_hr(helper, 0, &[&IID_IUnknown as *const Guid as u64, helper as u64]),
                E_POINTER
            );
            assert_eq!(checked_slot_hr(helper, 3, &[ows as u64]), E_POINTER);
            assert_eq!(
                checked_slot_hr(
                    osf,
                    3,
                    &[&IID_IDispatch as *const Guid as u64, osf as u64, dex as u64],
                ),
                E_POINTER
            );
            let mname = to_wide_z("CustomHostMethod");
            assert_eq!(
                checked_slot_hr(dex, 7, &[mname.as_ptr() as u64, 0, dex as u64]),
                E_POINTER
            );
            assert_eq!(checked_slot_hr(dex, 12, &[7, helper as u64]), E_POINTER);

            // Copied 4-slot header is rejected on primary and all tear-off interfaces.
            let mut copied_hdr = [0usize; 4];
            for (i, slot) in copied_hdr.iter_mut().enumerate() {
                *slot = (helper as *const usize).add(i).read_unaligned();
            }
            let c_primary = copied_hdr.as_mut_ptr().cast::<c_void>();
            let c_ows = copied_hdr.as_mut_ptr().add(1).cast::<c_void>();
            let c_osf = copied_hdr.as_mut_ptr().add(2).cast::<c_void>();
            let c_dex = copied_hdr.as_mut_ptr().add(3).cast::<c_void>();
            let mut tmp_out: *mut c_void = 0x55usize as *mut c_void;
            let mut tmp_u32: u32 = 99;
            let mut tmp_i32: i32 = 99;
            assert_eq!(
                checked_slot_hr(
                    c_primary,
                    0,
                    &[
                        &IID_IUnknown as *const Guid as u64,
                        &mut tmp_out as *mut *mut c_void as u64,
                    ],
                ),
                E_INVALIDARG
            );
            assert!(tmp_out.is_null());
            assert_eq!(checked_call8(c_primary, 1, &[]).unwrap(), 0);
            assert_eq!(checked_call8(c_primary, 2, &[]).unwrap(), 0);
            assert_eq!(
                checked_slot_hr(c_primary, 3, &[&mut tmp_u32 as *mut u32 as u64]),
                E_INVALIDARG
            );
            assert_eq!(checked_slot_hr(c_primary, 7, &[]), E_INVALIDARG);
            assert_eq!(checked_slot_hr(c_ows, 3, &[0]), E_INVALIDARG);
            assert_eq!(
                checked_slot_hr(
                    c_osf,
                    3,
                    &[
                        &IID_IDispatch as *const Guid as u64,
                        &mut tmp_u32 as *mut u32 as u64,
                        &mut tmp_u32 as *mut u32 as u64,
                    ],
                ),
                E_INVALIDARG
            );
            assert_eq!(
                checked_slot_hr(
                    c_dex,
                    7,
                    &[mname.as_ptr() as u64, 0, &mut tmp_i32 as *mut i32 as u64],
                ),
                E_INVALIDARG
            );
            assert_eq!(checked_call8(c_dex, 1, &[]).unwrap(), 0);
            assert_eq!(checked_call8(c_dex, 2, &[]).unwrap(), 0);

            // Wrong tear-off offset passed to another interface's vtable method is rejected.
            let ows_vtbl = (ows as *const *const usize).read_unaligned();
            let osf_vtbl = (osf as *const *const usize).read_unaligned();
            let dex_vtbl = (dex as *const *const usize).read_unaligned();
            assert_eq!(
                crate::call_guest8(ows_vtbl.add(3).read_unaligned(), helper as u64, 0, 0, 0, 0, 0, 0, 0)
                    as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(
                crate::call_guest8(
                    osf_vtbl.add(3).read_unaligned(),
                    ows as u64,
                    &IID_IDispatch as *const Guid as u64,
                    &mut tmp_u32 as *mut u32 as u64,
                    &mut tmp_u32 as *mut u32 as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(
                crate::call_guest8(
                    dex_vtbl.add(7).read_unaligned(),
                    osf as u64,
                    mname.as_ptr() as u64,
                    0,
                    &mut tmp_i32 as *mut i32 as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );

            // Tampered live header (corrupt secondary slot 2) rejects primary and all tear-offs.
            let slot2_ptr = (helper as *mut usize).add(2);
            let saved_slot2 = slot2_ptr.read_unaligned();
            slot2_ptr.write_unaligned(0xDEAD_BEEFusize);
            assert_eq!(
                checked_slot_hr(helper, 3, &[&mut tmp_u32 as *mut u32 as u64]),
                E_INVALIDARG
            );
            assert_eq!(checked_slot_hr(ows, 3, &[0]), E_INVALIDARG);
            assert_eq!(
                checked_slot_hr(
                    dex,
                    7,
                    &[mname.as_ptr() as u64, 0, &mut tmp_i32 as *mut i32 as u64],
                ),
                E_INVALIDARG
            );
            slot2_ptr.write_unaligned(saved_slot2);

            // IObjectSafety exact retail rules.
            let mut sup: u32 = 99;
            let mut ena: u32 = 99;
            assert_eq!(
                checked_slot_hr(
                    osf,
                    3,
                    &[
                        &IID_IUnknown as *const Guid as u64,
                        &mut sup as *mut u32 as u64,
                        &mut ena as *mut u32 as u64,
                    ],
                ),
                E_NOINTERFACE
            );
            assert_eq!((sup, ena), (0, 0));
            assert_eq!(
                checked_slot_hr(osf, 4, &[&IID_IDispatch as *const Guid as u64, 2, 2]),
                E_FAIL
            );
            assert_eq!(
                checked_slot_hr(osf, 4, &[&IID_IDispatch as *const Guid as u64, 1, 1]),
                S_OK
            );
            assert_eq!(
                checked_slot_hr(
                    osf,
                    3,
                    &[
                        &IID_IDispatch as *const Guid as u64,
                        &mut sup as *mut u32 as u64,
                        &mut ena as *mut u32 as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!((sup, ena), (1, 1));

            // IDispatchEx GetDispID + InvokeEx + GetMemberName + IDispatch Invoke (9 args) with +0x68 offset.
            let mut dispid: i32 = -1;
            assert_eq!(
                checked_slot_hr(
                    dex,
                    7,
                    &[mname.as_ptr() as u64, 0, &mut dispid as *mut i32 as u64],
                ),
                S_OK
            );
            assert_eq!(dispid, 7 + EXT_DISPID_OFFSET);

            let mut dp = DispParams {
                rgvarg: null_mut(),
                rgdispid_named_args: null_mut(),
                c_args: 0,
                c_named_args: 0,
            };
            let mut vr = VariantRaw::empty();
            assert_eq!(
                checked_slot_hr(
                    dex,
                    8,
                    &[
                        dispid as u64,
                        0,
                        1,
                        &mut dp as *mut DispParams as u64,
                        &mut vr as *mut VariantRaw as u64,
                        0,
                        0,
                    ],
                ),
                S_OK
            );
            assert_eq!(vr.vt, VT_I2);
            assert_eq!(vr.data0, 107);
            assert_eq!(*(*ext).inner.last_dispid.lock().unwrap(), 7);

            // 9-arg IDispatch::Invoke forwarding.
            let mut vr2 = VariantRaw::empty();
            let mut arg_err: u32 = 0;
            assert_eq!(
                checked_slot9_hr(
                    helper,
                    6,
                    [
                        dispid as u64,
                        &Guid::ZERO as *const Guid as u64,
                        0,
                        1,
                        &mut dp as *mut DispParams as u64,
                        &mut vr2 as *mut VariantRaw as u64,
                        0,
                        &mut arg_err as *mut u32 as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(vr2.vt, VT_I2);
            assert_eq!(vr2.data0, 70);

            // IDispatchEx::GetMemberName (slot 12) delegates to ext_dispex.
            let mut got_name: *mut u16 = null_mut();
            assert_eq!(
                checked_slot_hr(dex, 12, &[7, &mut got_name as *mut *mut u16 as u64]),
                S_OK
            );
            assert!(!got_name.is_null());
            let nm_units = read_guest_wide_bounded(got_name, 64).unwrap();
            assert_eq!(String::from_utf16_lossy(&nm_units), "CustomHostMethod");
            SysFreeString(got_name);

            // Retail special case: msIsMetaReferrerAvailable -> 0x53 -> DISP_E_MEMBERNOTFOUND.
            let meta = to_wide_z("msIsMetaReferrerAvailable");
            let mut meta_id: i32 = -1;
            assert_eq!(
                checked_slot_hr(
                    dex,
                    7,
                    &[meta.as_ptr() as u64, 0, &mut meta_id as *mut i32 as u64],
                ),
                S_OK
            );
            assert_eq!(meta_id, DISPID_MS_IS_META_REFERRER_AVAILABLE);
            assert_eq!(
                checked_slot_hr(
                    dex,
                    8,
                    &[meta_id as u64, 0, 1, &mut dp as *mut DispParams as u64, 0, 0, 0],
                ),
                DISP_E_MEMBERNOTFOUND
            );

            // NavigateAndFind (slot 14) delegates through site -> IWebBrowser2::Navigate.
            let nav_url = to_wide_z("https://auto296.test/find");
            let nav_q = to_wide_z("needle");
            assert_eq!(
                checked_slot_hr(
                    helper,
                    14,
                    &[nav_url.as_ptr() as u64, nav_q.as_ptr() as u64, 0],
                ),
                S_OK
            );
            assert_eq!((*site).inner.nav_calls.load(Ordering::SeqCst), 1);

            // GetSite returns retained site; SetSite(NULL) unadvises CP and releases site.
            let mut got_site: *mut c_void = null_mut();
            assert_eq!(
                checked_slot_hr(
                    ows,
                    4,
                    &[
                        &IID_ISERVICEPROVIDER as *const Guid as u64,
                        &mut got_site as *mut *mut c_void as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(got_site, site.cast());
            checked_release(got_site);

            assert_eq!(checked_slot_hr(ows, 3, &[0]), S_OK);
            assert_eq!((*site).inner.unadvise_calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                checked_slot_hr(
                    ows,
                    4,
                    &[
                        &IID_IUnknown as *const Guid as u64,
                        &mut got_site as *mut *mut c_void as u64,
                    ],
                ),
                E_FAIL
            );

            // Callback revalidation: corrupt external vtable slot 8 to non-executable stack data.
            let mut bad_vtbl = [0usize; 15];
            let mut dummy_stack_data: u64 = 0xDEADBEEF;
            let good_vtbl = std::slice::from_raw_parts(mock_ext_vtbl(), 15);
            bad_vtbl.copy_from_slice(good_vtbl);
            bad_vtbl[8] = &mut dummy_stack_data as *mut u64 as usize;
            register_vtable_ptrs(&[mock_ext_qi as *const () as usize]);
            let saved_vtbl = (*ext).vtbl;
            (*ext).vtbl = bad_vtbl.as_ptr();
            assert_eq!(
                checked_slot_hr(
                    dex,
                    8,
                    &[dispid as u64, 0, 1, &mut dp as *mut DispParams as u64, 0, 0, 0],
                ),
                E_POINTER
            );
            (*ext).vtbl = saved_vtbl;

            // Release all refs -> stale helper & tear-off pointers rejected cleanly.
            let h_vtbl = (helper as *const *const usize).read_unaligned();
            checked_release(dex);
            checked_release(osf);
            checked_release(ows);
            assert_eq!(checked_call8(helper, 2, &[]).unwrap(), 0);
            assert_eq!(
                crate::call_guest8(
                    h_vtbl.add(3).read_unaligned(),
                    helper as u64,
                    &mut tmp_u32 as *mut u32 as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(
                crate::call_guest8(
                    dex_vtbl.add(7).read_unaligned(),
                    dex as u64,
                    mname.as_ptr() as u64,
                    0,
                    &mut tmp_i32 as *mut i32 as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(ComObj::ref_count(site), 1);
            assert_eq!(ComObj::ref_count(ext), 1);
            com_release(site);
            com_release(ext);
        }
    }
}
