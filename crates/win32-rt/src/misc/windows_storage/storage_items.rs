//! Verified `windows.storage.dll` storage-item and shell-item helpers:
//! - `CreateStorageItemFromPath_FullTrustCaller` (named + Wine ordinal `#5`, Win11 `#10`)
//! - `STORAGE_CreateStorageItemFromPath_FullTrustCaller` (Win11 `#542`, same entry point)
//! - `STORAGE_GetShellItemFromStorageItem` (Win11 `#551`) and `#923` (`GetShellItemFromStorageItem`)
//! - `STORAGE_SHGetDesktopFolderWorker` (Win11 `#568`, tail-calls `SHGetDesktopFolder`)
//! - `SHCreateItemWithParentAndChildId` (Win11 `#419`)
//! - `SHCreateShellItemArrayWithFolderParent` (Win11 `#427`)
//!
//! ABI and semantics verified independently against Microsoft public PDB symbols,
//! x64 `windows.storage.dll` disassembly (`llvm-objdump -p/-s/-d`), Windows SDK
//! `shobjidl_core.h` / `windows.storage.h`, and `crate::misc::shell32`.

use super::{sf_add_ref, sf_qi, sf_release, IID_IStorageItem, StorageFolderObj};
use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable_once, write_null_out, Guid,
};
use crate::misc::combase::{hstring_to_rust, WindowsDeleteString};
use crate::misc::shell32;
use crate::strings;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, LPCWSTR,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

/// Internal WinRT cross-process shell-item bridge interface queried by
/// `GetShellItemFromStorageItem` (`#923`) at `.rdata` `0x1806c2710`.
/// Vtable layout: `IUnknown` (slots 0..2), `GetShellItem(REFIID, void**)` (slot 3).
pub(crate) const IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS: Guid =
    guid("d75c13bb-3883-4bd2-9b7a-334ff6d83066");

/// `STORAGEITEM_CREATION_FLAGS` bit `0x20` (`0x1800b00c4` -> `0x1800b0f70`):
/// parse path with a simple `FILE_ATTRIBUTE_NORMAL` bind context without requiring
/// the file to exist on disk.
const SCF_USE_SIMPLE_PARSE: u32 = 0x20;

const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_ERROR_PATH_NOT_FOUND: HRESULT = 0x8007_0003u32 as i32;

pub(super) unsafe fn readable_iface(ptr: *mut c_void, slots: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    let base = ptr.cast::<*const usize>();
    if !shell32::accessible(base, 1, false) {
        return false;
    }
    let vtbl = base.read_unaligned();
    !vtbl.is_null() && shell32::accessible(vtbl, slots, false)
}

fn is_drive_rooted(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Validate and normalize a guest-local Windows filesystem path.
/// Rejects empty, relative, UNC/network, and wildcard/invalid-character paths.
pub(super) fn parse_local_storage_path(raw: &str) -> Result<String, HRESULT> {
    if raw.is_empty() {
        return Err(E_INVALIDARG);
    }
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if is_drive_rooted(rest) {
            rest
        } else {
            return Err(E_INVALIDARG);
        }
    } else if raw.starts_with(r"\\") || raw.starts_with("//") {
        // Refuse UNC / network shares (guest-local storage only).
        return Err(E_INVALIDARG);
    } else {
        raw
    };
    if !is_drive_rooted(stripped) {
        return Err(E_INVALIDARG);
    }
    for ch in stripped[2..].chars() {
        if (ch as u32) < 0x20 || matches!(ch, '*' | '?' | '"' | '<' | '>' | '|' | ':') {
            return Err(E_INVALIDARG);
        }
    }
    let mut norm = crate::path::normalize(stripped);
    while norm.len() > 3 && norm.ends_with('\\') {
        norm.pop();
    }
    if !is_drive_rooted(&norm) {
        return Err(E_INVALIDARG);
    }
    Ok(norm)
}

