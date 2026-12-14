//! Verified guest-local retail Windows 10 x64 `ole32.dll` and `combase.dll`
//! object, moniker class-factory, hook-dispatch, COM exception-filter, and
//! STA outgoing-call exports replacing Wine 12 stub entries in
//! `db/wine12_exports.tsv`.
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `ole32.dll` `10.0.10240.16384`
//!   (SHA-256 `7b4d8a39e14aa479345f70d36c0d427ab1286b53419b17dbdbf76875547c5fc2`,
//!    `ole32.pdb` SHA-256 `044582b39c4d833362790918f68e2bd5ec2c54737c14c8bc40f323d601ad7c5f`)
//! - Retail x64 `combase.dll` `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`,
//!    `combase.pdb` SHA-256 `bed589f4ba82761a893764e1ccf51c34b26af7d78d2e8743692cae2c72cdbafc`)
//!
//! # Implemented guest-local exports (9 unique functions / 11 `db/wine12_exports.tsv` rows)
//! - `ole32.dll!DllGetClassObjectWOW` (ord `1013`, RVA `0xa5e0` — exact alias of
//!   `DllGetClassObject` ord `1012` RVA `0xa5e0`):
//!   `HRESULT WINAPI DllGetClassObjectWOW(REFCLSID rclsid, REFIID riid, LPVOID *ppv)`.
//!   Dispatches builtin `ole32` classes (`CLSID_StdGlobalInterfaceTable`,
//!   `CLSID_ManualResetEvent`, `CLSID_InProcFreeMarshaler`), component categories
//!   (`CLSID_StdComponentCategoriesMgr`), moniker class factories
//!   (`CLSID_FileMoniker`, `CLSID_ClassMoniker`, `CLSID_ObjrefMoniker` with dual
//!   `IClassFactory` + `IParseDisplayName` vtables matching `CMonikerFactory`
//!   RVA `0xb444`/`0xb530`, plus `CLSID_ItemMoniker`, `CLSID_AntiMoniker`,
//!   `CLSID_PointerMoniker`, `CLSID_CompositeMoniker` matching
//!   `InternalDllGetClassObject` RVA `0xa66c`), and `Ole232DllGetClassObject`
//!   (`CDefClassFactory`, RVA `0x1ff68`/`0x19460`) for `CLSID_StdOleLink` and
//!   default OLE handlers (`OleCreateDefaultHandler`).
//! - `ole32.dll!EnableHookObject` (ord `1017`, fwd -> `combase.dll`),
//!   `combase.dll!EnableHookObject` (ord `277`, RVA `0x1552f0..0x15534a`):
//!   `HRESULT WINAPI EnableHookObject(BOOL bEnable, BOOL *pbPrevious)`.
//!   When `bEnable == TRUE` and no hook DLL is loaded, resolves
//!   `HKLM\Software\Microsoft\HookOleObject\CLSID` -> `HKCR\CLSID\{...}\InprocServer32`
//!   strictly within the guest virtual registry (`HkFindAndLoadDll` RVA `0x154e08`,
//!   `HkLoadInProcServer` RVA `0x154f78`), loads the guest module via
//!   `LoadLibraryExA`, resolves `InitHookOle`, `UninitHookOle`, `EnableHookObject`,
//!   `GetHookInterface`, and `HkOleRegisterObject`, revalidates the guest target
//!   via `validate_function`, and invokes `pfnEnableHookObject(bEnable, pbPrevious)`
//!   (or returns `E_UNEXPECTED` if unavailable).
//! - `ole32.dll!GetHookInterface` (ord `1028`, fwd -> `combase.dll`),
//!   `combase.dll!GetHookInterface` (ord `284`, RVA `0x155360..0x155398`):
//!   `HRESULT WINAPI GetHookInterface(void **ppHook)`.
//!   Revalidates and invokes `pfnGetHookInterface(ppHook)` from the loaded guest
//!   hook module, or returns `E_NOINTERFACE`.
//! - `combase.dll!HkOleRegisterObject` (ord `374`, RVA `0x1553a0..0x155409`):
//!   `HRESULT WINAPI HkOleRegisterObject(REFCLSID rclsid, REFIID riid, void *pvObject, BOOL fNewObject)`.
//!   Revalidates and invokes `pfnHkOleRegisterObject(...)` from the loaded guest
//!   hook module, or returns `E_NOINTERFACE`.
//! - `combase.dll!InternalServerExceptionFilter` (ord `418`, RVA `0x152ec0` ->
//!   `ServerExceptionFilter` `0x1729c..0x172cc` + `0x118e44`),
//!   `combase.dll!InternalCallAsProxyExceptionFilter` (ord `387`, RVA `0x152ec0`,
//!   exact alias of `InternalServerExceptionFilter`),
//!   `combase.dll!InternalAppInvokeExceptionFilter` (ord `376`, RVA `0x152ce0` ->
//!   `AppInvokeExceptionFilterWithMethodAddress` `0x17128..0x171c8`):
//!   Returns `I_RpcExceptionFilter(ExceptionCode)` under the Windows Vista+ default
//!   `COMGLB_EXCEPTION_DONOT_HANDLE_FATAL` policy (`0` = `EXCEPTION_CONTINUE_SEARCH`
//!   for fatal exceptions, `1` = `EXCEPTION_EXECUTE_HANDLER` for non-fatal).
//! - `combase.dll!InternalCallFrameExceptionFilter` (ord `388`, RVA `0x152d50` ->
//!   `CallFrameExceptionFilter` `0x1688e8..0x168a27`):
//!   Matches the 9-code table at RVA `0x203540` (extracting
//!   `ExceptionInformation[0]` when `ExceptionCode == E_FAIL` and
//!   `NumberParameters == 1`), returns `0` for `0xCBADF00D`, and otherwise delegates
//!   to `ServerExceptionFilter`, writing `*phr` only when handled.
//! - `combase.dll!InternalCanMakeOutCall` (ord `390`, RVA `0x164d30` ->
//!   `ClassicSTAThreadCanMakeOutCall` `0x56f40..0x57030`):
//!   `HRESULT WINAPI InternalCanMakeOutCall(DWORD dwCallType)`.
//!   Inspects `user32::InSendMessageEx(NULL)`: returns
//!   `RPC_E_CANTCALLOUT_ININPUTSYNCCALL` (`0x8001010D`) when `dwCallType == 1`
//!   (`CALLCAT_SYNCHRONOUS`) during an unreplied inter-thread `SendMessage`
//!   (`(ismex & 0x9) == 0x1`), and `S_OK` otherwise.
//!
//! # Parent wiring
//! - `crates/win32-rt/src/misc/ole32.rs`:
//!   `pub(super) mod ole98;`
//!   `pub use ole98::{DllGetClassObjectWOW, EnableHookObject, GetHookInterface};`
//!   `// @exports DllGetClassObjectWOW EnableHookObject GetHookInterface`
//! - `crates/win32-rt/src/misc/combase.rs`:
//!   `pub use super::ole32::ole98::{`
//!   `    EnableHookObject, GetHookInterface, HkOleRegisterObject,`
//!   `    InternalAppInvokeExceptionFilter, InternalCallAsProxyExceptionFilter,`
//!   `    InternalCallFrameExceptionFilter, InternalCanMakeOutCall,`
//!   `    InternalServerExceptionFilter,`
//!   `};`
//!   `// @exports EnableHookObject GetHookInterface HkOleRegisterObject InternalAppInvokeExceptionFilter InternalCallAsProxyExceptionFilter InternalCallFrameExceptionFilter InternalCanMakeOutCall InternalServerExceptionFilter`
//!
//! # Withheld remaining rows (46 of 57)
//! Withheld to avoid inert no-ops, failure-only shims, RPCSS/SCM brokering, or
//! private internal `combase` C++ layouts:
//! - Inert / retired / `CO_E_NOT_SUPPORTED`: `CoQueryReleaseObject` (ICF `S_FALSE`),
//!   `CoUnloadingWOW` (both DLLs, inert `S_OK`), `InternalSetOleThunkWowPtr`
//!   (`ret 0`), `InternalStubInvoke` (`CO_E_NOT_SUPPORTED`), `CoGetTIDFromIPID`
//!   and `I_RemoteMain` (not exported in Win10; private IPID / NT4 RPCSS).
//! - RPCSS/SCM/COM+ catalog RPCs: `CoRetireServer`, `GetCatalogHelper`,
//!   `InternalDoATClassCreate`, `InternalGetWindowPropInterface`,
//!   `InternalRegisterWindowPropInterface`, `InternalNotifyDDStartOrStop`,
//!   `UpdateDCOMSettings` (both DLLs), `UpdateProcessTracing`.
//! - Private internal `combase` C++ layouts / AppVerifier: `CleanupOleStateInAllTls`,
//!   `ClearCleanupFlag`, `SetCleanupFlag`, `CoCreateObjectInContext`,
//!   `CoDeactivateObject`, `CoReactivateObject`, `CoPopServiceDomain`,
//!   `CoPushServiceDomain`, `CoVrfCheckThreadState`, `CoVrfGetThreadState`,
//!   `CoVrfReleaseThreadState`, `DcomChannelSetHResult`,
//!   `InternalCCGetClassInformationForDde`, `InternalCCGetClassInformationFromKey`,
//!   `InternalCCSetDdeServerWindow`, `InternalCMLSendReceive`,
//!   `InternalCallerIsAppContainer`, `InternalCoRegisterSurrogatedObject`,
//!   `InternalCompleteObjRef`, `InternalCreateCAggId`,
//!   `InternalCreateIdentityHandler`, `InternalFillLocalOXIDInfo`,
//!   `InternalFreeObjRef`, `InternalMarshalObjRef`, `InternalOleModalLoopBlockFn`,
//!   `InternalReleaseMarshalObjRef`, `InternalSTAInvoke`,
//!   `InternalSetAptCallCtrlOnTlsIfRequired`, `InternalUnmarshalObjRef`,
//!   `NdrOleInitializeExtension`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{builtin, default_handler, linked, moniker, CLSIDFromString, StringFromGUID2};
use crate::advapi32::{RegCloseKey, RegOpenKeyExA, RegQueryValueExA};
use crate::com::{guid, register_vtable_once, Guid, IID_IClassFactory, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::module::{GetProcAddress, LoadLibraryExA};
use crate::misc::combase::interface::validate_function;
use crate::misc::comcat;
use crate::misc::oleaut32::marshal::check;
use crate::misc::rpcrt4::I_RpcExceptionFilter;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HANDLE, HMODULE, HRESULT, S_OK, TRUE,
};
use crate::user32::message::InSendMessageEx;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const MK_E_SYNTAX: HRESULT = 0x8004_01E4u32 as i32;
const RPC_E_CANTCALLOUT_ININPUTSYNCCALL: HRESULT = 0x8001_010Du32 as i32;

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
const EXCEPTION_EXECUTE_HANDLER: i32 = 1;
const EXCEPTION_EVENT_SYSTEM_CBADF00D: u32 = 0xCBAD_F00D;
const EXCEPTION_E_FAIL: u32 = 0x8000_4005;

