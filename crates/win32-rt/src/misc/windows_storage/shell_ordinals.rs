//! Verified `shell32.dll` -> `windows.storage.dll` ordinal-only shell exports:
//! `#77` (`SHMapPIDLToSystemImageListIndex`), `#95` (`SHLogILFromFSIL`),
//! `#172` (`SHCreateLinks`), `#244` (`SHInitRestricted`), `#660` (`FileIconInit`),
//! `#740` (`SHCreateFileDataObject`), and `#750` (`SHGetAttributesFromDataObject`).
//!
//! Prototypes and ordinal assignments come from Windows SDK `shlobj_core.h`,
//! pinned Wine 12.0-rc2 `dlls/shell32/shell32.spec` and
//! `dlls/windows.storage/windows.storage.spec` (LGPL-2.1-or-later), and
//! Geoff Chappell's `SHELL32` ordinal reference.

use crate::com::{com_call_release, com_call_slot, guid, write_null_out, Guid, IID_IShellItem};
use crate::misc::ole32::ReleaseStgMedium;
use crate::misc::shell32;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

const IID_IDATA_OBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_ISHELL_ITEM_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
const CF_HDROP: u16 = 15;
const TYMED_HGLOBAL: u32 = 1;
const SIATTRIBFLAGS_AND: u64 = 1;
const MAX_HDROP_ITEMS: u32 = 0x1_0000;

fn shell32_extra(name: &str) -> *const () {
    shell32::EXTRA_EXPORTS
        .iter()
        .find(|e| e.name == name)
        .expect("shell32 EXTRA_EXPORTS entry missing")
        .ptr
        .0
}

unsafe fn readable_iface(ptr: *mut c_void, slots: usize) -> bool {
    let base = ptr.cast::<*const usize>();
    shell32::accessible(base, 1, false) && shell32::accessible(base.read_unaligned(), slots, false)
}

/// `windows.storage.dll` ordinal `#95` (`SHLogILFromFSIL`).
/// Wine 12.0-rc2 `dlls/shell32/shell32.spec` ordinal 95; Geoff Chappell `SHELL32` #95.
pub(super) unsafe extern "win64" fn sh_log_il_from_fsil(pidl: *const u8) -> *mut u8 {
    static FN: OnceLock<usize> = OnceLock::new();
    let addr = *FN.get_or_init(|| shell32_extra("#95") as usize);
    let target: unsafe extern "win64" fn(*const u8) -> *mut u8 = std::mem::transmute(addr);
    target(pidl)
}

/// `windows.storage.dll` ordinal `#172` (`SHCreateLinks`).
/// Wine 12.0-rc2 `dlls/shell32/shell32.spec` ordinal 172; Geoff Chappell `SHELL32` #172.
pub(super) unsafe extern "win64" fn sh_create_links(
    owner: HWND,
    dir: LPCSTR,
    object: *mut c_void,
    flags: u32,
    result: *mut *mut u8,
) -> HRESULT {
    static FN: OnceLock<usize> = OnceLock::new();
    let addr = *FN.get_or_init(|| shell32_extra("#172") as usize);
    let target: unsafe extern "win64" fn(HWND, LPCSTR, *mut c_void, u32, *mut *mut u8) -> HRESULT =
        std::mem::transmute(addr);
    target(owner, dir, object, flags, result)
}

/// `windows.storage.dll` ordinal `#244` (`SHInitRestricted`).
/// Wine 12.0-rc2 `dlls/shell32/shell32.spec` ordinal 244; Geoff Chappell `SHELL32` #244.
pub(super) unsafe extern "win64" fn sh_init_restricted(
    reserved: LPCVOID,
    key: LPCWSTR,
) -> BOOL {
    static FN: OnceLock<usize> = OnceLock::new();
    let addr = *FN.get_or_init(|| shell32_extra("#244") as usize);
    let target: unsafe extern "win64" fn(LPCVOID, LPCWSTR) -> BOOL = std::mem::transmute(addr);
    target(reserved, key)
}