unsafe fn create_shell_item_for_path(
    win_path: &str,
    simple: bool,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let wide = strings::to_wide_z(win_path);
    let iid_bytes = iid.to_bytes();
    let mut item: *mut c_void = null_mut();
    let hr = if simple {
        let pidl = shell32::SHSimpleIDListFromPath(wide.as_ptr());
        if pidl.is_null() {
            return E_FAIL;
        }
        let hr = shell32::SHCreateItemFromIDList(pidl, iid_bytes.as_ptr(), &mut item);
        shell32::ILFree(pidl);
        hr
    } else {
        shell32::SHCreateItemFromParsingName(
            wide.as_ptr(),
            null_mut(),
            iid_bytes.as_ptr(),
            &mut item,
        )
    };
    if hr >= 0 {
        ppv.write_unaligned(item);
    }
    hr
}

// ---------------------------------------------------------------------------
// Path-backed StorageFile / StorageFolder with internal ShellItem bridge
// ---------------------------------------------------------------------------

static PSI_INTERNAL_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn psi_from_internal(p: *mut c_void) -> *mut StorageFolderObj {
    (p as *mut u8).sub(std::mem::offset_of!(StorageFolderObj, vtbl_internal))
        as *mut StorageFolderObj
}

unsafe extern "win64" fn psi_internal_qi(
    p: *mut c_void,
    r: *const Guid,
    o: *mut *mut c_void,
) -> HRESULT {
    sf_qi(psi_from_internal(p), r, o)
}

unsafe extern "win64" fn psi_internal_add_ref(p: *mut c_void) -> u32 {
    sf_add_ref(psi_from_internal(p))
}

unsafe extern "win64" fn psi_internal_release(p: *mut c_void) -> u32 {
    sf_release(psi_from_internal(p))
}

unsafe extern "win64" fn psi_internal_get_shell_item(
    p: *mut c_void,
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
    let obj = psi_from_internal(p);
    create_shell_item_for_path(&(*obj).win_path, (*obj).simple, &iid, ppv)
}

pub(super) fn psi_internal_vtbl() -> *const usize {
    register_vtable_once(&PSI_INTERNAL_VTBL, || {
        [
            psi_internal_qi as *const () as usize,
            psi_internal_add_ref as *const () as usize,
            psi_internal_release as *const () as usize,
            psi_internal_get_shell_item as *const () as usize,
        ]
    })
}