const CALLCAT_SYNCHRONOUS: u32 = 1;
const ISMEX_SEND: u32 = 1;
const ISMEX_REPLIED: u32 = 8;

const ERROR_SUCCESS: u32 = 0;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const HKEY_CLASSES_ROOT: HANDLE = 0xFFFF_FFFF_8000_0000usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0xFFFF_FFFF_8000_0002usize as HANDLE;

const MAX_DISPLAY_NAME_CHARS: usize = 32_768;
const MAX_REG_VALUE_BYTES: usize = 260;

const IID_IPARSE_DISPLAY_NAME: Guid = guid("0000011a-0000-0000-c000-000000000046");

const CLSID_FILE_MONIKER: Guid = guid("00000303-0000-0000-c000-000000000046");
const CLSID_CLASS_MONIKER: Guid = guid("0000031a-0000-0000-c000-000000000046");
const CLSID_OBJREF_MONIKER: Guid = guid("00000327-0000-0000-c000-000000000046");
const CLSID_INPROC_FREE_MARSHALER: Guid = guid("0000033a-0000-0000-c000-000000000046");
const CLSID_STD_COMPONENT_CATEGORIES_MGR: Guid = guid("0002e005-0000-0000-c000-000000000046");

/// Exact 9-entry exception code table from retail `combase.dll` RVA `0x203540`
/// consulted by `CallFrameExceptionFilter` (RVA `0x1688e8`).
const CALLFRAME_HANDLED_CODES: [u32; 9] = [
    0x0000_0000, // STATUS_SUCCESS
    0x0000_000E, // ERROR_OUTOFMEMORY
    0xC000_0002, // STATUS_NOT_IMPLEMENTED
    0xC000_0017, // STATUS_NO_MEMORY
    0x0000_06F5, // RPC_X_ENUM_VALUE_OUT_OF_RANGE
    0xC000_0004, // STATUS_INFO_LENGTH_MISMATCH
    0xC003_0009, // RPC_NT_SS_CONTEXT_DAMAGED
    0xC000_000D, // STATUS_INVALID_PARAMETER
    0x8000_4005, // E_FAIL (extracts ExceptionInformation[0] when NumberParameters == 1)
];

fn readable<T>(p: *const T) -> bool {
    !p.is_null() && check(p.cast(), size_of::<T>(), false).is_ok()
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && check(p.cast(), size_of::<T>(), true).is_ok()
}

unsafe fn read_guid(p: *const Guid) -> Option<Guid> {
    readable(p).then(|| p.read_unaligned())
}

unsafe fn read_wide_bounded(ptr: *const u16) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut out = Vec::new();
    while out.len() < MAX_DISPLAY_NAME_CHARS {
        let cur = ptr.wrapping_add(out.len());
        let page_rem =
            ((4096 - (cur as usize & 4095)) / 2).clamp(1, MAX_DISPLAY_NAME_CHARS - out.len());
        if inaccessible(cur as usize, page_rem * 2, false).is_some() {
            return Err(E_POINTER);
        }
        for i in 0..page_rem {
            let unit = cur.add(i).read_unaligned();
            if unit == 0 {
                return Ok(out);
            }
            out.push(unit);
        }
    }
    Err(MK_E_SYNTAX)
}