/// `windows.storage.dll` ordinal `#660` (`FileIconInit`).
/// Windows SDK `shlobj_core.h`; Wine 12.0-rc2 `dlls/shell32/shell32.spec` ordinal 660.
pub(super) unsafe extern "win64" fn file_icon_init(restore_cache: BOOL) -> BOOL {
    static FN: OnceLock<usize> = OnceLock::new();
    let addr = *FN.get_or_init(|| shell32_extra("#660") as usize);
    let target: unsafe extern "win64" fn(BOOL) -> BOOL = std::mem::transmute(addr);
    target(restore_cache)
}

/// `windows.storage.dll` ordinal `#740` (`SHCreateFileDataObject`).
/// Geoff Chappell `SHELL32` 6.0 ordinal 740, Vista+ predecessor to `SHCreateDataObject`
/// (`shlobj_core.h`): returns an `IDataObject` carrying `CFSTR_SHELLIDLIST`, `CF_HDROP`,
/// `CFSTR_FILENAMEA/W`, and optional inner `IDataObject` delegation.
pub(super) unsafe extern "win64" fn sh_create_file_data_object(
    pidl_folder: *const u8,
    cidl: u32,
    apidl: *const *const u8,
    pdt_inner: *mut c_void,
    pp_data_obj: *mut *mut c_void,
) -> HRESULT {
    if pp_data_obj.is_null() || !shell32::accessible(pp_data_obj, 1, true) {
        return E_POINTER;
    }
    write_null_out(pp_data_obj);
    if !pdt_inner.is_null() && !readable_iface(pdt_inner, 4) {
        return E_INVALIDARG;
    }
    let iid = IID_IDATA_OBJECT.to_bytes();
    shell32::SHCreateDataObject(pidl_folder, cidl, apidl, pdt_inner, iid.as_ptr(), pp_data_obj)
}

unsafe fn eval_hdrop_attributes(
    hdrop: HANDLE,
    mask: DWORD,
    out_attrs: *mut DWORD,
    out_count: *mut UINT,
) -> HRESULT {
    let count = shell32::DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
    if count == 0 {
        return S_FALSE;
    }
    if count > MAX_HDROP_ITEMS {
        return E_OUTOFMEMORY;
    }
    let mut common: DWORD = 0;
    if !out_attrs.is_null() && mask != 0 {
        let item_iid = IID_IShellItem.to_bytes();
        for i in 0..count {
            let len = shell32::DragQueryFileW(hdrop, i, null_mut(), 0);
            if len == 0 || len == u32::MAX {
                return E_FAIL;
            }
            let mut path = vec![0u16; len as usize + 1];
            if shell32::DragQueryFileW(hdrop, i, path.as_mut_ptr(), len + 1) != len {
                return E_FAIL;
            }
            let mut item: *mut c_void = null_mut();
            let hr = shell32::SHCreateItemFromParsingName(
                path.as_ptr(),
                null_mut(),
                item_iid.as_ptr(),
                &mut item,
            );
            if hr < 0 || item.is_null() {
                return if hr < 0 { hr } else { E_FAIL };
            }
            let mut attr: DWORD = 0;
            let hr_attr = com_call_slot(item, 6, mask as u64, &mut attr as *mut DWORD as u64, 0);
            com_call_release(item);
            if hr_attr < 0 {
                return hr_attr;
            }
            common = if i == 0 { attr } else { common & attr };
        }
        common &= mask;
    }
    if !out_count.is_null() {
        out_count.write_unaligned(count);
    }
    if !out_attrs.is_null() {
        out_attrs.write_unaligned(common);
    }
    S_OK
}