/// `windows.storage.dll!CreateStorageItemFromPath_FullTrustCaller` (Wine ordinal `#5`, Win11 `#10`).
///
/// Verified signature (`storage1.map` RVA `0x373bc0`):
/// `HRESULT CreateStorageItemFromPath_FullTrustCaller(PCWSTR path, STORAGEITEM_CREATION_FLAGS flags, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn CreateStorageItemFromPath_FullTrustCaller(
    path: LPCWSTR,
    creation_flags: u32,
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
    if creation_flags & !SCF_USE_SIMPLE_PARSE != 0 {
        return E_NOTIMPL;
    }
    let Ok(raw) = crate::kernel32::memory::read_terminated_text(path as usize, true, 32768) else {
        return E_INVALIDARG;
    };
    let win_path = match parse_local_storage_path(&raw) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return HRESULT_ERROR_PATH_NOT_FOUND;
    };
    let (is_file, simple) = match std::fs::metadata(&host_path) {
        Ok(meta) => (!meta.is_dir(), false),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && (creation_flags & SCF_USE_SIMPLE_PARSE) != 0 =>
        {
            (true, true)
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
    let obj = super::storage_object(win_path, is_file, simple, psi_internal_vtbl());
    let hr = sf_qi(obj, &iid, ppv);
    sf_release(obj);
    hr
}

/// `windows.storage.dll!STORAGE_CreateStorageItemFromPath_FullTrustCaller` (Win11 `#542`).
/// Shares RVA `0x373bc0` with `CreateStorageItemFromPath_FullTrustCaller`.
pub unsafe extern "win64" fn STORAGE_CreateStorageItemFromPath_FullTrustCaller(
    path: LPCWSTR,
    creation_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CreateStorageItemFromPath_FullTrustCaller(path, creation_flags, riid, ppv)
}

/// `windows.storage.dll!STORAGE_GetShellItemFromStorageItem` (Win11 `#551`, tail-calls `#923`).
///
/// Verified signature (`0x18033e100` -> `0x1800eecc0`):
/// `HRESULT GetShellItemFromStorageItem(IUnknown *storageItem, REFIID riid, void **ppv)`.
/// Queries `{d75c13bb-3883-4bd2-9b7a-334ff6d83066}` and invokes slot 3 (`GetShellItem(riid, ppv)`),
/// with an `IStorageItem::get_Path` -> `SHCreateItemFromParsingName` fallback for WinRT storage
/// items that do not expose the internal bridge interface.
pub unsafe extern "win64" fn STORAGE_GetShellItemFromStorageItem(
    storage_item: *mut c_void,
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
    if storage_item.is_null() || !readable_iface(storage_item, 3) {
        return E_INVALIDARG;
    }

    // Primary path: exact Windows internal cross-process shell-item interface.
    let mut internal: *mut c_void = null_mut();
    let hr_qi = com_call_qi(
        storage_item,
        &IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS,
        &mut internal,
    );
    if hr_qi >= 0 && !internal.is_null() {
        let mut local: *mut c_void = null_mut();
        let hr = com_call_slot(
            internal,
            3,
            &iid as *const Guid as u64,
            &mut local as *mut *mut c_void as u64,
            0,
        );
        com_call_release(internal);
        if hr >= 0 {
            ppv.write_unaligned(local);
        }
        return hr;
    }

    // Fallback path: standard IStorageItem::get_Path -> SHCreateItemFromParsingName.
    let mut item: *mut c_void = null_mut();
    let hr_item = com_call_qi(storage_item, &IID_IStorageItem, &mut item);
    if hr_item < 0 || item.is_null() {
        return if hr_qi < 0 { hr_qi } else { E_NOINTERFACE };
    }
    let mut hpath: usize = 0;
    let hr_path = com_call_slot(item, 12, &mut hpath as *mut usize as u64, 0, 0);
    com_call_release(item);
    if hr_path < 0 {
        return hr_path;
    }
    let path_str = hstring_to_rust(hpath);
    let _ = WindowsDeleteString(hpath);
    let win_path = match parse_local_storage_path(&path_str) {
        Ok(p) => p,
        Err(_) => return E_FAIL,
    };
    create_shell_item_for_path(&win_path, false, &iid, ppv)
}

/// `windows.storage.dll` ordinal-only `#923` (`GetShellItemFromStorageItem`).
pub unsafe extern "win64" fn get_shell_item_from_storage_item(
    storage_item: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    STORAGE_GetShellItemFromStorageItem(storage_item, riid, ppv)
}

/// `windows.storage.dll!STORAGE_SHGetDesktopFolderWorker` (Win11 `#568`).
/// Tail-calls `SHGetDesktopFolder` (`0x1802a8440: jmp 0x18012dd90`).
pub unsafe extern "win64" fn STORAGE_SHGetDesktopFolderWorker(ppshf: *mut *mut c_void) -> HRESULT {
    if ppshf.is_null() || !shell32::accessible(ppshf, 1, true) {
        return E_INVALIDARG;
    }
    write_null_out(ppshf);
    shell32::SHGetDesktopFolder(ppshf)
}

/// `windows.storage.dll!SHCreateItemWithParentAndChildId` (Win11 `#419`).
///
/// Verified signature (`0x1802568f0` + `0x1802569a0` + `CShellItem::SetParentAndItem`):
/// `HRESULT SHCreateItemWithParentAndChildId(IShellFolder *psfParent, IChildId *pChildId, REFIID riid, void **ppv)`.
/// `IChildId` vtable slot 3 (`0x18`) returns `PCUITEMID_CHILD GetIDList(void)`.
pub unsafe extern "win64" fn SHCreateItemWithParentAndChildId(
    psf_parent: *mut c_void,
    p_child_id: *mut c_void,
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
    if psf_parent.is_null() || !readable_iface(psf_parent, 3) {
        return E_INVALIDARG;
    }
    if p_child_id.is_null() || !readable_iface(p_child_id, 4) {
        return E_INVALIDARG;
    }

    com_call_add_ref(p_child_id);
    let raw_pidl = com_call_slot_raw(p_child_id, 3, &[]).unwrap_or(0) as *const u8;
    let hr = if raw_pidl.is_null() || !shell32::accessible(raw_pidl, 2, false) {
        E_INVALIDARG
    } else {
        let mut local: *mut c_void = null_mut();
        let hr = shell32::SHCreateItemWithParent(
            null(),
            psf_parent,
            raw_pidl,
            iid.to_bytes().as_ptr(),
            &mut local,
        );
        if hr >= 0 {
            ppv.write_unaligned(local);
        }
        hr
    };
    com_call_release(p_child_id);
    hr
}

/// `windows.storage.dll!SHCreateShellItemArrayWithFolderParent` (Win11 `#427`).
///
/// Verified signature (`0x1804cd3c0` -> `0x1801feb58`, identical init path to `SHCreateShellItemArray(NULL, psf, cidl, apidl, out)`):
/// `HRESULT SHCreateShellItemArrayWithFolderParent(IShellFolder *psfParent, UINT cidl, PCUITEMID_CHILD_ARRAY apidl, IShellItemArray **ppsiItemArray)`.
pub unsafe extern "win64" fn SHCreateShellItemArrayWithFolderParent(
    psf_parent: *mut c_void,
    cidl: u32,
    apidl: *const *const u8,
    ppsi_item_array: *mut *mut c_void,
) -> HRESULT {
    if ppsi_item_array.is_null() || !shell32::accessible(ppsi_item_array, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppsi_item_array);
    if cidl == 0 || apidl.is_null() {
        return E_INVALIDARG;
    }
    if psf_parent.is_null() {
        return E_POINTER;
    }
    if !readable_iface(psf_parent, 3) {
        return E_INVALIDARG;
    }
    let mut local: *mut c_void = null_mut();
    let hr = shell32::SHCreateShellItemArray(null(), psf_parent, cidl, apidl, &mut local);
    if hr >= 0 {
        ppsi_item_array.write_unaligned(local);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::super::{
        create_storage_folder, IID_IStorageFile, IID_IStorageFolder, STORAGE_ITEM_TYPE_FILE,
        STORAGE_ITEM_TYPE_FOLDER,
    };
    use super::*;
    use crate::com::{
        com_add_ref, com_release, qi_helper, ComObj, IID_IPersistIDList, IID_IShellItem,
        IID_IShellItem2,
    };
    use crate::misc::ole32::CoTaskMemFree;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{LPWSTR, S_OK};

    const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
    const IID_ISHELL_ITEM_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
    const IID_ICHILD_ID: Guid = guid("c412bf5b-91ea-4904-b34a-855504fbbf0b");
    const SIGDN_FILESYSPATH: u64 = 0x8005_8000;

    // Mock IChildId whose slot 3 returns a raw PCUITEMID_CHILD pointer.
    struct MockChildId {
        pidl: *const u8,
    }
    type MockChildIdObj = ComObj<MockChildId>;

    unsafe extern "win64" fn mock_child_qi(
        this: *mut MockChildIdObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ICHILD_ID])
    }

    unsafe extern "win64" fn mock_child_get_id_list(this: *mut MockChildIdObj) -> *const u8 {
        ComObj::inner(this).pidl
    }

    fn new_mock_child_id(pidl: *const u8) -> *mut c_void {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_child_qi as *const () as usize,
                com_add_ref::<MockChildId> as *const () as usize,
                com_release::<MockChildId> as *const () as usize,
                mock_child_get_id_list as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockChildId { pidl }).cast()
    }

    // Mock object implementing ONLY IStorageItemInternalAvailableCrossProcess.
    struct MockInternalBridge {
        path: String,
    }
    type MockInternalObj = ComObj<MockInternalBridge>;

    unsafe extern "win64" fn mock_internal_qi(
        this: *mut MockInternalObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS])
    }

    unsafe extern "win64" fn mock_internal_get_shell_item(
        this: *mut MockInternalObj,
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
        create_shell_item_for_path(&ComObj::inner(this).path, false, &iid, ppv)
    }

    fn new_mock_internal_bridge(path: String) -> *mut c_void {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_internal_qi as *const () as usize,
                com_add_ref::<MockInternalBridge> as *const () as usize,
                com_release::<MockInternalBridge> as *const () as usize,
                mock_internal_get_shell_item as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockInternalBridge { path }).cast()
    }

    // Minimal unrelated IUnknown object (implements neither internal bridge nor IStorageItem).
    struct UnrelatedObj;
    unsafe extern "win64" fn unrelated_qi(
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
                unrelated_qi as *const () as usize,
                com_add_ref::<UnrelatedObj> as *const () as usize,
                com_release::<UnrelatedObj> as *const () as usize,
            ]
        });
        ComObj::new(vtbl, UnrelatedObj).cast()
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

    #[test]
    fn create_storage_item_and_get_shell_item_cover_files_folders_simple_and_errors() {
        let win_dir = String::from(r"C:\Temp\ws_storage_items");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let sub_win = format!(r"{win_dir}\SubDir");
        let file_win = format!(r"{win_dir}\report.txt");
        let virtual_win = format!(r"{win_dir}\future.bin");
        let missing_win = format!(r"{win_dir}\absent.txt");
        let missing_dir_win = format!(r"{win_dir}\NoSuchDir\absent.txt");
        std::fs::create_dir_all(host_dir.join("SubDir")).unwrap();
        std::fs::write(host_dir.join("report.txt"), b"storage-item-data").unwrap();

        unsafe {
            // 1. Existing file via CreateStorageItemFromPath_FullTrustCaller (unaligned output).
            let mut raw_out = [0x5Au8; 10];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageFile,
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0x5A, 0x5A));
            let sfile = unaligned_out.read_unaligned();
            assert!(!sfile.is_null());

            // Verify IStorageFile::get_FileType and IStorageItem::get_Path/get_Name/IsOfType.
            let mut ext_h: usize = 0;
            assert_eq!(
                com_call_slot(sfile, 6, &mut ext_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(hstring_to_rust(ext_h), ".txt");
            let _ = WindowsDeleteString(ext_h);

            let mut sitem: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sfile, &IID_IStorageItem, &mut sitem), S_OK);
            let mut name_h: usize = 0;
            let mut path_h: usize = 0;
            let mut is_file: u8 = 0;
            let mut is_folder: u8 = 1;
            assert_eq!(
                com_call_slot(sitem, 11, &mut name_h as *mut usize as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(sitem, 12, &mut path_h as *mut usize as u64, 0, 0),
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
            assert_eq!(
                com_call_slot(
                    sitem,
                    15,
                    STORAGE_ITEM_TYPE_FOLDER as u64,
                    &mut is_folder as *mut u8 as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(hstring_to_rust(name_h), "report.txt");
            assert!(hstring_to_rust(path_h).eq_ignore_ascii_case(&file_win));
            assert_eq!((is_file, is_folder), (1, 0));
            let _ = WindowsDeleteString(name_h);
            let _ = WindowsDeleteString(path_h);

            // Roundtrip to IShellItem via STORAGE_GetShellItemFromStorageItem and #923.
            let mut sh_item: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(sitem, &IID_IShellItem, &mut sh_item),
                S_OK
            );
            assert!(shell_item_fs_path(sh_item).eq_ignore_ascii_case(&file_win));
            com_call_release(sh_item);

            let mut raw_sh = [0xA5u8; 10];
            let unaligned_sh = raw_sh.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                get_shell_item_from_storage_item(sfile, &IID_IShellItem2, unaligned_sh),
                S_OK
            );
            assert_eq!((raw_sh[0], raw_sh[9]), (0xA5, 0xA5));
            let sh_item2 = unaligned_sh.read_unaligned();
            assert!(shell_item_fs_path(sh_item2).eq_ignore_ascii_case(&file_win));
            com_call_release(sh_item2);

            // File rejects IID_IStorageFolder.
            let mut wrong_iface: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                STORAGE_CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageFolder,
                    &mut wrong_iface,
                ),
                E_NOINTERFACE
            );
            assert!(wrong_iface.is_null());

            com_call_release(sitem);
            com_call_release(sfile);

            // 2. Existing directory via STORAGE_CreateStorageItemFromPath_FullTrustCaller + extended prefix.
            let ext_sub = format!(r"\\?\{sub_win}\");
            let mut sfolder: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&ext_sub).as_ptr(),
                    0,
                    &IID_IStorageFolder,
                    &mut sfolder,
                ),
                S_OK
            );
            assert!(!sfolder.is_null());
            let mut folder_as_file: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(sfolder, &IID_IStorageFile, &mut folder_as_file),
                E_NOINTERFACE
            );
            let mut folder_sh: *mut c_void = null_mut();
            assert_eq!(
                get_shell_item_from_storage_item(sfolder, &IID_IShellItem, &mut folder_sh),
                S_OK
            );
            assert!(shell_item_fs_path(folder_sh).eq_ignore_ascii_case(&sub_win));
            com_call_release(folder_sh);
            com_call_release(sfolder);

            // 3. SCF_USE_SIMPLE_PARSE (0x20) allows a non-existent local file path without creating it.
            let mut simple_item: *mut c_void = null_mut();
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&virtual_win).as_ptr(),
                    SCF_USE_SIMPLE_PARSE,
                    &IID_IStorageItem,
                    &mut simple_item,
                ),
                S_OK
            );
            assert!(!host_dir.join("future.bin").exists());
            let mut simple_sh: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(simple_item, &IID_IShellItem, &mut simple_sh),
                S_OK
            );
            assert!(shell_item_fs_path(simple_sh).eq_ignore_ascii_case(&virtual_win));
            com_call_release(simple_sh);
            com_call_release(simple_item);

            // 4. Fallback path: windows_storage.rs StorageFolder without internal cross-process bridge.
            let plain_folder = create_storage_folder(sub_win.clone());
            let mut fb_sh: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(plain_folder, &IID_IShellItem, &mut fb_sh),
                S_OK
            );
            assert!(shell_item_fs_path(fb_sh).eq_ignore_ascii_case(&sub_win));
            com_call_release(fb_sh);
            com_call_release(plain_folder);

            // 5. Custom object implementing only IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS.
            let custom = new_mock_internal_bridge(file_win.clone());
            let mut custom_sh: *mut c_void = null_mut();
            assert_eq!(
                get_shell_item_from_storage_item(custom, &IID_IShellItem, &mut custom_sh),
                S_OK
            );
            assert!(shell_item_fs_path(custom_sh).eq_ignore_ascii_case(&file_win));
            com_call_release(custom_sh);
            com_call_release(custom);

            // 6. Negative checks: null/invalid pointers, relative/UNC/wildcard/missing paths, unrelated COM object.
            let mut out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&file_win).as_ptr(),
                    0,
                    null(),
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(null(), 0, &IID_IStorageItem, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z("").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(r"relative\report.txt").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(r"\\server\share\report.txt").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(r"C:\Temp\bad*.txt").as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&missing_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                CreateStorageItemFromPath_FullTrustCaller(
                    to_wide_z(&missing_dir_win).as_ptr(),
                    0,
                    &IID_IStorageItem,
                    &mut out,
                ),
                HRESULT_ERROR_PATH_NOT_FOUND
            );

            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(null_mut(), &IID_IShellItem, null_mut()),
                E_POINTER
            );
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(null_mut(), null(), &mut out),
                E_POINTER
            );
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(null_mut(), &IID_IShellItem, &mut out),
                E_INVALIDARG
            );
            let unrelated = new_unrelated();
            assert_eq!(
                STORAGE_GetShellItemFromStorageItem(unrelated, &IID_IShellItem, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            com_call_release(unrelated);
        }
    }

    #[test]
    fn desktop_worker_child_id_item_and_folder_parent_array_work() {
        let win_dir = String::from(r"C:\Temp\ws_shell_helpers");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let sub_win = format!(r"{win_dir}\FolderA");
        let file_win = format!(r"{win_dir}\alpha.txt");
        std::fs::create_dir_all(host_dir.join("FolderA")).unwrap();
        std::fs::write(host_dir.join("alpha.txt"), b"abc").unwrap();

        unsafe {
            // 1. STORAGE_SHGetDesktopFolderWorker: NULL rejection + unaligned output.
            assert_eq!(STORAGE_SHGetDesktopFolderWorker(null_mut()), E_INVALIDARG);
            let mut raw_desk = [0x3Cu8; 10];
            let unaligned_desk = raw_desk.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(STORAGE_SHGetDesktopFolderWorker(unaligned_desk), S_OK);
            assert_eq!((raw_desk[0], raw_desk[9]), (0x3C, 0x3C));
            let desktop = unaligned_desk.read_unaligned();
            assert!(!desktop.is_null());

            // Bind parent IShellFolder for win_dir.
            let mut dir_pidl: *mut u8 = null_mut();
            let mut sub_pidl: *mut u8 = null_mut();
            let mut file_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&win_dir).as_ptr(),
                    &mut dir_pidl,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&sub_win).as_ptr(),
                    &mut sub_pidl,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&file_win).as_ptr(),
                    &mut file_pidl,
                    null_mut()
                ),
                S_OK
            );
            let c_sub = shell32::ILFindChild(dir_pidl, sub_pidl).cast_const();
            let c_file = shell32::ILFindChild(dir_pidl, file_pidl).cast_const();
            assert!(!c_sub.is_null() && !c_file.is_null());

            let mut folder: *mut c_void = null_mut();
            assert_eq!(
                shell32::SHBindToObject(
                    desktop,
                    dir_pidl,
                    null_mut(),
                    IID_ISHELL_FOLDER.to_bytes().as_ptr(),
                    &mut folder,
                ),
                S_OK
            );
            assert!(!folder.is_null());

            // 2. SHCreateItemWithParentAndChildId: positive (subfolder + IChildId) + unaligned output.
            let child_obj = new_mock_child_id(c_file);
            let mut raw_item = [0x77u8; 10];
            let unaligned_item = raw_item.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    child_obj,
                    &IID_IShellItem,
                    unaligned_item,
                ),
                S_OK
            );
            assert_eq!((raw_item[0], raw_item[9]), (0x77, 0x77));
            let created_item = unaligned_item.read_unaligned();
            assert!(!created_item.is_null());
            assert!(shell_item_fs_path(created_item).eq_ignore_ascii_case(&file_win));
            let mut roundtrip_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHGetIDListFromObject(created_item, &mut roundtrip_pidl),
                S_OK
            );
            assert_eq!(
                shell32::ILIsEqual(roundtrip_pidl, file_pidl),
                crate::types::TRUE
            );
            shell32::ILFree(roundtrip_pidl);
            com_call_release(created_item);

            // Verify requesting IPersistIDList and rejecting unknown IID.
            let mut persist: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    child_obj,
                    &IID_IPersistIDList,
                    &mut persist
                ),
                S_OK
            );
            com_call_release(persist);
            let mut bad_iface: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    child_obj,
                    &IID_ISHELL_ITEM_ARRAY,
                    &mut bad_iface
                ),
                E_NOINTERFACE
            );
            assert!(bad_iface.is_null());

            // Negative checks for SHCreateItemWithParentAndChildId.
            assert_eq!(
                SHCreateItemWithParentAndChildId(folder, child_obj, &IID_IShellItem, null_mut()),
                E_POINTER
            );
            assert_eq!(
                SHCreateItemWithParentAndChildId(folder, child_obj, null(), &mut bad_iface),
                E_POINTER
            );
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    null_mut(),
                    child_obj,
                    &IID_IShellItem,
                    &mut bad_iface
                ),
                E_INVALIDARG
            );
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    null_mut(),
                    &IID_IShellItem,
                    &mut bad_iface
                ),
                E_INVALIDARG
            );
            let null_child = new_mock_child_id(null());
            assert_eq!(
                SHCreateItemWithParentAndChildId(
                    folder,
                    null_child,
                    &IID_IShellItem,
                    &mut bad_iface
                ),
                E_INVALIDARG
            );
            com_call_release(null_child);
            assert_eq!(com_call_release(child_obj), 0);

            // 3. SHCreateShellItemArrayWithFolderParent: positive + unaligned output + negative checks.
            let children = [c_sub, c_file];
            let mut raw_arr = [0xEEu8; 10];
            let unaligned_arr = raw_arr.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 2, children.as_ptr(), unaligned_arr),
                S_OK
            );
            assert_eq!((raw_arr[0], raw_arr[9]), (0xEE, 0xEE));
            let arr = unaligned_arr.read_unaligned();
            assert!(!arr.is_null());

            let mut count: u32 = 0;
            assert_eq!(
                com_call_slot(arr, 7, &mut count as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);
            let mut item0: *mut c_void = null_mut();
            let mut item1: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(arr, 8, 0, &mut item0 as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(arr, 8, 1, &mut item1 as *mut *mut c_void as u64, 0),
                S_OK
            );
            assert!(shell_item_fs_path(item0).eq_ignore_ascii_case(&sub_win));
            assert!(shell_item_fs_path(item1).eq_ignore_ascii_case(&file_win));
            com_call_release(item0);
            com_call_release(item1);
            com_call_release(arr);

            let mut out_arr: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 2, children.as_ptr(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 0, children.as_ptr(), &mut out_arr),
                E_INVALIDARG
            );
            assert!(out_arr.is_null());
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(folder, 1, null(), &mut out_arr),
                E_INVALIDARG
            );
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(
                    null_mut(),
                    1,
                    children.as_ptr(),
                    &mut out_arr
                ),
                E_POINTER
            );
            assert_eq!(
                SHCreateShellItemArrayWithFolderParent(
                    0x10usize as *mut c_void,
                    1,
                    children.as_ptr(),
                    &mut out_arr,
                ),
                E_INVALIDARG
            );

            com_call_release(folder);
            com_call_release(desktop);
            shell32::ILFree(file_pidl);
            shell32::ILFree(sub_pidl);
            shell32::ILFree(dir_pidl);
        }
    }

    #[test]
    fn storage_item_exports_visibility_and_forpackage_stub_boundaries() {
        for sym in [
            "CreateStorageItemFromPath_FullTrustCaller",
            "STORAGE_CreateStorageItemFromPath_FullTrustCaller",
            "STORAGE_GetShellItemFromStorageItem",
            "STORAGE_SHGetDesktopFolderWorker",
            "SHCreateItemWithParentAndChildId",
            "SHCreateShellItemArrayWithFolderParent",
        ] {
            let ptr = crate::lookup("windows.storage.dll", sym)
                .unwrap_or_else(|| panic!("missing windows.storage.dll!{sym}"));
            assert!(
                !crate::is_wine_stub(ptr),
                "windows.storage.dll!{sym} should resolve to a native provider"
            );
        }

        // Wine 12 spec ordinal #5 is CreateStorageItemFromPath_FullTrustCaller.
        let ord5 = crate::lookup_ordinal("windows.storage.dll", 5)
            .expect("missing windows.storage.dll!#5");
        assert!(!crate::is_wine_stub(ord5));

        // #923 is ordinal-only (GetShellItemFromStorageItem is not exported by name).
        let ord923 = crate::lookup_ordinal("windows.storage.dll", 923)
            .expect("missing windows.storage.dll!#923");
        assert!(!crate::is_wine_stub(ord923));
        assert_eq!(crate::lookup("windows.storage.dll", "#923"), None);
        assert_eq!(
            crate::lookup("windows.storage.dll", "GetShellItemFromStorageItem"),
            None
        );

        for name in [
            "CreateStorageItemFromPath_FullTrustCaller_ForPackage",
            "STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage",
        ] {
            assert!(!crate::is_wine_stub(crate::lookup("windows.storage.dll", name).expect(name)));
        }
        for stub_sym in [
            "CreateStorageItemFromPath_PartialTrustCaller",
            "STORAGE_CreateStorageItemFromPath_PartialTrustCaller",
        ] {
            let ptr = crate::lookup("windows.storage.dll", stub_sym)
                .unwrap_or_else(|| panic!("missing stub windows.storage.dll!{stub_sym}"));
            assert!(
                crate::is_wine_stub(ptr),
                "windows.storage.dll!{stub_sym} must stay a Wine stub"
            );
        }
        let ord6 = crate::lookup_ordinal("windows.storage.dll", 6)
            .expect("missing windows.storage.dll!#6");
        assert_eq!(Some(ord6), crate::lookup("windows.storage.dll", "CreateStorageItemFromPath_FullTrustCaller_ForPackage"));
    }
}