fn starts_with_ascii_ci(units: &[u16], prefix: &str) -> bool {
    let pb = prefix.as_bytes();
    if units.len() < pb.len() {
        return false;
    }
    units[..pb.len()]
        .iter()
        .zip(pb.iter())
        .all(|(&u, &b)| u <= 0x7f && (u as u8).eq_ignore_ascii_case(&b))
}

// ===========================================================================
// 1. `ole32.dll!DllGetClassObjectWOW` (retail ord 1013, RVA 0xa5e0)
// ===========================================================================

fn is_parseable_moniker_clsid(clsid: Guid) -> bool {
    matches!(
        clsid,
        CLSID_FILE_MONIKER | CLSID_CLASS_MONIKER | CLSID_OBJREF_MONIKER
    )
}

/// Dual-vtable COM factory implementing `IClassFactory` and (when `parseable`)
/// `IParseDisplayName`, matching retail `CMonikerFactory` (RVA `0xb530`),
/// `InternalDllGetClassObject` (RVA `0xa66c`), and `CDefClassFactory`
/// (`Ole232DllGetClassObject`, RVA `0x1ff68` / `0x19460`).
#[repr(C)]
struct OleFactoryObj {
    vtbl_factory: *const usize,
    vtbl_parse: *const usize,
    refs: AtomicU32,
    clsid: Guid,
    parseable: bool,
}

unsafe fn factory_from_parse(p: *mut c_void) -> *mut OleFactoryObj {
    let off = offset_of!(OleFactoryObj, vtbl_parse);
    p.cast::<u8>().sub(off).cast::<OleFactoryObj>()
}

unsafe extern "win64" fn factory_qi(
    this: *mut OleFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_INVALIDARG;
    }
    ppv.write_unaligned(null_mut());
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        ppv.write_unaligned(this.cast());
        S_OK
    } else if (*this).parseable && iid == IID_IPARSE_DISPLAY_NAME {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_parse).cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn factory_add_ref(this: *mut OleFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn factory_release(this: *mut OleFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn factory_create_instance(
    this: *mut OleFactoryObj,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_INVALIDARG;
    }
    ppv.write_unaligned(null_mut());
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let clsid = (*this).clsid;
    if moniker::known_class(clsid) {
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        return moniker::create_instance(clsid, iid, null_mut(), ppv).unwrap_or(E_NOINTERFACE);
    }
    if linked::known_class(clsid) {
        return linked::create_instance(clsid, iid, outer, ppv).unwrap_or(E_NOINTERFACE);
    }
    default_handler::OleCreateDefaultHandler(&clsid, outer, &iid, ppv)
}

unsafe extern "win64" fn factory_lock_server(_this: *mut OleFactoryObj, lock: BOOL) -> HRESULT {
    super::cf_lock_server(null_mut(), lock)
}

unsafe extern "win64" fn parse_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    factory_qi(factory_from_parse(this), riid, ppv)
}

unsafe extern "win64" fn parse_add_ref(this: *mut c_void) -> u32 {
    factory_add_ref(factory_from_parse(this))
}

unsafe extern "win64" fn parse_release(this: *mut c_void) -> u32 {
    factory_release(factory_from_parse(this))
}

unsafe extern "win64" fn parse_display_name(
    this: *mut c_void,
    pbc: *mut c_void,
    psz_display_name: *const u16,
    pch_eaten: *mut u32,
    ppmk_out: *mut *mut c_void,
) -> HRESULT {
    if moniker::IsValidInterface(pbc) == FALSE
        || psz_display_name.is_null()
        || !writable(pch_eaten)
        || !writable(ppmk_out)
    {
        return E_INVALIDARG;
    }
    ppmk_out.write_unaligned(null_mut());
    pch_eaten.write_unaligned(0);
    let units = match read_wide_bounded(psz_display_name) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let clsid = (*factory_from_parse(this)).clsid;
    if clsid == CLSID_CLASS_MONIKER {
        if !starts_with_ascii_ci(&units, "clsid:") {
            return MK_E_SYNTAX;
        }
        return moniker::MkParseDisplayName(pbc, psz_display_name, pch_eaten, ppmk_out);
    }
    if clsid == CLSID_OBJREF_MONIKER {
        if !starts_with_ascii_ci(&units, "objref:") {
            return MK_E_SYNTAX;
        }
        return moniker::MkParseDisplayName(pbc, psz_display_name, pch_eaten, ppmk_out);
    }
    if clsid == CLSID_FILE_MONIKER {
        // Retail CFileMonikerFactory::ParseDisplayName (RVA 0x46161..0x461b5):
        // scan up to first ':', reject missing ':' with MK_E_SYNTAX, delegate
        // the suffix past ':' to file moniker resolution, and add prefix len.
        let Some(colon_idx) = units.iter().position(|&c| c == b':' as u16) else {
            return MK_E_SYNTAX;
        };
        let prefix_len = colon_idx + 1;
        let mut tail_eaten = 0u32;
        let hr = moniker::MkParseDisplayName(
            pbc,
            psz_display_name.add(prefix_len),
            &mut tail_eaten,
            ppmk_out,
        );
        if hr >= 0 {
            pch_eaten.write_unaligned((prefix_len as u32).saturating_add(tail_eaten));
        }
        return hr;
    }
    MK_E_SYNTAX
}

fn factory_vtbl() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            factory_qi as *const () as usize,
            factory_add_ref as *const () as usize,
            factory_release as *const () as usize,
            factory_create_instance as *const () as usize,
            factory_lock_server as *const () as usize,
        ]
    })
}

fn parse_vtbl() -> *const usize {
    static VT: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            parse_qi as *const () as usize,
            parse_add_ref as *const () as usize,
            parse_release as *const () as usize,
            parse_display_name as *const () as usize,
        ]
    })
}

/// Retail `ole32.dll` `#1013` (RVA `0xa5e0`, exact alias of `DllGetClassObject` `#1012`):
/// `HRESULT WINAPI DllGetClassObjectWOW(REFCLSID rclsid, REFIID riid, LPVOID *ppv)`.
pub unsafe extern "win64" fn DllGetClassObjectWOW(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_INVALIDARG;
    }
    ppv.write_unaligned(null_mut());
    let (Some(clsid), Some(iid)) = (read_guid(rclsid), read_guid(riid)) else {
        return E_INVALIDARG;
    };
    if builtin::known_class(clsid) || clsid == CLSID_INPROC_FREE_MARSHALER {
        let clsid_bytes = clsid.to_bytes();
        let iid_bytes = iid.to_bytes();
        return builtin::Ole32DllGetClassObject(clsid_bytes.as_ptr(), iid_bytes.as_ptr(), ppv);
    }
    if clsid == CLSID_STD_COMPONENT_CATEGORIES_MGR {
        return comcat::DllGetClassObject(&clsid, &iid, ppv);
    }
    let parseable = is_parseable_moniker_clsid(clsid);
    let supported_iid = iid == IID_IUnknown
        || iid == IID_IClassFactory
        || (parseable && iid == IID_IPARSE_DISPLAY_NAME);
    if !supported_iid {
        return E_NOINTERFACE;
    }
    let obj = Box::into_raw(Box::new(OleFactoryObj {
        vtbl_factory: factory_vtbl(),
        vtbl_parse: parse_vtbl(),
        refs: AtomicU32::new(1),
        clsid,
        parseable,
    }));
    let out_ptr: *mut c_void = if iid == IID_IPARSE_DISPLAY_NAME {
        std::ptr::addr_of_mut!((*obj).vtbl_parse).cast()
    } else {
        obj.cast()
    };
    ppv.write_unaligned(out_ptr);
    S_OK
}