/// `windows.storage.dll` ordinal `#750` (`SHGetAttributesFromDataObject`).
/// Windows SDK `shlobj_core.h`; Geoff Chappell `SHELL32` 6.0 ordinal 750.
/// Returns `S_OK` with item count and common `SFGAO` attributes for shell data objects
/// (`CFSTR_SHELLIDLIST` or `CF_HDROP`), or `S_FALSE` with zeroed attributes for
/// non-shell data objects.
pub(super) unsafe extern "win64" fn sh_get_attributes_from_data_object(
    pdo: *mut c_void,
    dw_attribute_mask: DWORD,
    pdw_attributes: *mut DWORD,
    pc_items: *mut UINT,
) -> HRESULT {
    if !pdw_attributes.is_null() {
        if !shell32::accessible(pdw_attributes, 1, true) {
            return E_POINTER;
        }
        pdw_attributes.write_unaligned(0);
    }
    if !pc_items.is_null() {
        if !shell32::accessible(pc_items, 1, true) {
            return E_POINTER;
        }
        pc_items.write_unaligned(0);
    }
    if pdo.is_null() {
        return S_OK;
    }
    if !readable_iface(pdo, 4) {
        return E_INVALIDARG;
    }

    // Primary path: CFSTR_SHELLIDLIST via IShellItemArray.
    let mut array: *mut c_void = null_mut();
    let arr_iid = IID_ISHELL_ITEM_ARRAY.to_bytes();
    let hr = shell32::SHCreateShellItemArrayFromDataObject(pdo, arr_iid.as_ptr(), &mut array);
    if hr >= 0 && !array.is_null() {
        let mut count: u32 = 0;
        let hr_count = com_call_slot(array, 7, &mut count as *mut u32 as u64, 0, 0);
        if hr_count < 0 {
            com_call_release(array);
            return hr_count;
        }
        let mut attrs: DWORD = 0;
        if !pdw_attributes.is_null() && count > 0 && dw_attribute_mask != 0 {
            let hr_attr = com_call_slot(
                array,
                6,
                SIATTRIBFLAGS_AND,
                dw_attribute_mask as u64,
                &mut attrs as *mut DWORD as u64,
            );
            if hr_attr < 0 {
                com_call_release(array);
                return hr_attr;
            }
            attrs &= dw_attribute_mask;
        }
        com_call_release(array);
        if !pc_items.is_null() {
            pc_items.write_unaligned(count);
        }
        if !pdw_attributes.is_null() {
            pdw_attributes.write_unaligned(attrs);
        }
        return S_OK;
    }

    // Fallback path: CF_HDROP for shell file-drop data objects without CIDA.
    let fmt: [u64; 4] = [CF_HDROP as u64, 0, 0xffff_ffff_0000_0001, TYMED_HGLOBAL as u64];
    let mut medium: [u64; 3] = [0; 3];
    let hr_drop = com_call_slot(
        pdo,
        3,
        fmt.as_ptr() as u64,
        medium.as_mut_ptr() as u64,
        0,
    );
    if hr_drop < 0 {
        return S_FALSE;
    }
    let result = if medium[0] as u32 == TYMED_HGLOBAL && medium[1] != 0 {
        eval_hdrop_attributes(
            medium[1] as HANDLE,
            dw_attribute_mask,
            pdw_attributes,
            pc_items,
        )
    } else {
        S_FALSE
    };
    ReleaseStgMedium(medium.as_mut_ptr().cast());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_release, qi_helper, register_vtable_once, ComObj,
    };
    use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
    use crate::strings::{from_wide, to_wide_z};
    use std::ptr::null;

    const SFGAO_FOLDER: DWORD = 0x2000_0000;
    const SFGAO_FILESYSTEM: DWORD = 0x4000_0000;
    const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as i32;

    struct MockDrop {
        hdrop: Option<Vec<u8>>,
    }
    type MockDropObj = ComObj<MockDrop>;

    unsafe extern "win64" fn mock_qi(
        this: *mut MockDropObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IDATA_OBJECT])
    }

    unsafe extern "win64" fn mock_get_data(
        this: *mut MockDropObj,
        fmt: *const u8,
        med: *mut u8,
    ) -> HRESULT {
        if fmt.is_null() || med.is_null() {
            return E_POINTER;
        }
        let cf = fmt.cast::<u16>().read_unaligned();
        let tymed = fmt.add(24).cast::<u32>().read_unaligned();
        let Some(ref bytes) = ComObj::inner(this).hdrop else {
            return DV_E_FORMATETC;
        };
        if cf != CF_HDROP || (tymed & TYMED_HGLOBAL) == 0 {
            return DV_E_FORMATETC;
        }
        let handle = GlobalAlloc(0x0002, bytes.len());
        if handle.is_null() {
            return E_OUTOFMEMORY;
        }
        let dst = GlobalLock(handle);
        if dst.is_null() {
            GlobalFree(handle);
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
        GlobalUnlock(handle);
        med.cast::<u32>().write_unaligned(TYMED_HGLOBAL);
        med.add(8).cast::<HANDLE>().write_unaligned(handle);
        med.add(16).cast::<*mut c_void>().write_unaligned(null_mut());
        S_OK
    }

    fn new_mock_drop(hdrop: Option<Vec<u8>>) -> *mut c_void {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<MockDrop> as *const () as usize,
                com_release::<MockDrop> as *const () as usize,
                mock_get_data as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockDrop { hdrop }).cast()
    }

    fn build_wide_hdrop(paths: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&20u32.to_le_bytes()); // pFiles
        out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
        out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
        out.extend_from_slice(&0i32.to_le_bytes()); // fNC
        out.extend_from_slice(&1i32.to_le_bytes()); // fWide
        for path in paths {
            for u in path.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn ordinal_only_visibility_and_stub_boundaries() {
        for (ord, hidden_name) in [
            (77, "SHMapPIDLToSystemImageListIndex"),
            (95, "SHLogILFromFSIL"),
            (172, "SHCreateLinks"),
            (243, "SHGetPropertyStoreFromIDList"),
            (244, "SHInitRestricted"),
            (660, "FileIconInit"),
            (740, "SHCreateFileDataObject"),
            (750, "SHGetAttributesFromDataObject"),
            (764, "AssocCreateElement"),
            (765, "AssocElemCreateForKey"),
        ] {
            let ptr = crate::lookup_ordinal("windows.storage.dll", ord)
                .unwrap_or_else(|| panic!("missing windows.storage.dll!#{ord}"));
            assert!(
                !crate::is_wine_stub(ptr),
                "windows.storage.dll!#{ord} should resolve to a native provider"
            );
            let hash = format!("#{ord}");
            assert_eq!(crate::lookup("windows.storage.dll", &hash), None);
            assert_eq!(crate::lookup("windows.storage.dll", hidden_name), None);
        }

        for (dll, ord, stub) in [
            ("windows.storage.dll", 761u16, false),
            ("windows.storage.dll", 897u16, true),
            ("appxdeploymentclient.dll", 1u16, true),
            ("windows.networking.dll", 1u16, false),
        ] {
            let ptr = crate::lookup_ordinal(dll, ord)
                .unwrap_or_else(|| panic!("missing {dll}!#{ord}"));
            assert_eq!(crate::is_wine_stub(ptr), stub, "{dll}!#{ord}");
        }
        let q = crate::lookup("query.dll", "_AbortMerges@16").expect("query stub");
        assert!(crate::is_wine_stub(q));
    }

    #[test]
    fn file_data_object_and_attributes_handle_cida_hdrop_unaligned_and_errors() {
        let win_dir = String::from(r"C:\Temp\ws_dataobj");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let sub_win = format!(r"{win_dir}\SubFolder");
        let file_win = format!(r"{win_dir}\note.txt");
        std::fs::create_dir_all(host_dir.join("SubFolder")).unwrap();
        std::fs::write(host_dir.join("note.txt"), b"storage-test").unwrap();

        unsafe {
            let mut parent_pidl: *mut u8 = null_mut();
            let mut sub_pidl: *mut u8 = null_mut();
            let mut file_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(to_wide_z(&win_dir).as_ptr(), &mut parent_pidl, null_mut()),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(to_wide_z(&sub_win).as_ptr(), &mut sub_pidl, null_mut()),
                S_OK
            );
            assert_eq!(
                shell32::SHILCreateFromPath(to_wide_z(&file_win).as_ptr(), &mut file_pidl, null_mut()),
                S_OK
            );
            let c_sub = shell32::ILFindChild(parent_pidl, sub_pidl).cast_const();
            let c_file = shell32::ILFindChild(parent_pidl, file_pidl).cast_const();
            assert!(!c_sub.is_null() && !c_file.is_null());

            // #740 rejects null output and invalid inner interface.
            assert_eq!(
                sh_create_file_data_object(parent_pidl, 1, &c_file, null_mut(), null_mut()),
                E_POINTER
            );
            let mut bad_out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                sh_create_file_data_object(
                    parent_pidl,
                    1,
                    &c_file,
                    0x10usize as *mut c_void,
                    &mut bad_out,
                ),
                E_INVALIDARG
            );
            assert!(bad_out.is_null());

            // #740 writes into an unaligned output slot without disturbing guard bytes.
            let children = [c_sub, c_file];
            let mut raw_obj = [0x5Au8; 10];
            let unaligned_out = raw_obj.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                sh_create_file_data_object(
                    parent_pidl,
                    2,
                    children.as_ptr(),
                    null_mut(),
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((raw_obj[0], raw_obj[9]), (0x5A, 0x5A));
            let obj = unaligned_out.read_unaligned();
            assert!(!obj.is_null());

            // #750 reads common attributes across folder + file into unaligned outputs.
            let mut single_obj: *mut c_void = null_mut();
            assert_eq!(
                sh_create_file_data_object(parent_pidl, 1, &c_sub, null_mut(), &mut single_obj),
                S_OK
            );
            let mut single_attr: DWORD = 0;
            let mut single_cnt: UINT = 0;
            assert_eq!(
                sh_get_attributes_from_data_object(
                    single_obj,
                    SFGAO_FILESYSTEM | SFGAO_FOLDER,
                    &mut single_attr,
                    &mut single_cnt,
                ),
                S_OK
            );
            assert_eq!(single_cnt, 1);
            assert_eq!(single_attr, SFGAO_FILESYSTEM | SFGAO_FOLDER);
            com_call_release(single_obj);

            let mut raw_attr = [0xA5u8; 6];
            let mut raw_cnt = [0x3Cu8; 6];
            let p_attr = raw_attr.as_mut_ptr().add(1).cast::<DWORD>();
            let p_cnt = raw_cnt.as_mut_ptr().add(1).cast::<UINT>();
            assert_eq!(
                sh_get_attributes_from_data_object(
                    obj,
                    SFGAO_FILESYSTEM | SFGAO_FOLDER,
                    p_attr,
                    p_cnt,
                ),
                S_OK
            );
            assert_eq!((raw_attr[0], raw_attr[5]), (0xA5, 0xA5));
            assert_eq!((raw_cnt[0], raw_cnt[5]), (0x3C, 0x3C));
            assert_eq!(p_cnt.read_unaligned(), 2);
            assert_eq!(p_attr.read_unaligned(), SFGAO_FILESYSTEM);

            // Optional NULL outputs work.
            let mut cnt_only: UINT = 0;
            assert_eq!(
                sh_get_attributes_from_data_object(obj, SFGAO_FILESYSTEM, null_mut(), &mut cnt_only),
                S_OK
            );
            assert_eq!(cnt_only, 2);
            com_call_release(obj);

            // #750 NULL pdo succeeds with zeroed outputs.
            let mut attrs: DWORD = 0xFFFF;
            let mut cnt: UINT = 99;
            assert_eq!(
                sh_get_attributes_from_data_object(null_mut(), SFGAO_FILESYSTEM, &mut attrs, &mut cnt),
                S_OK
            );
            assert_eq!((attrs, cnt), (0, 0));

            // #750 invalid pointer fails cleanly.
            assert_eq!(
                sh_get_attributes_from_data_object(0x10usize as *mut c_void, SFGAO_FILESYSTEM, &mut attrs, &mut cnt),
                E_INVALIDARG
            );

            // #750 CF_HDROP-only fallback path.
            let drop_obj = new_mock_drop(Some(build_wide_hdrop(&[&sub_win, &file_win])));
            attrs = 0;
            cnt = 0;
            assert_eq!(
                sh_get_attributes_from_data_object(
                    drop_obj,
                    SFGAO_FILESYSTEM | SFGAO_FOLDER,
                    &mut attrs,
                    &mut cnt,
                ),
                S_OK
            );
            assert_eq!((attrs, cnt), (SFGAO_FILESYSTEM, 2));
            com_call_release(drop_obj);

            // #750 non-shell IDataObject returns S_FALSE with zeroed attributes.
            let non_shell = new_mock_drop(None);
            attrs = 0xDEAD_BEEF;
            cnt = 7;
            assert_eq!(
                sh_get_attributes_from_data_object(non_shell, SFGAO_FILESYSTEM, &mut attrs, &mut cnt),
                S_FALSE
            );
            assert_eq!((attrs, cnt), (0, 0));
            com_call_release(non_shell);

            shell32::ILFree(file_pidl);
            shell32::ILFree(sub_pidl);
            shell32::ILFree(parent_pidl);
        }

    }

    #[test]
    fn forwarded_shell_ordinals_execute_real_local_behavior() {
        let _profile = crate::path::tests::temp_mount(r"C:\Users");
        let win_dir = String::from(r"C:\Temp\ws_ordinals");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let host_dir = &mount.root;
        let links_win = format!(r"{win_dir}\Links");
        let file_win = format!(r"{win_dir}\doc.txt");
        std::fs::create_dir_all(host_dir.join("Links")).unwrap();
        std::fs::write(host_dir.join("doc.txt"), b"hello").unwrap();

        unsafe {
            // #244 SHInitRestricted
            assert_eq!(sh_init_restricted(null(), null()), TRUE);
            assert_eq!(sh_init_restricted(null(), to_wide_z("Policy").as_ptr()), TRUE);
            assert_eq!(sh_init_restricted(null(), to_wide_z("BogusKey").as_ptr()), FALSE);

            // #660 FileIconInit
            assert_eq!(file_icon_init(FALSE), TRUE);
            crate::teb::set_last_error(0);
            assert_eq!(file_icon_init(TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // #77 SHMapPIDLToSystemImageListIndex
            assert_eq!(
                shell32::SHMapPIDLToSystemImageListIndex(null_mut(), null(), null_mut()),
                -1
            );
            let mut desktop: *mut c_void = null_mut();
            assert_eq!(shell32::SHGetDesktopFolder(&mut desktop), S_OK);
            let mut file_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(to_wide_z(&file_win).as_ptr(), &mut file_pidl, null_mut()),
                S_OK
            );
            let mut raw_sel = [0xEEu8; 6];
            let p_sel = raw_sel.as_mut_ptr().add(1).cast::<i32>();
            let idx = shell32::SHMapPIDLToSystemImageListIndex(desktop, file_pidl, p_sel);
            assert!(idx >= 0);
            assert_eq!(p_sel.read_unaligned(), idx);
            assert_eq!((raw_sel[0], raw_sel[5]), (0xEE, 0xEE));
            com_call_release(desktop);

            // #95 SHLogILFromFSIL: non-special path returns NULL; Documents path maps to logical PIDL.
            assert!(sh_log_il_from_fsil(null()).is_null());
            assert!(sh_log_il_from_fsil(file_pidl).is_null());
            let mut docs_buf = [0u16; 260];
            assert_eq!(
                shell32::SHGetFolderPathW(
                    null_mut(),
                    5 | 0x8000,
                    null_mut(),
                    0,
                    docs_buf.as_mut_ptr(),
                ),
                S_OK
            );
            let docs_str = from_wide(docs_buf.as_ptr());
            let mut docs_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(
                    to_wide_z(&docs_str).as_ptr(),
                    &mut docs_pidl,
                    null_mut(),
                ),
                S_OK
            );
            let logical = sh_log_il_from_fsil(docs_pidl);
            assert!(!logical.is_null());
            shell32::ILFree(logical);
            shell32::ILFree(docs_pidl);

            // #172 SHCreateLinks: single-item .lnk creation + invalid flag rejection.
            let mut parent_pidl: *mut u8 = null_mut();
            assert_eq!(
                shell32::SHILCreateFromPath(to_wide_z(&win_dir).as_ptr(), &mut parent_pidl, null_mut()),
                S_OK
            );
            let child = shell32::ILFindChild(parent_pidl, file_pidl).cast_const();
            let mut dobj: *mut c_void = null_mut();
            assert_eq!(
                sh_create_file_data_object(parent_pidl, 1, &child, null_mut(), &mut dobj),
                S_OK
            );
            let dest_c = std::ffi::CString::new(links_win.as_str()).unwrap();
            assert_eq!(
                sh_create_links(null_mut(), dest_c.as_ptr().cast(), dobj, 4, null_mut()),
                E_INVALIDARG
            );
            let mut link_pidl: *mut u8 = null_mut();
            assert_eq!(
                sh_create_links(null_mut(), dest_c.as_ptr().cast(), dobj, 1, &mut link_pidl),
                S_OK
            );
            assert!(!link_pidl.is_null());
            shell32::ILFree(link_pidl);
            com_call_release(dobj);
            shell32::ILFree(parent_pidl);
            shell32::ILFree(file_pidl);
        }

    }
}
