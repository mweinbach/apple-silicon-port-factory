//! Verified `windows.storage.dll` unprivileged local `StorageItem` conversion
//! and validation exports:
//! - `CreateStorageItemFromShellItem` (Wine ord `#942`, Win11 `#942`, RVA `0x332380` -> `0x060ce0`)
//! - `STORAGE_CreateStorageItemFromShellItem_FullTrustCaller` (Win11 `#545`, RVA `0x51ea40`)
//! - `CreateStorageItemFromShellItem_FullTrustCaller_ForPackage` (Wine ord `#925`, RVA `0x169240`)
//! - `STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage` (Win11 `#546`, RVA `0x169240`)
//! - `STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle` (Win11 `#547`, RVA `0x51ea60` -> `0x301b9c`)
//! - `STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage` (Win11 `#549`, RVA `0x370d60` -> `0x20934c`)
//! - `CreateStorageItemFromPath_FullTrustCaller_ForPackage` (Wine ord `#6`, Win11 `#11`, RVA `0x22ddf0`)
//! - `STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage` (Win11 `#543`, RVA `0x51ea20` -> `0x22ddf0`)
//! - `STORAGE_CStorageItem_GetValidatedStorageItem` (Win11 `#538`, RVA `0x33b230` -> `0x13ca78`)
//! - `CStorageItem_GetValidatedStorageItemObject` (Win11 `#139`, RVA `0x328ff0`)
//! - `STORAGE_CStorageItem_GetValidatedStorageItemObject` (Win11 `#539`, RVA `0x51e9f0` -> `0x328ff0`)
//!
//! Static read-only ABI evidence (x64 `windows.storage.dll`, ImageBase `0x180000000`):
//! - `0x180169240` (`CreateStorageItemFromShellItem_FullTrustCaller_ForPackage`) and
//!   `0x180301b9c` (`..._WithProcessHandle`) pack a 32-byte `STORAGEITEM_FROM_SHELLITEM_CREATE_OPTIONS`
//!   struct `{ u32 creation_flags, u32 reserved, PCWSTR package_family_name, HANDLE process_handle,
//!   PCWSTR secondary_stream_name }` and call `0x180060ce0` (`CreateStorageItemFromShellItem`).
//! - `0x18051ea40` (`STORAGE_CreateStorageItemFromShellItem_FullTrustCaller`) forwards
//!   `(psi, flags, NULL, riid, ppv)` to `0x180169240`.
//! - `0x180060ce0` checks `IShellItem::GetAttributes(SFGAO_FOLDER | SFGAO_STREAM = 0x20400000)`
//!   (with flag bit `0x2` controlling whether `SFGAO_STREAM` forces file classification),
//!   treats empty/null `package_family_name` + current unpackaged process (`0x80073d54`) by
//!   setting bit 13 (`0x2000`), and constructs a `StorageFile` / `StorageFolder`.
//! - `0x18022ddf0` (`CreateStorageItemFromPath_FullTrustCaller_ForPackage`) parses the local
//!   path and delegates to `0x180169240`.
//! - `0x18020934c` (`..._UseImplicitFlagsAndPackage`) opens `IShellItem2::GetPropertyStore(4,
//!   IID_IPropertyStore)` (`0x180209ae0`), reads `PKEY {4d61fd0a-0dc9-4462-9c3a-bd2157e4afab}, 100`
//!   (`VT_UI4`, missing -> `0x80070490`, wrong vt -> `0x80020005`) and optional `PKEY
//!   {9f4c2855-9f79-4b39-a8d0-e1d42de1d5f3}, 17` (`VT_LPWSTR`), ORs flags, strips wrapper
//!   state via `SHGetIDListFromObject` -> `SHCreateItemFromIDList`, and builds the storage item.
//! - `0x18013ca78` (`STORAGE_CStorageItem_GetValidatedStorageItem`) validates in-process locality
//!   via `0x1800ed18c` (`IRpcOptions` `{00000144-...}` / `IInternalUnknown` `{00000021-...}`,
//!   `IRpcOptions::Query(pUnk, COMBND_SERVER_LOCALITY=2, &loc)`). In-process items QI directly
//!   for `IID_IStorageItem`; cross-process proxies require broker validation and are refused
//!   honestly without bypass.
//! - `0x180328ff0` (`CStorageItem_GetValidatedStorageItemObject`) and `0x18051e9f0` call
//!   `STORAGE_CStorageItem_GetValidatedStorageItem` then `QueryInterface(riid, ppv)`.

use super::storage_items::{
    parse_local_storage_path, readable_iface, psi_internal_vtbl,
    CreateStorageItemFromPath_FullTrustCaller, IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS,
};
use super::{sf_qi, sf_release, IID_IStorageItem};
use crate::com::{
    com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    write_null_out, Guid, IID_IShellItem, IID_IShellItem2,
};
use crate::misc::ole32::{CoTaskMemFree, PropVariantClear};
use crate::misc::shell32;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HANDLE, HRESULT, LPCWSTR, LPWSTR,
    S_OK,
};
use std::ffi::c_void;
use std::ptr::{null_mut, read_unaligned};

/// Verified 32-byte options struct passed to `CreateStorageItemFromShellItem` (`0x180060ce0`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StorageItemFromShellItemCreateOptions {
    pub creation_flags: u32,
    pub reserved: u32,
    pub package_family_name: LPCWSTR,
    pub process_handle: HANDLE,
    pub secondary_stream_name: LPCWSTR,
}