// ===========================================================================
// 2. `EnableHookObject`, `GetHookInterface`, `HkOleRegisterObject`
//    (`ole32.dll` #1017/#1028 -> `combase.dll` #277/#284/#374)
// ===========================================================================

struct HookDllState {
    hmod: usize,
    pfn_init: usize,
    pfn_uninit: usize,
    pfn_enable: usize,
    pfn_get_hook: usize,
    pfn_register: usize,
}

struct HookRegistry {
    users: usize,
    epoch: u64,
    loading: bool,
    module: Option<Arc<HookDllState>>,
}

static HOOK_STATE: Mutex<HookRegistry> = Mutex::new(HookRegistry {
    users: 0,
    epoch: 0,
    loading: false,
    module: None,
});

impl HookDllState {
    fn target(&self, ptr: usize) -> Option<usize> {
        if self.hmod != 0 {
            let loader = crate::try_loader()?;
            if !loader.is_module_live(self.hmod)
                || !loader.is_guest_pe_code(ptr)
                || loader.module_from_address(ptr) != Some(self.hmod)
            {
                return None;
            }
        }
        validate_function(ptr).ok()
    }
}

impl Drop for HookDllState {
    fn drop(&mut self) {
        // The last in-flight callback retires the library if COM has already
        // shut down. Neither UninitHookOle nor FreeLibrary runs under the lock.
        if self.hmod != 0 {
            if let Some(f) = self.target(self.pfn_uninit) {
                unsafe {
                    crate::call_guest8(f, 0, 0, 0, 0, 0, 0, 0, 0);
                }
            }
            if let Some(loader) = crate::try_loader() {
                loader.free_library(self.hmod);
            }
        }
    }
}

unsafe fn hook_module(load: bool, startup: bool) -> Option<Arc<HookDllState>> {
    let epoch = {
        let mut state = HOOK_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if startup {
            state.users += 1;
            if state.users != 1 {
                return None;
            }
        }
        if state.module.is_some() || !load || state.loading {
            return state.module.clone();
        }
        state.loading = true;
        state.epoch
    };
    // A DllMain or InitHookOle callback can enter COM again, including
    // uninitializing the very apartment which requested this load.
    let loaded = hk_find_and_load_dll().map(Arc::new);
    let initialized = !startup
        || loaded.as_ref().is_some_and(|module| {
            module
                .target(module.pfn_init)
                .is_some_and(|f| crate::call_guest8(f, 0, 0, 0, 0, 0, 0, 0, 0) as HRESULT == S_OK)
        });
    let mut state = HOOK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.epoch != epoch {
        return None;
    }
    state.loading = false;
    if initialized {
        state.module = loaded.clone();
    }
    state.module.clone()
}

pub(super) unsafe fn apartment_started() {
    let _ = hook_module(true, true);
}

pub(super) fn apartment_stopped() {
    let retired = {
        let mut state = HOOK_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.users = state.users.saturating_sub(1);
        if state.users != 0 {
            return;
        }
        state.epoch = state.epoch.wrapping_add(1);
        state.loading = false;
        state.module.take()
    };
    drop(retired);
}

unsafe fn query_reg_ascii(root: HANDLE, subkey: &[u8], value_name: *const u8) -> Option<Vec<u8>> {
    let mut hk: HANDLE = null_mut();
    if RegOpenKeyExA(root, subkey.as_ptr(), 0, KEY_READ, &mut hk) != ERROR_SUCCESS || hk.is_null() {
        return None;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; MAX_REG_VALUE_BYTES];
    let mut len = buf.len() as u32;
    let rc = RegQueryValueExA(
        hk,
        value_name,
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    let _ = RegCloseKey(hk);
    if rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return None;
    }
    let used = (len as usize).min(buf.len());
    let nul_pos = buf[..used].iter().position(|&b| b == 0).unwrap_or(used);
    if nul_pos == 0 {
        return None;
    }
    let mut out = buf[..nul_pos].to_vec();
    out.push(0);
    Some(out)
}

/// Retail `combase.dll!HkFindAndLoadDll` (RVA `0x154e08..0x154f6f`) +
/// `HkLoadInProcServer` (RVA `0x154f78..0x155157`).
unsafe fn hk_find_and_load_dll() -> Option<HookDllState> {
    crate::try_loader()?;
    let clsid_ascii = query_reg_ascii(
        HKEY_LOCAL_MACHINE,
        b"Software\\Microsoft\\HookOleObject\0",
        b"CLSID\0".as_ptr(),
    )?;
    let clsid_wide: Vec<u16> = clsid_ascii.iter().map(|&b| b as u16).collect();
    let mut clsid_bytes = [0u8; 16];
    if CLSIDFromString(clsid_wide.as_ptr(), clsid_bytes.as_mut_ptr()) < 0 {
        return None;
    }
    let mut guid_wide = [0u16; 40];
    let cch = StringFromGUID2(
        clsid_bytes.as_ptr(),
        guid_wide.as_mut_ptr(),
        guid_wide.len() as i32,
    );
    if cch <= 1 {
        return None;
    }
    let mut inproc_key = Vec::with_capacity(64);
    inproc_key.extend_from_slice(b"CLSID\\");
    for &u in &guid_wide[..(cch as usize - 1)] {
        if u > 0x7f {
            return None;
        }
        inproc_key.push(u as u8);
    }
    inproc_key.extend_from_slice(b"\\InprocServer32\0");
    let dll_path = query_reg_ascii(HKEY_CLASSES_ROOT, &inproc_key, null())?;
    let hmod: HMODULE = LoadLibraryExA(dll_path.as_ptr(), null_mut(), 0);
    if hmod.is_null() {
        return None;
    }
    Some(HookDllState {
        hmod: hmod as usize,
        pfn_init: GetProcAddress(hmod, b"InitHookOle\0".as_ptr()) as usize,
        pfn_uninit: GetProcAddress(hmod, b"UninitHookOle\0".as_ptr()) as usize,
        pfn_enable: GetProcAddress(hmod, b"EnableHookObject\0".as_ptr()) as usize,
        pfn_get_hook: GetProcAddress(hmod, b"GetHookInterface\0".as_ptr()) as usize,
        pfn_register: GetProcAddress(hmod, b"HkOleRegisterObject\0".as_ptr()) as usize,
    })
}

