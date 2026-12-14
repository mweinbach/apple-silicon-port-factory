//! Verified ordinal-only `windows.storage.dll` association-element exports
//! replacing the Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `#764` (`AssocCreateElement`, Wine 12 `windows.storage.spec` line 33:
//!   `764 stub @`; retail Windows 11 24H2 x64 `windows.storage.dll`
//!   `10.0.26100.863`, SHA-256
//!   `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, RVA `0x839d0..0x84190`; matching public
//!   `Windows.Storage.pdb` SHA-256
//!   `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`,
//!   public symbol `AssocCreateElement`).
//! - `#765` (`AssocElemCreateForKey`, Wine 12 `windows.storage.spec` line 34:
//!   `765 stub @`; retail Windows 11 24H2 x64 `windows.storage.dll`
//!   `10.0.26100.863` RVA `0x1a4710..0x1a47f5`; public symbol
//!   `AssocElemCreateForKey`).
//!
//! # Historical ordinal stability & conflict check (verified offline against retail x64 DLL + PDB pairs)
//! - `10.0.10240.17976` (Win10 1507): `#764` = `AssocCreateElement` (`0x178f70`), `#765` absent.
//! - `10.0.19041.329` (Win10 2004/22H2): `#764` = `AssocCreateElement` (`0x136b60`), `#765` absent.
//! - `10.0.22621.317` (Win11 22H2): `#764` = `AssocCreateElement` (`0x84ec0`),
//!   `#765` = `AssocElemCreateForKey` (`0x81e60`).
//! - `10.0.26100.863` (Win11 24H2): `#764` = `AssocCreateElement` (`0x839d0`),
//!   `#765` = `AssocElemCreateForKey` (`0x1a4710`).
//! - Neither ordinal has ever been assigned to a different function in
//!   `windows.storage.dll`. Note ordinal conflict guard: `shell32.dll` `#764`
//!   is also `AssocCreateElement`, whereas `shell32.dll` `#765` is
//!   `SHCreateAssocHandler` (unrelated; must never alias `windows.storage.dll` `#765`).
//!
//! # Verified retail Win64 ABI and COM surfaces
//! - `#764`: `HRESULT WINAPI AssocCreateElement(REFCLSID clsid, REFIID riid, void **ppv)`
//!   - Dispatches the 19 retail `CLSID_Assoc*Element` classes verified at
//!     `0x1800839f5..0x180083c5a`; rejects unknown CLSIDs with
//!     `CLASS_E_CLASSNOTAVAILABLE` (`0x80040111`).
//!   - Exposes exact retail `QITAB` (`0x180647270`):
//!     - `IObjectWithQuerySource` (`b3dcb623-4280-4eb1-84b3-8d07e84f299a`, primary / `IUnknown`)
//!     - `IAssociationElement` (`d8f6ad5b-b44f-4bcc-88fd-eb3473db7502`)
//!     - `IPersistString2` (`3c44ba76-de0e-4049-b6e4-6b31a5262707`) & `IPersist` (`0000010c-0000-0000-c000-000000000046`)
//!     - `IInitializeAssociations` (`1bee549b-0bf4-4c81-88b3-ad5bf3ab0ac4`)
//!     - Plus `ISyncRootStorageProviderData` (`f2de7931-44dd-46d7-8245-0cb9de200034`, `0x18064dff0`)
//!       exclusively on `CLSID_AssocSyncRootShellElement`.
//! - `#765`: `HRESULT WINAPI AssocElemCreateForKey(REFCLSID clsid, HKEY hkey, REFIID riid, void **ppv)`
//!   - Creates the element via `AssocCreateElement(clsid, IID_IObjectWithQuerySource, ...)`,
//!     creates an `IQuerySource` (`7bc28ac2-0d9c-4941-bb9a-72becb184fac`) via
//!     `QuerySourceCreateFromKeyEx(hkey, NULL, FALSE, 0, ...)`, binds it with
//!     `IObjectWithQuerySource::SetSource`, and queries `riid`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32 as reg;
use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, write_null_out, Guid, IID_IUnknown};
use crate::kernel32::file::GetFileAttributesW;
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32::{accessible, checked_units, SHEvaluateSystemCommandTemplate};
use crate::misc::shlwapi::{
    AssocGetPerceivedType, QuerySourceCreateFromKeyEx, SHLoadIndirectString,
};
use crate::strings::to_wide_z;
use crate::types::{
    err, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, LPCWSTR, LPVOID, LPWSTR, S_FALSE, S_OK,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Verified retail CLSIDs (windows.storage.dll 10.0.26100.863 0x1806d3e88..0x1806d3fb8)
// ---------------------------------------------------------------------------

const CLSID_ASSOC_SHELL_ELEMENT: Guid = guid("c461837f-ea59-494a-b7c6-cd040e37185e");
const CLSID_ASSOC_PROGID_ELEMENT: Guid = guid("9016d0dd-7c41-46cc-a664-bf22f7cb186a");
const CLSID_ASSOC_PROGID_ELEMENT_IGNORE_UNKNOWN: Guid =
    guid("503167c9-0060-471d-9dea-c1e3306ec347");
const CLSID_ASSOC_FIXED_PROGID_ELEMENT: Guid = guid("e88c538a-c610-46d5-aa52-d76bf6adb1fc");
const CLSID_ASSOC_PROTOCOL_ELEMENT: Guid = guid("5e9b1783-9d2d-449c-a5b2-123d05228c46");
const CLSID_ASSOC_PROTOCOL_ELEMENT_IGNORE_UNKNOWN: Guid =
    guid("a94f0ef7-639b-416b-b2b1-10aeee64a514");
const CLSID_ASSOC_CLSID_ELEMENT: Guid = guid("57aea081-5ee9-4c27-b218-c4b702964c54");
const CLSID_ASSOC_SYSTEM_ELEMENT: Guid = guid("a6c4baad-4af5-4191-8685-c2c8953a148c");
const CLSID_ASSOC_PERCEIVED_ELEMENT: Guid = guid("0dc5fb21-b93d-4e3d-bb2f-ce4e36a70601");
const CLSID_ASSOC_APPLICATION_ELEMENT: Guid = guid("0c2bf91b-8746-4fb1-b4d7-7c03f890b168");
const CLSID_ASSOC_FOLDER_ELEMENT: Guid = guid("7566df7a-42cc-475d-a025-1205ddf4911f");
const CLSID_ASSOC_STAR_ELEMENT: Guid = guid("0633b720-6926-404c-b6b3-923b1a501743");
const CLSID_ASSOC_CLIENT_ELEMENT: Guid = guid("3c81e7fa-1f3b-464a-a350-114a25beb2a2");
const CLSID_ASSOC_EXTENSION_ELEMENT: Guid = guid("039a5dea-159c-48b8-9dd3-56413a78fde2");
const CLSID_ASSOC_UNKNOWN_PROGID_ELEMENT: Guid = guid("e337427c-c96d-4183-9c00-b7b8671df7b5");
const CLSID_ASSOC_KIND_ELEMENT: Guid = guid("cdb9b0ec-fe14-4303-84a4-defdc04a0d6f");
const CLSID_ASSOC_LOCATION_ELEMENT: Guid = guid("f7dcd9cf-dd0b-4691-a7b3-67f017a4761e");
const CLSID_ASSOC_FIXED_PROGID_FOR_FILE_ELEMENT: Guid =
    guid("a4917c8e-34de-4728-a6e5-c2eb34ef2025");
const CLSID_ASSOC_SYNC_ROOT_SHELL_ELEMENT: Guid = guid("62896085-4e56-4eda-8127-e4a245aff6f7");

// ---------------------------------------------------------------------------
// Verified retail IIDs (QITABs 0x180647270, 0x18064f280, 0x18064dff0)
// ---------------------------------------------------------------------------

const IID_IASSOCIATION_ELEMENT: Guid = guid("d8f6ad5b-b44f-4bcc-88fd-eb3473db7502");
const IID_IOBJECT_WITH_QUERY_SOURCE: Guid = guid("b3dcb623-4280-4eb1-84b3-8d07e84f299a");
const IID_IPERSIST_STRING2: Guid = guid("3c44ba76-de0e-4049-b6e4-6b31a5262707");
const IID_IPERSIST: Guid = guid("0000010c-0000-0000-c000-000000000046");
const IID_IINITIALIZE_ASSOCIATIONS: Guid = guid("1bee549b-0bf4-4c81-88b3-ad5bf3ab0ac4");
const IID_ISYNC_ROOT_STORAGE_PROVIDER_DATA: Guid = guid("f2de7931-44dd-46d7-8245-0cb9de200034");
const IID_IQUERY_SOURCE: Guid = guid("7bc28ac2-0d9c-4941-bb9a-72becb184fac");
const IID_IOBJECT_WITH_REGISTRY_KEY: Guid = guid("d960050c-f4e1-4294-ac4b-598913605923");

// ---------------------------------------------------------------------------
// Verified retail ASSOCQUERY constants and bit masks
// ---------------------------------------------------------------------------

const AQ_DIRECT: u32 = 0x010F_0000;
const AQ_INDIRECT: u32 = 0x0117_0001;

const AQF_STRING_MASK: u32 = 0x0005_0000;
const AQF_DWORD_MASK: u32 = 0x000C_0000;
const AQF_GUID_MASK: u32 = 0x0044_0000;
const AQF_EXISTS_MASK: u32 = 0x0006_0000;
const AQF_DIRECT_BIT: u32 = 0x0004_0000;
const AQF_MUI_BIT: u32 = 0x0010_0000;
const AQF_VALUE_IS_EXTRA_BIT: u32 = 0x0080_0000;
const AQF_FORMAT_SUBKEY_BIT: u32 = 0x0100_0000;
const AQF_VERB_BIT: u32 = 0x0200_0000;
const AQF_EXT_FALLBACK_BIT: u32 = 0x8000_0000;

const AQNS_FRIENDLYTYPENAME: u32 = 0x0017_0000;
const AQNS_DEFAULTICON: u32 = 0x0007_0001;
const AQNS_PROGID: u32 = 0x0007_0004;
const AQNS_APPUSERMODELID: u32 = 0x0007_0005;

const AQE_ISUSERDEFAULT: u32 = 0x0002_0006;
const AQE_ISDEFAULT: u32 = 0x0002_0007;
const AQE_ISCUSTOM: u32 = 0x0002_0014;

const AQVS_COMMAND: u32 = 0x0207_0000;
const AQVS_DDEAPPLICATION: u32 = 0x0207_0003;
const AQVS_DDETOPIC: u32 = 0x0207_0004;
const AQVS_APPLICATION_PATH: u32 = 0x0201_0007;
const AQVS_APPLICATION_FRIENDLYNAME: u32 = 0x0217_0008;
const AQVS_VERB: u32 = 0x0207_000B;
const AQVS_ISOLATED_COMMAND: u32 = 0x0207_0012;
const AQVS_APPLICATION_COMPANY: u32 = 0x0217_0019;
const AQVS_HANDLER_MODULE: u32 = 0x0207_001A;
const AQVS_APPLICATION_ICON: u32 = 0x0207_001B;
const AQVS_PROTOCOL: u32 = 0x0201_001C;
const AQVS_ELEVATE: u32 = 0x0202_0011;
const AQVO_SHELLVERB_DELEGATE: u32 = 0x0220_000E;
const AQVO_APPLICATION_DELEGATE: u32 = 0x0220_000F;
const AQVO_PARENT: u32 = 0x0220_001D;

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HRESULT_NO_ASSOCIATION: HRESULT = 0x8007_0483u32 as i32;
const HRESULT_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32;

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WOW64_32KEY: u32 = 0x0200;
const REG_SZ: u32 = 1;
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;

const MAX_WIDE_INPUT: usize = 32_768;
const MAX_SUBKEY_CCH: usize = 0x104;
const MAX_FORMAT_CCH: usize = 0x80;
const MAX_VERB_CCH: usize = 0x40;
const MAX_INDIRECT_CCH: usize = 0x400;
const MAX_RECURSION_DEPTH: u32 = 16;

const SLOT_STRIDE: usize = size_of::<usize>();
const ELEM_SLOT_OWQS: usize = 0;
const ELEM_SLOT_ASSOC: usize = 1;
const ELEM_SLOT_PERSIST: usize = 2;
const ELEM_SLOT_INIT: usize = 3;
const ELEM_SLOT_SYNC_ROOT: usize = 4;

const VERB_SLOT_OWQS: usize = 0;
const VERB_SLOT_ASSOC: usize = 1;

thread_local! {
    static CALL_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct RecursionGuard;

impl RecursionGuard {
    fn enter() -> Result<Self, HRESULT> {
        CALL_DEPTH.with(|depth| {
            let cur = depth.get();
            if cur >= MAX_RECURSION_DEPTH {
                return Err(E_FAIL);
            }
            depth.set(cur + 1);
            Ok(Self)
        })
    }
}

impl Drop for RecursionGuard {
    fn drop(&mut self) {
        CALL_DEPTH.with(|depth| {
            let cur = depth.get();
            depth.set(cur.saturating_sub(1));
        });
    }
}

/// Verified `QUERYKEYVAL` table layout (`0x180245450..0x18024552f`).
#[derive(Clone, Copy)]
struct QueryKeyVal {
    aq: u32,
    subkey: Option<&'static str>,
    value: Option<&'static str>,
}

/// Retail `CAssocShellElement::_GetQueryKeyVal` (`0x180649450`, 10 entries).
const QKV_SHELL: &[QueryKeyVal] = &[
    QueryKeyVal {
        aq: 0x0017_0000,
        subkey: None,
        value: Some("FriendlyTypeName"),
    },
    QueryKeyVal {
        aq: 0x0007_0001,
        subkey: Some("DefaultIcon"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0047_0003,
        subkey: Some("Clsid"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0007_0004,
        subkey: Some("Progid"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x8147_0002,
        subkey: Some("ShellEx\\%s"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0007_0005,
        subkey: None,
        value: Some("AppUserModelID"),
    },
    QueryKeyVal {
        aq: 0x0407_0016,
        subkey: None,
        value: Some("AppUserModelID"),
    },
    QueryKeyVal {
        aq: 0x0217_0008,
        subkey: Some("Application"),
        value: Some("ApplicationName"),
    },
    QueryKeyVal {
        aq: 0x0217_0019,
        subkey: Some("Application"),
        value: Some("ApplicationCompany"),
    },
    QueryKeyVal {
        aq: 0x0207_001B,
        subkey: Some("Application"),
        value: Some("ApplicationIcon"),
    },
];

/// Retail `CAssocShellVerbElement::_GetQueryKeyVal` (`0x18064e7e0`, 19 entries).
const QKV_VERB: &[QueryKeyVal] = &[
    QueryKeyVal {
        aq: 0x0207_0000,
        subkey: Some("command"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0207_0012,
        subkey: Some("command"),
        value: Some("IsolatedCommand"),
    },
    QueryKeyVal {
        aq: 0x0207_0001,
        subkey: Some("ddeexec"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0207_0002,
        subkey: Some("ddeexec\\ifexec"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0207_0003,
        subkey: Some("ddeexec\\application"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0207_0004,
        subkey: Some("ddeexec\\topic"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0206_0005,
        subkey: Some("ddeexec"),
        value: Some("NoActivateHandler"),
    },
    QueryKeyVal {
        aq: 0x0206_0006,
        subkey: Some("command"),
        value: Some("command"),
    },
    QueryKeyVal {
        aq: 0x0217_0008,
        subkey: None,
        value: Some("FriendlyAppName"),
    },
    QueryKeyVal {
        aq: 0x0207_0009,
        subkey: Some("ddeexec"),
        value: Some("WindowClassName"),
    },
    QueryKeyVal {
        aq: 0x0207_000A,
        subkey: Some("ddeexec"),
        value: Some("WindowName"),
    },
    QueryKeyVal {
        aq: 0x0202_0011,
        subkey: None,
        value: Some("Elevate"),
    },
    QueryKeyVal {
        aq: 0x0247_000C,
        subkey: Some("DropTarget"),
        value: Some("Clsid"),
    },
    QueryKeyVal {
        aq: 0x0247_000D,
        subkey: Some("command"),
        value: Some("DelegateExecute"),
    },
    QueryKeyVal {
        aq: 0x0207_0013,
        subkey: None,
        value: Some("icon"),
    },
    QueryKeyVal {
        aq: 0x008F_0015,
        subkey: Some("command"),
        value: None,
    },
    QueryKeyVal {
        aq: 0x0247_0017,
        subkey: None,
        value: Some("ExplorerCommandHandler"),
    },
    QueryKeyVal {
        aq: 0x0247_0018,
        subkey: None,
        value: Some("CommandStateHandler"),
    },
    QueryKeyVal {
        aq: 0x0006_001E,
        subkey: None,
        value: Some("SkipCloudDownload"),
    },
];

/// Retail `CAssocPerceivedElement::_GetQueryKeyVal` when softcoded (`0x1806503a8`, 2 entries).
const QKV_PERCEIVED_META: &[QueryKeyVal] = &[
    QueryKeyVal {
        aq: 0x0017_0000,
        subkey: None,
        value: Some("FriendlyTypeName"),
    },
    QueryKeyVal {
        aq: 0x0007_0001,
        subkey: Some("DefaultIcon"),
        value: None,
    },
];

/// Retail `CAssocApplicationElement::_GetQueryKeyVal` (`0x180651de8`, 1 entry).
const QKV_APP: &[QueryKeyVal] = &[QueryKeyVal {
    aq: 0x0217_0008,
    subkey: None,
    value: Some("FriendlyAppName"),
}];

// ---------------------------------------------------------------------------
// Checked pointer, string, memory, and COM callback helpers
// ---------------------------------------------------------------------------

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
const fn map_not_found_to_no_assoc(hr: HRESULT) -> HRESULT {
    if hr == HRESULT_FILE_NOT_FOUND {
        HRESULT_NO_ASSOCIATION
    } else {
        hr
    }
}

#[inline]
fn overlaps_private_com(addr: usize, len: usize) -> bool {
    ELEMENTS.overlaps_any(addr, len) || VERBS.overlaps_any(addr, len)
}

#[inline]
fn valid_out<T>(out: *mut T) -> bool {
    !out.is_null()
        && accessible(out, 1, true)
        && !overlaps_private_com(out as usize, size_of::<T>())
}

unsafe fn read_guid_checked(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn read_wide_opt_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let units = checked_units::<u16>(ptr, max_units).map_err(|code| match code {
        err::ERROR_NOACCESS => E_POINTER,
        err::ERROR_INVALID_PARAMETER => E_INVALIDARG,
        other => hresult_from_win32(other),
    })?;
    if units.len() == max_units {
        return Err(E_INVALIDARG);
    }
    let text = String::from_utf16(&units).map_err(|_| E_INVALIDARG)?;
    Ok(Some(text))
}

unsafe fn alloc_cotask_wide(text: &str) -> Result<LPWSTR, HRESULT> {
    let units = to_wide_z(text);
    let bytes = units.len().checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let dst = CoTaskMemAlloc(bytes).cast::<u16>();
    if dst.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
    Ok(dst)
}

unsafe fn release_raw_checked(raw: *mut c_void) {
    if !raw.is_null() {
        if let Ok(release) = checked_com_method(raw, 2) {
            let _ = crate::call_guest8(release, raw as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe fn commit_out_wstr(out: *mut LPWSTR, val: LPWSTR) -> HRESULT {
    if !valid_out(out) {
        CoTaskMemFree(val.cast());
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn commit_out_cotask_ptr(out: *mut LPVOID, val: LPVOID) -> HRESULT {
    if !valid_out(out) {
        CoTaskMemFree(val);
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn commit_out_com(out: *mut LPVOID, val: LPVOID, ok_hr: HRESULT) -> HRESULT {
    if !valid_out(out) {
        release_raw_checked(val);
        return E_POINTER;
    }
    out.write_unaligned(val);
    ok_hr
}

unsafe fn commit_out_val<T>(out: *mut T, val: T) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    out.write_unaligned(val);
    S_OK
}

unsafe fn write_cotask_wide_out(out: *mut LPWSTR, text: &str) -> HRESULT {
    let ptr = match alloc_cotask_wide(text) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    commit_out_wstr(out, ptr)
}

/// Owned guest/host COM pointer whose `Release` slot is validated both on
/// adoption/retain and again immediately before calling `Release`.
/// Shared via `Arc<CheckedComPtr>` so cloning out of a mutex never invokes
/// COM `AddRef`/`Release` while holding locks.
struct CheckedComPtr(*mut c_void);

unsafe impl Send for CheckedComPtr {}
unsafe impl Sync for CheckedComPtr {}

impl CheckedComPtr {
    unsafe fn adopt(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_NOINTERFACE);
        }
        checked_com_method(raw, 2)?;
        Ok(Self(raw))
    }

    unsafe fn adopt_external(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_NOINTERFACE);
        }
        if overlaps_private_com(raw as usize, 1) {
            return Err(E_INVALIDARG);
        }
        checked_com_method(raw, 2)?;
        Ok(Self(raw))
    }

    unsafe fn retain_external(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() || overlaps_private_com(raw as usize, 1) {
            return Err(E_INVALIDARG);
        }
        let add_ref = checked_com_method(raw, 1)?;
        checked_com_method(raw, 2)?;
        let _ = crate::call_guest8(add_ref, raw as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(raw))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let raw = self.0;
            self.0 = null_mut();
            unsafe {
                release_raw_checked(raw);
            }
        }
    }
}

/// Re-validates a COM vtable slot immediately before dispatch and invokes the
/// validated target directly so mid-session guest vtable tampering cannot
/// race or jump into non-executable memory.
unsafe fn invoke_checked_slot(
    obj: *mut c_void,
    slot: usize,
    args: &[u64],
) -> Result<HRESULT, HRESULT> {
    let target = checked_com_method(obj, slot)?;
    let mut a = [0u64; 7];
    if args.len() > a.len() {
        return Err(E_INVALIDARG);
    }
    a[..args.len()].copy_from_slice(args);
    Ok(
        crate::call_guest8(target, obj as u64, a[0], a[1], a[2], a[3], a[4], a[5], a[6]) as u32
            as HRESULT,
    )
}

/// Re-validates an output pointer written by a guest callback.
unsafe fn read_owned_wide_checked(ptr: LPWSTR) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let units = checked_units::<u16>(ptr, MAX_WIDE_INPUT).map_err(|code| match code {
        err::ERROR_NOACCESS => E_POINTER,
        err::ERROR_INVALID_PARAMETER => E_INVALIDARG,
        other => hresult_from_win32(other),
    })?;
    if units.len() == MAX_WIDE_INPUT {
        return Err(E_INVALIDARG);
    }
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

unsafe fn query_source_from_key_ro(
    root: HANDLE,
    subkey: Option<&str>,
) -> Result<CheckedComPtr, HRESULT> {
    let sub_w = subkey.map(to_wide_z);
    let sub_ptr = sub_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut raw: LPVOID = null_mut();
    let mut hr = QuerySourceCreateFromKeyEx(root, sub_ptr, FALSE, 0, &IID_IQUERY_SOURCE, &mut raw);
    if hr < 0 {
        raw = null_mut();
        hr = QuerySourceCreateFromKeyEx(
            root,
            sub_ptr,
            FALSE,
            KEY_READ | KEY_WOW64_32KEY,
            &IID_IQUERY_SOURCE,
            &mut raw,
        );
    }
    if hr < 0 {
        return Err(hr);
    }
    CheckedComPtr::adopt_external(raw)
}

/// Opens a subsource read-only. If `src` exposes `IObjectWithRegistryKey`,
/// opens the subkey read-only via `QuerySourceCreateFromKeyEx(..., FALSE, ...)`
/// so missing subkeys are never created in the guest registry; otherwise
/// delegates to `IQuerySource::OpenSource` (slot 10) for custom guest sources.
unsafe fn open_subsource_ro(src: &CheckedComPtr, subkey: &str) -> Result<CheckedComPtr, HRESULT> {
    let mut reg_iface: LPVOID = null_mut();
    let qi_hr = invoke_checked_slot(
        src.as_ptr(),
        0,
        &[
            &IID_IOBJECT_WITH_REGISTRY_KEY as *const Guid as u64,
            &mut reg_iface as *mut LPVOID as u64,
        ],
    );
    if let Ok(hr) = qi_hr {
        if hr >= 0 && !reg_iface.is_null() {
            let owned_reg = CheckedComPtr::adopt_external(reg_iface)?;
            let mut hkey: HANDLE = null_mut();
            let get_hr = invoke_checked_slot(
                owned_reg.as_ptr(),
                4, // IObjectWithRegistryKey::GetKey(REGSAM, HKEY*)
                &[KEY_READ as u64, &mut hkey as *mut HANDLE as u64],
            )?;
            if get_hr >= 0 && !hkey.is_null() {
                let opened = query_source_from_key_ro(hkey, Some(subkey));
                let _ = reg::RegCloseKey(hkey);
                return opened;
            }
        }
    }

    let sub_w = to_wide_z(subkey);
    let mut out: LPVOID = null_mut();
    let open_hr = invoke_checked_slot(
        src.as_ptr(),
        10, // IQuerySource::OpenSource(LPCWSTR, IQuerySource**)
        &[sub_w.as_ptr() as u64, &mut out as *mut LPVOID as u64],
    )?;
    if open_hr < 0 {
        return Err(open_hr);
    }
    CheckedComPtr::adopt_external(out)
}

unsafe fn qs_query_string(
    src: &CheckedComPtr,
    subkey: Option<&str>,
    value: Option<&str>,
) -> Result<LPWSTR, HRESULT> {
    let sub_w = subkey.map(to_wide_z);
    let val_w = value.map(to_wide_z);
    let sub_ptr = sub_w.as_ref().map_or(null(), |v| v.as_ptr());
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut out: LPWSTR = null_mut();
    let hr = invoke_checked_slot(
        src.as_ptr(),
        4, // IQuerySource::QueryValueString
        &[
            sub_ptr as u64,
            val_ptr as u64,
            &mut out as *mut LPWSTR as u64,
        ],
    )?;
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(HRESULT_FILE_NOT_FOUND);
    }
    // Validate callback output is readable UTF-16 before propagating.
    if let Err(vhr) = read_owned_wide_checked(out) {
        if vhr != E_POINTER {
            CoTaskMemFree(out.cast());
        }
        return Err(vhr);
    }
    Ok(out)
}

unsafe fn qs_query_mui_string(
    src: &CheckedComPtr,
    aq: u32,
    subkey: Option<&str>,
    value: Option<&str>,
) -> Result<LPWSTR, HRESULT> {
    let raw = qs_query_string(src, subkey, value)?;
    if (aq & AQF_MUI_BIT) == 0 {
        return Ok(raw);
    }
    let mut expanded = vec![0u16; MAX_INDIRECT_CCH];
    let hr = SHLoadIndirectString(
        raw,
        expanded.as_mut_ptr(),
        MAX_INDIRECT_CCH as u32,
        null_mut(),
    );
    if hr < 0 {
        // Retail QueryValueMuiString leaves the raw value on SHLoadIndirectString
        // failure and returns the failure HRESULT; free our temporary to avoid leaks.
        CoTaskMemFree(raw.cast());
        return Err(hr);
    }
    CoTaskMemFree(raw.cast());
    let len = expanded
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(expanded.len());
    let text = String::from_utf16(&expanded[..len]).map_err(|_| E_FAIL)?;
    alloc_cotask_wide(&text)
}

unsafe fn qs_query_dword(
    src: &CheckedComPtr,
    subkey: Option<&str>,
    value: Option<&str>,
) -> Result<u32, HRESULT> {
    let sub_w = subkey.map(to_wide_z);
    let val_w = value.map(to_wide_z);
    let sub_ptr = sub_w.as_ref().map_or(null(), |v| v.as_ptr());
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut out = 0u32;
    let hr = invoke_checked_slot(
        src.as_ptr(),
        5, // IQuerySource::QueryValueDword
        &[sub_ptr as u64, val_ptr as u64, &mut out as *mut u32 as u64],
    )?;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(out)
    }
}

unsafe fn qs_query_guid(
    src: &CheckedComPtr,
    subkey: Option<&str>,
    value: Option<&str>,
) -> Result<Guid, HRESULT> {
    let sub_w = subkey.map(to_wide_z);
    let val_w = value.map(to_wide_z);
    let sub_ptr = sub_w.as_ref().map_or(null(), |v| v.as_ptr());
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut out = Guid::ZERO;
    let hr = invoke_checked_slot(
        src.as_ptr(),
        6, // IQuerySource::QueryValueGuid
        &[sub_ptr as u64, val_ptr as u64, &mut out as *mut Guid as u64],
    )?;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(out)
    }
}

unsafe fn qs_query_exists(
    src: &CheckedComPtr,
    subkey: Option<&str>,
    value: Option<&str>,
) -> HRESULT {
    let sub_w = subkey.map(to_wide_z);
    let val_w = value.map(to_wide_z);
    let sub_ptr = sub_w.as_ref().map_or(null(), |v| v.as_ptr());
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    match invoke_checked_slot(
        src.as_ptr(),
        7, // IQuerySource::QueryValueExists
        &[sub_ptr as u64, val_ptr as u64],
    ) {
        Ok(hr) => hr,
        Err(hr) => hr,
    }
}

unsafe fn qs_query_direct(
    src: &CheckedComPtr,
    subkey: Option<&str>,
    value: Option<&str>,
) -> Result<LPVOID, HRESULT> {
    let sub_w = subkey.map(to_wide_z);
    let val_w = value.map(to_wide_z);
    let sub_ptr = sub_w.as_ref().map_or(null(), |v| v.as_ptr());
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut out: LPVOID = null_mut();
    let hr = invoke_checked_slot(
        src.as_ptr(),
        8, // IQuerySource::QueryValueDirect
        &[
            sub_ptr as u64,
            val_ptr as u64,
            &mut out as *mut LPVOID as u64,
        ],
    )?;
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() || !accessible(out.cast::<u8>(), 8, false) {
        return Err(E_POINTER);
    }
    let cl_size = out.cast::<u32>().add(1).read_unaligned() as usize;
    let total = match 8usize.checked_add(cl_size) {
        Some(n) => n,
        None => {
            CoTaskMemFree(out);
            return Err(E_POINTER);
        }
    };
    if !accessible(out.cast::<u8>(), total, false) {
        CoTaskMemFree(out);
        return Err(E_POINTER);
    }
    Ok(out)
}

unsafe fn reg_read_sz(root: HANDLE, subkey: &str, value: Option<&str>) -> Option<String> {
    let mut key: HANDLE = null_mut();
    let sub_w = to_wide_z(subkey);
    let mut status = reg::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut key);
    if status != 0 {
        status = reg::RegOpenKeyExW(
            root,
            sub_w.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_32KEY,
            &mut key,
        );
    }
    if status != 0 || key.is_null() {
        return None;
    }
    let val_w = value.map(to_wide_z);
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut ty = 0u32;
    let mut cb = 0u32;
    let st1 = reg::RegQueryValueExW(key, val_ptr, null_mut(), &mut ty, null_mut(), &mut cb);
    if st1 != 0 || (ty != REG_SZ && ty != 2) || cb < 2 || (cb as usize) > MAX_WIDE_INPUT * 2 {
        let _ = reg::RegCloseKey(key);
        return None;
    }
    let mut buf = vec![0u8; cb as usize];
    let st2 = reg::RegQueryValueExW(key, val_ptr, null_mut(), &mut ty, buf.as_mut_ptr(), &mut cb);
    let _ = reg::RegCloseKey(key);
    if st2 != 0 {
        return None;
    }
    buf.truncate(cb as usize);
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    if units.is_empty() {
        return None;
    }
    String::from_utf16(&units).ok()
}

unsafe fn reg_has_subkey(root: HANDLE, subkey: &str) -> bool {
    let mut key: HANDLE = null_mut();
    let sub_w = to_wide_z(subkey);
    if reg::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut key) == 0 && !key.is_null() {
        let _ = reg::RegCloseKey(key);
        return true;
    }
    false
}

fn is_docobject_or_browse_in_place(extra: Option<&str>) -> bool {
    extra.is_some_and(|s| {
        s.eq_ignore_ascii_case("DocObject") || s.eq_ignore_ascii_case("BrowseInPlace")
    })
}

fn is_exe_ext(key: &str) -> bool {
    let ext = match key.rfind('.') {
        Some(idx) => &key[idx..],
        None => return false,
    };
    ext.eq_ignore_ascii_case(".exe")
        || ext.eq_ignore_ascii_case(".bat")
        || ext.eq_ignore_ascii_case(".cmd")
        || ext.eq_ignore_ascii_case(".com")
        || ext.eq_ignore_ascii_case(".pif")
}

fn path_file_name(path: &str) -> (&str, bool) {
    match path.rfind(['\\', '/']) {
        Some(idx) => (&path[idx + 1..], true),
        None => (path, false),
    }
}

fn make_applications_subkey(name: &str) -> String {
    let has_ext = name.rfind('.').is_some_and(|dot| dot + 1 < name.len());
    if has_ext {
        format!("Applications\\{name}")
    } else {
        format!("Applications\\{name}.exe")
    }
}

fn resolve_qkv(
    table: &[QueryKeyVal],
    aq: u32,
    extra: Option<&str>,
) -> Result<(Option<String>, Option<String>), HRESULT> {
    let Some(entry) = table.iter().find(|e| e.aq == aq) else {
        return Err(HRESULT_FILE_NOT_FOUND);
    };
    let subkey = if (aq & AQF_FORMAT_SUBKEY_BIT) != 0 {
        if let Some(fmt) = entry.subkey {
            let arg = extra.unwrap_or("");
            let formatted = fmt.replacen("%s", arg, 1);
            if formatted.encode_utf16().count() >= MAX_FORMAT_CCH {
                return Err(HRESULT_INSUFFICIENT_BUFFER);
            }
            Some(formatted)
        } else {
            None
        }
    } else {
        entry.subkey.map(str::to_owned)
    };
    let value = if (aq & AQF_FORMAT_SUBKEY_BIT) == 0 && (aq & AQF_VALUE_IS_EXTRA_BIT) != 0 {
        extra.map(str::to_owned)
    } else {
        entry.value.map(str::to_owned)
    };
    Ok((subkey, value))
}

// ---------------------------------------------------------------------------
// Element classification (all 19 retail CLSIDs verified at 0x1800839f5..0x180083c5a)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ElementKind {
    Shell,
    Progid { options: u32 },
    Clsid,
    SystemExt,
    Perceived,
    Application,
    Folder,
    Star,
    Client,
    Extension,
    UnknownProgid,
    Kind,
    Location,
    SyncRootShell,
}

impl ElementKind {
    fn from_clsid(clsid: Guid) -> Option<Self> {
        if clsid == CLSID_ASSOC_SHELL_ELEMENT {
            Some(Self::Shell)
        } else if clsid == CLSID_ASSOC_PROGID_ELEMENT {
            Some(Self::Progid { options: 0 })
        } else if clsid == CLSID_ASSOC_PROGID_ELEMENT_IGNORE_UNKNOWN {
            Some(Self::Progid { options: 1 })
        } else if clsid == CLSID_ASSOC_FIXED_PROGID_ELEMENT {
            Some(Self::Progid { options: 3 })
        } else if clsid == CLSID_ASSOC_PROTOCOL_ELEMENT {
            Some(Self::Progid { options: 4 })
        } else if clsid == CLSID_ASSOC_PROTOCOL_ELEMENT_IGNORE_UNKNOWN {
            Some(Self::Progid { options: 5 })
        } else if clsid == CLSID_ASSOC_FIXED_PROGID_FOR_FILE_ELEMENT {
            Some(Self::Progid { options: 0xB })
        } else if clsid == CLSID_ASSOC_CLSID_ELEMENT {
            Some(Self::Clsid)
        } else if clsid == CLSID_ASSOC_SYSTEM_ELEMENT {
            Some(Self::SystemExt)
        } else if clsid == CLSID_ASSOC_PERCEIVED_ELEMENT {
            Some(Self::Perceived)
        } else if clsid == CLSID_ASSOC_APPLICATION_ELEMENT {
            Some(Self::Application)
        } else if clsid == CLSID_ASSOC_FOLDER_ELEMENT {
            Some(Self::Folder)
        } else if clsid == CLSID_ASSOC_STAR_ELEMENT {
            Some(Self::Star)
        } else if clsid == CLSID_ASSOC_CLIENT_ELEMENT {
            Some(Self::Client)
        } else if clsid == CLSID_ASSOC_EXTENSION_ELEMENT {
            Some(Self::Extension)
        } else if clsid == CLSID_ASSOC_UNKNOWN_PROGID_ELEMENT {
            Some(Self::UnknownProgid)
        } else if clsid == CLSID_ASSOC_KIND_ELEMENT {
            Some(Self::Kind)
        } else if clsid == CLSID_ASSOC_LOCATION_ELEMENT {
            Some(Self::Location)
        } else if clsid == CLSID_ASSOC_SYNC_ROOT_SHELL_ELEMENT {
            Some(Self::SyncRootShell)
        } else {
            None
        }
    }

    /// Exact retail `IPersist::GetClassID` result verified in `windows.storage.dll`
    /// (`0x3277f0`, `0x32ecc0`, `0x339c40`, `0x348e80`, `0x348ea0`, `0x57dee0..0x57dfe0`).
    fn class_id(self) -> Guid {
        match self {
            Self::Shell => CLSID_ASSOC_SHELL_ELEMENT,
            Self::Progid { .. } => CLSID_ASSOC_PROGID_ELEMENT,
            Self::Clsid => CLSID_ASSOC_CLSID_ELEMENT,
            Self::SystemExt => CLSID_ASSOC_SYSTEM_ELEMENT,
            Self::Perceived => CLSID_ASSOC_PERCEIVED_ELEMENT,
            Self::Application => CLSID_ASSOC_APPLICATION_ELEMENT,
            Self::Folder => CLSID_ASSOC_FOLDER_ELEMENT,
            Self::Star => CLSID_ASSOC_STAR_ELEMENT,
            Self::Client => CLSID_ASSOC_CLIENT_ELEMENT,
            Self::Extension => CLSID_ASSOC_EXTENSION_ELEMENT,
            Self::UnknownProgid => CLSID_ASSOC_UNKNOWN_PROGID_ELEMENT,
            Self::Kind => CLSID_ASSOC_KIND_ELEMENT,
            Self::Location => CLSID_ASSOC_LOCATION_ELEMENT,
            Self::SyncRootShell => CLSID_ASSOC_SYNC_ROOT_SHELL_ELEMENT,
        }
    }

    fn is_progid_like(self) -> bool {
        matches!(
            self,
            Self::Progid { .. } | Self::UnknownProgid | Self::Extension
        )
    }

    fn use_enum_for_default_verb(self) -> bool {
        matches!(
            self,
            Self::Progid { .. }
                | Self::UnknownProgid
                | Self::Extension
                | Self::Application
                | Self::Folder
        )
    }
}

// ---------------------------------------------------------------------------
// Primary COM object: CAssocShellElement family
// ---------------------------------------------------------------------------

struct ElementState {
    source: Option<Arc<CheckedComPtr>>,
    ext_source: Option<Arc<CheckedComPtr>>,
    key: Option<String>,
    progid: Option<String>,
    flags: u32,
    perceived_meta: bool,
    is_user_default: bool,
    is_machine_default: bool,
    is_custom_progid: bool,
    sync_root_data: u64,
}

impl ElementState {
    fn new() -> Self {
        Self {
            source: None,
            ext_source: None,
            key: None,
            progid: None,
            flags: 0,
            perceived_meta: false,
            is_user_default: false,
            is_machine_default: false,
            is_custom_progid: false,
            sync_root_data: 0,
        }
    }
}

struct ElementObj {
    kind: ElementKind,
    state: Mutex<ElementState>,
}

/// Bounded private COM table for `CAssocShellElement` family (5 adjacent vtable slots:
/// `IObjectWithQuerySource`, `IAssociationElement`, `IPersistString2`/`IPersist`,
/// `IInitializeAssociations`, and SyncRoot-only `ISyncRootStorageProviderData`).
static ELEMENTS: LazyLock<PrivateComTable<ElementObj, 5>> =
    LazyLock::new(|| PrivateComTable::new(4096));

#[inline]
unsafe fn pin_element_at(this: LPVOID, slot: usize) -> Option<(LPVOID, Arc<ElementObj>)> {
    let base = (this as usize).checked_sub(slot * SLOT_STRIDE)? as LPVOID;
    let obj = ELEMENTS.pin(base)?;
    if slot == ELEM_SLOT_SYNC_ROOT && obj.kind != ElementKind::SyncRootShell {
        return None;
    }
    Some((base, obj))
}

struct OwnedElement {
    raw: LPVOID,
    obj: Arc<ElementObj>,
}

unsafe impl Send for OwnedElement {}
unsafe impl Sync for OwnedElement {}

impl OwnedElement {
    unsafe fn try_retain(base: LPVOID) -> Option<Self> {
        let obj = ELEMENTS.pin(base)?;
        if ELEMENTS.add_ref(base) == 0 {
            return None;
        }
        Some(Self { raw: base, obj })
    }
}

impl Drop for OwnedElement {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            let raw = self.raw;
            self.raw = null_mut();
            unsafe {
                let (_, dropped) = ELEMENTS.release(raw);
                drop(dropped);
            }
        }
    }
}

fn elem_clone_source(elem: &ElementObj) -> Option<Arc<CheckedComPtr>> {
    elem.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone()
}

fn elem_clone_ext_source(elem: &ElementObj) -> Option<Arc<CheckedComPtr>> {
    elem.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ext_source
        .clone()
}

fn elem_qkv_table(elem: &ElementObj) -> &'static [QueryKeyVal] {
    match elem.kind {
        ElementKind::Application => QKV_APP,
        ElementKind::Perceived => {
            let meta = elem
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .perceived_meta;
            if meta {
                QKV_PERCEIVED_META
            } else {
                QKV_SHELL
            }
        }
        _ => QKV_SHELL,
    }
}

// ---------------------------------------------------------------------------
// Base query helpers (mirroring CAssocElement::Query* at 0x9ec60, 0x265780, 0x24a400, 0x254160, 0x245540)
// ---------------------------------------------------------------------------

unsafe fn base_query_string(
    src: &CheckedComPtr,
    table: &[QueryKeyVal],
    aq: u32,
    extra: Option<&str>,
) -> Result<LPWSTR, HRESULT> {
    if aq == AQ_DIRECT || aq == AQ_INDIRECT {
        match qs_query_mui_string(src, aq, None, extra) {
            Ok(s) => return Ok(s),
            Err(hr) => {
                if aq == AQ_DIRECT && is_docobject_or_browse_in_place(extra) {
                    return qs_query_mui_string(src, aq, extra, None)
                        .map_err(map_not_found_to_no_assoc);
                }
                return Err(map_not_found_to_no_assoc(hr));
            }
        }
    }
    if (aq & AQF_STRING_MASK) != AQF_STRING_MASK {
        return Err(HRESULT_NO_ASSOCIATION);
    }
    let (sub, val) = resolve_qkv(table, aq, extra).map_err(map_not_found_to_no_assoc)?;
    qs_query_mui_string(src, aq, sub.as_deref(), val.as_deref()).map_err(map_not_found_to_no_assoc)
}

unsafe fn base_query_dword(
    src: &CheckedComPtr,
    table: &[QueryKeyVal],
    aq: u32,
    extra: Option<&str>,
) -> Result<u32, HRESULT> {
    if aq == AQ_DIRECT || aq == AQ_INDIRECT {
        match qs_query_dword(src, None, extra) {
            Ok(v) => return Ok(v),
            Err(hr) => {
                if aq == AQ_DIRECT && is_docobject_or_browse_in_place(extra) {
                    return qs_query_dword(src, extra, None).map_err(map_not_found_to_no_assoc);
                }
                return Err(map_not_found_to_no_assoc(hr));
            }
        }
    }
    if (aq & AQF_DWORD_MASK) != AQF_DWORD_MASK {
        return Err(HRESULT_NO_ASSOCIATION);
    }
    let (sub, val) = resolve_qkv(table, aq, extra).map_err(map_not_found_to_no_assoc)?;
    qs_query_dword(src, sub.as_deref(), val.as_deref()).map_err(map_not_found_to_no_assoc)
}

unsafe fn base_query_guid(
    src: &CheckedComPtr,
    table: &[QueryKeyVal],
    aq: u32,
    extra: Option<&str>,
) -> Result<Guid, HRESULT> {
    if aq == AQ_DIRECT || aq == AQ_INDIRECT {
        match qs_query_guid(src, None, extra) {
            Ok(g) => return Ok(g),
            Err(hr) => {
                if aq == AQ_DIRECT && is_docobject_or_browse_in_place(extra) {
                    return qs_query_guid(src, extra, None).map_err(map_not_found_to_no_assoc);
                }
                return Err(map_not_found_to_no_assoc(hr));
            }
        }
    }
    if (aq & AQF_GUID_MASK) != AQF_GUID_MASK {
        return Err(HRESULT_NO_ASSOCIATION);
    }
    let (sub, val) = resolve_qkv(table, aq, extra).map_err(map_not_found_to_no_assoc)?;
    qs_query_guid(src, sub.as_deref(), val.as_deref()).map_err(map_not_found_to_no_assoc)
}

unsafe fn base_query_exists(
    src: &CheckedComPtr,
    table: &[QueryKeyVal],
    aq: u32,
    extra: Option<&str>,
) -> HRESULT {
    if aq == AQ_DIRECT || aq == AQ_INDIRECT {
        let hr = qs_query_exists(src, None, extra);
        if hr >= 0 {
            return hr;
        }
        if aq == AQ_DIRECT && is_docobject_or_browse_in_place(extra) {
            return map_not_found_to_no_assoc(qs_query_exists(src, extra, None));
        }
        return map_not_found_to_no_assoc(hr);
    }
    if (aq & AQF_EXISTS_MASK) != AQF_EXISTS_MASK {
        return HRESULT_NO_ASSOCIATION;
    }
    let (sub, val) = match resolve_qkv(table, aq, extra) {
        Ok(p) => p,
        Err(hr) => return map_not_found_to_no_assoc(hr),
    };
    map_not_found_to_no_assoc(qs_query_exists(src, sub.as_deref(), val.as_deref()))
}

unsafe fn base_query_direct(
    src: &CheckedComPtr,
    table: &[QueryKeyVal],
    aq: u32,
    extra: Option<&str>,
) -> Result<LPVOID, HRESULT> {
    if aq == AQ_DIRECT || aq == AQ_INDIRECT {
        match qs_query_direct(src, None, extra) {
            Ok(b) => return Ok(b),
            Err(hr) => {
                if aq == AQ_DIRECT && is_docobject_or_browse_in_place(extra) {
                    return qs_query_direct(src, extra, None).map_err(map_not_found_to_no_assoc);
                }
                return Err(map_not_found_to_no_assoc(hr));
            }
        }
    }
    if (aq & AQF_DIRECT_BIT) == 0 {
        return Err(HRESULT_NO_ASSOCIATION);
    }
    let (sub, val) = resolve_qkv(table, aq, extra).map_err(map_not_found_to_no_assoc)?;
    qs_query_direct(src, sub.as_deref(), val.as_deref()).map_err(map_not_found_to_no_assoc)
}

// ---------------------------------------------------------------------------
// Registry _InitSource implementations for all 19 CLSIDs
// ---------------------------------------------------------------------------

unsafe fn open_progid_with_curver(progid: &str) -> Result<CheckedComPtr, HRESULT> {
    if !progid.eq_ignore_ascii_case("Excel.Sheet.8") {
        let curver_key = format!("{progid}\\CurVer");
        if let Some(curver) = reg_read_sz(HKCR, &curver_key, None) {
            let curver_shell = format!("{curver}\\shell");
            if reg_has_subkey(HKCR, &curver_shell) {
                if let Ok(src) = query_source_from_key_ro(HKCR, Some(&curver)) {
                    return Ok(src);
                }
            }
        }
    }
    query_source_from_key_ro(HKCR, Some(progid))
}

unsafe fn init_progid_source(elem: &ElementObj, progid: &str, options: u32) -> Result<(), HRESULT> {
    let fixed = (options & 2) != 0;
    let src = if fixed {
        query_source_from_key_ro(HKCR, Some(progid))?
    } else {
        open_progid_with_curver(progid)?
    };
    let old = {
        let mut guard = elem.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.progid = Some(progid.to_owned());
        guard.source.replace(Arc::new(src))
    };
    drop(old);
    Ok(())
}

unsafe fn init_source_for_kind(elem: &ElementObj, key: &str) -> HRESULT {
    let kind = elem.kind;
    let hr = match kind {
        ElementKind::Shell | ElementKind::SyncRootShell | ElementKind::Extension => {
            match query_source_from_key_ro(HKCR, Some(key)) {
                Ok(src) => {
                    let old = {
                        let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                        if kind == ElementKind::Extension {
                            g.progid = Some(key.to_owned());
                        }
                        g.source.replace(Arc::new(src))
                    };
                    drop(old);
                    S_OK
                }
                Err(hr) => hr,
            }
        }
        ElementKind::Clsid => {
            let path = format!("CLSID\\{key}");
            if path.encode_utf16().count() >= MAX_SUBKEY_CCH {
                return HRESULT_INSUFFICIENT_BUFFER;
            }
            match query_source_from_key_ro(HKCR, Some(&path)) {
                Ok(src) => {
                    let old = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .source
                        .replace(Arc::new(src));
                    drop(old);
                    S_OK
                }
                Err(hr) => hr,
            }
        }
        ElementKind::SystemExt => {
            let path = format!("SystemFileAssociations\\{key}");
            if path.encode_utf16().count() >= MAX_SUBKEY_CCH {
                return HRESULT_INSUFFICIENT_BUFFER;
            }
            match query_source_from_key_ro(HKCR, Some(&path)) {
                Ok(src) => {
                    let old = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .source
                        .replace(Arc::new(src));
                    drop(old);
                    S_OK
                }
                Err(hr) => hr,
            }
        }
        ElementKind::Folder => match query_source_from_key_ro(HKCR, Some("Folder")) {
            Ok(src) => {
                let old = elem
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .source
                    .replace(Arc::new(src));
                drop(old);
                S_OK
            }
            Err(hr) => hr,
        },
        ElementKind::Star => match query_source_from_key_ro(HKCR, Some("*")) {
            Ok(src) => {
                let old = elem
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .source
                    .replace(Arc::new(src));
                drop(old);
                S_OK
            }
            Err(hr) => hr,
        },
        ElementKind::Kind => {
            let path = format!("Kind.{key}");
            if path.encode_utf16().count() >= MAX_SUBKEY_CCH {
                return HRESULT_INSUFFICIENT_BUFFER;
            }
            match query_source_from_key_ro(HKCR, Some(&path)) {
                Ok(src) => {
                    let old = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .source
                        .replace(Arc::new(src));
                    drop(old);
                    S_OK
                }
                Err(hr) => hr,
            }
        }
        ElementKind::Location => match query_source_from_key_ro(HKCU, Some(key)) {
            Ok(src) => {
                let old = elem
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .source
                    .replace(Arc::new(src));
                drop(old);
                S_OK
            }
            Err(hr) => hr,
        },
        ElementKind::Application => {
            let (fname, has_dir) = path_file_name(key);
            let subkey = make_applications_subkey(fname);
            match query_source_from_key_ro(HKCR, Some(&subkey)) {
                Ok(src) => {
                    let old = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .source
                        .replace(Arc::new(src));
                    drop(old);
                    S_OK
                }
                Err(hr) => {
                    if has_dir {
                        let key_w = to_wide_z(key);
                        if GetFileAttributesW(key_w.as_ptr()) != INVALID_FILE_ATTRIBUTES {
                            S_FALSE
                        } else {
                            hr
                        }
                    } else {
                        hr
                    }
                }
            }
        }
        ElementKind::Perceived => {
            if is_exe_ext(key) {
                match query_source_from_key_ro(HKCR, Some("exefile")) {
                    Ok(src) => {
                        let old = {
                            let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                            g.perceived_meta = false;
                            g.source.replace(Arc::new(src))
                        };
                        drop(old);
                        S_OK
                    }
                    Err(hr) => hr,
                }
            } else {
                let key_w = to_wide_z(key);
                let mut ptype = 0i32;
                let mut pflag = 0u32;
                let mut pstr: LPWSTR = null_mut();
                let hr = AssocGetPerceivedType(key_w.as_ptr(), &mut ptype, &mut pflag, &mut pstr);
                if hr < 0 {
                    if !pstr.is_null() {
                        CoTaskMemFree(pstr.cast());
                    }
                    return map_not_found_to_no_assoc(hr);
                }
                let ptype_name = if pstr.is_null() {
                    return HRESULT_NO_ASSOCIATION;
                } else {
                    let res = read_owned_wide_checked(pstr);
                    CoTaskMemFree(pstr.cast());
                    match res {
                        Ok(s) if !s.is_empty() => s,
                        Ok(_) => return HRESULT_NO_ASSOCIATION,
                        Err(e) => return e,
                    }
                };
                let is_meta = ((pflag >> 2) & 1) == 0;
                let subkey = format!("SystemFileAssociations\\{ptype_name}");
                match query_source_from_key_ro(HKCR, Some(&subkey)) {
                    Ok(src) => {
                        let old = {
                            let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                            g.perceived_meta = is_meta;
                            g.source.replace(Arc::new(src))
                        };
                        drop(old);
                        S_OK
                    }
                    Err(e) => e,
                }
            }
        }
        ElementKind::Client => {
            let base = format!("SOFTWARE\\Clients\\{key}");
            if base.encode_utf16().count() >= MAX_SUBKEY_CCH {
                return HRESULT_INSUFFICIENT_BUFFER;
            }
            let client_name =
                reg_read_sz(HKCU, &base, None).or_else(|| reg_read_sz(HKLM, &base, None));
            let Some(client) = client_name else {
                return HRESULT_NO_ASSOCIATION;
            };
            let full = format!("{base}\\{client}");
            match query_source_from_key_ro(HKLM, Some(&full))
                .or_else(|_| query_source_from_key_ro(HKCU, Some(&full)))
            {
                Ok(src) => {
                    let old = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .source
                        .replace(Arc::new(src));
                    drop(old);
                    S_OK
                }
                Err(hr) => hr,
            }
        }
        ElementKind::UnknownProgid => {
            if let Ok(ext_src) = query_source_from_key_ro(HKCR, Some(key)) {
                let old = elem
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ext_source
                    .replace(Arc::new(ext_src));
                drop(old);
            }
            match init_progid_source(elem, "Unknown", 0) {
                Ok(()) => S_OK,
                Err(hr) => hr,
            }
        }
        ElementKind::Progid { options } => {
            let ignore_unknown = (options & 1) != 0;
            let fixed = (options & 2) != 0;
            let is_protocol = (options & 4) != 0;

            if key.starts_with('.') && !is_protocol {
                // Retail CAssocProgidElement::_MapExtensionToUserDefault (0x6abe8):
                // 1. Open HKCR\<ext> as m_pqsExt (for fallback & default ProgId).
                let ext_src = query_source_from_key_ro(HKCR, Some(key)).ok();
                let ext_progid = reg_read_sz(HKCR, key, None);
                if let Some(es) = ext_src {
                    let old = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .ext_source
                        .replace(Arc::new(es));
                    drop(old);
                }
                // 2. Check HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\<ext>\UserChoice\ProgId
                let uc_path = format!(
                    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{key}\\UserChoice"
                );
                let user_choice = reg_read_sz(HKCU, &uc_path, Some("ProgId"));
                if let Some(uc_progid) = user_choice {
                    if init_progid_source(elem, &uc_progid, options).is_ok() {
                        let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                        g.is_user_default = true;
                        g.is_custom_progid = true;
                        return S_OK;
                    }
                }
                // 3. Fall back to HKCR\<ext> default ProgId.
                if let Some(pg) = ext_progid {
                    if init_progid_source(elem, &pg, options).is_ok() {
                        let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                        g.is_machine_default = true;
                        g.is_custom_progid = true;
                        return S_OK;
                    }
                }
                // 4. Fall back to "Unknown" unless IgnoreUnknown option is set.
                if !ignore_unknown && init_progid_source(elem, "Unknown", options).is_ok() {
                    return S_OK;
                }
                HRESULT_NO_ASSOCIATION
            } else if is_protocol && !fixed {
                // Protocol element: check UrlAssociations\<proto>\UserChoice\ProgId, then HKCR\<proto>.
                let uc_path = format!(
                    "Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\{key}\\UserChoice"
                );
                if let Some(uc_progid) = reg_read_sz(HKCU, &uc_path, Some("ProgId")) {
                    if init_progid_source(elem, &uc_progid, options).is_ok() {
                        let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                        g.is_user_default = true;
                        g.is_custom_progid = true;
                        return S_OK;
                    }
                }
                if init_progid_source(elem, key, options).is_ok() {
                    let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_machine_default = true;
                    g.is_custom_progid = true;
                    return S_OK;
                }
                if !ignore_unknown && init_progid_source(elem, "Unknown", options).is_ok() {
                    return S_OK;
                }
                HRESULT_NO_ASSOCIATION
            } else {
                // Direct ProgId (fixed or non-extension).
                match init_progid_source(elem, key, options) {
                    Ok(()) => {
                        let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
                        g.is_machine_default = true;
                        g.is_custom_progid = true;
                        S_OK
                    }
                    Err(hr) => hr,
                }
            }
        }
    };
    map_not_found_to_no_assoc(hr)
}

// ---------------------------------------------------------------------------
// Verb resolution & CAssocShellVerbElement (0x81b70, 0x26c464, 0x1bf930, 0x2540e0, 0x2d8760)
// ---------------------------------------------------------------------------

struct VerbState {
    source: Option<Arc<CheckedComPtr>>,
    app_delegate: Option<Arc<CheckedComPtr>>,
}

struct VerbObj {
    parent: Arc<ElementObj>,
    parent_com: Option<OwnedElement>,
    verb_name: String,
    state: Mutex<VerbState>,
}

/// Bounded private COM table for `CAssocShellVerbElement` (2 adjacent vtable slots:
/// `IObjectWithQuerySource` and `IAssociationElement`).
static VERBS: LazyLock<PrivateComTable<VerbObj, 2>> = LazyLock::new(|| PrivateComTable::new(4096));

#[inline]
unsafe fn pin_verb_at(this: LPVOID, slot: usize) -> Option<(LPVOID, Arc<VerbObj>)> {
    let base = (this as usize).checked_sub(slot * SLOT_STRIDE)? as LPVOID;
    let obj = VERBS.pin(base)?;
    Some((base, obj))
}

unsafe fn verb_is_never_default(verb_src: &CheckedComPtr) -> bool {
    qs_query_exists(verb_src, None, Some("NeverDefault")) >= 0
}

/// Retail `CAssocShellElement::_DefaultVerbSource` (`0x18026c464`).
unsafe fn default_verb_source(
    elem: &ElementObj,
    src: &CheckedComPtr,
) -> Result<(CheckedComPtr, String), HRESULT> {
    if qs_query_exists(src, None, Some("NoStaticDefaultVerb")) >= 0 {
        return Err(HRESULT_NO_ASSOCIATION);
    }
    let shell_src = open_subsource_ro(src, "shell").map_err(map_not_found_to_no_assoc)?;
    let (candidate, explicit) = match qs_query_string(&shell_src, None, None) {
        Ok(raw) => {
            let s = read_owned_wide_checked(raw);
            CoTaskMemFree(raw.cast());
            match s {
                Ok(v) if !v.is_empty() => (v, true),
                _ => ("open".to_owned(), false),
            }
        }
        Err(_) => ("open".to_owned(), false),
    };

    if let Ok(verb_src) = open_subsource_ro(&shell_src, &candidate) {
        if !verb_is_never_default(&verb_src) {
            return Ok((verb_src, candidate));
        }
    }

    if explicit {
        // Retail trims at first ' ' or ',' when shell default holds a verb list (0x26c6b4).
        if let Some(idx) = candidate.find([' ', ',']) {
            let first = &candidate[..idx];
            if !first.is_empty() {
                if let Ok(verb_src) = open_subsource_ro(&shell_src, first) {
                    if !verb_is_never_default(&verb_src) {
                        return Ok((verb_src, first.to_owned()));
                    }
                }
            }
        }
        return Err(HRESULT_NO_ASSOCIATION);
    }

    if !elem.kind.use_enum_for_default_verb() {
        return Err(HRESULT_NO_ASSOCIATION);
    }

    // Enumerate shell subkeys via IQuerySource::EnumSources (slot 9).
    let mut enum_raw: LPVOID = null_mut();
    let enum_hr = invoke_checked_slot(
        shell_src.as_ptr(),
        9, // EnumSources(IEnumString**)
        &[&mut enum_raw as *mut LPVOID as u64],
    )?;
    if enum_hr < 0 || enum_raw.is_null() {
        return Err(HRESULT_NO_ASSOCIATION);
    }
    let enumerator = CheckedComPtr::adopt_external(enum_raw)?;
    for _ in 0..256 {
        let mut name_raw: LPWSTR = null_mut();
        let mut fetched = 0u32;
        let next_hr = invoke_checked_slot(
            enumerator.as_ptr(),
            3, // IEnumString::Next(1, &name, &fetched)
            &[
                1u64,
                &mut name_raw as *mut LPWSTR as u64,
                &mut fetched as *mut u32 as u64,
            ],
        )?;
        if next_hr != S_OK || fetched == 0 || name_raw.is_null() {
            break;
        }
        let name_res = read_owned_wide_checked(name_raw);
        if name_res.as_ref().err() != Some(&E_POINTER) {
            CoTaskMemFree(name_raw.cast());
        }
        if let Ok(vname) = name_res {
            if !vname.is_empty() {
                if let Ok(verb_src) = open_subsource_ro(&shell_src, &vname) {
                    if !verb_is_never_default(&verb_src) {
                        return Ok((verb_src, vname));
                    }
                }
            }
        }
    }
    Err(HRESULT_NO_ASSOCIATION)
}

/// Retail `CAssocShellElement::_GetVerbDelegate` (`0x180081b70`) source resolver.
unsafe fn open_verb_source(
    elem: &ElementObj,
    verb: Option<&str>,
) -> Result<(CheckedComPtr, String), HRESULT> {
    let Some(src) = elem_clone_source(elem) else {
        return Err(E_FAIL);
    };
    match verb {
        Some(v) if !v.is_empty() => {
            let sub = format!("shell\\{v}");
            if sub.encode_utf16().count() >= MAX_SUBKEY_CCH {
                return Err(HRESULT_INSUFFICIENT_BUFFER);
            }
            let opened = open_subsource_ro(&src, &sub).map_err(map_not_found_to_no_assoc)?;
            let mut clamped = v.to_owned();
            if clamped.chars().count() >= MAX_VERB_CCH {
                clamped = clamped.chars().take(MAX_VERB_CCH - 1).collect();
            }
            Ok((opened, clamped))
        }
        _ => default_verb_source(elem, &src),
    }
}

unsafe fn create_temp_verb(
    parent: &Arc<ElementObj>,
    verb: Option<&str>,
) -> Result<VerbObj, HRESULT> {
    let (verb_src, verb_name) = open_verb_source(parent, verb)?;
    Ok(VerbObj {
        parent: Arc::clone(parent),
        parent_com: None,
        verb_name,
        state: Mutex::new(VerbState {
            source: Some(Arc::new(verb_src)),
            app_delegate: None,
        }),
    })
}

unsafe fn exe_from_cmd(cmd: &str, allow_missing_quoted: bool) -> Result<LPWSTR, HRESULT> {
    let trimmed = cmd.trim();
    if trimmed.starts_with("\"%1\"") || trimmed.starts_with("%1") {
        return alloc_cotask_wide("%1");
    }
    let cmd_w = to_wide_z(cmd);
    let mut app: LPWSTR = null_mut();
    let mut params: LPWSTR = null_mut();
    let hr = SHEvaluateSystemCommandTemplate(cmd_w.as_ptr(), &mut app, null_mut(), &mut params);
    if !params.is_null() {
        CoTaskMemFree(params.cast());
    }
    if hr >= 0 && !app.is_null() {
        return Ok(app);
    }
    if !app.is_null() {
        CoTaskMemFree(app.cast());
    }
    // Retail SHEvaluateSystemCommandTemplateWithOptions (0x1801bff82..0x1801c015d):
    // when options & 1 != 0 (AQVS_APPLICATION_ICON) and the executable token is quoted,
    // accept the quoted path without requiring the file to exist on disk.
    if allow_missing_quoted {
        if let Some(rest) = trimmed.strip_prefix('"') {
            if let Some(end) = rest.find('"') {
                let image = &rest[..end];
                if !image.is_empty() {
                    return alloc_cotask_wide(image);
                }
            }
        }
    }
    Err(if hr < 0 { hr } else { HRESULT_NO_ASSOCIATION })
}

unsafe fn verb_get_app_delegate_owned(verb: &VerbObj) -> Result<Arc<CheckedComPtr>, HRESULT> {
    if let Some(cached) = verb
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .app_delegate
        .clone()
    {
        return Ok(cached);
    }
    // Resolve handler executable via AQVS_HANDLER_MODULE / AQVS_APPLICATION_PATH.
    let exe_raw = verb_query_string_owned(verb, AQVS_HANDLER_MODULE, None)?;
    let exe_str = read_owned_wide_checked(exe_raw);
    CoTaskMemFree(exe_raw.cast());
    let exe = match exe_str {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return Err(HRESULT_NO_ASSOCIATION),
        Err(e) => return Err(e),
    };
    let app_base = alloc_element(CLSID_ASSOC_APPLICATION_ELEMENT)?;
    let Some(app_elem) = ELEMENTS.pin(app_base) else {
        let (_, dropped) = ELEMENTS.release(app_base);
        drop(dropped);
        return Err(E_FAIL);
    };
    {
        let mut g = app_elem.state.lock().unwrap_or_else(|e| e.into_inner());
        g.key = Some(exe.clone());
    }
    let set_hr = init_source_for_kind(&app_elem, &exe);
    if set_hr < 0 {
        let (_, dropped) = ELEMENTS.release(app_base);
        drop(dropped);
        return Err(set_hr);
    }
    let ae_raw = match elem_qi_internal(app_base, IID_IASSOCIATION_ELEMENT) {
        Ok(p) => p,
        Err(hr) => {
            let (_, dropped) = ELEMENTS.release(app_base);
            drop(dropped);
            return Err(hr);
        }
    };
    let (_, dropped) = ELEMENTS.release(app_base);
    drop(dropped);
    let ae = Arc::new(CheckedComPtr::adopt(ae_raw)?);
    let old = {
        let mut g = verb.state.lock().unwrap_or_else(|e| e.into_inner());
        g.app_delegate.replace(Arc::clone(&ae))
    };
    drop(old);
    Ok(ae)
}

unsafe fn verb_get_app_delegate_to_guest(verb: &VerbObj, riid: Guid, ppv: *mut LPVOID) -> HRESULT {
    let delegate = match verb_get_app_delegate_owned(verb) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let mut out_raw: LPVOID = null_mut();
    let hr = match invoke_checked_slot(
        delegate.as_ptr(),
        0,
        &[
            &riid as *const Guid as u64,
            &mut out_raw as *mut LPVOID as u64,
        ],
    ) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if hr < 0 {
        return hr;
    }
    commit_out_com(ppv, out_raw, hr)
}

fn verb_clone_source(verb: &VerbObj) -> Option<Arc<CheckedComPtr>> {
    verb.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone()
}

unsafe fn verb_query_string_owned(
    verb: &VerbObj,
    aq: u32,
    extra: Option<&str>,
) -> Result<LPWSTR, HRESULT> {
    let Some(src) = verb_clone_source(verb) else {
        return Err(HRESULT_NO_ASSOCIATION);
    };
    if let Ok(ptr) = base_query_string(&src, QKV_VERB, aq, extra) {
        return Ok(ptr);
    }

    // Parent fallback for ProgId/Folder elements (`0x1801bf964..0x1801bf9bf`).
    let parent = &verb.parent;
    let parent_kind = parent.kind;
    if (parent_kind.is_progid_like() || parent_kind == ElementKind::Folder)
        && matches!(
            aq,
            AQVS_APPLICATION_ICON
                | AQNS_APPUSERMODELID
                | AQVS_APPLICATION_FRIENDLYNAME
                | AQVS_APPLICATION_COMPANY
        )
    {
        if let Some(psrc) = elem_clone_source(parent) {
            if let Ok(ptr) = base_query_string(&psrc, elem_qkv_table(parent), aq, extra) {
                return Ok(ptr);
            }
        }
    }

    match aq {
        AQVS_VERB => alloc_cotask_wide(&verb.verb_name),
        AQVS_DDETOPIC => alloc_cotask_wide("System"),
        AQVS_APPLICATION_PATH | AQVS_APPLICATION_ICON | AQVS_HANDLER_MODULE => {
            let cmd_ptr = base_query_string(&src, QKV_VERB, AQVS_COMMAND, None)?;
            let cmd = read_owned_wide_checked(cmd_ptr);
            CoTaskMemFree(cmd_ptr.cast());
            let cmd = cmd?;
            exe_from_cmd(&cmd, aq == AQVS_APPLICATION_ICON)
        }
        AQVS_DDEAPPLICATION => {
            let exe_raw = verb_query_string_owned(verb, AQVS_APPLICATION_PATH, None)?;
            let exe = read_owned_wide_checked(exe_raw);
            CoTaskMemFree(exe_raw.cast());
            let exe = exe?;
            let (fname, _) = path_file_name(&exe);
            let stem = match fname.rfind('.') {
                Some(idx) if idx > 0 => &fname[..idx],
                _ => fname,
            };
            alloc_cotask_wide(stem)
        }
        AQVS_ISOLATED_COMMAND => {
            let elev_hr = verb_query_exists_owned(verb, AQVS_ELEVATE, extra);
            if elev_hr < 0 {
                return Err(HRESULT_NO_ASSOCIATION);
            }
            verb_query_string_owned(verb, AQVS_COMMAND, extra)
        }
        AQVS_APPLICATION_FRIENDLYNAME | AQVS_APPLICATION_COMPANY
            if parent_kind != ElementKind::Application =>
        {
            let app = verb_get_app_delegate_owned(verb)?;
            let Some((_app_base, app_elem)) = pin_element_at(app.as_ptr(), ELEM_SLOT_ASSOC) else {
                return Err(E_POINTER);
            };
            let _guard = RecursionGuard::enter()?;
            elem_query_string_owned(&app_elem, aq, None)
        }
        _ => Err(HRESULT_NO_ASSOCIATION),
    }
}

unsafe fn verb_query_exists_owned(verb: &VerbObj, aq: u32, extra: Option<&str>) -> HRESULT {
    let Some(src) = verb_clone_source(verb) else {
        return HRESULT_NO_ASSOCIATION;
    };
    let hr = base_query_exists(&src, QKV_VERB, aq, extra);
    if hr >= 0 {
        return hr;
    }
    if aq == AQVS_ELEVATE && verb.verb_name.eq_ignore_ascii_case("runas") {
        return S_OK;
    }
    hr
}

// ---------------------------------------------------------------------------
// CAssocShellVerbElement COM vtables (QITAB 0x18064f280: IObjectWithQuerySource + IAssociationElement)
// ---------------------------------------------------------------------------

unsafe fn verb_qi_with_iid(base: LPVOID, iid: Guid, ppv: *mut LPVOID) -> HRESULT {
    let Some(_verb) = VERBS.pin(base) else {
        return E_POINTER;
    };
    let slot = if iid == IID_IUnknown || iid == IID_IOBJECT_WITH_QUERY_SOURCE {
        VERB_SLOT_OWQS
    } else if iid == IID_IASSOCIATION_ELEMENT {
        VERB_SLOT_ASSOC
    } else {
        return E_NOINTERFACE;
    };
    if !valid_out(ppv) {
        return E_POINTER;
    }
    if VERBS.add_ref(base) == 0 {
        return E_POINTER;
    }
    let iface = base.byte_add(slot * SLOT_STRIDE);
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn verb_qi_at(this: LPVOID, slot: usize, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid_res = read_guid_checked(riid);
    write_null_out(ppv);
    let Some((base, _verb)) = pin_verb_at(this, slot) else {
        return E_POINTER;
    };
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    verb_qi_with_iid(base, iid, ppv)
}

unsafe fn verb_addref_at(this: LPVOID, slot: usize) -> u32 {
    let Some((base, _verb)) = pin_verb_at(this, slot) else {
        return 0;
    };
    VERBS.add_ref(base)
}

unsafe fn verb_release_at(this: LPVOID, slot: usize) -> u32 {
    let Some((base, verb)) = pin_verb_at(this, slot) else {
        return 0;
    };
    let (refs, dropped) = VERBS.release(base);
    drop(dropped);
    drop(verb);
    refs
}

unsafe extern "win64" fn verb_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    verb_qi_at(this, VERB_SLOT_OWQS, riid, ppv)
}

unsafe extern "win64" fn verb_addref(this: LPVOID) -> u32 {
    verb_addref_at(this, VERB_SLOT_OWQS)
}

unsafe extern "win64" fn verb_release(this: LPVOID) -> u32 {
    verb_release_at(this, VERB_SLOT_OWQS)
}

unsafe extern "win64" fn verb_set_source(this: LPVOID, pqs: LPVOID) -> HRESULT {
    let Some((_base, verb)) = pin_verb_at(this, VERB_SLOT_OWQS) else {
        return E_POINTER;
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    {
        let g = verb.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.source.is_some() {
            return E_UNEXPECTED;
        }
    }
    let owned = match CheckedComPtr::retain_external(pqs) {
        Ok(p) => Arc::new(p),
        Err(hr) => return hr,
    };
    let mut g = verb.state.lock().unwrap_or_else(|e| e.into_inner());
    if g.source.is_some() {
        drop(g);
        drop(owned);
        return E_UNEXPECTED;
    }
    g.source = Some(owned);
    S_OK
}

unsafe extern "win64" fn verb_get_source(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid_res = read_guid_checked(riid);
    write_null_out(ppv);
    let Some((_base, verb)) = pin_verb_at(this, VERB_SLOT_OWQS) else {
        return E_POINTER;
    };
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let Some(src) = verb_clone_source(&verb) else {
        return E_NOINTERFACE;
    };
    let mut out_raw: LPVOID = null_mut();
    let hr = match invoke_checked_slot(
        src.as_ptr(),
        0,
        &[
            &iid as *const Guid as u64,
            &mut out_raw as *mut LPVOID as u64,
        ],
    ) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if hr < 0 {
        return hr;
    }
    commit_out_com(ppv, out_raw, hr)
}

unsafe extern "win64" fn verb_assoc_qi(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    verb_qi_at(this, VERB_SLOT_ASSOC, riid, ppv)
}

unsafe extern "win64" fn verb_assoc_addref(this: LPVOID) -> u32 {
    verb_addref_at(this, VERB_SLOT_ASSOC)
}

unsafe extern "win64" fn verb_assoc_release(this: LPVOID) -> u32 {
    verb_release_at(this, VERB_SLOT_ASSOC)
}

unsafe extern "win64" fn verb_assoc_query_string(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut LPWSTR,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    out.write_unaligned(null_mut());
    let Some((_base, verb)) = pin_verb_at(this, VERB_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    match verb_query_string_owned(&verb, aq, extra_str.as_deref()) {
        Ok(ptr) => commit_out_wstr(out, ptr),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn verb_assoc_query_dword(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut u32,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    out.write_unaligned(0);
    let Some((_base, verb)) = pin_verb_at(this, VERB_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let Some(src) = verb_clone_source(&verb) else {
        return HRESULT_NO_ASSOCIATION;
    };
    match base_query_dword(&src, QKV_VERB, aq, extra_str.as_deref()) {
        Ok(val) => commit_out_val(out, val),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn verb_assoc_query_guid(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut Guid,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    out.write_unaligned(Guid::ZERO);
    let Some((_base, verb)) = pin_verb_at(this, VERB_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let Some(src) = verb_clone_source(&verb) else {
        return HRESULT_NO_ASSOCIATION;
    };
    match base_query_guid(&src, QKV_VERB, aq, extra_str.as_deref()) {
        Ok(g) => commit_out_val(out, g),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn verb_assoc_query_exists(this: LPVOID, aq: u32, extra: LPCWSTR) -> HRESULT {
    let Some((_base, verb)) = pin_verb_at(this, VERB_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match read_wide_opt_checked(extra, MAX_WIDE_INPUT) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    verb_query_exists_owned(&verb, aq, extra_str.as_deref())
}

unsafe extern "win64" fn verb_assoc_query_direct(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut LPVOID,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    write_null_out(out);
    let Some((_base, verb)) = pin_verb_at(this, VERB_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let Some(src) = verb_clone_source(&verb) else {
        return HRESULT_NO_ASSOCIATION;
    };
    match base_query_direct(&src, QKV_VERB, aq, extra_str.as_deref()) {
        Ok(blob) => commit_out_cotask_ptr(out, blob),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn verb_assoc_query_object(
    this: LPVOID,
    aq: u32,
    _extra: LPCWSTR,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid_res = read_guid_checked(riid);
    write_null_out(ppv);
    let Some((base, verb)) = pin_verb_at(this, VERB_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    match aq {
        AQVO_SHELLVERB_DELEGATE => verb_qi_with_iid(base, iid, ppv),
        AQVO_APPLICATION_DELEGATE => verb_get_app_delegate_to_guest(&verb, iid, ppv),
        AQVO_PARENT => match verb.parent_com.as_ref() {
            Some(owned) => elem_qi_with_iid(owned.raw, iid, ppv),
            None => E_POINTER,
        },
        _ => E_INVALIDARG,
    }
}

fn verb_obj_with_qs_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            verb_qi as *const () as usize,
            verb_addref as *const () as usize,
            verb_release as *const () as usize,
            verb_set_source as *const () as usize,
            verb_get_source as *const () as usize,
        ]
    })
}

fn verb_assoc_elem_vtable() -> *const usize {
    static VT: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            verb_assoc_qi as *const () as usize,
            verb_assoc_addref as *const () as usize,
            verb_assoc_release as *const () as usize,
            verb_assoc_query_string as *const () as usize,
            verb_assoc_query_dword as *const () as usize,
            verb_assoc_query_guid as *const () as usize,
            verb_assoc_query_exists as *const () as usize,
            verb_assoc_query_direct as *const () as usize,
            verb_assoc_query_object as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Primary element COM methods: IObjectWithQuerySource, IAssociationElement,
// IPersistString2/IPersist, IInitializeAssociations, ISyncRootStorageProviderData
// ---------------------------------------------------------------------------

unsafe fn elem_qi_internal(base: LPVOID, iid: Guid) -> Result<LPVOID, HRESULT> {
    let Some(elem) = ELEMENTS.pin(base) else {
        return Err(E_POINTER);
    };
    let slot = if iid == IID_IUnknown || iid == IID_IOBJECT_WITH_QUERY_SOURCE {
        ELEM_SLOT_OWQS
    } else if iid == IID_IASSOCIATION_ELEMENT {
        ELEM_SLOT_ASSOC
    } else if iid == IID_IPERSIST_STRING2 || iid == IID_IPERSIST {
        ELEM_SLOT_PERSIST
    } else if iid == IID_IINITIALIZE_ASSOCIATIONS {
        ELEM_SLOT_INIT
    } else if iid == IID_ISYNC_ROOT_STORAGE_PROVIDER_DATA && elem.kind == ElementKind::SyncRootShell
    {
        ELEM_SLOT_SYNC_ROOT
    } else {
        return Err(E_NOINTERFACE);
    };
    if ELEMENTS.add_ref(base) == 0 {
        return Err(E_POINTER);
    }
    Ok(base.byte_add(slot * SLOT_STRIDE))
}

unsafe fn elem_qi_with_iid(base: LPVOID, iid: Guid, ppv: *mut LPVOID) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iface = match elem_qi_internal(base, iid) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !valid_out(ppv) {
        let (_, dropped) = ELEMENTS.release(base);
        drop(dropped);
        return E_POINTER;
    }
    ppv.write_unaligned(iface);
    S_OK
}

unsafe fn elem_qi_at(this: LPVOID, slot: usize, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid_res = read_guid_checked(riid);
    write_null_out(ppv);
    let Some((base, _elem)) = pin_element_at(this, slot) else {
        return E_POINTER;
    };
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    elem_qi_with_iid(base, iid, ppv)
}

unsafe fn elem_addref_at(this: LPVOID, slot: usize) -> u32 {
    let Some((base, _elem)) = pin_element_at(this, slot) else {
        return 0;
    };
    ELEMENTS.add_ref(base)
}

unsafe fn elem_release_at(this: LPVOID, slot: usize) -> u32 {
    let Some((base, elem)) = pin_element_at(this, slot) else {
        return 0;
    };
    let (refs, dropped) = ELEMENTS.release(base);
    drop(dropped);
    drop(elem);
    refs
}

unsafe extern "win64" fn elem_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    elem_qi_at(this, ELEM_SLOT_OWQS, riid, ppv)
}

unsafe extern "win64" fn elem_addref(this: LPVOID) -> u32 {
    elem_addref_at(this, ELEM_SLOT_OWQS)
}

unsafe extern "win64" fn elem_release(this: LPVOID) -> u32 {
    elem_release_at(this, ELEM_SLOT_OWQS)
}

unsafe extern "win64" fn elem_set_source(this: LPVOID, pqs: LPVOID) -> HRESULT {
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_OWQS) else {
        return E_POINTER;
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    {
        let g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.source.is_some() {
            return E_UNEXPECTED;
        }
    }
    let owned = match CheckedComPtr::retain_external(pqs) {
        Ok(p) => Arc::new(p),
        Err(hr) => return hr,
    };
    let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
    if g.source.is_some() {
        drop(g);
        drop(owned);
        return E_UNEXPECTED;
    }
    g.source = Some(owned);
    S_OK
}

unsafe extern "win64" fn elem_get_source(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid_res = read_guid_checked(riid);
    write_null_out(ppv);
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_OWQS) else {
        return E_POINTER;
    };
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let Some(src) = elem_clone_source(&elem) else {
        return E_NOINTERFACE;
    };
    let mut out_raw: LPVOID = null_mut();
    let hr = match invoke_checked_slot(
        src.as_ptr(),
        0,
        &[
            &iid as *const Guid as u64,
            &mut out_raw as *mut LPVOID as u64,
        ],
    ) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if hr < 0 {
        return hr;
    }
    commit_out_com(ppv, out_raw, hr)
}

unsafe fn elem_set_key_internal(elem: &ElementObj, key_ptr: LPCWSTR) -> HRESULT {
    let key = match read_wide_opt_checked(key_ptr, MAX_WIDE_INPUT) {
        Ok(Some(s)) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let already_has_source = {
        let mut g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
        g.key = Some(key.clone());
        g.source.is_some()
    };
    if already_has_source {
        return S_OK;
    }
    init_source_for_kind(elem, &key)
}

unsafe fn elem_query_string_shell(
    elem: &Arc<ElementObj>,
    aq: u32,
    extra: Option<&str>,
) -> Result<LPWSTR, HRESULT> {
    if (aq & AQF_VERB_BIT) != 0 {
        let verb = create_temp_verb(elem, extra)?;
        return verb_query_string_owned(&verb, aq, None);
    }
    let Some(src) = elem_clone_source(elem) else {
        return Err(HRESULT_NO_ASSOCIATION);
    };
    base_query_string(&src, elem_qkv_table(elem), aq, extra)
}

unsafe fn elem_query_string_owned(
    elem: &Arc<ElementObj>,
    aq: u32,
    extra: Option<&str>,
) -> Result<LPWSTR, HRESULT> {
    let kind = elem.kind;

    // Class-specific overrides verified in retail windows.storage.dll:
    match kind {
        ElementKind::Folder if aq == AQNS_FRIENDLYTYPENAME => {
            if let Ok(ptr) = elem_query_string_shell(elem, aq, extra) {
                return Ok(ptr);
            }
            return alloc_cotask_wide("File folder");
        }
        ElementKind::Star if aq == AQNS_FRIENDLYTYPENAME => {
            let key_opt = elem
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .key
                .clone();
            let label = match key_opt.as_deref() {
                Some(k) if k.starts_with('.') && k.len() > 1 => {
                    format!("{} File", k[1..].to_ascii_uppercase())
                }
                _ => "File".to_owned(),
            };
            return alloc_cotask_wide(&label);
        }
        ElementKind::Client if aq == AQNS_FRIENDLYTYPENAME => {
            if let Ok(ptr) = elem_query_string_shell(elem, AQ_INDIRECT, Some("LocalizedString")) {
                return Ok(ptr);
            }
            return elem_query_string_shell(elem, AQ_DIRECT, None);
        }
        ElementKind::Client if aq == AQNS_DEFAULTICON => {
            if let Ok(ptr) = elem_query_string_shell(elem, AQNS_DEFAULTICON, extra) {
                return Ok(ptr);
            }
            return elem_query_string_shell(elem, AQVS_APPLICATION_PATH, Some("open"));
        }
        _ => {}
    }

    let err_hr = match elem_query_string_shell(elem, aq, extra) {
        Ok(ptr) => return Ok(ptr),
        Err(hr) => hr,
    };

    // Retail CAssocApplicationElement::QueryString fallback (`0x2a35c0`):
    // read FriendlyAppName / ApplicationCompany directly from the Applications\<exe> key.
    if kind == ElementKind::Application
        && matches!(aq, AQVS_APPLICATION_FRIENDLYNAME | AQVS_APPLICATION_COMPANY)
    {
        if let Some(src) = elem_clone_source(elem) {
            let val_name = if aq == AQVS_APPLICATION_FRIENDLYNAME {
                "FriendlyAppName"
            } else {
                "ApplicationCompany"
            };
            if let Ok(ptr) = qs_query_mui_string(&src, aq, None, Some(val_name)) {
                return Ok(ptr);
            }
        }
    }

    // Retail CAssocProgidElement::QueryString fallbacks (0x9e5aa..0x9e8a8).
    if kind.is_progid_like() {
        if matches!(
            aq,
            AQVS_APPLICATION_FRIENDLYNAME | AQVS_APPLICATION_COMPANY | AQVS_APPLICATION_ICON
        ) {
            if let Some(src) = elem_clone_source(elem) {
                if let Ok(ptr) = base_query_string(&src, QKV_SHELL, aq, extra) {
                    return Ok(ptr);
                }
            }
        }
        if (aq & AQF_EXT_FALLBACK_BIT) != 0 {
            if let Some(ext_src) = elem_clone_ext_source(elem) {
                if let Ok(ptr) = base_query_string(&ext_src, elem_qkv_table(elem), aq, extra) {
                    return Ok(ptr);
                }
            }
        }
        let src_opt = elem_clone_source(elem);
        if let Some(src) = src_opt {
            match aq {
                AQNS_FRIENDLYTYPENAME => {
                    if let Ok(ptr) = qs_query_string(&src, None, None) {
                        return Ok(ptr);
                    }
                }
                AQNS_PROGID => {
                    let progid = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .progid
                        .clone();
                    if let Some(pg) = progid {
                        if !pg.is_empty() {
                            return alloc_cotask_wide(&pg);
                        }
                    }
                }
                AQNS_APPUSERMODELID => {
                    if let Ok(ptr) =
                        qs_query_string(&src, Some("Application"), Some("AppUserModelID"))
                    {
                        return Ok(ptr);
                    }
                }
                AQNS_DEFAULTICON => {
                    let progid = elem
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .progid
                        .clone();
                    if !progid
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case("Undecided"))
                    {
                        if let Ok(ptr) =
                            elem_query_string_shell(elem, AQVS_APPLICATION_PATH, Some("open"))
                        {
                            return Ok(ptr);
                        }
                    }
                }
                AQVS_PROTOCOL => {
                    if let ElementKind::Progid { options } = kind {
                        if (options & 8) != 0 {
                            return alloc_cotask_wide("file:");
                        }
                        if (options & 4) != 0 {
                            let key_opt = elem
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .key
                                .clone();
                            if let Some(k) = key_opt {
                                let proto = format!("{}:", k.to_ascii_lowercase());
                                return alloc_cotask_wide(&proto);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Err(err_hr)
}

unsafe extern "win64" fn assoc_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    elem_qi_at(this, ELEM_SLOT_ASSOC, riid, ppv)
}

unsafe extern "win64" fn assoc_addref(this: LPVOID) -> u32 {
    elem_addref_at(this, ELEM_SLOT_ASSOC)
}

unsafe extern "win64" fn assoc_release(this: LPVOID) -> u32 {
    elem_release_at(this, ELEM_SLOT_ASSOC)
}

unsafe extern "win64" fn assoc_query_string(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut LPWSTR,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    out.write_unaligned(null_mut());
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    match elem_query_string_owned(&elem, aq, extra_str.as_deref()) {
        Ok(ptr) => commit_out_wstr(out, ptr),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn assoc_query_dword(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut u32,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    out.write_unaligned(0);
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if (aq & AQF_VERB_BIT) != 0 {
        let verb = match create_temp_verb(&elem, extra_str.as_deref()) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        let Some(src) = verb_clone_source(&verb) else {
            return HRESULT_NO_ASSOCIATION;
        };
        return match base_query_dword(&src, QKV_VERB, aq, None) {
            Ok(val) => commit_out_val(out, val),
            Err(hr) => hr,
        };
    }
    let Some(src) = elem_clone_source(&elem) else {
        return HRESULT_NO_ASSOCIATION;
    };
    match base_query_dword(&src, elem_qkv_table(&elem), aq, extra_str.as_deref()) {
        Ok(val) => commit_out_val(out, val),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn assoc_query_guid(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut Guid,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    out.write_unaligned(Guid::ZERO);
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if (aq & AQF_VERB_BIT) != 0 {
        let verb = match create_temp_verb(&elem, extra_str.as_deref()) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        let Some(src) = verb_clone_source(&verb) else {
            return HRESULT_NO_ASSOCIATION;
        };
        return match base_query_guid(&src, QKV_VERB, aq, None) {
            Ok(g) => commit_out_val(out, g),
            Err(hr) => hr,
        };
    }
    let Some(src) = elem_clone_source(&elem) else {
        return HRESULT_NO_ASSOCIATION;
    };
    let table = elem_qkv_table(&elem);
    match base_query_guid(&src, table, aq, extra_str.as_deref()) {
        Ok(g) => commit_out_val(out, g),
        Err(hr) => {
            // Retail CAssocProgidElement::QueryGuid fallback to m_pqsExt when bit 31 is set (`0x24a3a9`).
            if elem.kind.is_progid_like() && (aq & AQF_EXT_FALLBACK_BIT) != 0 {
                if let Some(ext_src) = elem_clone_ext_source(&elem) {
                    if let Ok(g) = base_query_guid(&ext_src, table, aq, extra_str.as_deref()) {
                        return commit_out_val(out, g);
                    }
                }
            }
            hr
        }
    }
}

unsafe extern "win64" fn assoc_query_exists(this: LPVOID, aq: u32, extra: LPCWSTR) -> HRESULT {
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match read_wide_opt_checked(extra, MAX_WIDE_INPUT) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    // Retail CAssocProgidElement::QueryExists special predicates (`0x18023b0d0`).
    if elem.kind.is_progid_like() {
        let g = elem.state.lock().unwrap_or_else(|e| e.into_inner());
        match aq {
            AQE_ISUSERDEFAULT => return if g.is_user_default { S_OK } else { S_FALSE },
            AQE_ISDEFAULT => {
                return if g.is_user_default || g.is_machine_default {
                    S_OK
                } else {
                    S_FALSE
                };
            }
            AQE_ISCUSTOM => return if g.is_custom_progid { S_OK } else { S_FALSE },
            _ => {}
        }
    }

    if (aq & AQF_VERB_BIT) != 0 {
        let verb = match create_temp_verb(&elem, extra_str.as_deref()) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        return verb_query_exists_owned(&verb, aq, None);
    }
    let Some(src) = elem_clone_source(&elem) else {
        return HRESULT_NO_ASSOCIATION;
    };
    base_query_exists(&src, elem_qkv_table(&elem), aq, extra_str.as_deref())
}

unsafe extern "win64" fn assoc_query_direct(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    out: *mut LPVOID,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    write_null_out(out);
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if (aq & AQF_VERB_BIT) != 0 {
        let verb = match create_temp_verb(&elem, extra_str.as_deref()) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        let Some(src) = verb_clone_source(&verb) else {
            return HRESULT_NO_ASSOCIATION;
        };
        return match base_query_direct(&src, QKV_VERB, aq, None) {
            Ok(blob) => commit_out_cotask_ptr(out, blob),
            Err(hr) => hr,
        };
    }
    let Some(src) = elem_clone_source(&elem) else {
        return HRESULT_NO_ASSOCIATION;
    };
    match base_query_direct(&src, elem_qkv_table(&elem), aq, extra_str.as_deref()) {
        Ok(blob) => commit_out_cotask_ptr(out, blob),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn assoc_query_object(
    this: LPVOID,
    aq: u32,
    extra: LPCWSTR,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid_res = read_guid_checked(riid);
    let extra_res = read_wide_opt_checked(extra, MAX_WIDE_INPUT);
    write_null_out(ppv);
    let Some((base, elem)) = pin_element_at(this, ELEM_SLOT_ASSOC) else {
        return E_POINTER;
    };
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let extra_str = match extra_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    // Retail CAssocApplicationElement::QueryObject (`0x280130`): AQVO_APPLICATION_DELEGATE returns self.
    if elem.kind == ElementKind::Application && aq == AQVO_APPLICATION_DELEGATE {
        return elem_qi_with_iid(base, iid, ppv);
    }
    if (aq & AQF_VERB_BIT) == 0 {
        return E_INVALIDARG;
    }
    match aq {
        AQVO_SHELLVERB_DELEGATE => {
            let (verb_src, verb_name) = match open_verb_source(&elem, extra_str.as_deref()) {
                Ok(v) => v,
                Err(hr) => return hr,
            };
            let Some(owned_parent) = OwnedElement::try_retain(base) else {
                return E_POINTER;
            };
            let verb_arc = Arc::new(VerbObj {
                parent: Arc::clone(&owned_parent.obj),
                parent_com: Some(owned_parent),
                verb_name,
                state: Mutex::new(VerbState {
                    source: Some(Arc::new(verb_src)),
                    app_delegate: None,
                }),
            });
            let verb_base = match VERBS.alloc_interfaces(
                [verb_obj_with_qs_vtable(), verb_assoc_elem_vtable()],
                verb_arc,
            ) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            let hr = verb_qi_with_iid(verb_base, iid, ppv);
            let (_, dropped) = VERBS.release(verb_base);
            drop(dropped);
            hr
        }
        AQVO_APPLICATION_DELEGATE => {
            let verb = match create_temp_verb(&elem, extra_str.as_deref()) {
                Ok(v) => v,
                Err(hr) => return hr,
            };
            verb_get_app_delegate_to_guest(&verb, iid, ppv)
        }
        AQVO_PARENT => {
            if let Err(hr) = open_verb_source(&elem, extra_str.as_deref()) {
                return hr;
            }
            elem_qi_with_iid(base, iid, ppv)
        }
        _ => E_INVALIDARG,
    }
}

// --- IPersistString2 / IPersist (`0x180642ab0`) ---

unsafe extern "win64" fn persist_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    elem_qi_at(this, ELEM_SLOT_PERSIST, riid, ppv)
}

unsafe extern "win64" fn persist_addref(this: LPVOID) -> u32 {
    elem_addref_at(this, ELEM_SLOT_PERSIST)
}

unsafe extern "win64" fn persist_release(this: LPVOID) -> u32 {
    elem_release_at(this, ELEM_SLOT_PERSIST)
}

unsafe extern "win64" fn persist_get_class_id(this: LPVOID, pclsid: *mut Guid) -> HRESULT {
    if !valid_out(pclsid) {
        return E_POINTER;
    }
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_PERSIST) else {
        return E_POINTER;
    };
    pclsid.write_unaligned(elem.kind.class_id());
    S_OK
}

unsafe extern "win64" fn persist_set_string(this: LPVOID, psz: LPCWSTR) -> HRESULT {
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_PERSIST) else {
        return E_POINTER;
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    elem_set_key_internal(&elem, psz)
}

unsafe extern "win64" fn persist_get_string(this: LPVOID, ppsz: *mut LPWSTR) -> HRESULT {
    if !valid_out(ppsz) {
        return E_POINTER;
    }
    ppsz.write_unaligned(null_mut());
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_PERSIST) else {
        return E_POINTER;
    };
    let key = elem
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .key
        .clone();
    match key {
        Some(k) => write_cotask_wide_out(ppsz, &k),
        None => HRESULT_NOT_FOUND,
    }
}

// --- IInitializeAssociations (`0x180625978`) ---

unsafe extern "win64" fn init_qi(this: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    elem_qi_at(this, ELEM_SLOT_INIT, riid, ppv)
}

unsafe extern "win64" fn init_addref(this: LPVOID) -> u32 {
    elem_addref_at(this, ELEM_SLOT_INIT)
}

unsafe extern "win64" fn init_release(this: LPVOID) -> u32 {
    elem_release_at(this, ELEM_SLOT_INIT)
}

unsafe extern "win64" fn init_set_flags(this: LPVOID, flags: DWORD) -> HRESULT {
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_INIT) else {
        return E_POINTER;
    };
    elem.state.lock().unwrap_or_else(|e| e.into_inner()).flags = flags;
    S_OK
}

unsafe extern "win64" fn init_get_flags(this: LPVOID, pflags: *mut DWORD) -> HRESULT {
    if !valid_out(pflags) {
        return E_POINTER;
    }
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_INIT) else {
        return E_POINTER;
    };
    let flags = elem.state.lock().unwrap_or_else(|e| e.into_inner()).flags;
    pflags.write_unaligned(flags);
    S_OK
}

unsafe extern "win64" fn init_set_key(this: LPVOID, psz_key: LPCWSTR) -> HRESULT {
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_INIT) else {
        return E_POINTER;
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    elem_set_key_internal(&elem, psz_key)
}

// --- ISyncRootStorageProviderData (`0x18064dff0`, CAssocSyncRootShellElement only) ---

unsafe extern "win64" fn sync_root_qi(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    elem_qi_at(this, ELEM_SLOT_SYNC_ROOT, riid, ppv)
}

unsafe extern "win64" fn sync_root_addref(this: LPVOID) -> u32 {
    elem_addref_at(this, ELEM_SLOT_SYNC_ROOT)
}

unsafe extern "win64" fn sync_root_release(this: LPVOID) -> u32 {
    elem_release_at(this, ELEM_SLOT_SYNC_ROOT)
}

unsafe extern "win64" fn sync_root_set_data(this: LPVOID, pdata: *const u64) -> HRESULT {
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_SYNC_ROOT) else {
        return E_POINTER;
    };
    if pdata.is_null() || !accessible(pdata, 1, false) {
        return E_POINTER;
    }
    let val = pdata.read_unaligned();
    elem.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sync_root_data = val;
    S_OK
}

unsafe extern "win64" fn sync_root_get_data(this: LPVOID, pdata: *mut u64) -> HRESULT {
    if !valid_out(pdata) {
        return E_POINTER;
    }
    let Some((_base, elem)) = pin_element_at(this, ELEM_SLOT_SYNC_ROOT) else {
        return E_POINTER;
    };
    let val = elem
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sync_root_data;
    pdata.write_unaligned(val);
    S_OK
}

// --- Vtable constructors ---

fn obj_with_qs_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            elem_qi as *const () as usize,
            elem_addref as *const () as usize,
            elem_release as *const () as usize,
            elem_set_source as *const () as usize,
            elem_get_source as *const () as usize,
        ]
    })
}

fn assoc_elem_vtable() -> *const usize {
    static VT: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            assoc_qi as *const () as usize,
            assoc_addref as *const () as usize,
            assoc_release as *const () as usize,
            assoc_query_string as *const () as usize,
            assoc_query_dword as *const () as usize,
            assoc_query_guid as *const () as usize,
            assoc_query_exists as *const () as usize,
            assoc_query_direct as *const () as usize,
            assoc_query_object as *const () as usize,
        ]
    })
}

fn persist_str2_vtable() -> *const usize {
    static VT: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            persist_qi as *const () as usize,
            persist_addref as *const () as usize,
            persist_release as *const () as usize,
            persist_get_class_id as *const () as usize,
            persist_set_string as *const () as usize,
            persist_get_string as *const () as usize,
        ]
    })
}

fn init_assoc_vtable() -> *const usize {
    static VT: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            init_qi as *const () as usize,
            init_addref as *const () as usize,
            init_release as *const () as usize,
            init_set_flags as *const () as usize,
            init_get_flags as *const () as usize,
            init_set_key as *const () as usize,
        ]
    })
}

fn sync_root_data_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            sync_root_qi as *const () as usize,
            sync_root_addref as *const () as usize,
            sync_root_release as *const () as usize,
            sync_root_set_data as *const () as usize,
            sync_root_get_data as *const () as usize,
        ]
    })
}

unsafe fn alloc_element(clsid: Guid) -> Result<LPVOID, HRESULT> {
    let Some(kind) = ElementKind::from_clsid(clsid) else {
        return Err(CLASS_E_CLASSNOTAVAILABLE);
    };
    let sync_vtbl = if kind == ElementKind::SyncRootShell {
        sync_root_data_vtable()
    } else {
        null()
    };
    let state = Arc::new(ElementObj {
        kind,
        state: Mutex::new(ElementState::new()),
    });
    ELEMENTS.alloc_interfaces(
        [
            obj_with_qs_vtable(),
            assoc_elem_vtable(),
            persist_str2_vtable(),
            init_assoc_vtable(),
            sync_vtbl,
        ],
        state,
    )
}

// ---------------------------------------------------------------------------
// Ordinal-only exports (#764 and #765)
// ---------------------------------------------------------------------------

/// `windows.storage.dll` ordinal `#764`: `AssocCreateElement`.
///
/// Verified Win64 ABI (`0x1800839d0`):
/// `HRESULT WINAPI AssocCreateElement(REFCLSID clsid, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn assoc_create_element(
    clsid: *const Guid,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let clsid_res = read_guid_checked(clsid);
    let iid_res = read_guid_checked(riid);
    write_null_out(ppv);
    let clsid_val = match clsid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let iid_val = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let base = match alloc_element(clsid_val) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = elem_qi_with_iid(base, iid_val, ppv);
    let (_, dropped) = ELEMENTS.release(base);
    drop(dropped);
    hr
}

/// `windows.storage.dll` ordinal `#765`: `AssocElemCreateForKey`.
///
/// Verified Win64 ABI (`0x1801a4710`):
/// `HRESULT WINAPI AssocElemCreateForKey(REFCLSID clsid, HKEY hkey, REFIID riid, void **ppv)`.
pub(super) unsafe extern "win64" fn assoc_elem_create_for_key(
    clsid: *const Guid,
    hkey: HANDLE,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let clsid_res = read_guid_checked(clsid);
    let iid_res = read_guid_checked(riid);
    write_null_out(ppv);
    let clsid_val = match clsid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let iid_val = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let _guard = match RecursionGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let base = match alloc_element(clsid_val) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let owqs = match CheckedComPtr::adopt(base) {
        Ok(p) => p,
        Err(hr) => {
            let (_, dropped) = ELEMENTS.release(base);
            drop(dropped);
            return hr;
        }
    };
    let mut qs_raw: LPVOID = null_mut();
    let qs_hr = QuerySourceCreateFromKeyEx(hkey, null(), FALSE, 0, &IID_IQUERY_SOURCE, &mut qs_raw);
    if qs_hr < 0 || qs_raw.is_null() {
        return if qs_hr < 0 { qs_hr } else { E_FAIL };
    }
    let qs = match CheckedComPtr::adopt_external(qs_raw) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let set_hr = match invoke_checked_slot(owqs.as_ptr(), 3, &[qs.as_ptr() as u64]) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if set_hr < 0 {
        return set_hr;
    }
    elem_qi_with_iid(owqs.as_ptr(), iid_val, ppv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::strings::from_wide;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_DWORD: u32 = 4;
    const REG_BINARY: u32 = 3;

    struct OwnedReg {
        trees: Vec<(HANDLE, String)>,
    }

    impl OwnedReg {
        fn new() -> Self {
            Self { trees: Vec::new() }
        }

        unsafe fn track(&mut self, root: HANDLE, subkey: &str) {
            self.trees.push((root, subkey.to_owned()));
        }

        unsafe fn set_sz(&mut self, root: HANDLE, subkey: &str, name: Option<&str>, val: &str) {
            let mut key: HANDLE = null_mut();
            let rc = reg::RegCreateKeyExW(
                root,
                to_wide_z(subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut key,
                null_mut(),
            );
            assert_eq!(rc, 0, "RegCreateKeyExW({subkey}) failed: {rc}");
            let name_w = name.map(to_wide_z);
            let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
            let w = to_wide_z(val);
            let rc2 = reg::RegSetValueExW(
                key,
                name_ptr,
                0,
                REG_SZ,
                w.as_ptr().cast(),
                (w.len() * 2) as u32,
            );
            let _ = reg::RegCloseKey(key);
            assert_eq!(rc2, 0);
        }

        unsafe fn set_dword(&mut self, root: HANDLE, subkey: &str, name: &str, val: u32) {
            let mut key: HANDLE = null_mut();
            let rc = reg::RegCreateKeyExW(
                root,
                to_wide_z(subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut key,
                null_mut(),
            );
            assert_eq!(rc, 0);
            let bytes = val.to_le_bytes();
            let rc2 = reg::RegSetValueExW(
                key,
                to_wide_z(name).as_ptr(),
                0,
                REG_DWORD,
                bytes.as_ptr(),
                4,
            );
            let _ = reg::RegCloseKey(key);
            assert_eq!(rc2, 0);
        }

        unsafe fn set_binary(&mut self, root: HANDLE, subkey: &str, name: &str, bytes: &[u8]) {
            let mut key: HANDLE = null_mut();
            let rc = reg::RegCreateKeyExW(
                root,
                to_wide_z(subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut key,
                null_mut(),
            );
            assert_eq!(rc, 0);
            let rc2 = reg::RegSetValueExW(
                key,
                to_wide_z(name).as_ptr(),
                0,
                REG_BINARY,
                bytes.as_ptr(),
                bytes.len() as u32,
            );
            let _ = reg::RegCloseKey(key);
            assert_eq!(rc2, 0);
        }
    }

    impl Drop for OwnedReg {
        fn drop(&mut self) {
            unsafe {
                for (root, sub) in self.trees.drain(..).rev() {
                    let _ = reg::RegDeleteTreeW(root, to_wide_z(&sub).as_ptr());
                }
            }
        }
    }

    unsafe fn take_wstr(ptr: LPWSTR) -> String {
        assert!(!ptr.is_null());
        let s = from_wide(ptr);
        CoTaskMemFree(ptr.cast());
        s
    }

    #[test]
    fn assoc_create_element_clsid_matrix_and_com_identity() {
        unsafe {
            // Unknown CLSID -> CLASS_E_CLASSNOTAVAILABLE.
            let unknown = guid("11111111-2222-3333-4444-555555555555");
            let mut out: LPVOID = 0x1234usize as LPVOID;
            assert_eq!(
                assoc_create_element(&unknown, &IID_IASSOCIATION_ELEMENT, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());

            // Null/bad pointers rejected safely.
            assert_eq!(
                assoc_create_element(&CLSID_ASSOC_SHELL_ELEMENT, &IID_IUnknown, null_mut()),
                E_POINTER
            );
            out = 0x1234usize as LPVOID;
            assert_eq!(
                assoc_create_element(null(), &IID_IUnknown, &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            out = 0x1234usize as LPVOID;
            assert_eq!(
                assoc_create_element(&CLSID_ASSOC_SHELL_ELEMENT, null(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            // Unsupported IID -> E_NOINTERFACE.
            out = 0x1234usize as LPVOID;
            assert_eq!(
                assoc_create_element(&CLSID_ASSOC_SHELL_ELEMENT, &unknown, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Verify all 19 retail CLSIDs instantiate and return exact retail GetClassID.
            let cases: &[(Guid, Guid)] = &[
                (CLSID_ASSOC_SHELL_ELEMENT, CLSID_ASSOC_SHELL_ELEMENT),
                (CLSID_ASSOC_PROGID_ELEMENT, CLSID_ASSOC_PROGID_ELEMENT),
                (
                    CLSID_ASSOC_PROGID_ELEMENT_IGNORE_UNKNOWN,
                    CLSID_ASSOC_PROGID_ELEMENT,
                ),
                (CLSID_ASSOC_FIXED_PROGID_ELEMENT, CLSID_ASSOC_PROGID_ELEMENT),
                (CLSID_ASSOC_PROTOCOL_ELEMENT, CLSID_ASSOC_PROGID_ELEMENT),
                (
                    CLSID_ASSOC_PROTOCOL_ELEMENT_IGNORE_UNKNOWN,
                    CLSID_ASSOC_PROGID_ELEMENT,
                ),
                (
                    CLSID_ASSOC_FIXED_PROGID_FOR_FILE_ELEMENT,
                    CLSID_ASSOC_PROGID_ELEMENT,
                ),
                (CLSID_ASSOC_CLSID_ELEMENT, CLSID_ASSOC_CLSID_ELEMENT),
                (CLSID_ASSOC_SYSTEM_ELEMENT, CLSID_ASSOC_SYSTEM_ELEMENT),
                (CLSID_ASSOC_PERCEIVED_ELEMENT, CLSID_ASSOC_PERCEIVED_ELEMENT),
                (
                    CLSID_ASSOC_APPLICATION_ELEMENT,
                    CLSID_ASSOC_APPLICATION_ELEMENT,
                ),
                (CLSID_ASSOC_FOLDER_ELEMENT, CLSID_ASSOC_FOLDER_ELEMENT),
                (CLSID_ASSOC_STAR_ELEMENT, CLSID_ASSOC_STAR_ELEMENT),
                (CLSID_ASSOC_CLIENT_ELEMENT, CLSID_ASSOC_CLIENT_ELEMENT),
                (CLSID_ASSOC_EXTENSION_ELEMENT, CLSID_ASSOC_EXTENSION_ELEMENT),
                (
                    CLSID_ASSOC_UNKNOWN_PROGID_ELEMENT,
                    CLSID_ASSOC_UNKNOWN_PROGID_ELEMENT,
                ),
                (CLSID_ASSOC_KIND_ELEMENT, CLSID_ASSOC_KIND_ELEMENT),
                (CLSID_ASSOC_LOCATION_ELEMENT, CLSID_ASSOC_LOCATION_ELEMENT),
                (
                    CLSID_ASSOC_SYNC_ROOT_SHELL_ELEMENT,
                    CLSID_ASSOC_SYNC_ROOT_SHELL_ELEMENT,
                ),
            ];

            for &(clsid, expected_cid) in cases {
                let mut ae: LPVOID = null_mut();
                assert_eq!(
                    assoc_create_element(&clsid, &IID_IASSOCIATION_ELEMENT, &mut ae),
                    S_OK
                );
                assert!(!ae.is_null());

                let mut unk1: LPVOID = null_mut();
                let mut unk2: LPVOID = null_mut();
                let mut ps2: LPVOID = null_mut();
                let mut init: LPVOID = null_mut();
                assert_eq!(com_call_qi(ae, &IID_IUnknown, &mut unk1), S_OK);
                assert_eq!(com_call_qi(ae, &IID_IPERSIST_STRING2, &mut ps2), S_OK);
                assert_eq!(com_call_qi(ps2, &IID_IUnknown, &mut unk2), S_OK);
                assert_eq!(
                    unk1, unk2,
                    "COM IUnknown identity must hold across tear-offs"
                );
                assert_eq!(
                    com_call_qi(ae, &IID_IINITIALIZE_ASSOCIATIONS, &mut init),
                    S_OK
                );

                // IPersist::GetClassID (slot 3) with unaligned buffer.
                let mut cid_raw = [0xAAu8; 18];
                let cid_ptr = cid_raw.as_mut_ptr().add(1).cast::<Guid>();
                assert_eq!(com_call_slot(ps2, 3, cid_ptr as u64, 0, 0), S_OK);
                assert_eq!(cid_ptr.read_unaligned(), expected_cid);
                assert_eq!((cid_raw[0], cid_raw[17]), (0xAA, 0xAA));

                // GetString before SetString -> ERROR_NOT_FOUND (0x80070490).
                let mut s: LPWSTR = 0x4567usize as LPWSTR;
                assert_eq!(
                    com_call_slot(ps2, 5, &mut s as *mut LPWSTR as u64, 0, 0),
                    HRESULT_NOT_FOUND
                );
                assert!(s.is_null());

                // SetFlags / GetFlags roundtrip.
                assert_eq!(com_call_slot(init, 3, 0x1234_5678, 0, 0), S_OK);
                let mut flags_raw = [0x55u8; 6];
                let flags_ptr = flags_raw.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(com_call_slot(init, 4, flags_ptr as u64, 0, 0), S_OK);
                assert_eq!(flags_ptr.read_unaligned(), 0x1234_5678);

                // SyncRoot-only interface check.
                let mut sr: LPVOID = null_mut();
                let sr_hr = com_call_qi(ae, &IID_ISYNC_ROOT_STORAGE_PROVIDER_DATA, &mut sr);
                if clsid == CLSID_ASSOC_SYNC_ROOT_SHELL_ELEMENT {
                    assert_eq!(sr_hr, S_OK);
                    let in_data: u64 = 0x1122_3344_5566_7788;
                    let mut out_data: u64 = 0;
                    assert_eq!(
                        com_call_slot(sr, 3, &in_data as *const u64 as u64, 0, 0),
                        S_OK
                    );
                    assert_eq!(
                        com_call_slot(sr, 4, &mut out_data as *mut u64 as u64, 0, 0),
                        S_OK
                    );
                    assert_eq!(out_data, in_data);
                    let _ = com_call_release(sr);
                } else {
                    assert_eq!(sr_hr, E_NOINTERFACE);
                    assert!(sr.is_null());
                }

                let _ = com_call_release(init);
                let _ = com_call_release(ps2);
                let _ = com_call_release(unk2);
                let _ = com_call_release(unk1);
                assert_eq!(com_call_release(ae), 0);
            }
        }
    }

    #[test]
    fn assoc_elem_create_for_key_queries_real_registry_and_verb_delegates() {
        unsafe {
            let mut reg_guard = OwnedReg::new();
            let root_sub = "PortElem226TestKey";
            reg_guard.track(HKCU, root_sub);

            let handler_guid = guid("a1b2c3d4-1122-3344-5566-778899aabbcc");
            let ext_guid = guid("deadbeef-1234-5678-9abc-def012345678");
            reg_guard.set_sz(
                HKCU,
                root_sub,
                Some("FriendlyTypeName"),
                "Element226 Sample",
            );
            reg_guard.set_sz(
                HKCU,
                &format!("{root_sub}\\DefaultIcon"),
                None,
                "sample.dll,-1",
            );
            reg_guard.set_sz(
                HKCU,
                &format!("{root_sub}\\Clsid"),
                None,
                "{A1B2C3D4-1122-3344-5566-778899AABBCC}",
            );
            reg_guard.set_sz(
                HKCU,
                &format!("{root_sub}\\ShellEx\\{{11111111-1111-1111-1111-111111111111}}"),
                None,
                "{DEADBEEF-1234-5678-9ABC-DEF012345678}",
            );
            reg_guard.set_dword(HKCU, root_sub, "EditFlags", 0x0001_0002);
            reg_guard.set_binary(HKCU, root_sub, "RawBlob", &[0x10, 0x20, 0x30, 0x40]);
            let mount = crate::path::tests::temp_mount(r"Q:\Element226");
            std::fs::write(mount.root.join("elem226app.exe"), []).unwrap();
            let temp_exe = r"Q:\Element226\elem226app.exe";
            let open_cmd = format!("\"{temp_exe}\" \"%1\"");
            reg_guard.set_sz(HKCU, &format!("{root_sub}\\shell"), None, "open");
            reg_guard.set_sz(
                HKCU,
                &format!("{root_sub}\\shell\\open\\command"),
                None,
                &open_cmd,
            );
            reg_guard.set_sz(
                HKCU,
                &format!("{root_sub}\\shell\\open"),
                Some("FriendlyAppName"),
                "Elem226 Viewer",
            );
            reg_guard.set_sz(
                HKCU,
                &format!("{root_sub}\\shell\\runas\\command"),
                None,
                "\"C:\\Tools\\admin226.exe\" \"%1\"",
            );

            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(HKCU, to_wide_z(root_sub).as_ptr(), 0, KEY_READ, &mut hkey),
                0
            );

            let mut ae: LPVOID = null_mut();
            assert_eq!(
                assoc_elem_create_for_key(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    hkey,
                    &IID_IASSOCIATION_ELEMENT,
                    &mut ae,
                ),
                S_OK
            );
            let _ = reg::RegCloseKey(hkey);
            assert!(!ae.is_null());

            // QueryString: FriendlyTypeName, DefaultIcon, direct value.
            let mut s: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQNS_FRIENDLYTYPENAME as u64,
                    0,
                    &mut s as *mut LPWSTR as u64
                ),
                S_OK
            );
            assert_eq!(take_wstr(s), "Element226 Sample");

            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQNS_DEFAULTICON as u64,
                    0,
                    &mut s as *mut LPWSTR as u64
                ),
                S_OK
            );
            assert_eq!(take_wstr(s), "sample.dll,-1");

            // QueryDword: AQ_DIRECT EditFlags.
            let mut dw = 0u32;
            let ef = to_wide_z("EditFlags");
            assert_eq!(
                com_call_slot(
                    ae,
                    4,
                    AQ_DIRECT as u64,
                    ef.as_ptr() as u64,
                    &mut dw as *mut u32 as u64,
                ),
                S_OK
            );
            assert_eq!(dw, 0x0001_0002);

            // QueryGuid: Clsid (0x470003) and ShellEx\%s (0x81470002).
            let mut g = Guid::ZERO;
            assert_eq!(
                com_call_slot(ae, 5, 0x0047_0003u64, 0, &mut g as *mut Guid as u64),
                S_OK
            );
            assert_eq!(g, handler_guid);

            let shx = to_wide_z("{11111111-1111-1111-1111-111111111111}");
            g = Guid::ZERO;
            assert_eq!(
                com_call_slot(
                    ae,
                    5,
                    0x8147_0002u64,
                    shx.as_ptr() as u64,
                    &mut g as *mut Guid as u64,
                ),
                S_OK
            );
            assert_eq!(g, ext_guid);

            // QueryExists + missing value maps to ERROR_NO_ASSOCIATION.
            assert_eq!(
                com_call_slot(ae, 6, AQ_DIRECT as u64, ef.as_ptr() as u64, 0),
                S_OK
            );
            let missing = to_wide_z("NoSuchValue226");
            assert_eq!(
                com_call_slot(ae, 6, AQ_DIRECT as u64, missing.as_ptr() as u64, 0),
                HRESULT_NO_ASSOCIATION
            );

            // QueryDirect: FLAGGED_BYTE_BLOB layout [fFlags:u32, clSize:u32, abData...].
            let mut blob: LPVOID = null_mut();
            let rb = to_wide_z("RawBlob");
            assert_eq!(
                com_call_slot(
                    ae,
                    7,
                    AQ_DIRECT as u64,
                    rb.as_ptr() as u64,
                    &mut blob as *mut LPVOID as u64,
                ),
                S_OK
            );
            assert!(!blob.is_null());
            let bptr = blob.cast::<u32>();
            assert_eq!(bptr.read_unaligned(), REG_BINARY);
            assert_eq!(bptr.add(1).read_unaligned(), 4);
            let data_slice = std::slice::from_raw_parts(bptr.add(2).cast::<u8>(), 4);
            assert_eq!(data_slice, &[0x10, 0x20, 0x30, 0x40]);
            CoTaskMemFree(blob);

            // Verb queries via default verb (NULL) and explicit verb ("open", "runas").
            assert_eq!(
                com_call_slot(ae, 3, AQVS_COMMAND as u64, 0, &mut s as *mut LPWSTR as u64),
                S_OK
            );
            assert_eq!(take_wstr(s), open_cmd);

            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQVS_APPLICATION_PATH as u64,
                    0,
                    &mut s as *mut LPWSTR as u64
                ),
                S_OK
            );
            assert_eq!(
                take_wstr(s).to_ascii_lowercase(),
                temp_exe.to_ascii_lowercase()
            );

            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQVS_DDEAPPLICATION as u64,
                    0,
                    &mut s as *mut LPWSTR as u64
                ),
                S_OK
            );
            assert_eq!(take_wstr(s).to_ascii_lowercase(), "elem226app");

            // runas points at a nonexistent quoted path: AQVS_APPLICATION_PATH fails while
            // AQVS_APPLICATION_ICON succeeds (retail options=1 parity).
            let runas = to_wide_z("runas");
            assert!(
                com_call_slot(
                    ae,
                    3,
                    AQVS_APPLICATION_PATH as u64,
                    runas.as_ptr() as u64,
                    &mut s as *mut LPWSTR as u64,
                ) < 0
            );
            assert!(s.is_null());
            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQVS_APPLICATION_ICON as u64,
                    runas.as_ptr() as u64,
                    &mut s as *mut LPWSTR as u64,
                ),
                S_OK
            );
            assert_eq!(take_wstr(s), "C:\\Tools\\admin226.exe");

            assert_eq!(
                com_call_slot(ae, 3, AQVS_DDETOPIC as u64, 0, &mut s as *mut LPWSTR as u64),
                S_OK
            );
            assert_eq!(take_wstr(s), "System");

            assert_eq!(
                com_call_slot(ae, 3, AQVS_VERB as u64, 0, &mut s as *mut LPWSTR as u64),
                S_OK
            );
            assert_eq!(take_wstr(s), "open");

            // runas verb implies Elevate exists (0x02020011) and IsolatedCommand falls back to command.
            assert_eq!(
                com_call_slot(ae, 6, AQVS_ELEVATE as u64, runas.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQVS_ISOLATED_COMMAND as u64,
                    runas.as_ptr() as u64,
                    &mut s as *mut LPWSTR as u64,
                ),
                S_OK
            );
            assert_eq!(take_wstr(s), "\"C:\\Tools\\admin226.exe\" \"%1\"");

            // Nonexistent verb returns ERROR_NO_ASSOCIATION and does NOT create registry subkey!
            let bogus_verb = to_wide_z("nonexistent226");
            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQVS_COMMAND as u64,
                    bogus_verb.as_ptr() as u64,
                    &mut s as *mut LPWSTR as u64,
                ),
                HRESULT_NO_ASSOCIATION
            );
            assert!(s.is_null());
            assert!(!reg_has_subkey(
                HKCU,
                &format!("{root_sub}\\shell\\nonexistent226")
            ));

            // QueryObject(AQVO_SHELLVERB_DELEGATE) returns CAssocShellVerbElement (no IPersistString2).
            let mut verb_ae: LPVOID = null_mut();
            let open_w = to_wide_z("open");
            assert_eq!(
                com_call_slot_raw(
                    ae,
                    8,
                    &[
                        AQVO_SHELLVERB_DELEGATE as u64,
                        open_w.as_ptr() as u64,
                        &IID_IASSOCIATION_ELEMENT as *const Guid as u64,
                        &mut verb_ae as *mut LPVOID as u64,
                    ],
                )
                .unwrap() as u32 as HRESULT,
                S_OK
            );
            assert!(!verb_ae.is_null());
            let mut verb_ps2: LPVOID = null_mut();
            assert_eq!(
                com_call_qi(verb_ae, &IID_IPERSIST_STRING2, &mut verb_ps2),
                E_NOINTERFACE
            );
            assert!(verb_ps2.is_null());
            let _ = com_call_release(verb_ae);

            // Second SetSource on already-bound element -> E_UNEXPECTED.
            let mut owqs: LPVOID = null_mut();
            assert_eq!(
                com_call_qi(ae, &IID_IOBJECT_WITH_QUERY_SOURCE, &mut owqs),
                S_OK
            );
            let mut qs: LPVOID = null_mut();
            assert_eq!(
                com_call_slot(
                    owqs,
                    4,
                    &IID_IQUERY_SOURCE as *const Guid as u64,
                    &mut qs as *mut LPVOID as u64,
                    0,
                ),
                S_OK
            );
            assert!(!qs.is_null());
            assert_eq!(com_call_slot(owqs, 3, qs as u64, 0, 0), E_UNEXPECTED);
            let _ = com_call_release(qs);
            let _ = com_call_release(owqs);
            assert_eq!(com_call_release(ae), 0);

            // Invalid HKEY -> failure HRESULT.
            let mut bad_out: LPVOID = 0x1234usize as LPVOID;
            let bad_hr = assoc_elem_create_for_key(
                &CLSID_ASSOC_SHELL_ELEMENT,
                null_mut(),
                &IID_IASSOCIATION_ELEMENT,
                &mut bad_out,
            );
            assert!(bad_hr < 0);
            assert!(bad_out.is_null());
        }
    }

    #[test]
    fn progid_extension_curver_and_custom_query_source_revalidation() {
        unsafe {
            let mut reg_guard = OwnedReg::new();
            let ext = ".portelem226";
            let prog_old = "PortElem226.Old";
            let prog_new = "PortElem226.New";
            reg_guard.track(HKCR, ext);
            reg_guard.track(HKCR, prog_old);
            reg_guard.track(HKCR, prog_new);

            reg_guard.set_sz(HKCR, ext, None, prog_old);
            reg_guard.set_sz(HKCR, &format!("{prog_old}\\CurVer"), None, prog_new);
            reg_guard.set_sz(
                HKCR,
                prog_new,
                Some("FriendlyTypeName"),
                "CurVer Target Type",
            );
            reg_guard.set_sz(
                HKCR,
                &format!("{prog_new}\\shell\\open\\command"),
                None,
                "\"C:\\Tools\\new226.exe\" \"%1\"",
            );

            let mut ps2: LPVOID = null_mut();
            assert_eq!(
                assoc_create_element(&CLSID_ASSOC_PROGID_ELEMENT, &IID_IPERSIST_STRING2, &mut ps2),
                S_OK
            );
            let ext_w = to_wide_z(ext);
            assert_eq!(com_call_slot(ps2, 4, ext_w.as_ptr() as u64, 0, 0), S_OK);
            let mut got_key: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(ps2, 5, &mut got_key as *mut LPWSTR as u64, 0, 0),
                S_OK
            );
            assert_eq!(take_wstr(got_key), ext);

            let mut ae: LPVOID = null_mut();
            assert_eq!(com_call_qi(ps2, &IID_IASSOCIATION_ELEMENT, &mut ae), S_OK);
            let mut s: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(
                    ae,
                    3,
                    AQNS_FRIENDLYTYPENAME as u64,
                    0,
                    &mut s as *mut LPWSTR as u64
                ),
                S_OK
            );
            assert_eq!(take_wstr(s), "CurVer Target Type");

            // AQE_ISDEFAULT (0x20007) -> S_OK, AQE_ISUSERDEFAULT (0x20006) -> S_FALSE.
            assert_eq!(com_call_slot(ae, 6, AQE_ISDEFAULT as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(ae, 6, AQE_ISUSERDEFAULT as u64, 0, 0),
                S_FALSE
            );

            let _ = com_call_release(ae);
            assert_eq!(com_call_release(ps2), 0);

            // Custom mock IQuerySource whose slot 4 gets tampered mid-lifetime.
            #[repr(C)]
            struct MockQs {
                vtbl: *const usize,
                refs: AtomicU32,
                tamper_next: AtomicBool,
                good_vtbl: [usize; 11],
                bad_vtbl: [usize; 11],
            }

            unsafe extern "win64" fn mock_qi(
                this: *mut MockQs,
                riid: *const Guid,
                ppv: *mut LPVOID,
            ) -> HRESULT {
                let iid = riid.read_unaligned();
                if iid == IID_IUnknown || iid == IID_IQUERY_SOURCE {
                    (*this).refs.fetch_add(1, Ordering::AcqRel);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    ppv.write_unaligned(null_mut());
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn mock_addref(this: *mut MockQs) -> u32 {
                (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
            }
            unsafe extern "win64" fn mock_release(this: *mut MockQs) -> u32 {
                (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
            }
            unsafe extern "win64" fn mock_qstr(
                this: *mut MockQs,
                _sub: LPCWSTR,
                _val: LPCWSTR,
                out: *mut LPWSTR,
            ) -> HRESULT {
                if (*this).tamper_next.swap(true, Ordering::AcqRel) {
                    return E_FAIL;
                }
                (*this).vtbl = (*this).bad_vtbl.as_ptr();
                write_cotask_wide_out(out, "FirstMockValue")
            }

            let mut mock = Box::new(MockQs {
                vtbl: null(),
                refs: AtomicU32::new(1),
                tamper_next: AtomicBool::new(false),
                good_vtbl: [0; 11],
                bad_vtbl: [0; 11],
            });
            mock.good_vtbl[0] = mock_qi as *const () as usize;
            mock.good_vtbl[1] = mock_addref as *const () as usize;
            mock.good_vtbl[2] = mock_release as *const () as usize;
            mock.good_vtbl[4] = mock_qstr as *const () as usize;
            crate::com::register_vtable_ptrs(&mock.good_vtbl);
            static NON_EXEC_SENTINEL: AtomicU32 = AtomicU32::new(0xDEAD_BEEF);
            mock.bad_vtbl = mock.good_vtbl;
            mock.bad_vtbl[4] = (&NON_EXEC_SENTINEL as *const AtomicU32) as usize;
            mock.vtbl = mock.good_vtbl.as_ptr();

            let mut owqs: LPVOID = null_mut();
            assert_eq!(
                assoc_create_element(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    &IID_IOBJECT_WITH_QUERY_SOURCE,
                    &mut owqs,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(owqs, 3, (&raw mut *mock) as u64, 0, 0), S_OK);
            let mut elem_ae: LPVOID = null_mut();
            assert_eq!(
                com_call_qi(owqs, &IID_IASSOCIATION_ELEMENT, &mut elem_ae),
                S_OK
            );

            // First call succeeds and tampers slot 4 to non-executable address.
            let mut out_s: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(
                    elem_ae,
                    3,
                    AQ_DIRECT as u64,
                    0,
                    &mut out_s as *mut LPWSTR as u64,
                ),
                S_OK
            );
            assert_eq!(take_wstr(out_s), "FirstMockValue");

            // Second call revalidates slot 4 and rejects tampered target with E_POINTER!
            out_s = 0x1234usize as LPWSTR;
            assert_eq!(
                com_call_slot(
                    elem_ae,
                    3,
                    AQ_DIRECT as u64,
                    0,
                    &mut out_s as *mut LPWSTR as u64,
                ),
                E_POINTER
            );
            assert!(out_s.is_null());

            let _ = com_call_release(elem_ae);
            assert_eq!(com_call_release(owqs), 0);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn specialized_assoc_elements_resolve_registry_keys() {
        unsafe {
            let mut reg_guard = OwnedReg::new();
            let app_key = "Applications\\elem226tool.exe";
            let clsid_str = "{22600000-1111-2222-3333-444444444444}";
            let clsid_sub = format!("CLSID\\{clsid_str}");
            let sys_sub = "SystemFileAssociations\\.elem226sys";
            let kind_sub = "Kind.elem226kind";
            let loc_sub = "Software\\PortElem226Loc";
            let client_base = "SOFTWARE\\Clients\\Elem226Mail";
            let client_sub = "SOFTWARE\\Clients\\Elem226Mail\\DemoMailer";
            let proto = "elem226proto";
            let fixed_pg = "PortElem226.FixedFile";

            reg_guard.track(HKCR, app_key);
            reg_guard.track(HKCR, &clsid_sub);
            reg_guard.track(HKCR, sys_sub);
            reg_guard.track(HKCR, kind_sub);
            reg_guard.track(HKCU, loc_sub);
            reg_guard.track(HKCU, client_base);
            reg_guard.track(HKCR, proto);
            reg_guard.track(HKCR, fixed_pg);

            reg_guard.set_sz(HKCR, app_key, Some("FriendlyAppName"), "Elem226 Tool");
            reg_guard.set_sz(
                HKCR,
                &clsid_sub,
                Some("FriendlyTypeName"),
                "Elem226 Clsid Type",
            );
            reg_guard.set_sz(HKCR, sys_sub, Some("FriendlyTypeName"), "Elem226 Sys Type");
            reg_guard.set_sz(
                HKCR,
                kind_sub,
                Some("FriendlyTypeName"),
                "Elem226 Kind Type",
            );
            reg_guard.set_sz(HKCU, loc_sub, Some("FriendlyTypeName"), "Elem226 Loc Type");
            reg_guard.set_sz(HKCU, client_base, None, "DemoMailer");
            reg_guard.set_sz(
                HKCU,
                client_sub,
                Some("LocalizedString"),
                "Demo Mail Client",
            );
            reg_guard.set_sz(HKCR, proto, Some("FriendlyTypeName"), "Elem226 Protocol");
            reg_guard.set_sz(
                HKCR,
                fixed_pg,
                Some("FriendlyTypeName"),
                "Elem226 Fixed File",
            );

            let check_elem = |clsid: Guid, key: &str, aq: u32, expected: &str| {
                let mut init: LPVOID = null_mut();
                assert_eq!(
                    assoc_create_element(&clsid, &IID_IINITIALIZE_ASSOCIATIONS, &mut init),
                    S_OK
                );
                let kw = to_wide_z(key);
                assert_eq!(com_call_slot(init, 5, kw.as_ptr() as u64, 0, 0), S_OK);
                let mut ae: LPVOID = null_mut();
                assert_eq!(com_call_qi(init, &IID_IASSOCIATION_ELEMENT, &mut ae), S_OK);
                let mut s: LPWSTR = null_mut();
                assert_eq!(
                    com_call_slot(ae, 3, aq as u64, 0, &mut s as *mut LPWSTR as u64),
                    S_OK
                );
                assert_eq!(take_wstr(s), expected);
                let _ = com_call_release(ae);
                assert_eq!(com_call_release(init), 0);
            };

            check_elem(
                CLSID_ASSOC_APPLICATION_ELEMENT,
                "C:\\Apps\\elem226tool",
                AQVS_APPLICATION_FRIENDLYNAME,
                "Elem226 Tool",
            );
            check_elem(
                CLSID_ASSOC_CLSID_ELEMENT,
                clsid_str,
                AQNS_FRIENDLYTYPENAME,
                "Elem226 Clsid Type",
            );
            check_elem(
                CLSID_ASSOC_SYSTEM_ELEMENT,
                ".elem226sys",
                AQNS_FRIENDLYTYPENAME,
                "Elem226 Sys Type",
            );
            check_elem(
                CLSID_ASSOC_KIND_ELEMENT,
                "elem226kind",
                AQNS_FRIENDLYTYPENAME,
                "Elem226 Kind Type",
            );
            check_elem(
                CLSID_ASSOC_LOCATION_ELEMENT,
                loc_sub,
                AQNS_FRIENDLYTYPENAME,
                "Elem226 Loc Type",
            );
            check_elem(
                CLSID_ASSOC_CLIENT_ELEMENT,
                "Elem226Mail",
                AQNS_FRIENDLYTYPENAME,
                "Demo Mail Client",
            );
            check_elem(
                CLSID_ASSOC_PROTOCOL_ELEMENT,
                proto,
                AQVS_PROTOCOL,
                "elem226proto:",
            );
            check_elem(
                CLSID_ASSOC_FIXED_PROGID_FOR_FILE_ELEMENT,
                fixed_pg,
                AQVS_PROTOCOL,
                "file:",
            );

            // IgnoreUnknown rejects unregistered extension with ERROR_NO_ASSOCIATION.
            let mut init: LPVOID = null_mut();
            assert_eq!(
                assoc_create_element(
                    &CLSID_ASSOC_PROGID_ELEMENT_IGNORE_UNKNOWN,
                    &IID_IINITIALIZE_ASSOCIATIONS,
                    &mut init,
                ),
                S_OK
            );
            let miss_ext = to_wide_z(".no_such_ext_226");
            assert_eq!(
                com_call_slot(init, 5, miss_ext.as_ptr() as u64, 0, 0),
                HRESULT_NO_ASSOCIATION
            );
            assert_eq!(com_call_release(init), 0);
        }
    }

    #[test]
    fn forged_tampered_and_aliased_outputs_rejected() {
        unsafe {
            // 1. Forged stack objects mimicking element (5 slots) and verb (2 slots) headers.
            let mut forged_elem = [
                obj_with_qs_vtable(),
                assoc_elem_vtable(),
                persist_str2_vtable(),
                init_assoc_vtable(),
                sync_root_data_vtable(),
            ];
            let f_owqs = forged_elem.as_mut_ptr().cast::<c_void>();
            let f_ae = forged_elem.as_mut_ptr().add(1).cast::<c_void>();
            let f_ps2 = forged_elem.as_mut_ptr().add(2).cast::<c_void>();
            let f_init = forged_elem.as_mut_ptr().add(3).cast::<c_void>();
            let f_sr = forged_elem.as_mut_ptr().add(4).cast::<c_void>();

            let mut out: LPVOID = 0x1234usize as LPVOID;
            assert_eq!(elem_qi(f_owqs, &IID_IUnknown, &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(elem_addref(f_owqs), 0);
            assert_eq!(elem_release(f_owqs), 0);
            assert_eq!(elem_set_source(f_owqs, f_owqs), E_POINTER);
            out = 0x1234usize as LPVOID;
            assert_eq!(
                elem_get_source(f_owqs, &IID_IQUERY_SOURCE, &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            let mut s: LPWSTR = 0x1234usize as LPWSTR;
            assert_eq!(
                assoc_query_string(f_ae, AQ_DIRECT, null(), &mut s),
                E_POINTER
            );
            assert!(s.is_null());
            let mut dw = 99u32;
            assert_eq!(
                assoc_query_dword(f_ae, AQ_DIRECT, null(), &mut dw),
                E_POINTER
            );
            assert_eq!(dw, 0);
            let mut g = CLSID_ASSOC_SHELL_ELEMENT;
            assert_eq!(assoc_query_guid(f_ae, AQ_DIRECT, null(), &mut g), E_POINTER);
            assert_eq!(g, Guid::ZERO);
            assert_eq!(assoc_query_exists(f_ae, AQ_DIRECT, null()), E_POINTER);
            out = 0x1234usize as LPVOID;
            assert_eq!(
                assoc_query_direct(f_ae, AQ_DIRECT, null(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            out = 0x1234usize as LPVOID;
            assert_eq!(
                assoc_query_object(
                    f_ae,
                    AQVO_SHELLVERB_DELEGATE,
                    null(),
                    &IID_IUnknown,
                    &mut out
                ),
                E_POINTER
            );
            assert!(out.is_null());

            let mut cid = Guid::ZERO;
            assert_eq!(persist_get_class_id(f_ps2, &mut cid), E_POINTER);
            assert_eq!(
                persist_set_string(f_ps2, to_wide_z("x").as_ptr()),
                E_POINTER
            );
            s = 0x1234usize as LPWSTR;
            assert_eq!(persist_get_string(f_ps2, &mut s), E_POINTER);
            assert!(s.is_null());

            assert_eq!(init_set_flags(f_init, 1), E_POINTER);
            assert_eq!(init_get_flags(f_init, &mut dw), E_POINTER);
            assert_eq!(init_set_key(f_init, to_wide_z("x").as_ptr()), E_POINTER);

            let sr_val = 42u64;
            let mut sr_out = 0u64;
            assert_eq!(sync_root_set_data(f_sr, &sr_val), E_POINTER);
            assert_eq!(sync_root_get_data(f_sr, &mut sr_out), E_POINTER);

            let mut forged_verb = [verb_obj_with_qs_vtable(), verb_assoc_elem_vtable()];
            let fv_owqs = forged_verb.as_mut_ptr().cast::<c_void>();
            let fv_ae = forged_verb.as_mut_ptr().add(1).cast::<c_void>();
            out = 0x1234usize as LPVOID;
            assert_eq!(verb_qi(fv_owqs, &IID_IUnknown, &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(verb_addref(fv_owqs), 0);
            assert_eq!(verb_release(fv_owqs), 0);
            assert_eq!(verb_set_source(fv_owqs, fv_owqs), E_POINTER);
            out = 0x1234usize as LPVOID;
            assert_eq!(
                verb_get_source(fv_owqs, &IID_IQUERY_SOURCE, &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(verb_assoc_addref(fv_ae), 0);
            assert_eq!(verb_assoc_release(fv_ae), 0);
            s = 0x1234usize as LPWSTR;
            assert_eq!(
                verb_assoc_query_string(fv_ae, AQ_DIRECT, null(), &mut s),
                E_POINTER
            );
            assert!(s.is_null());
            assert_eq!(verb_assoc_query_exists(fv_ae, AQ_DIRECT, null()), E_POINTER);

            // 2. Real Shell element: cross-slot probe, non-SyncRoot +32 probe, self-SetSource,
            //    output aliasing against ELEMENTS and VERBS, input/output aliasing, and header tamper.
            let mut reg_guard = OwnedReg::new();
            let root_sub = "PortElem226AliasKey";
            reg_guard.track(HKCU, root_sub);
            reg_guard.set_sz(
                HKCU,
                &format!("{root_sub}\\shell\\open\\command"),
                None,
                "\"C:\\Tools\\alias226.exe\" \"%1\"",
            );
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(HKCU, to_wide_z(root_sub).as_ptr(), 0, KEY_READ, &mut hkey),
                0
            );
            let mut owqs: LPVOID = null_mut();
            assert_eq!(
                assoc_elem_create_for_key(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    hkey,
                    &IID_IOBJECT_WITH_QUERY_SOURCE,
                    &mut owqs,
                ),
                S_OK
            );
            let _ = reg::RegCloseKey(hkey);

            let mut ae: LPVOID = null_mut();
            let mut ps2: LPVOID = null_mut();
            let mut init: LPVOID = null_mut();
            assert_eq!(com_call_qi(owqs, &IID_IASSOCIATION_ELEMENT, &mut ae), S_OK);
            assert_eq!(com_call_qi(owqs, &IID_IPERSIST_STRING2, &mut ps2), S_OK);
            assert_eq!(
                com_call_qi(owqs, &IID_IINITIALIZE_ASSOCIATIONS, &mut init),
                S_OK
            );

            // Cross-interface confusion and non-SyncRoot slot +32 probe rejected.
            assert_eq!(assoc_query_exists(owqs, AQ_DIRECT, null()), E_POINTER);
            let bad_sr = owqs.byte_add(ELEM_SLOT_SYNC_ROOT * SLOT_STRIDE);
            assert_eq!(sync_root_addref(bad_sr), 0);
            assert_eq!(sync_root_release(bad_sr), 0);
            assert_eq!(sync_root_set_data(bad_sr, &sr_val), E_POINTER);
            assert_eq!(sync_root_get_data(bad_sr, &mut sr_out), E_POINTER);

            // Self-referential SetSource on an unbound element rejected with E_INVALIDARG.
            let mut unbound: LPVOID = null_mut();
            assert_eq!(
                assoc_create_element(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    &IID_IOBJECT_WITH_QUERY_SOURCE,
                    &mut unbound,
                ),
                S_OK
            );
            assert_eq!(elem_set_source(unbound, unbound), E_INVALIDARG);
            assert_eq!(elem_set_source(unbound, ae), E_INVALIDARG);
            assert_eq!(com_call_release(unbound), 0);

            // Create a real verb delegate in VERBS to test cross-table output aliasing too.
            let mut verb_ae: LPVOID = null_mut();
            let open_w = to_wide_z("open");
            assert_eq!(
                com_call_slot_raw(
                    ae,
                    8,
                    &[
                        AQVO_SHELLVERB_DELEGATE as u64,
                        open_w.as_ptr() as u64,
                        &IID_IASSOCIATION_ELEMENT as *const Guid as u64,
                        &mut verb_ae as *mut LPVOID as u64,
                    ],
                )
                .unwrap() as u32 as HRESULT,
                S_OK
            );
            assert!(!verb_ae.is_null());

            // Output aliasing onto live ELEMENTS / VERBS headers rejected without corrupting headers.
            let saved_owqs_vt = owqs.cast::<usize>().read_unaligned();
            let saved_verb_vt = verb_ae.cast::<usize>().read_unaligned();
            assert_eq!(
                assoc_create_element(&CLSID_ASSOC_SHELL_ELEMENT, &IID_IUnknown, owqs.cast()),
                E_POINTER
            );
            assert_eq!(
                assoc_elem_create_for_key(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    HKCU,
                    &IID_IUnknown,
                    ae.cast(),
                ),
                E_POINTER
            );
            assert_eq!(com_call_qi(ae, &IID_IUnknown, ae.cast()), E_POINTER);
            assert_eq!(com_call_qi(ae, &IID_IUnknown, owqs.cast()), E_POINTER);
            assert_eq!(com_call_qi(ae, &IID_IUnknown, verb_ae.cast()), E_POINTER);
            assert_eq!(
                com_call_qi(verb_ae, &IID_IUnknown, verb_ae.cast()),
                E_POINTER
            );
            assert_eq!(com_call_qi(verb_ae, &IID_IUnknown, owqs.cast()), E_POINTER);
            assert_eq!(
                com_call_qi(ae, &IID_IUnknown, (ae as *mut u8).sub(4).cast()),
                E_POINTER
            );
            assert_eq!(persist_get_class_id(ps2, owqs.cast()), E_POINTER);
            assert_eq!(init_get_flags(init, owqs.cast()), E_POINTER);
            assert_eq!(
                assoc_query_string(ae, AQ_DIRECT, null(), owqs.cast()),
                E_POINTER
            );
            assert_eq!(
                assoc_query_dword(ae, AQ_DIRECT, null(), owqs.cast()),
                E_POINTER
            );
            assert_eq!(
                assoc_query_guid(ae, AQ_DIRECT, null(), owqs.cast()),
                E_POINTER
            );
            assert_eq!(
                assoc_query_direct(ae, AQ_DIRECT, null(), owqs.cast()),
                E_POINTER
            );
            assert_eq!(
                verb_assoc_query_string(verb_ae, AQ_DIRECT, null(), owqs.cast()),
                E_POINTER
            );
            assert_eq!(owqs.cast::<usize>().read_unaligned(), saved_owqs_vt);
            assert_eq!(verb_ae.cast::<usize>().read_unaligned(), saved_verb_vt);

            // Input/output aliasing (riid == ppv in valid guest buffer) snapshots riid before zeroing.
            let mut alias_buf = IID_IASSOCIATION_ELEMENT;
            let alias_riid = &raw const alias_buf;
            let alias_ppv = (&raw mut alias_buf).cast::<LPVOID>();
            assert_eq!(elem_qi(owqs, alias_riid, alias_ppv), S_OK);
            let aliased_ae = alias_ppv.read_unaligned();
            assert_eq!(aliased_ae, ae);
            let _ = com_call_release(aliased_ae);

            // Tampered private header immediately rejected; restoring allows clean release.
            owqs.cast::<usize>().write_unaligned(0xDEAD_BEEF);
            assert_eq!(elem_addref(owqs), 0);
            assert_eq!(elem_release(owqs), 0);
            assert_eq!(assoc_query_exists(ae, AQ_DIRECT, null()), E_POINTER);
            owqs.cast::<usize>().write_unaligned(saved_owqs_vt);

            assert_eq!(com_call_release(verb_ae), 0);
            let _ = com_call_release(init);
            let _ = com_call_release(ps2);
            let _ = com_call_release(ae);
            assert_eq!(com_call_release(owqs), 0);
            assert!(!ELEMENTS.contains(owqs as usize));
        }
    }

    #[test]
    fn reentrancy_release_out_protect_and_recursion_bound() {
        unsafe {
            #[repr(C)]
            struct ReentrantMockQs {
                vtbl: *const usize,
                refs: AtomicU32,
                mode: AtomicU32,
                target_elem: LPVOID,
                target_init: LPVOID,
                target_owqs: LPVOID,
                alt_source: LPVOID,
                protect_page: LPVOID,
                observed_flags: AtomicU32,
                depth_hits: AtomicU32,
            }

            unsafe extern "win64" fn rmq_qi(
                this: *mut ReentrantMockQs,
                riid: *const Guid,
                ppv: *mut LPVOID,
            ) -> HRESULT {
                let iid = riid.read_unaligned();
                if iid == IID_IUnknown || iid == IID_IQUERY_SOURCE {
                    (*this).refs.fetch_add(1, Ordering::AcqRel);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    ppv.write_unaligned(null_mut());
                    E_NOINTERFACE
                }
            }

            unsafe extern "win64" fn rmq_addref(this: *mut ReentrantMockQs) -> u32 {
                let next = (*this).refs.fetch_add(1, Ordering::AcqRel) + 1;
                if (*this).mode.load(Ordering::Acquire) == 5 {
                    (*this).mode.store(0, Ordering::Release);
                    let hr = com_call_slot((*this).target_owqs, 3, (*this).alt_source as u64, 0, 0);
                    assert_eq!(hr, S_OK);
                }
                next
            }

            unsafe extern "win64" fn rmq_release(this: *mut ReentrantMockQs) -> u32 {
                (*this)
                    .refs
                    .fetch_sub(1, Ordering::AcqRel)
                    .saturating_sub(1)
            }

            unsafe extern "win64" fn rmq_qstr(
                this: *mut ReentrantMockQs,
                _sub: LPCWSTR,
                _val: LPCWSTR,
                out: *mut LPWSTR,
            ) -> HRESULT {
                let m = &*this;
                match m.mode.load(Ordering::Acquire) {
                    1 => {
                        // Reentrant SetFlags/GetFlags + single nested QueryString: must not deadlock.
                        m.mode.store(0, Ordering::Release);
                        assert_eq!(com_call_slot(m.target_init, 3, 0x1337_BEEF, 0, 0), S_OK);
                        let mut f = 0u32;
                        assert_eq!(
                            com_call_slot(m.target_init, 4, &mut f as *mut u32 as u64, 0, 0),
                            S_OK
                        );
                        m.observed_flags.store(f, Ordering::Release);
                        let mut nested: LPWSTR = null_mut();
                        assert_eq!(
                            com_call_slot(
                                m.target_elem,
                                3,
                                AQ_DIRECT as u64,
                                0,
                                &mut nested as *mut LPWSTR as u64,
                            ),
                            S_OK
                        );
                        assert_eq!(take_wstr(nested), "NormalMock");
                        write_cotask_wide_out(out, "OuterReentrantOk")
                    }
                    2 => {
                        // Drop caller's last external reference during callback.
                        m.mode.store(0, Ordering::Release);
                        assert_eq!(com_call_release(m.target_elem), 0);
                        write_cotask_wide_out(out, "SurvivedRelease")
                    }
                    3 => {
                        // Revoke output page writeability during callback.
                        m.mode.store(0, Ordering::Release);
                        let mut old = 0u32;
                        assert_ne!(
                            VirtualProtect(m.protect_page, 0x4000, PAGE_NOACCESS, &mut old),
                            0
                        );
                        write_cotask_wide_out(out, "AfterNoAccess")
                    }
                    4 => {
                        // Unbounded recursive QueryString: bounded by MAX_RECURSION_DEPTH.
                        m.depth_hits.fetch_add(1, Ordering::AcqRel);
                        let mut nested: LPWSTR = null_mut();
                        let hr = com_call_slot(
                            m.target_elem,
                            3,
                            AQ_DIRECT as u64,
                            0,
                            &mut nested as *mut LPWSTR as u64,
                        );
                        if !nested.is_null() {
                            CoTaskMemFree(nested.cast());
                        }
                        hr
                    }
                    _ => write_cotask_wide_out(out, "NormalMock"),
                }
            }

            unsafe extern "win64" fn rmq_open_source(
                this: *mut ReentrantMockQs,
                _sub: LPCWSTR,
                out: *mut LPVOID,
            ) -> HRESULT {
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                out.write_unaligned(this.cast());
                S_OK
            }

            static RMQ_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
            let vtbl = register_vtable_once(&RMQ_VTBL, || {
                [
                    rmq_qi as *const () as usize,
                    rmq_addref as *const () as usize,
                    rmq_release as *const () as usize,
                    0,
                    rmq_qstr as *const () as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    rmq_open_source as *const () as usize,
                ]
            });

            let make_mock = || {
                Box::new(ReentrantMockQs {
                    vtbl,
                    refs: AtomicU32::new(1),
                    mode: AtomicU32::new(0),
                    target_elem: null_mut(),
                    target_init: null_mut(),
                    target_owqs: null_mut(),
                    alt_source: null_mut(),
                    protect_page: null_mut(),
                    observed_flags: AtomicU32::new(0),
                    depth_hits: AtomicU32::new(0),
                })
            };

            // (a) Reentrant SetFlags/GetFlags + nested QueryString (no lock held across callback).
            let mut mock = make_mock();
            let mut owqs: LPVOID = null_mut();
            assert_eq!(
                assoc_create_element(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    &IID_IOBJECT_WITH_QUERY_SOURCE,
                    &mut owqs,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(owqs, 3, (&raw mut *mock) as u64, 0, 0), S_OK);
            let mut ae: LPVOID = null_mut();
            let mut init: LPVOID = null_mut();
            assert_eq!(com_call_qi(owqs, &IID_IASSOCIATION_ELEMENT, &mut ae), S_OK);
            assert_eq!(
                com_call_qi(owqs, &IID_IINITIALIZE_ASSOCIATIONS, &mut init),
                S_OK
            );

            mock.target_elem = ae;
            mock.target_init = init;
            mock.mode.store(1, Ordering::Release);
            let mut s: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(ae, 3, AQ_DIRECT as u64, 0, &mut s as *mut LPWSTR as u64),
                S_OK
            );
            assert_eq!(take_wstr(s), "OuterReentrantOk");
            assert_eq!(mock.observed_flags.load(Ordering::Acquire), 0x1337_BEEF);

            // (b) Reentrant VirtualProtect(PAGE_NOACCESS) on output pointer rejected after callback.
            let out_page =
                VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!out_page.is_null());
            mock.protect_page = out_page;
            mock.mode.store(3, Ordering::Release);
            assert_eq!(
                com_call_slot(ae, 3, AQ_DIRECT as u64, 0, out_page as u64),
                E_POINTER
            );
            assert_ne!(VirtualFree(out_page, 0, MEM_RELEASE), 0);

            // (c) Unbounded recursive QueryString bounded cleanly at MAX_RECURSION_DEPTH.
            mock.depth_hits.store(0, Ordering::Release);
            mock.mode.store(4, Ordering::Release);
            s = 0x1234usize as LPWSTR;
            assert_eq!(
                com_call_slot(ae, 3, AQ_DIRECT as u64, 0, &mut s as *mut LPWSTR as u64),
                E_FAIL
            );
            assert!(s.is_null());
            assert_eq!(mock.depth_hits.load(Ordering::Acquire), MAX_RECURSION_DEPTH);
            // Depth resets cleanly after unwind.
            mock.mode.store(0, Ordering::Release);
            assert_eq!(
                com_call_slot(ae, 3, AQ_DIRECT as u64, 0, &mut s as *mut LPWSTR as u64),
                S_OK
            );
            assert_eq!(take_wstr(s), "NormalMock");

            // (d) Reentrant Release dropping last external ref of AssocElement keeps Arc alive.
            let _ = com_call_release(init);
            let _ = com_call_release(owqs);
            mock.target_elem = ae;
            mock.mode.store(2, Ordering::Release);
            s = null_mut();
            assert_eq!(
                com_call_slot(ae, 3, AQ_DIRECT as u64, 0, &mut s as *mut LPWSTR as u64),
                S_OK
            );
            assert_eq!(take_wstr(s), "SurvivedRelease");
            assert!(!ELEMENTS.contains(owqs as usize));
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);

            // (e) Reentrant Release dropping last external ref of VerbElement keeps Arc alive.
            let mut owqs2: LPVOID = null_mut();
            assert_eq!(
                assoc_create_element(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    &IID_IOBJECT_WITH_QUERY_SOURCE,
                    &mut owqs2,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(owqs2, 3, (&raw mut *mock) as u64, 0, 0), S_OK);
            let mut ae2: LPVOID = null_mut();
            assert_eq!(
                com_call_qi(owqs2, &IID_IASSOCIATION_ELEMENT, &mut ae2),
                S_OK
            );
            let mut verb_ae: LPVOID = null_mut();
            let open_w = to_wide_z("open");
            assert_eq!(
                com_call_slot_raw(
                    ae2,
                    8,
                    &[
                        AQVO_SHELLVERB_DELEGATE as u64,
                        open_w.as_ptr() as u64,
                        &IID_IASSOCIATION_ELEMENT as *const Guid as u64,
                        &mut verb_ae as *mut LPVOID as u64,
                    ],
                )
                .unwrap() as u32 as HRESULT,
                S_OK
            );
            let verb_base = (verb_ae as usize) - SLOT_STRIDE;
            assert!(VERBS.contains(verb_base));
            let _ = com_call_release(ae2);
            let _ = com_call_release(owqs2); // parent kept alive solely by verb_ae
            assert!(ELEMENTS.contains(owqs2 as usize));

            mock.target_elem = verb_ae;
            mock.mode.store(2, Ordering::Release);
            s = null_mut();
            assert_eq!(
                com_call_slot(
                    verb_ae,
                    3,
                    AQ_DIRECT as u64,
                    0,
                    &mut s as *mut LPWSTR as u64
                ),
                S_OK
            );
            assert_eq!(take_wstr(s), "SurvivedRelease");
            assert!(!VERBS.contains(verb_base));
            assert!(!ELEMENTS.contains(owqs2 as usize));
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);

            // (f) Reentrant SetSource inside AddRef: no deadlock, outer returns E_UNEXPECTED.
            let mut mock_a = make_mock();
            let mut mock_b = make_mock();
            let mut owqs3: LPVOID = null_mut();
            assert_eq!(
                assoc_create_element(
                    &CLSID_ASSOC_SHELL_ELEMENT,
                    &IID_IOBJECT_WITH_QUERY_SOURCE,
                    &mut owqs3,
                ),
                S_OK
            );
            mock_a.target_owqs = owqs3;
            mock_a.alt_source = (&raw mut *mock_b).cast();
            mock_a.mode.store(5, Ordering::Release);
            assert_eq!(
                com_call_slot(owqs3, 3, (&raw mut *mock_a) as u64, 0, 0),
                E_UNEXPECTED
            );
            assert_eq!(mock_a.refs.load(Ordering::Acquire), 1);
            assert_eq!(mock_b.refs.load(Ordering::Acquire), 2);
            assert_eq!(com_call_add_ref(owqs3), 2);
            assert_eq!(com_call_release(owqs3), 1);
            assert_eq!(com_call_release(owqs3), 0);
            assert_eq!(mock_b.refs.load(Ordering::Acquire), 1);
        }
    }
}