const _: () = assert!(std::mem::size_of::<StorageItemFromShellItemCreateOptions>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

// Verified internal/COM IIDs and property keys from windows.storage.dll .rdata.
const IID_IRPC_OPTIONS: Guid = guid("00000144-0000-0000-c000-000000000046");
const IID_IINTERNAL_UNKNOWN: Guid = guid("00000021-0000-0000-c000-000000000046");
const IID_IPROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");

const PKEY_STORAGE_ITEM_CREATION_FLAGS: PropertyKey = PropertyKey {
    fmtid: guid("4d61fd0a-0dc9-4462-9c3a-bd2157e4afab"),
    pid: 100,
};
const PKEY_APPUSERMODEL_PACKAGE_FAMILY_NAME: PropertyKey = PropertyKey {
    fmtid: guid("9f4c2855-9f79-4b39-a8d0-e1d42de1d5f3"),
    pid: 17,
};

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_ERROR_PATH_NOT_FOUND: HRESULT = 0x8007_0003u32 as i32;
const HRESULT_ERROR_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as i32;

// Verified STORAGEITEM_CREATION_FLAGS bits usable by unprivileged unpackaged local callers.
const SCF_ALLOW_STREAM_FOLDERS: u32 = 0x0002;
const SCF_ALLOW_NON_FOLDER_OR_FORCE: u32 = 0x0004;
const SCF_USE_SIMPLE_PARSE: u32 = 0x0020;
const SCF_UNPACKAGED: u32 = 0x2000;
const SCF_SUPPORTED_LOCAL_MASK: u32 =
    SCF_ALLOW_STREAM_FOLDERS | SCF_ALLOW_NON_FOLDER_OR_FORCE | SCF_USE_SIMPLE_PARSE | SCF_UNPACKAGED;

const SIGDN_FILESYSPATH: u64 = 0x8005_8000;
const SFGAO_STREAM: u32 = 0x0040_0000;
const SFGAO_FOLDER: u32 = 0x2000_0000;
const COMBND_SERVER_LOCALITY: u64 = 2;
const GPS_HANDLERPROPERTIESONLY: u64 = 4;

const VT_EMPTY: u16 = 0;
const VT_UI4: u16 = 19;
const VT_LPWSTR: u16 = 31;

const MAX_PATH_WCHARS: usize = 32768;
const MAX_OPTION_TEXT_WCHARS: usize = 1024;
const CURRENT_PROCESS_PSEUDO: usize = usize::MAX;

/// Validate an optional UTF-16 option string (`packageFamilyName` / `secondaryStreamName`).
/// NULL and `L""` are accepted as absent; unreadable pointers fail with `E_INVALIDARG`;
/// non-empty values are refused honestly with `E_NOTIMPL` (no package/broker/ADS bypass).
unsafe fn check_optional_empty_wstr(ptr: LPCWSTR) -> Result<(), HRESULT> {
    if ptr.is_null() {
        return Ok(());
    }
    if !shell32::accessible(ptr, 1, false) {
        return Err(E_INVALIDARG);
    }
    let Ok(text) =
        crate::kernel32::memory::read_terminated_text(ptr as usize, true, MAX_OPTION_TEXT_WCHARS)
    else {
        return Err(E_INVALIDARG);
    };
    if text.is_empty() {
        Ok(())
    } else {
        Err(E_NOTIMPL)
    }
}

/// Accept only NULL or the current-process pseudo-handle (`-1`). Any other process
/// handle requires cross-process broker/package inspection and is refused honestly.
fn check_local_process_handle(handle: HANDLE) -> Result<(), HRESULT> {
    if handle.is_null() || (handle as usize) == CURRENT_PROCESS_PSEUDO {
        Ok(())
    } else {
        Err(E_ACCESSDENIED)
    }
}

unsafe fn create_storage_item_from_shell_item_core(
    psi: *mut c_void,
    creation_flags: u32,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if creation_flags & !SCF_SUPPORTED_LOCAL_MASK != 0 {
        return E_NOTIMPL;
    }
    if psi.is_null() || !readable_iface(psi, 3) {
        return E_INVALIDARG;
    }

    let mut sh_item: *mut c_void = null_mut();
    let hr_qi = com_call_qi(psi, &IID_IShellItem, &mut sh_item);
    if hr_qi < 0 || sh_item.is_null() {
        return if hr_qi < 0 { hr_qi } else { E_NOINTERFACE };
    }
    if !readable_iface(sh_item, 7) {
        if readable_iface(sh_item, 3) {
            com_call_release(sh_item);
        }
        return E_INVALIDARG;
    }

    // Extract local filesystem path via IShellItem::GetDisplayName(SIGDN_FILESYSPATH).
    let mut raw_name: LPWSTR = null_mut();
    let hr_name = com_call_slot(
        sh_item,
        5,
        SIGDN_FILESYSPATH,
        &mut raw_name as *mut LPWSTR as u64,
        0,
    );
    if hr_name < 0 {
        com_call_release(sh_item);
        return hr_name;
    }
    if raw_name.is_null() {
        com_call_release(sh_item);
        return E_FAIL;
    }
    let raw_res = if shell32::accessible(raw_name, 1, false) {
        crate::kernel32::memory::read_terminated_text(raw_name as usize, true, MAX_PATH_WCHARS)
            .map_err(|_| E_INVALIDARG)
    } else {
        Err(E_INVALIDARG)
    };
    CoTaskMemFree(raw_name.cast());

    // Query SFGAO_FOLDER | SFGAO_STREAM (0x20400000), matching 0x18006101b..0x180061052.
    let mut sfgao: u32 = 0;
    let hr_attr = com_call_slot(
        sh_item,
        6,
        (SFGAO_FOLDER | SFGAO_STREAM) as u64,
        &mut sfgao as *mut u32 as u64,
        0,
    );
    com_call_release(sh_item);

    let raw_path = match raw_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let win_path = match parse_local_storage_path(&raw_path) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return HRESULT_ERROR_PATH_NOT_FOUND;
    };

    let attr_is_folder = if hr_attr >= 0 {
        if (creation_flags & SCF_ALLOW_STREAM_FOLDERS) == 0 && (sfgao & SFGAO_STREAM) != 0 {
            Some(false)
        } else {
            Some((sfgao & SFGAO_FOLDER) != 0)
        }
    } else {
        None
    };

    let (is_file, simple) = match std::fs::metadata(&host_path) {
        Ok(meta) => {
            let is_folder = attr_is_folder.unwrap_or_else(|| meta.is_dir());
            (!is_folder, false)
        }
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && (creation_flags & SCF_USE_SIMPLE_PARSE) != 0 =>
        {
            let is_folder = attr_is_folder.unwrap_or(false);
            (!is_folder, true)
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                let parent_missing = host_path.parent().is_some_and(|p| !p.exists());
                return if parent_missing {
                    HRESULT_ERROR_PATH_NOT_FOUND
                } else {
                    HRESULT_ERROR_FILE_NOT_FOUND
                };
            }
            return E_FAIL;
        }
    };

    // The guest display name and attribute callbacks may have unmapped the output.
    if !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    let obj = super::storage_object(win_path, is_file, simple, psi_internal_vtbl());
    let hr = sf_qi(obj, iid, ppv);
    sf_release(obj);
    hr
}

/// Checks whether `obj` is an in-process COM object using the exact `IRpcOptions` /
/// `IInternalUnknown` probe verified at `windows.storage.dll` `0x1800ed18c`.
unsafe fn is_in_process_object(obj: *mut c_void) -> bool {
    let mut rpc_opts: *mut c_void = null_mut();
    let mut hr = com_call_qi(obj, &IID_IRPC_OPTIONS, &mut rpc_opts);
    if hr == E_NOINTERFACE {
        let mut internal_unk: *mut c_void = null_mut();
        let hr_int = com_call_qi(obj, &IID_IINTERNAL_UNKNOWN, &mut internal_unk);
        if hr_int >= 0 && !internal_unk.is_null() {
            if readable_iface(internal_unk, 4) {
                hr = com_call_slot(
                    internal_unk,
                    3,
                    &IID_IRPC_OPTIONS as *const Guid as u64,
                    &mut rpc_opts as *mut *mut c_void as u64,
                    0,
                );
            }
            if readable_iface(internal_unk, 3) {
                com_call_release(internal_unk);
            }
        }
    }
    if hr < 0 {
        return hr == E_NOINTERFACE;
    }
    if rpc_opts.is_null() || !readable_iface(rpc_opts, 5) {
        if !rpc_opts.is_null() && readable_iface(rpc_opts, 3) {
            com_call_release(rpc_opts);
        }
        return false;
    }
    let mut locality: usize = usize::MAX;
    let hr_q = com_call_slot(
        rpc_opts,
        4,
        obj as u64,
        COMBND_SERVER_LOCALITY,
        &mut locality as *mut usize as u64,
    );
    com_call_release(rpc_opts);
    hr_q >= 0 && locality == 0
}

// ---------------------------------------------------------------------------
// Exported Win64 entry points
// ---------------------------------------------------------------------------