/// Retail `combase.dll` `#277` (RVA `0x1552f0..0x15534a`), forwarded by `ole32.dll` `#1017`:
/// `HRESULT WINAPI EnableHookObject(BOOL bEnable, BOOL *pbPrevious)`.
pub unsafe extern "win64" fn EnableHookObject(b_enable: BOOL, pb_previous: *mut BOOL) -> HRESULT {
    if !pb_previous.is_null() && !writable(pb_previous) {
        return E_POINTER;
    }
    let Some(module) = hook_module(b_enable == TRUE, false) else {
        return E_UNEXPECTED;
    };
    let pfn = module.pfn_enable;
    if pfn == 0 {
        return E_UNEXPECTED;
    }
    if !pb_previous.is_null() && !writable(pb_previous) {
        return E_POINTER;
    }
    let Some(target) = module.target(pfn) else {
        return E_POINTER;
    };
    crate::call_guest8(
        target,
        b_enable as u32 as u64,
        pb_previous as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT
}

/// Retail `combase.dll` `#284` (RVA `0x155360..0x155398`), forwarded by `ole32.dll` `#1028`:
/// `HRESULT WINAPI GetHookInterface(void **ppHook)`.
pub unsafe extern "win64" fn GetHookInterface(pp_hook: *mut *mut c_void) -> HRESULT {
    if !pp_hook.is_null() && !writable(pp_hook) {
        return E_POINTER;
    }
    let Some(module) = hook_module(false, false) else {
        return E_NOINTERFACE;
    };
    let pfn = module.pfn_get_hook;
    if pfn == 0 {
        return E_NOINTERFACE;
    }
    let Some(target) = module.target(pfn) else {
        return E_POINTER;
    };
    crate::call_guest8(target, pp_hook as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
}

/// Retail `combase.dll` `#374` (RVA `0x1553a0..0x155409`):
/// `HRESULT WINAPI HkOleRegisterObject(REFCLSID rclsid, REFIID riid, void *pvObject, BOOL fNewObject)`.
pub unsafe extern "win64" fn HkOleRegisterObject(
    rclsid: *const Guid,
    riid: *const Guid,
    pv_object: *mut c_void,
    f_new_object: BOOL,
) -> HRESULT {
    if !rclsid.is_null() && !readable(rclsid) {
        return E_POINTER;
    }
    if !riid.is_null() && !readable(riid) {
        return E_POINTER;
    }
    let Some(module) = hook_module(false, false) else {
        return E_NOINTERFACE;
    };
    let pfn = module.pfn_register;
    if pfn == 0 {
        return E_NOINTERFACE;
    }
    let Some(target) = module.target(pfn) else {
        return E_POINTER;
    };
    crate::call_guest8(
        target,
        rclsid as u64,
        riid as u64,
        pv_object as u64,
        f_new_object as u32 as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT
}

// ===========================================================================
// 3. `combase.dll` Exception Filters
//    `InternalServerExceptionFilter` (#418, RVA 0x152ec0)
//    `InternalCallAsProxyExceptionFilter` (#387, RVA 0x152ec0)
//    `InternalAppInvokeExceptionFilter` (#376, RVA 0x152ce0)
//    `InternalCallFrameExceptionFilter` (#388, RVA 0x152d50)
// ===========================================================================

unsafe fn read_exception_record(lpep: *const c_void) -> Option<(*const u8, u32)> {
    if lpep.is_null() || check(lpep.cast(), size_of::<usize>(), false).is_err() {
        return None;
    }
    let rec = lpep.cast::<usize>().read_unaligned() as *const u8;
    if rec.is_null() || check(rec, size_of::<u32>(), false).is_err() {
        return None;
    }
    let code = rec.cast::<u32>().read_unaligned();
    Some((rec, code))
}

/// Retail `combase.dll!ServerExceptionFilter` (RVA `0x1729c..0x172cc` + `0x118e44`)
/// under the Windows Vista+ default `COMGLB_EXCEPTION_DONOT_HANDLE_FATAL (1)` policy.
unsafe fn server_exception_filter(lpep: *const c_void) -> i32 {
    let Some((_, code)) = read_exception_record(lpep) else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    I_RpcExceptionFilter(code)
}

/// Retail `combase.dll` `#418` (RVA `0x152ec0` -> `ServerExceptionFilter` `0x1729c`):
/// `LONG WINAPI InternalServerExceptionFilter(EXCEPTION_POINTERS *lpep)`.
pub unsafe extern "win64" fn InternalServerExceptionFilter(lpep: *const c_void) -> i32 {
    server_exception_filter(lpep)
}

/// Retail `combase.dll` `#387` (RVA `0x152ec0`, exact alias of `InternalServerExceptionFilter`):
/// `LONG WINAPI InternalCallAsProxyExceptionFilter(EXCEPTION_POINTERS *lpep)`.
pub unsafe extern "win64" fn InternalCallAsProxyExceptionFilter(lpep: *const c_void) -> i32 {
    server_exception_filter(lpep)
}

/// Retail `combase.dll` `#376` (RVA `0x152ce0` -> `AppInvokeExceptionFilterWithMethodAddress` `0x17128`):
/// `LONG WINAPI InternalAppInvokeExceptionFilter(EXCEPTION_POINTERS *lpep, void *pvObject,
///  REFIID riid, ULONG dwMethod)`.
pub unsafe extern "win64" fn InternalAppInvokeExceptionFilter(
    lpep: *const c_void,
    _pv_object: *mut c_void,
    _riid: *const Guid,
    _dw_method: u32,
) -> i32 {
    server_exception_filter(lpep)
}

/// Retail `combase.dll` `#388` (RVA `0x152d50` -> `CallFrameExceptionFilter` `0x1688e8..0x168a27`):
/// `LONG WINAPI InternalCallFrameExceptionFilter(EXCEPTION_POINTERS *lpep, HRESULT *phr)`.
pub unsafe extern "win64" fn InternalCallFrameExceptionFilter(
    lpep: *const c_void,
    phr: *mut HRESULT,
) -> i32 {
    let Some((rec, code)) = read_exception_record(lpep) else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    if CALLFRAME_HANDLED_CODES.contains(&code) {
        if !phr.is_null() && writable(phr) {
            let mut hr_code = code;
            if code == EXCEPTION_E_FAIL && check(rec, 0x28, false).is_ok() {
                let num_params = rec.add(0x18).cast::<u32>().read_unaligned();
                if num_params == 1 {
                    hr_code = rec.add(0x20).cast::<u32>().read_unaligned();
                }
            }
            phr.write_unaligned(hr_code as HRESULT);
        }
        return EXCEPTION_EXECUTE_HANDLER;
    }
    if code == EXCEPTION_EVENT_SYSTEM_CBADF00D {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let disp = server_exception_filter(lpep);
    if disp == EXCEPTION_EXECUTE_HANDLER && !phr.is_null() && writable(phr) {
        phr.write_unaligned(code as HRESULT);
    }
    disp
}

// ===========================================================================
// 4. `combase.dll!InternalCanMakeOutCall` (#390, RVA 0x164d30 -> 0x56f40)
// ===========================================================================

fn can_make_out_call_with_ismex(dw_call_type: u32, ismex: u32) -> HRESULT {
    let in_unreplied_send = (ismex & (ISMEX_SEND | ISMEX_REPLIED)) == ISMEX_SEND;
    if dw_call_type == CALLCAT_SYNCHRONOUS && in_unreplied_send {
        RPC_E_CANTCALLOUT_ININPUTSYNCCALL
    } else {
        S_OK
    }
}

/// Retail `combase.dll` `#390` (RVA `0x164d30` -> `ClassicSTAThreadCanMakeOutCall` `0x56f40`):
/// `HRESULT WINAPI InternalCanMakeOutCall(DWORD dwCallType)`.
pub unsafe extern "win64" fn InternalCanMakeOutCall(dw_call_type: u32) -> HRESULT {
    let ismex = InSendMessageEx(null_mut());
    can_make_out_call_with_ismex(dw_call_type, ismex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_call_qi, com_call_release, com_call_slot_raw, register_vtable, IID_IPersist,
    };
    use std::sync::atomic::{AtomicI32, AtomicUsize};

    const IID_IMONIKER: Guid = guid("0000000f-0000-0000-c000-000000000046");
    const IID_IOLEOBJECT: Guid = guid("00000112-0000-0000-c000-000000000046");
    const IID_IGIT: Guid = guid("00000146-0000-0000-c000-000000000046");
    const IID_ICATINFO: Guid = guid("0002e013-0000-0000-c000-000000000046");
    const IID_BOGUS: Guid = guid("11223344-5566-7788-99aa-bbccddeeff00");

    const CLSID_ITEM_MONIKER: Guid = guid("00000304-0000-0000-c000-000000000046");
    const CLSID_ANTI_MONIKER: Guid = guid("00000305-0000-0000-c000-000000000046");
    const CLSID_POINTER_MONIKER: Guid = guid("00000306-0000-0000-c000-000000000046");
    const CLSID_COMPOSITE_MONIKER: Guid = guid("00000309-0000-0000-c000-000000000046");
    const CLSID_STD_GLOBAL_TABLE: Guid = guid("00000323-0000-0000-c000-000000000046");
    const CLSID_STD_OLE_LINK: Guid = guid("00000300-0000-0000-c000-000000000046");
    const CLSID_CUSTOM_EMBED: Guid = guid("41107a3e-6648-4c4a-b106-1f78ebc24b73");

    static TEST_HOOK_LOCK: Mutex<()> = Mutex::new(());
    static TEST_HOOK_ENABLED: AtomicI32 = AtomicI32::new(0);
    static TEST_HOOK_REG_COUNT: AtomicU32 = AtomicU32::new(0);
    static TEST_HOOK_LAST_OBJ: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn mock_enable_hook(b_enable: BOOL, pb_previous: *mut BOOL) -> HRESULT {
        let prev = TEST_HOOK_ENABLED.swap(if b_enable != 0 { 1 } else { 0 }, Ordering::SeqCst);
        if !pb_previous.is_null() {
            pb_previous.write_unaligned(prev);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_get_hook(pp_hook: *mut *mut c_void) -> HRESULT {
        if pp_hook.is_null() {
            return E_POINTER;
        }
        pp_hook.write_unaligned(0x1234_5678usize as *mut c_void);
        S_OK
    }

    unsafe extern "win64" fn mock_register_obj(
        rclsid: *const Guid,
        riid: *const Guid,
        pv_object: *mut c_void,
        f_new: BOOL,
    ) -> HRESULT {
        if rclsid.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        let _ = rclsid.read_unaligned();
        let _ = riid.read_unaligned();
        TEST_HOOK_LAST_OBJ.store(pv_object as usize, Ordering::SeqCst);
        if f_new != 0 {
            TEST_HOOK_REG_COUNT.fetch_add(1, Ordering::SeqCst);
        }
        S_OK
    }

    #[test]
    fn dll_get_class_object_wow_monikers_builtin_and_default_handler() {
        unsafe {
            // Parameter validation and unaligned output clearing.
            let mut out: *mut c_void = 0xdeadusize as *mut c_void;
            assert_eq!(
                DllGetClassObjectWOW(&CLSID_FILE_MONIKER, &IID_IClassFactory, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                DllGetClassObjectWOW(null(), &IID_IClassFactory, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            out = 0xdeadusize as *mut c_void;
            assert_eq!(
                DllGetClassObjectWOW(&CLSID_FILE_MONIKER, null(), &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());

            // Unaligned CLSID, IID, and output slot.
            let mut raw_clsid = [0u8; 18];
            raw_clsid[1..17].copy_from_slice(&CLSID_CLASS_MONIKER.to_bytes());
            let mut raw_iid = [0u8; 18];
            raw_iid[1..17].copy_from_slice(&IID_IClassFactory.to_bytes());
            let mut raw_out = [0xAAu8; 10];
            assert_eq!(
                DllGetClassObjectWOW(
                    raw_clsid.as_ptr().add(1).cast(),
                    raw_iid.as_ptr().add(1).cast(),
                    raw_out.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0xAA, 0xAA));
            let cf = raw_out
                .as_ptr()
                .add(1)
                .cast::<*mut c_void>()
                .read_unaligned();
            assert!(!cf.is_null());

            // Dual-vtable IParseDisplayName <-> IClassFactory round-trip on CLSID_ClassMoniker.
            let mut pdn = null_mut();
            assert_eq!(com_call_qi(cf, &IID_IPARSE_DISPLAY_NAME, &mut pdn), S_OK);
            assert!(!pdn.is_null());
            assert_ne!(pdn, cf);
            let mut cf2 = null_mut();
            assert_eq!(com_call_qi(pdn, &IID_IClassFactory, &mut cf2), S_OK);
            assert_eq!(cf2, cf);
            com_call_release(cf2);

            // ParseDisplayName on CLSID_ClassMoniker produces a real IMoniker.
            let mut pbc = null_mut();
            assert_eq!(moniker::CreateBindCtx(0, &mut pbc), S_OK);
            let text: Vec<u16> = "clsid:00000303-0000-0000-C000-000000000046:\0"
                .encode_utf16()
                .collect();
            let mut eaten = 0u32;
            let mut parsed_mk: *mut c_void = null_mut();
            let hr = com_call_slot_raw(
                pdn,
                3,
                &[
                    pbc as u64,
                    text.as_ptr() as u64,
                    (&mut eaten) as *mut u32 as u64,
                    (&mut parsed_mk) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(eaten as usize, text.len() - 1);
            assert!(!parsed_mk.is_null());
            let mut parsed_clsid = Guid::ZERO;
            let hr_cls = com_call_slot_raw(parsed_mk, 3, &[(&mut parsed_clsid) as *mut Guid as u64])
                .unwrap() as HRESULT;
            assert_eq!(hr_cls, S_OK);
            assert_eq!(parsed_clsid, CLSID_CLASS_MONIKER);
            com_call_release(parsed_mk);

            // Missing prefix on ClassMoniker parser returns MK_E_SYNTAX.
            let bad_text: Vec<u16> = "notclsid:foo\0".encode_utf16().collect();
            let hr_bad = com_call_slot_raw(
                pdn,
                3,
                &[
                    pbc as u64,
                    bad_text.as_ptr() as u64,
                    (&mut eaten) as *mut u32 as u64,
                    (&mut parsed_mk) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_bad, MK_E_SYNTAX);
            assert!(parsed_mk.is_null());
            com_call_release(pbc);
            com_call_release(pdn);

            // CreateInstance on CLSID_ClassMoniker rejects aggregation and creates real IMoniker.
            let mut inst: *mut c_void = null_mut();
            let hr_agg = com_call_slot_raw(
                cf,
                3,
                &[
                    cf as u64,
                    (&IID_IMONIKER) as *const Guid as u64,
                    (&mut inst) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_agg, CLASS_E_NOAGGREGATION);
            let hr_inst = com_call_slot_raw(
                cf,
                3,
                &[
                    0,
                    (&IID_IMONIKER) as *const Guid as u64,
                    (&mut inst) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_inst, S_OK);
            assert!(!inst.is_null());
            com_call_release(inst);
            com_call_release(cf);

            // All other moniker CLSIDs create real IMonikers with matching GetClassID.
            for clsid in [
                CLSID_FILE_MONIKER,
                CLSID_OBJREF_MONIKER,
                CLSID_ITEM_MONIKER,
                CLSID_ANTI_MONIKER,
                CLSID_POINTER_MONIKER,
                CLSID_COMPOSITE_MONIKER,
            ] {
                let mut f = null_mut();
                assert_eq!(
                    DllGetClassObjectWOW(&clsid, &IID_IClassFactory, &mut f),
                    S_OK
                );
                let mut mk: *mut c_void = null_mut();
                let hr_c = com_call_slot_raw(
                    f,
                    3,
                    &[
                        0,
                        (&IID_IMONIKER) as *const Guid as u64,
                        (&mut mk) as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT;
                assert_eq!(hr_c, S_OK);
                let mut got = Guid::ZERO;
                let hr_g =
                    com_call_slot_raw(mk, 3, &[(&mut got) as *mut Guid as u64]).unwrap() as HRESULT;
                assert_eq!(hr_g, S_OK);
                assert_eq!(got, clsid);
                com_call_release(mk);
                com_call_release(f);
            }

            // Builtin GIT + ComCat + StdOleLink + Ole232 default handler.
            let mut git_cf = null_mut();
            assert_eq!(
                DllGetClassObjectWOW(&CLSID_STD_GLOBAL_TABLE, &IID_IClassFactory, &mut git_cf),
                S_OK
            );
            let mut git: *mut c_void = null_mut();
            let hr_git = com_call_slot_raw(
                git_cf,
                3,
                &[
                    0,
                    (&IID_IGIT) as *const Guid as u64,
                    (&mut git) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_git, S_OK);
            com_call_release(git);
            com_call_release(git_cf);

            let mut cat_cf = null_mut();
            assert_eq!(
                DllGetClassObjectWOW(
                    &CLSID_STD_COMPONENT_CATEGORIES_MGR,
                    &IID_IClassFactory,
                    &mut cat_cf
                ),
                S_OK
            );
            let mut cat: *mut c_void = null_mut();
            let hr_cat = com_call_slot_raw(
                cat_cf,
                3,
                &[
                    0,
                    (&IID_ICATINFO) as *const Guid as u64,
                    (&mut cat) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_cat, S_OK);
            com_call_release(cat);
            com_call_release(cat_cf);

            let mut link_cf = null_mut();
            assert_eq!(
                DllGetClassObjectWOW(&CLSID_STD_OLE_LINK, &IID_IClassFactory, &mut link_cf),
                S_OK
            );
            let mut link: *mut c_void = null_mut();
            let hr_link = com_call_slot_raw(
                link_cf,
                3,
                &[
                    0,
                    (&IID_IOLEOBJECT) as *const Guid as u64,
                    (&mut link) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_link, S_OK);
            com_call_release(link);
            com_call_release(link_cf);

            // Default handler fallback (Ole232DllGetClassObject) rejects unknown factory IID.
            let mut bad_cf = 0xdeadusize as *mut c_void;
            assert_eq!(
                DllGetClassObjectWOW(&CLSID_CUSTOM_EMBED, &IID_BOGUS, &mut bad_cf),
                E_NOINTERFACE
            );
            assert!(bad_cf.is_null());

            let mut def_cf = null_mut();
            assert_eq!(
                DllGetClassObjectWOW(&CLSID_CUSTOM_EMBED, &IID_IClassFactory, &mut def_cf),
                S_OK
            );
            let mut def_obj: *mut c_void = null_mut();
            let hr_def = com_call_slot_raw(
                def_cf,
                3,
                &[
                    0,
                    (&IID_IPersist) as *const Guid as u64,
                    (&mut def_obj) as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_def, S_OK);
            let mut def_clsid = Guid::ZERO;
            let hr_dc = com_call_slot_raw(def_obj, 3, &[(&mut def_clsid) as *mut Guid as u64])
                .unwrap() as HRESULT;
            assert_eq!(hr_dc, S_OK);
            assert_eq!(def_clsid, CLSID_CUSTOM_EMBED);
            com_call_release(def_obj);
            com_call_release(def_cf);
        }
    }

    #[test]
    fn hook_object_dispatch_and_revalidation() {
        let _guard = TEST_HOOK_LOCK.lock().unwrap();
        let saved = HOOK_STATE.lock().unwrap().module.take();
        unsafe {
            // Unregistered state matches retail combase.dll return codes.
            let mut prev: BOOL = -1;
            assert_eq!(EnableHookObject(FALSE, &mut prev), E_UNEXPECTED);
            assert_eq!(EnableHookObject(TRUE, &mut prev), E_UNEXPECTED);
            let mut hook: *mut c_void = null_mut();
            assert_eq!(GetHookInterface(&mut hook), E_NOINTERFACE);
            assert_eq!(
                HkOleRegisterObject(&CLSID_CUSTOM_EMBED, &IID_IUnknown, null_mut(), TRUE),
                E_NOINTERFACE
            );

            // Install validated native hook callbacks and exercise positive paths.
            let fns = register_vtable([
                mock_enable_hook as *const () as usize,
                mock_get_hook as *const () as usize,
                mock_register_obj as *const () as usize,
            ]);
            TEST_HOOK_ENABLED.store(0, Ordering::SeqCst);
            TEST_HOOK_REG_COUNT.store(0, Ordering::SeqCst);
            TEST_HOOK_LAST_OBJ.store(0, Ordering::SeqCst);
            HOOK_STATE.lock().unwrap().module = Some(Arc::new(HookDllState {
                hmod: 0,
                pfn_init: 0,
                pfn_uninit: 0,
                pfn_enable: fns[0],
                pfn_get_hook: fns[1],
                pfn_register: fns[2],
            }));

            prev = -1;
            assert_eq!(EnableHookObject(TRUE, &mut prev), S_OK);
            assert_eq!(prev, FALSE);
            assert_eq!(EnableHookObject(FALSE, &mut prev), S_OK);
            assert_eq!(prev, TRUE);

            assert_eq!(GetHookInterface(&mut hook), S_OK);
            assert_eq!(hook as usize, 0x1234_5678);

            let dummy = 0x55aausize as *mut c_void;
            assert_eq!(
                HkOleRegisterObject(&CLSID_CUSTOM_EMBED, &IID_IUnknown, dummy, TRUE),
                S_OK
            );
            assert_eq!(TEST_HOOK_REG_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_HOOK_LAST_OBJ.load(Ordering::SeqCst), 0x55aa);

            // Unvalidated callback address is rejected cleanly by validate_function.
            HOOK_STATE.lock().unwrap().module = Some(Arc::new(HookDllState {
                hmod: 0,
                pfn_init: 0,
                pfn_uninit: 0,
                pfn_enable: 0x1234,
                pfn_get_hook: 0x1234,
                pfn_register: 0x1234,
            }));
            assert_eq!(EnableHookObject(TRUE, &mut prev), E_POINTER);
            assert_eq!(GetHookInterface(&mut hook), E_POINTER);
            assert_eq!(
                HkOleRegisterObject(&CLSID_CUSTOM_EMBED, &IID_IUnknown, null_mut(), FALSE),
                E_POINTER
            );
        }
        HOOK_STATE.lock().unwrap().module = saved;
    }

    #[test]
    fn exception_filters_distinguish_fatal_table_and_cbadf00d() {
        #[repr(C)]
        struct TestExRec {
            code: u32,
            flags: u32,
            next: usize,
            addr: usize,
            num_params: u32,
            _pad: u32,
            info: [usize; 2],
        }
        #[repr(C)]
        struct TestExPtrs {
            rec: *const TestExRec,
            ctx: *const c_void,
        }

        unsafe {
            assert_eq!(
                InternalServerExceptionFilter(null()),
                EXCEPTION_CONTINUE_SEARCH
            );
            assert_eq!(
                InternalCallAsProxyExceptionFilter(null()),
                EXCEPTION_CONTINUE_SEARCH
            );
            assert_eq!(
                InternalAppInvokeExceptionFilter(null(), null_mut(), null(), 0),
                EXCEPTION_CONTINUE_SEARCH
            );
            let mut hr: HRESULT = 0x1111_2222;
            assert_eq!(
                InternalCallFrameExceptionFilter(null(), &mut hr),
                EXCEPTION_CONTINUE_SEARCH
            );
            assert_eq!(hr, 0x1111_2222);

            // Fatal exception -> EXCEPTION_CONTINUE_SEARCH on all 4 filters.
            let fatal_rec = TestExRec {
                code: 0xC000_0005, // STATUS_ACCESS_VIOLATION
                flags: 0,
                next: 0,
                addr: 0,
                num_params: 0,
                _pad: 0,
                info: [0, 0],
            };
            let fatal_ep = TestExPtrs {
                rec: &fatal_rec,
                ctx: null(),
            };
            assert_eq!(
                InternalServerExceptionFilter((&fatal_ep as *const TestExPtrs).cast()),
                0
            );
            assert_eq!(
                InternalCallAsProxyExceptionFilter((&fatal_ep as *const TestExPtrs).cast()),
                0
            );
            assert_eq!(
                InternalAppInvokeExceptionFilter(
                    (&fatal_ep as *const TestExPtrs).cast(),
                    null_mut(),
                    &IID_IUnknown,
                    3,
                ),
                0
            );
            hr = 0x3333_4444;
            assert_eq!(
                InternalCallFrameExceptionFilter((&fatal_ep as *const TestExPtrs).cast(), &mut hr),
                0
            );
            assert_eq!(hr, 0x3333_4444);

            // Non-fatal exception -> EXCEPTION_EXECUTE_HANDLER and *phr populated.
            let nonfatal_rec = TestExRec {
                code: 0xE06D_7363, // MSVC C++ exception
                flags: 0,
                next: 0,
                addr: 0,
                num_params: 0,
                _pad: 0,
                info: [0, 0],
            };
            let nonfatal_ep = TestExPtrs {
                rec: &nonfatal_rec,
                ctx: null(),
            };
            assert_eq!(
                InternalServerExceptionFilter((&nonfatal_ep as *const TestExPtrs).cast()),
                1
            );
            assert_eq!(
                InternalCallAsProxyExceptionFilter((&nonfatal_ep as *const TestExPtrs).cast()),
                1
            );
            assert_eq!(
                InternalAppInvokeExceptionFilter(
                    (&nonfatal_ep as *const TestExPtrs).cast(),
                    null_mut(),
                    &IID_IUnknown,
                    4,
                ),
                1
            );
            let mut unaligned_hr = [0xCCu8; 6];
            assert_eq!(
                InternalCallFrameExceptionFilter(
                    (&nonfatal_ep as *const TestExPtrs).cast(),
                    unaligned_hr.as_mut_ptr().add(1).cast(),
                ),
                1
            );
            assert_eq!((unaligned_hr[0], unaligned_hr[5]), (0xCC, 0xCC));
            assert_eq!(
                unaligned_hr
                    .as_ptr()
                    .add(1)
                    .cast::<HRESULT>()
                    .read_unaligned(),
                0xE06D_7363u32 as HRESULT
            );

            // E_FAIL with NumberParameters == 1 extracts ExceptionInformation[0].
            let efail_rec = TestExRec {
                code: EXCEPTION_E_FAIL,
                flags: 0,
                next: 0,
                addr: 0,
                num_params: 1,
                _pad: 0,
                info: [E_INVALIDARG as u32 as usize, 0],
            };
            let efail_ep = TestExPtrs {
                rec: &efail_rec,
                ctx: null(),
            };
            hr = 0;
            assert_eq!(
                InternalCallFrameExceptionFilter((&efail_ep as *const TestExPtrs).cast(), &mut hr),
                1
            );
            assert_eq!(hr, E_INVALIDARG);

            // 0xCBADF00D returns EXCEPTION_CONTINUE_SEARCH without modifying *phr.
            let dead_rec = TestExRec {
                code: EXCEPTION_EVENT_SYSTEM_CBADF00D,
                flags: 0,
                next: 0,
                addr: 0,
                num_params: 0,
                _pad: 0,
                info: [0, 0],
            };
            let dead_ep = TestExPtrs {
                rec: &dead_rec,
                ctx: null(),
            };
            hr = 0x5555_6666;
            assert_eq!(
                InternalCallFrameExceptionFilter((&dead_ep as *const TestExPtrs).cast(), &mut hr),
                0
            );
            assert_eq!(hr, 0x5555_6666);
        }
    }

    #[test]
    fn internal_can_make_out_call_honors_input_sync_send_state() {
        unsafe {
            assert_eq!(InternalCanMakeOutCall(CALLCAT_SYNCHRONOUS), S_OK);
            assert_eq!(InternalCanMakeOutCall(3), S_OK);
        }
        assert_eq!(
            can_make_out_call_with_ismex(CALLCAT_SYNCHRONOUS, ISMEX_SEND),
            RPC_E_CANTCALLOUT_ININPUTSYNCCALL
        );
        assert_eq!(
            can_make_out_call_with_ismex(CALLCAT_SYNCHRONOUS, ISMEX_SEND | ISMEX_REPLIED),
            S_OK
        );
        assert_eq!(can_make_out_call_with_ismex(3, ISMEX_SEND), S_OK);
        assert_eq!(can_make_out_call_with_ismex(2, ISMEX_SEND), S_OK);
    }
}