/// `windows.storage.dll!CreateStorageItemFromShellItem` (Wine ord `#942`, RVA `0x332380` -> `0x060ce0`).
pub unsafe extern "win64" fn CreateStorageItemFromShellItem(
    psi: *mut c_void,
    options: *const StorageItemFromShellItemCreateOptions,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if options.is_null() || !shell32::accessible(options.cast::<u8>(), 32, false) {
        return E_POINTER;
    }
    let opts = read_unaligned(options);
    if let Err(hr) = check_optional_empty_wstr(opts.package_family_name) {
        return hr;
    }
    if let Err(hr) = check_local_process_handle(opts.process_handle) {
        return hr;
    }
    if let Err(hr) = check_optional_empty_wstr(opts.secondary_stream_name) {
        return hr;
    }
    create_storage_item_from_shell_item_core(psi, opts.creation_flags, &iid, ppv)
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromShellItem_FullTrustCaller` (Win11 `#545`, RVA `0x51ea40`).
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
    psi: *mut c_void,
    creation_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let opts = StorageItemFromShellItemCreateOptions {
        creation_flags,
        reserved: 0,
        package_family_name: std::ptr::null(),
        process_handle: null_mut(),
        secondary_stream_name: std::ptr::null(),
    };
    CreateStorageItemFromShellItem(psi, &opts, riid, ppv)
}

/// `windows.storage.dll!CreateStorageItemFromShellItem_FullTrustCaller_ForPackage`
/// (Wine ord `#925`, RVA `0x169240`).
pub unsafe extern "win64" fn CreateStorageItemFromShellItem_FullTrustCaller_ForPackage(
    psi: *mut c_void,
    creation_flags: u32,
    package_family_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let opts = StorageItemFromShellItemCreateOptions {
        creation_flags,
        reserved: 0,
        package_family_name,
        process_handle: null_mut(),
        secondary_stream_name: std::ptr::null(),
    };
    CreateStorageItemFromShellItem(psi, &opts, riid, ppv)
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage`
/// (Win11 `#546`, shares RVA `0x169240`).
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage(
    psi: *mut c_void,
    creation_flags: u32,
    package_family_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateStorageItemFromShellItem_FullTrustCaller_ForPackage(
        psi,
        creation_flags,
        package_family_name,
        riid,
        ppv,
    )
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle`
/// (Win11 `#547`, RVA `0x51ea60` -> `0x301b9c`).
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle(
    psi: *mut c_void,
    creation_flags: u32,
    package_family_name: LPCWSTR,
    process_handle: HANDLE,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let opts = StorageItemFromShellItemCreateOptions {
        creation_flags,
        reserved: 0,
        package_family_name,
        process_handle,
        secondary_stream_name: std::ptr::null(),
    };
    CreateStorageItemFromShellItem(psi, &opts, riid, ppv)
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage`
/// (Win11 `#549`, RVA `0x370d60` -> `0x20934c`).
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage(
    psi: *mut c_void,
    extra_creation_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if psi.is_null() || !readable_iface(psi, 3) {
        return E_INVALIDARG;
    }

    // Open GPS_HANDLERPROPERTIESONLY (4) property store via IShellItem2::GetPropertyStore (slot 8).
    let mut item2: *mut c_void = null_mut();
    let hr_i2 = com_call_qi(psi, &IID_IShellItem2, &mut item2);
    if hr_i2 < 0 || item2.is_null() {
        return if hr_i2 < 0 { hr_i2 } else { E_NOINTERFACE };
    }
    if !readable_iface(item2, 9) {
        if readable_iface(item2, 3) {
            com_call_release(item2);
        }
        return E_INVALIDARG;
    }
    let mut prop_store: *mut c_void = null_mut();
    let hr_ps = com_call_slot(
        item2,
        8,
        GPS_HANDLERPROPERTIESONLY,
        &IID_IPROPERTY_STORE as *const Guid as u64,
        &mut prop_store as *mut *mut c_void as u64,
    );
    com_call_release(item2);
    if hr_ps < 0 || prop_store.is_null() {
        return if hr_ps < 0 { hr_ps } else { E_FAIL };
    }
    if !readable_iface(prop_store, 6) {
        if readable_iface(prop_store, 3) {
            com_call_release(prop_store);
        }
        return E_INVALIDARG;
    }

    // Required implicit creation flags property: VT_UI4.
    let mut pv_flags = [0u8; 24];
    let hr_flags = com_call_slot(
        prop_store,
        5,
        &PKEY_STORAGE_ITEM_CREATION_FLAGS as *const PropertyKey as u64,
        pv_flags.as_mut_ptr() as u64,
        0,
    );
    let vt_flags = u16::from_le_bytes([pv_flags[0], pv_flags[1]]);
    let implicit_flags = u32::from_le_bytes([pv_flags[8], pv_flags[9], pv_flags[10], pv_flags[11]]);
    let _ = PropVariantClear(pv_flags.as_mut_ptr());
    if hr_flags < 0 {
        com_call_release(prop_store);
        return hr_flags;
    }
    if vt_flags == VT_EMPTY {
        com_call_release(prop_store);
        return HRESULT_ERROR_NOT_FOUND;
    }
    if vt_flags != VT_UI4 {
        com_call_release(prop_store);
        return DISP_E_TYPEMISMATCH;
    }

    // Optional implicit package family name: VT_LPWSTR (refused if non-empty, no package bypass).
    let mut pv_pfn = [0u8; 24];
    let hr_pfn = com_call_slot(
        prop_store,
        5,
        &PKEY_APPUSERMODEL_PACKAGE_FAMILY_NAME as *const PropertyKey as u64,
        pv_pfn.as_mut_ptr() as u64,
        0,
    );
    let mut pfn_check: Result<(), HRESULT> = if hr_pfn < 0 && hr_pfn != HRESULT_ERROR_NOT_FOUND {
        Err(hr_pfn)
    } else {
        Ok(())
    };
    if hr_pfn >= 0 {
        let vt_pfn = u16::from_le_bytes([pv_pfn[0], pv_pfn[1]]);
        if vt_pfn == VT_LPWSTR {
            let mut ptr_bytes = [0u8; 8];
            ptr_bytes.copy_from_slice(&pv_pfn[8..16]);
            let pfn_ptr = usize::from_le_bytes(ptr_bytes) as LPCWSTR;
            pfn_check = check_optional_empty_wstr(pfn_ptr);
        } else if vt_pfn != VT_EMPTY {
            pfn_check = Err(DISP_E_TYPEMISMATCH);
        }
    }
    let _ = PropVariantClear(pv_pfn.as_mut_ptr());
    com_call_release(prop_store);
    if let Err(hr) = pfn_check {
        return hr;
    }

    let combined_flags = implicit_flags | extra_creation_flags;
    if combined_flags & !SCF_SUPPORTED_LOCAL_MASK != 0 {
        return E_NOTIMPL;
    }

    // Strip wrapper state via SHGetIDListFromObject -> SHCreateItemFromIDList (0x1802093f3..0x180209421).
    let mut pidl: *mut u8 = null_mut();
    let hr_pidl = shell32::SHGetIDListFromObject(psi, &mut pidl);
    if hr_pidl < 0 || pidl.is_null() {
        return if hr_pidl < 0 { hr_pidl } else { E_FAIL };
    }
    let mut clean_psi: *mut c_void = null_mut();
    let hr_item =
        shell32::SHCreateItemFromIDList(pidl, IID_IShellItem.to_bytes().as_ptr(), &mut clean_psi);
    shell32::ILFree(pidl);
    if hr_item < 0 || clean_psi.is_null() {
        return if hr_item < 0 { hr_item } else { E_FAIL };
    }

    let hr = create_storage_item_from_shell_item_core(clean_psi, combined_flags, &iid, ppv);
    com_call_release(clean_psi);
    hr
}

/// `windows.storage.dll!CreateStorageItemFromPath_FullTrustCaller_ForPackage`
/// (Wine ord `#6`, Win11 `#11`, RVA `0x22ddf0`).
pub unsafe extern "win64" fn CreateStorageItemFromPath_FullTrustCaller_ForPackage(
    path: LPCWSTR,
    creation_flags: u32,
    package_family_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if path.is_null() || !shell32::accessible(path, 1, false) {
        return E_INVALIDARG;
    }
    if let Err(hr) = check_optional_empty_wstr(package_family_name) {
        return hr;
    }
    if creation_flags & !SCF_SUPPORTED_LOCAL_MASK != 0 {
        return E_NOTIMPL;
    }
    CreateStorageItemFromPath_FullTrustCaller(path, creation_flags & SCF_USE_SIMPLE_PARSE, &iid, ppv)
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage`
/// (Win11 `#543`, RVA `0x51ea20` -> `0x22ddf0`).
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage(
    path: LPCWSTR,
    creation_flags: u32,
    package_family_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateStorageItemFromPath_FullTrustCaller_ForPackage(
        path,
        creation_flags,
        package_family_name,
        riid,
        ppv,
    )
}

/// `windows.storage.dll!STORAGE_CStorageItem_GetValidatedStorageItem`
/// (Win11 `#538`, RVA `0x33b230` -> `0x13ca78`).
pub unsafe extern "win64" fn STORAGE_CStorageItem_GetValidatedStorageItem(
    storage_item: *mut c_void,
    caller_package_family_name: LPCWSTR,
    validated_item: *mut *mut c_void,
) -> HRESULT {
    if validated_item.is_null() || !shell32::accessible(validated_item, 1, true) {
        return E_POINTER;
    }
    write_null_out(validated_item);
    if storage_item.is_null() || !readable_iface(storage_item, 3) {
        return E_POINTER;
    }

    if is_in_process_object(storage_item) {
        let mut local: *mut c_void = null_mut();
        let hr = com_call_qi(storage_item, &IID_IStorageItem, &mut local);
        if hr >= 0 {
            if local.is_null() {
                return E_NOINTERFACE;
            }
            if !shell32::accessible(validated_item, 1, true) {
                if readable_iface(local, 3) { com_call_release(local); }
                return E_POINTER;
            }
            validated_item.write_unaligned(local);
            return S_OK;
        }
        return hr;
    }

    // Cross-process proxy detected via IRpcOptions: validate caller string readability,
    // check cross-process bridge interface (0x18013cb48), and refuse without broker bypass.
    if !caller_package_family_name.is_null() {
        if !shell32::accessible(caller_package_family_name, 1, false) {
            return E_INVALIDARG;
        }
        if crate::kernel32::memory::read_terminated_text(
            caller_package_family_name as usize,
            true,
            MAX_OPTION_TEXT_WCHARS,
        )
        .is_err()
        {
            return E_INVALIDARG;
        }
    }
    let mut internal: *mut c_void = null_mut();
    let hr_icp = com_call_qi(
        storage_item,
        &IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS,
        &mut internal,
    );
    if hr_icp < 0 || internal.is_null() {
        return if hr_icp < 0 { hr_icp } else { E_NOINTERFACE };
    }
    if readable_iface(internal, 3) {
        com_call_release(internal);
    }
    E_ACCESSDENIED
}

/// `windows.storage.dll!CStorageItem_GetValidatedStorageItemObject`
/// (Win11 `#139`, RVA `0x328ff0`).
pub unsafe extern "win64" fn CStorageItem_GetValidatedStorageItemObject(
    storage_item: *mut c_void,
    caller_package_family_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };

    let mut validated: *mut c_void = null_mut();
    let hr = STORAGE_CStorageItem_GetValidatedStorageItem(
        storage_item,
        caller_package_family_name,
        &mut validated,
    );
    if hr < 0 || validated.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    if !readable_iface(validated, 3) {
        return E_FAIL;
    }
    let mut out: *mut c_void = null_mut();
    let hr_qi = com_call_qi(validated, &iid, &mut out);
    com_call_release(validated);
    if hr_qi >= 0 {
        if out.is_null() { return E_NOINTERFACE; }
        if !shell32::accessible(ppv, 1, true) {
            if readable_iface(out, 3) { com_call_release(out); }
            return E_POINTER;
        }
        ppv.write_unaligned(out);
    }
    hr_qi
}

/// `windows.storage.dll!STORAGE_CStorageItem_GetValidatedStorageItemObject`
/// (Win11 `#539`, RVA `0x51e9f0` -> `0x328ff0`).
pub unsafe extern "win64" fn STORAGE_CStorageItem_GetValidatedStorageItemObject(
    storage_item: *mut c_void,
    caller_package_family_name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CStorageItem_GetValidatedStorageItemObject(storage_item, caller_package_family_name, riid, ppv)
}

#[cfg(test)]
mod tests {
    use super::super::storage_items::STORAGE_GetShellItemFromStorageItem;
    use super::super::{
        IID_IStorageFile, IID_IStorageFolder, STORAGE_ITEM_TYPE_FILE, STORAGE_ITEM_TYPE_FOLDER,
    };
    use super::*;
    use crate::com::{
        com_add_ref, com_release, qi_helper, ComObj, IID_IPersistIDList, IID_IUnknown,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::combase::{hstring_to_rust, WindowsDeleteString};
    use crate::misc::ole32::CoTaskMemAlloc;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{S_FALSE, TRUE};
    use std::ptr::null;
    use std::sync::OnceLock;
    use crate::com::register_vtable_once;
    use std::sync::atomic::{AtomicU32, Ordering};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    unsafe fn alloc_cotask_wide(text: &str) -> LPWSTR {
        let wide = to_wide_z(text);
        let bytes = wide.len() * 2;
        let mem = CoTaskMemAlloc(bytes) as LPWSTR;
        assert!(!mem.is_null());
        std::ptr::copy_nonoverlapping(wide.as_ptr(), mem, wide.len());
        mem
    }

    unsafe fn shell_item_fs_path(item: *mut c_void) -> String {
        let mut raw: LPWSTR = null_mut();
        assert_eq!(
            com_call_slot(
                item,
                5,
                SIGDN_FILESYSPATH,
                &mut raw as *mut LPWSTR as u64,
                0
            ),
            S_OK
        );
        assert!(!raw.is_null());
        let s = from_wide(raw);
        CoTaskMemFree(raw.cast());
        s
    }

    // Custom IShellItem to verify callback invocation, SFGAO_FOLDER|SFGAO_STREAM handling,
    // and non-filesystem error propagation.
    struct MockShellItem {
        path: Option<String>,
        sfgao: u32,
        attr_hr: HRESULT,
        display_calls: AtomicU32,
        attr_calls: AtomicU32,
    }
    type MockShellItemObj = ComObj<MockShellItem>;

    unsafe extern "win64" fn msi_qi(
        this: *mut MockShellItemObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IShellItem])
    }
    unsafe extern "win64" fn msi_bind(
        _this: *mut MockShellItemObj,
        _pbc: *mut c_void,
        _bhid: *const Guid,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        E_NOTIMPL
    }
    unsafe extern "win64" fn msi_parent(
        _this: *mut MockShellItemObj,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        E_NOTIMPL
    }
    unsafe extern "win64" fn msi_get_display_name(
        this: *mut MockShellItemObj,
        sigdn: u32,
        out: *mut LPWSTR,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let inner = ComObj::inner(this);
        inner.display_calls.fetch_add(1, Ordering::Relaxed);
        if sigdn != SIGDN_FILESYSPATH as u32 {
            return E_INVALIDARG;
        }
        match inner.path.as_deref() {
            Some(p) => {
                out.write_unaligned(alloc_cotask_wide(p));
                S_OK
            }
            None => E_INVALIDARG,
        }
    }
    unsafe extern "win64" fn msi_get_attributes(
        this: *mut MockShellItemObj,
        mask: u32,
        out: *mut u32,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let inner = ComObj::inner(this);
        inner.attr_calls.fetch_add(1, Ordering::Relaxed);
        if inner.attr_hr < 0 {
            out.write_unaligned(0);
            return inner.attr_hr;
        }
        let matched = inner.sfgao & mask;
        out.write_unaligned(matched);
        if matched == mask {
            S_OK
        } else {
            S_FALSE
        }
    }
    unsafe extern "win64" fn msi_compare(
        _this: *mut MockShellItemObj,
        _other: *mut c_void,
        _hint: u32,
        out: *mut i32,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(0);
        }
        E_NOTIMPL
    }

    fn new_mock_shell_item(
        path: Option<String>,
        sfgao: u32,
        attr_hr: HRESULT,
    ) -> *mut MockShellItemObj {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                msi_qi as *const () as usize,
                com_add_ref::<MockShellItem> as *const () as usize,
                com_release::<MockShellItem> as *const () as usize,
                msi_bind as *const () as usize,
                msi_parent as *const () as usize,
                msi_get_display_name as *const () as usize,
                msi_get_attributes as *const () as usize,
                msi_compare as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockShellItem {
                path,
                sfgao,
                attr_hr,
                display_calls: AtomicU32::new(0),
                attr_calls: AtomicU32::new(0),
            },
        )
    }

    // Mock IPropertyStore + IShellItem2 + IPersistIDList for UseImplicitFlagsAndPackage tests.
    enum FlagsProp {
        Missing,
        WrongType,
        Value(u32),
    }

    struct MockPropStore {
        flags: FlagsProp,
        package: Option<String>,
        get_value_calls: AtomicU32,
    }
    type MockPropStoreObj = ComObj<MockPropStore>;

    unsafe extern "win64" fn mps_qi(
        this: *mut MockPropStoreObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IPROPERTY_STORE])
    }
    unsafe extern "win64" fn mps_get_count(_this: *mut MockPropStoreObj, out: *mut u32) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(0);
        }
        S_OK
    }
    unsafe extern "win64" fn mps_get_at(
        _this: *mut MockPropStoreObj,
        _idx: u32,
        _out: *mut PropertyKey,
    ) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mps_get_value(
        this: *mut MockPropStoreObj,
        key: *const PropertyKey,
        pv: *mut u8,
    ) -> HRESULT {
        if key.is_null() || pv.is_null() {
            return E_POINTER;
        }
        std::ptr::write_bytes(pv, 0, 24);
        let inner = ComObj::inner(this);
        inner.get_value_calls.fetch_add(1, Ordering::Relaxed);
        let k = read_unaligned(key);
        if k.fmtid == PKEY_STORAGE_ITEM_CREATION_FLAGS.fmtid
            && k.pid == PKEY_STORAGE_ITEM_CREATION_FLAGS.pid
        {
            match inner.flags {
                FlagsProp::Missing => {}
                FlagsProp::WrongType => {
                    std::ptr::copy_nonoverlapping(VT_LPWSTR.to_le_bytes().as_ptr(), pv, 2);
                    let w = alloc_cotask_wide("bad") as usize;
                    std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), pv.add(8), 8);
                }
                FlagsProp::Value(v) => {
                    std::ptr::copy_nonoverlapping(VT_UI4.to_le_bytes().as_ptr(), pv, 2);
                    std::ptr::copy_nonoverlapping(v.to_le_bytes().as_ptr(), pv.add(8), 4);
                }
            }
            return S_OK;
        }
        if k.fmtid == PKEY_APPUSERMODEL_PACKAGE_FAMILY_NAME.fmtid
            && k.pid == PKEY_APPUSERMODEL_PACKAGE_FAMILY_NAME.pid
        {
            if let Some(ref pfn) = inner.package {
                std::ptr::copy_nonoverlapping(VT_LPWSTR.to_le_bytes().as_ptr(), pv, 2);
                let w = alloc_cotask_wide(pfn) as usize;
                std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), pv.add(8), 8);
            }
            return S_OK;
        }
        S_OK
    }
    unsafe extern "win64" fn mps_set_value(
        _this: *mut MockPropStoreObj,
        _key: *const PropertyKey,
        _pv: *const u8,
    ) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mps_commit(_this: *mut MockPropStoreObj) -> HRESULT {
        E_NOTIMPL
    }

    fn new_mock_prop_store(flags: FlagsProp, package: Option<String>) -> *mut MockPropStoreObj {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mps_qi as *const () as usize,
                com_add_ref::<MockPropStore> as *const () as usize,
                com_release::<MockPropStore> as *const () as usize,
                mps_get_count as *const () as usize,
                mps_get_at as *const () as usize,
                mps_get_value as *const () as usize,
                mps_set_value as *const () as usize,
                mps_commit as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockPropStore {
                flags,
                package,
                get_value_calls: AtomicU32::new(0),
            },
        )
    }

    #[repr(C)]
    struct MockImplicitShellItem {
        vtbl_item2: *const usize,
        vtbl_persist: *const usize,
        refs: AtomicU32,
        win_path: String,
        simple_pidl: bool,
        store: *mut MockPropStoreObj,
        gps_calls: AtomicU32,
        pidl_calls: AtomicU32,
    }

    unsafe fn mis_from_persist(p: *mut c_void) -> *mut MockImplicitShellItem {
        (p as *mut u8).sub(std::mem::offset_of!(MockImplicitShellItem, vtbl_persist))
            as *mut MockImplicitShellItem
    }
    unsafe extern "win64" fn mis_qi(
        this: *mut MockImplicitShellItem,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IShellItem || iid == IID_IShellItem2 {
            mis_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else if iid == IID_IPersistIDList {
            mis_add_ref(this);
            ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_persist).cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mis_add_ref(this: *mut MockImplicitShellItem) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn mis_release(this: *mut MockImplicitShellItem) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            com_call_release((*this).store.cast());
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "win64" fn mis_stub_bind(
        _this: *mut MockImplicitShellItem,
        _pbc: *mut c_void,
        _bhid: *const Guid,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        E_NOTIMPL
    }
    unsafe extern "win64" fn mis_stub_parent(
        _this: *mut MockImplicitShellItem,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        E_NOTIMPL
    }
    unsafe extern "win64" fn mis_get_display_name(
        this: *mut MockImplicitShellItem,
        sigdn: u32,
        out: *mut LPWSTR,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        if sigdn != SIGDN_FILESYSPATH as u32 {
            return E_INVALIDARG;
        }
        out.write_unaligned(alloc_cotask_wide(&(*this).win_path));
        S_OK
    }
    unsafe extern "win64" fn mis_get_attributes(
        _this: *mut MockImplicitShellItem,
        _mask: u32,
        out: *mut u32,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(0);
        }
        S_FALSE
    }
    unsafe extern "win64" fn mis_compare(
        _this: *mut MockImplicitShellItem,
        _other: *mut c_void,
        _hint: u32,
        out: *mut i32,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(0);
        }
        E_NOTIMPL
    }
    unsafe extern "win64" fn mis_get_property_store(
        this: *mut MockImplicitShellItem,
        flags: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        (*this).gps_calls.fetch_add(1, Ordering::Relaxed);
        if flags != GPS_HANDLERPROPERTIESONLY as u32 {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        com_call_qi((*this).store.cast(), &iid, ppv)
    }
    unsafe extern "win64" fn mis_p_qi(
        p: *mut c_void,
        r: *const Guid,
        o: *mut *mut c_void,
    ) -> HRESULT {
        mis_qi(mis_from_persist(p), r, o)
    }
    unsafe extern "win64" fn mis_p_add_ref(p: *mut c_void) -> u32 {
        mis_add_ref(mis_from_persist(p))
    }
    unsafe extern "win64" fn mis_p_release(p: *mut c_void) -> u32 {
        mis_release(mis_from_persist(p))
    }
    unsafe extern "win64" fn mis_p_get_clsid(_p: *mut c_void, _out: *mut Guid) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mis_p_set_id_list(_p: *mut c_void, _pidl: *const u8) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mis_p_get_id_list(p: *mut c_void, ppidl: *mut *mut u8) -> HRESULT {
        if ppidl.is_null() {
            return E_POINTER;
        }
        ppidl.write_unaligned(null_mut());
        let obj = mis_from_persist(p);
        (*obj).pidl_calls.fetch_add(1, Ordering::Relaxed);
        let wide = to_wide_z(&(*obj).win_path);
        if (*obj).simple_pidl {
            let pidl = shell32::SHSimpleIDListFromPath(wide.as_ptr());
            if pidl.is_null() {
                return E_FAIL;
            }
            ppidl.write_unaligned(pidl);
            S_OK
        } else {
            let mut item: *mut c_void = null_mut();
            let hr = shell32::SHCreateItemFromParsingName(
                wide.as_ptr(),
                null_mut(),
                IID_IShellItem.to_bytes().as_ptr(),
                &mut item,
            );
            if hr < 0 {
                return hr;
            }
            let hr2 = shell32::SHGetIDListFromObject(item, ppidl);
            com_call_release(item);
            hr2
        }
    }

    fn new_mock_implicit_item(
        win_path: String,
        simple_pidl: bool,
        store: *mut MockPropStoreObj,
    ) -> *mut MockImplicitShellItem {
        static ITEM2_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        static PERSIST_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        let vtbl_item2 = register_vtable_once(&ITEM2_VTBL, || {
            [
                mis_qi as *const () as usize,
                mis_add_ref as *const () as usize,
                mis_release as *const () as usize,
                mis_stub_bind as *const () as usize,
                mis_stub_parent as *const () as usize,
                mis_get_display_name as *const () as usize,
                mis_get_attributes as *const () as usize,
                mis_compare as *const () as usize,
                mis_get_property_store as *const () as usize,
            ]
        });
        let vtbl_persist = register_vtable_once(&PERSIST_VTBL, || {
            [
                mis_p_qi as *const () as usize,
                mis_p_add_ref as *const () as usize,
                mis_p_release as *const () as usize,
                mis_p_get_clsid as *const () as usize,
                mis_p_set_id_list as *const () as usize,
                mis_p_get_id_list as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(MockImplicitShellItem {
            vtbl_item2,
            vtbl_persist,
            refs: AtomicU32::new(1),
            win_path,
            simple_pidl,
            store,
            gps_calls: AtomicU32::new(0),
            pidl_calls: AtomicU32::new(0),
        }))
    }

    // Mock COM object exposing IRpcOptions (+ optional IStorageItemInternalAvailableCrossProcess)
    // to verify locality check in STORAGE_CStorageItem_GetValidatedStorageItem.
    #[repr(C)]
    struct MockRpcProxy {
        vtbl_rpc: *const usize,
        vtbl_item: *const usize,
        refs: AtomicU32,
        locality: usize,
        expose_cross_process: bool,
        query_calls: AtomicU32,
    }

    unsafe fn mrp_from_item(p: *mut c_void) -> *mut MockRpcProxy {
        (p as *mut u8).sub(std::mem::offset_of!(MockRpcProxy, vtbl_item)) as *mut MockRpcProxy
    }
    unsafe extern "win64" fn mrp_qi(
        this: *mut MockRpcProxy,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IRPC_OPTIONS {
            mrp_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else if iid == IID_IStorageItem
            || (iid == IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS && (*this).expose_cross_process)
        {
            mrp_add_ref(this);
            ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_item).cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mrp_add_ref(this: *mut MockRpcProxy) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn mrp_release(this: *mut MockRpcProxy) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "win64" fn mrp_set(
        _this: *mut MockRpcProxy,
        _prx: *mut c_void,
        _prop: u32,
        _val: usize,
    ) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mrp_query(
        this: *mut MockRpcProxy,
        _prx: *mut c_void,
        prop: u32,
        out: *mut usize,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        (*this).query_calls.fetch_add(1, Ordering::Relaxed);
        if prop != COMBND_SERVER_LOCALITY as u32 {
            return E_INVALIDARG;
        }
        out.write_unaligned((*this).locality);
        S_OK
    }
    unsafe extern "win64" fn mrp_i_qi(
        p: *mut c_void,
        r: *const Guid,
        o: *mut *mut c_void,
    ) -> HRESULT {
        mrp_qi(mrp_from_item(p), r, o)
    }
    unsafe extern "win64" fn mrp_i_add_ref(p: *mut c_void) -> u32 {
        mrp_add_ref(mrp_from_item(p))
    }
    unsafe extern "win64" fn mrp_i_release(p: *mut c_void) -> u32 {
        mrp_release(mrp_from_item(p))
    }

    fn new_mock_rpc_proxy(locality: usize, expose_cross_process: bool) -> *mut MockRpcProxy {
        static RPC_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        static ITEM_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl_rpc = register_vtable_once(&RPC_VTBL, || {
            [
                mrp_qi as *const () as usize,
                mrp_add_ref as *const () as usize,
                mrp_release as *const () as usize,
                mrp_set as *const () as usize,
                mrp_query as *const () as usize,
            ]
        });
        let vtbl_item = register_vtable_once(&ITEM_VTBL, || {
            [
                mrp_i_qi as *const () as usize,
                mrp_i_add_ref as *const () as usize,
                mrp_i_release as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(MockRpcProxy {
            vtbl_rpc,
            vtbl_item,
            refs: AtomicU32::new(1),
            locality,
            expose_cross_process,
            query_calls: AtomicU32::new(0),
        }))
    }

    struct UnrelatedObj;
    unsafe extern "win64" fn unrel_qi(
        this: *mut ComObj<UnrelatedObj>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }
    fn new_unrelated() -> *mut c_void {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                unrel_qi as *const () as usize,
                com_add_ref::<UnrelatedObj> as *const () as usize,
                com_release::<UnrelatedObj> as *const () as usize,
            ]
        });
        ComObj::new(vtbl, UnrelatedObj).cast()
    }

    #[test]
    fn shell_item_conversions_cover_files_folders_stream_flags_simple_unaligned_and_security() {
        let win_dir = String::from(r"C:\Temp\ws_items63_shell");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let sub_win = format!(r"{win_dir}\SubDir");
        let file_win = format!(r"{win_dir}\doc.txt");
        let zip_win = format!(r"{win_dir}\pack.zip");
        let future_win = format!(r"{win_dir}\future.bin");
        let missing_win = format!(r"{win_dir}\missing.txt");
        std::fs::create_dir_all(host_dir.join("SubDir")).unwrap();
        std::fs::write(host_dir.join("doc.txt"), b"items63-file").unwrap();
        std::fs::write(host_dir.join("pack.zip"), b"PK\x05\x06").unwrap();

        unsafe {
            // Create real shell32 IShellItems for file, folder, and simple non-existent path.
            let mut sh_file: *mut c_void = null_mut();
            let mut sh_dir: *mut c_void = null_mut();
            assert_eq!(
                shell32::SHCreateItemFromParsingName(
                    to_wide_z(&file_win).as_ptr(),
                    null_mut(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut sh_file,
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHCreateItemFromParsingName(
                    to_wide_z(&sub_win).as_ptr(),
                    null_mut(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut sh_dir,
                ),
                S_OK
            );
            let simple_pidl = shell32::SHSimpleIDListFromPath(to_wide_z(&future_win).as_ptr());
            assert!(!simple_pidl.is_null());
            let mut sh_future: *mut c_void = null_mut();
            assert_eq!(
                shell32::SHCreateItemFromIDList(
                    simple_pidl,
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut sh_future,
                ),
                S_OK
            );
            shell32::ILFree(simple_pidl);

            // 1. CreateStorageItemFromShellItem with unaligned options struct & unaligned output.
            let opts = StorageItemFromShellItemCreateOptions {
                creation_flags: SCF_UNPACKAGED,
                reserved: 0,
                package_family_name: null(),
                process_handle: CURRENT_PROCESS_PSEUDO as HANDLE,
                secondary_stream_name: null(),
            };
            let mut raw_opts = [0x33u8; 34];
            std::ptr::copy_nonoverlapping(
                (&opts as *const StorageItemFromShellItemCreateOptions).cast::<u8>(),
                raw_opts.as_mut_ptr().add(1),
                32,
            );
            let mut raw_out = [0x5Au8; 10];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CreateStorageItemFromShellItem(
                    sh_file,
                    raw_opts.as_ptr().add(1).cast(),
                    &IID_IStorageFile,
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((raw_opts[0], raw_opts[33]), (0x33, 0x33));
            assert_eq!((raw_out[0], raw_out[9]), (0x5A, 0x5A));
            let sfile = unaligned_out.read_unaligned();
            assert!(!sfile.is_null());

            // Verify real WinRT StorageFile properties + roundtrip back to IShellItem.
            let mut sitem: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sfile, &IID_IStorageItem, &mut sitem), S_OK);
            let mut hpath: usize = 0;
            let mut is_file = 0u8;
            assert_eq!(
                com_call_slot(sitem, 12, &mut hpath as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    sitem,
                    15,
                    STORAGE_ITEM_TYPE_FILE as u64,
                    &mut is_file as *mut u8 as u64,
                    0
                ),
                S_OK
            );
            assert!(hstring_to_rust(hpath).eq_ignore_ascii_case(&file_win));
            assert_eq!(is_file, 1);
            let _ = WindowsDeleteString(hpath);

            let mut rt_sh: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(sfile, &IID_IShellItem, &mut rt_sh),
                S_OK
            );
            assert!(shell_item_fs_path(rt_sh).eq_ignore_ascii_case(&file_win));
            com_call_release(rt_sh);
            com_call_release(sitem);
            com_call_release(sfile);

            // 2. STORAGE_CreateStorageItemFromShellItem_FullTrustCaller on directory.
            let mut sfolder: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
                    sh_dir,
                    0,
                    &IID_IStorageFolder,
                    &mut sfolder,
                ),
                S_OK
            );
            assert!(!sfolder.is_null());
            let mut fitem: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sfolder, &IID_IStorageItem, &mut fitem), S_OK);
            let mut is_folder = 0u8;
            assert_eq!(
                com_call_slot(
                    fitem,
                    15,
                    STORAGE_ITEM_TYPE_FOLDER as u64,
                    &mut is_folder as *mut u8 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(is_folder, 1);
            com_call_release(fitem);
            com_call_release(sfolder);

            // 3. Simple non-existent ShellItem: fails without SCF_USE_SIMPLE_PARSE, succeeds with 0x20.
            let mut out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
                    sh_future,
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert!(out.is_null());
            assert_eq!(
                CreateStorageItemFromShellItem_FullTrustCaller_ForPackage(
                    sh_future,
                    SCF_USE_SIMPLE_PARSE,
                    to_wide_z("").as_ptr(),
                    &IID_IStorageFile,
                    &mut out,
                ),
                S_OK
            );
            assert!(!out.is_null());
            assert!(!host_dir.join("future.bin").exists());
            com_call_release(out);

            // 4. ForPackage + WithProcessHandle + Path_ForPackage happy paths and security refusals.
            let mut p_out: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage(
                    sh_file,
                    0,
                    null(),
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                S_OK
            );
            com_call_release(p_out);

            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle(
                    sh_dir,
                    0,
                    null(),
                    CURRENT_PROCESS_PSEUDO as HANDLE,
                    &IID_IStorageFolder,
                    &mut p_out,
                ),
                S_OK
            );
            com_call_release(p_out);

            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller_ForPackage(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    null(),
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                S_OK
            );
            com_call_release(p_out);

            assert_eq!(
                STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage(
                    to_wide_z(&sub_win).as_ptr(),
                    SCF_UNPACKAGED,
                    to_wide_z("").as_ptr(),
                    &IID_IStorageFolder,
                    &mut p_out,
                ),
                S_OK
            );
            com_call_release(p_out);

            // Non-empty packageFamilyName, foreign processHandle, secondaryStreamName, unknown flags refused.
            let pkg = to_wide_z("Contoso.App_12345");
            let stream = to_wide_z("altstream");
            assert_eq!(
                CreateStorageItemFromShellItem_FullTrustCaller_ForPackage(
                    sh_file,
                    0,
                    pkg.as_ptr(),
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                E_NOTIMPL
            );
            assert!(p_out.is_null());
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller_ForPackage(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    pkg.as_ptr(),
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                E_NOTIMPL
            );
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle(
                    sh_file,
                    0,
                    null(),
                    0x1234usize as HANDLE,
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                E_ACCESSDENIED
            );
            let bad_stream_opts = StorageItemFromShellItemCreateOptions {
                creation_flags: 0,
                reserved: 0,
                package_family_name: null(),
                process_handle: null_mut(),
                secondary_stream_name: stream.as_ptr(),
            };
            assert_eq!(
                CreateStorageItemFromShellItem(
                    sh_file,
                    &bad_stream_opts,
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                E_NOTIMPL
            );
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
                    sh_file,
                    0x1000,
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                E_NOTIMPL
            );

            // 5. Custom IShellItem callback test: SFGAO_FOLDER|SFGAO_STREAM flips between file and folder via bit 0x2.
            let zip_mock =
                new_mock_shell_item(Some(zip_win.clone()), SFGAO_FOLDER | SFGAO_STREAM, S_OK);
            let mut z_file: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
                    zip_mock.cast(),
                    0,
                    &IID_IStorageFile,
                    &mut z_file,
                ),
                S_OK
            );
            com_call_release(z_file);
            let mut z_folder: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
                    zip_mock.cast(),
                    SCF_ALLOW_STREAM_FOLDERS,
                    &IID_IStorageFolder,
                    &mut z_folder,
                ),
                S_OK
            );
            com_call_release(z_folder);
            assert_eq!(ComObj::inner(zip_mock).display_calls.load(Ordering::Relaxed), 2);
            assert_eq!(ComObj::inner(zip_mock).attr_calls.load(Ordering::Relaxed), 2);
            com_call_release(zip_mock.cast());

            // Non-filesystem and UNC custom IShellItems rejected.
            let virtual_mock = new_mock_shell_item(None, SFGAO_FOLDER, S_OK);
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
                    virtual_mock.cast(),
                    0,
                    &IID_IStorageItem,
                    &mut p_out,
                ),
                E_INVALIDARG
            );
            com_call_release(virtual_mock.cast());

            let unc_mock =
                new_mock_shell_item(Some(r"\\server\share\doc.txt".into()), 0, S_OK);
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller(
                    unc_mock.cast(),
                    0,
                    &IID_IStorageItem,
                    &mut p_out,
                ),
                E_INVALIDARG
            );
            com_call_release(unc_mock.cast());

            // Missing path via Path_ForPackage returns ERROR_FILE_NOT_FOUND.
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller_ForPackage(
                    to_wide_z(&missing_win).as_ptr(),
                    0,
                    null(),
                    &IID_IStorageItem,
                    &mut p_out,
                ),
                HRESULT_ERROR_FILE_NOT_FOUND
            );

            // Guard-page safety for options & packageFamilyName pointers.
            let region = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let guard = region.cast::<u8>().add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            assert_eq!(
                CreateStorageItemFromShellItem(sh_file, guard.cast(), &IID_IStorageFile, &mut p_out),
                E_POINTER
            );
            assert_eq!(
                CreateStorageItemFromShellItem(sh_file, guard.sub(16).cast(), &IID_IStorageFile, &mut p_out),
                E_POINTER
            );
            assert_eq!(
                CreateStorageItemFromShellItem_FullTrustCaller_ForPackage(
                    sh_file,
                    0,
                    guard.cast(),
                    &IID_IStorageFile,
                    &mut p_out,
                ),
                E_INVALIDARG
            );
            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);

            com_call_release(sh_future);
            com_call_release(sh_dir);
            com_call_release(sh_file);
        }
    }

    #[test]
    fn implicit_flags_and_validated_storage_item_cover_callbacks_and_proxy_refusal() {
        let win_dir = String::from(r"C:\Temp\ws_items63_val");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let file_win = format!(r"{win_dir}\alpha.txt");
        let future_win = format!(r"{win_dir}\implicit.bin");
        std::fs::write(host_dir.join("alpha.txt"), b"validated").unwrap();

        unsafe {
            // 1. UseImplicitFlagsAndPackage: valid VT_UI4 implicit flags (0x20 simple) + no PFN.
            let store_ok = new_mock_prop_store(FlagsProp::Value(SCF_USE_SIMPLE_PARSE), None);
            let item_ok = new_mock_implicit_item(future_win.clone(), true, store_ok);
            let mut sfile: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage(
                    item_ok.cast(),
                    0,
                    &IID_IStorageFile,
                    &mut sfile,
                ),
                S_OK
            );
            assert!(!sfile.is_null());
            assert_eq!((*item_ok).gps_calls.load(Ordering::Relaxed), 1);
            assert_eq!((*item_ok).pidl_calls.load(Ordering::Relaxed), 1);
            assert_eq!(ComObj::inner(store_ok).get_value_calls.load(Ordering::Relaxed), 2);
            com_call_release(sfile);
            com_call_release(item_ok.cast());

            // Missing PKEY_StorageItem_CreationFlags -> 0x80070490; wrong type -> DISP_E_TYPEMISMATCH;
            // non-empty implicit PFN -> E_NOTIMPL.
            let mut out: *mut c_void = null_mut();
            let item_missing =
                new_mock_implicit_item(file_win.clone(), false, new_mock_prop_store(FlagsProp::Missing, None));
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage(
                    item_missing.cast(),
                    0,
                    &IID_IStorageFile,
                    &mut out,
                ),
                HRESULT_ERROR_NOT_FOUND
            );
            com_call_release(item_missing.cast());

            let item_bad_vt =
                new_mock_implicit_item(file_win.clone(), false, new_mock_prop_store(FlagsProp::WrongType, None));
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage(
                    item_bad_vt.cast(),
                    0,
                    &IID_IStorageFile,
                    &mut out,
                ),
                DISP_E_TYPEMISMATCH
            );
            com_call_release(item_bad_vt.cast());

            let item_pkg = new_mock_implicit_item(
                file_win.clone(),
                false,
                new_mock_prop_store(FlagsProp::Value(0), Some("Contoso.Pkg_123".into())),
            );
            assert_eq!(
                STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage(
                    item_pkg.cast(),
                    0,
                    &IID_IStorageFile,
                    &mut out,
                ),
                E_NOTIMPL
            );
            com_call_release(item_pkg.cast());

            // 2. GetValidatedStorageItem / GetValidatedStorageItemObject on real local StorageFile.
            let mut real_file: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageFile,
                    &mut real_file,
                ),
                S_OK
            );

            let mut raw_val = [0xA5u8; 10];
            let unaligned_val = raw_val.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                STORAGE_CStorageItem_GetValidatedStorageItem(real_file, null(), unaligned_val),
                S_OK
            );
            assert_eq!((raw_val[0], raw_val[9]), (0xA5, 0xA5));
            let validated_item = unaligned_val.read_unaligned();
            assert!(!validated_item.is_null());

            let mut obj_file: *mut c_void = null_mut();
            assert_eq!(
                CStorageItem_GetValidatedStorageItemObject(
                    validated_item,
                    null(),
                    &IID_IStorageFile,
                    &mut obj_file,
                ),
                S_OK
            );
            assert!(!obj_file.is_null());

            let mut obj_file2: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStorageItem_GetValidatedStorageItemObject(
                    real_file,
                    null(),
                    &IID_IStorageFile,
                    &mut obj_file2,
                ),
                S_OK
            );
            assert!(!obj_file2.is_null());

            // File rejects IID_IStorageFolder through GetValidatedStorageItemObject.
            let mut wrong_obj: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                CStorageItem_GetValidatedStorageItemObject(
                    real_file,
                    null(),
                    &IID_IStorageFolder,
                    &mut wrong_obj,
                ),
                E_NOINTERFACE
            );
            assert!(wrong_obj.is_null());

            com_call_release(obj_file2);
            com_call_release(obj_file);
            com_call_release(validated_item);
            com_call_release(real_file);

            // 3. IRpcOptions locality callback verification:
            //    locality == 0 (process-local) succeeds; locality == 1 (cross-process proxy) refused!
            let local_rpc = new_mock_rpc_proxy(0, true);
            let mut local_out: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStorageItem_GetValidatedStorageItem(
                    local_rpc.cast(),
                    null(),
                    &mut local_out,
                ),
                S_OK
            );
            assert_eq!((*local_rpc).query_calls.load(Ordering::Relaxed), 1);
            com_call_release(local_out);
            com_call_release(local_rpc.cast());

            let remote_rpc = new_mock_rpc_proxy(1, true);
            let mut remote_out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                STORAGE_CStorageItem_GetValidatedStorageItem(
                    remote_rpc.cast(),
                    null(),
                    &mut remote_out,
                ),
                E_ACCESSDENIED
            );
            assert!(remote_out.is_null());
            assert_eq!((*remote_rpc).query_calls.load(Ordering::Relaxed), 1);
            com_call_release(remote_rpc.cast());

            let remote_no_icp = new_mock_rpc_proxy(1, false);
            assert_eq!(
                CStorageItem_GetValidatedStorageItemObject(
                    remote_no_icp.cast(),
                    null(),
                    &IID_IStorageItem,
                    &mut remote_out,
                ),
                E_NOINTERFACE
            );
            com_call_release(remote_no_icp.cast());

            // Unrelated IUnknown and null checks.
            let unrel = new_unrelated();
            assert_eq!(
                STORAGE_CStorageItem_GetValidatedStorageItem(unrel, null(), &mut remote_out),
                E_NOINTERFACE
            );
            assert_eq!(
                STORAGE_CStorageItem_GetValidatedStorageItem(null_mut(), null(), &mut remote_out),
                E_POINTER
            );
            assert_eq!(
                STORAGE_CStorageItem_GetValidatedStorageItem(unrel, null(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                CStorageItem_GetValidatedStorageItemObject(unrel, null(), null(), &mut remote_out),
                E_POINTER
            );
            com_call_release(unrel);
        }
    }
}
