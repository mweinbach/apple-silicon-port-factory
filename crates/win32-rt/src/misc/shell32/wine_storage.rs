//! Shell helpers exported specifically by windows.storage.dll. Prototypes
//! from the Windows SDK (shellapi.h, shlobj.h), with the pinned Wine
//! 12.0-rc2 windows.storage.spec names and ordinal assignments.
pub use super::notify::SHChangeNotifyRegisterThread;
pub use super::wine_icons::SHCreateDefaultExtractIcon;
use super::{
    hresult_from_win32, wine_com,
    wine_dialog::read_text,
    wine_paths::{readable, writable},
    wine_redirect, ILLoadFromStream,
};
mod assoc;
mod library;
use crate::com::Guid;
use crate::types::*;
pub use assoc::{AssocCreateForClasses, AssocGetDetailsOfPropKey};
pub use library::SHResolveLibrary;
use std::ffi::c_void;
use std::ptr::null_mut;

const DONT_UNEXPAND: u32 = 0x2000;

pub unsafe extern "win64" fn SHTestTokenMembership(token: HANDLE, rid: u32) -> BOOL {
    // S-1-5-32-<RID>. CheckTokenMembership enforces impersonation token
    // access and filters disabled or restricted groups.
    let mut sid = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0, 0, 0, 0u8];
    sid[12..].copy_from_slice(&rid.to_le_bytes());
    let mut member = FALSE;
    if crate::advapi32::CheckTokenMembership(token, sid.as_ptr().cast(), &mut member) == FALSE {
        return FALSE;
    }
    member
}

pub(super) unsafe fn interface(ptr: *mut c_void, slots: usize) -> bool {
    let base = ptr.cast::<*const usize>();
    readable(base, 1) && readable(base.read_unaligned(), slots)
}

pub unsafe extern "win64" fn ILLoadFromStreamEx(stream: *mut c_void, out: *mut *mut u8) -> HRESULT {
    if !writable(out, 1) {
        return E_INVALIDARG;
    }
    // Unlike the in/out legacy entry point, the typed API receives a pure
    // output slot. The caller's previous bytes must never be freed.
    out.write_unaligned(null_mut());
    if !interface(stream, 4) {
        return E_INVALIDARG;
    }
    let mut fresh = null_mut();
    let status = ILLoadFromStream(stream, &mut fresh);
    if status >= 0 {
        out.write_unaligned(fresh);
    }
    status
}

pub unsafe extern "win64" fn SHBindToFolderIDListParentEx(
    root: *mut c_void,
    pidl: *const u8,
    context: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
    last: *mut *const u8,
) -> HRESULT {
    if !writable(out, 1)
        || (!last.is_null() && (!writable(last, 1) || (last as usize).abs_diff(out as usize) < 8))
    {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if !last.is_null() {
        last.write_unaligned(std::ptr::null());
    }
    if !readable(iid, 16)
        || (!root.is_null() && !interface(root, 6))
        || (!context.is_null() && !interface(context, 3))
    {
        return E_POINTER;
    }
    wine_com::bind(root, pidl, context, iid, out, true, last)
}

unsafe fn set_csidl(id: i32, token: HANDLE, flags: DWORD, input: *const u8, wide: bool) -> HRESULT {
    if flags != 0 || (id as u32) & !(0xff | DONT_UNEXPAND) != 0 || input.is_null() {
        return E_INVALIDARG;
    }
    let value = match read_text(input, wide, 260) {
        Ok(path) => path,
        Err(e) => return hresult_from_win32(e),
    };
    wine_redirect::set_user_location(
        Some(id as u8),
        None,
        token,
        &value,
        (id as u32) & DONT_UNEXPAND != 0,
    )
    .map_or_else(|hr| hr, |_| S_OK)
}

pub unsafe extern "win64" fn SHSetFolderPathA(
    id: i32,
    token: HANDLE,
    flags: DWORD,
    input: LPCSTR,
) -> HRESULT {
    set_csidl(id, token, flags, input, false)
}
pub unsafe extern "win64" fn SHSetFolderPathW(
    id: i32,
    token: HANDLE,
    flags: DWORD,
    input: LPCWSTR,
) -> HRESULT {
    set_csidl(id, token, flags, input.cast(), true)
}

pub unsafe extern "win64" fn SHSetKnownFolderPath(
    id: *const Guid,
    flags: DWORD,
    token: HANDLE,
    input: LPCWSTR,
) -> HRESULT {
    if flags & !DONT_UNEXPAND != 0 || !readable(id, 1) || input.is_null() {
        return E_INVALIDARG;
    }
    let guid = format!("{:?}", id.read_unaligned());
    let value = match read_text(input.cast(), true, 260) {
        Ok(path) => path,
        Err(e) => return hresult_from_win32(e),
    };
    wine_redirect::set_user_location(None, Some(&guid), token, &value, flags & DONT_UNEXPAND != 0)
        .map_or_else(|hr| hr, |_| S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::{
        build_pidl_bytes_for_path, wine_dialog::testing::Mount, wine_redirect::tests::Hive,
        ILFindLastID, ILFree, ILIsEqual, ILSaveToStream, SHGetFolderPathW,
    };
    use super::*;
    use crate::com::{com_call_release, guid, IID_IUnknown};
    use crate::strings::{from_wide, to_wide_z};
    use std::ptr::null;

    #[test]
    fn storage_group_rid_uses_guest_users_and_requires_a_real_token() {
        unsafe {
            assert_eq!(SHTestTokenMembership(NULL, 545), TRUE);
            assert_eq!(SHTestTokenMembership(NULL, 544), FALSE);
            assert_eq!(SHTestTokenMembership(0xdeadbeefusize as HANDLE, 545), FALSE);
        }
    }

    #[test]
    fn storage_stream_output_is_not_an_owned_input_and_parent_id_is_borrowed() {
        use crate::misc::{shcore::IStream_Reset, shlwapi::SHCreateMemStream};
        unsafe {
            let list = build_pidl_bytes_for_path(r"C:\Alpha", true, 0, 0x10).unwrap();
            let stream = SHCreateMemStream(null(), 0);
            assert!(!stream.is_null());
            assert_eq!(ILSaveToStream(stream, list.as_ptr()), S_OK);
            assert_eq!(IStream_Reset(stream), S_OK);
            let mut sentinels = [0xabu8; 10];
            let out = sentinels.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(ILLoadFromStreamEx(stream, out), S_OK);
            let owned = out.read_unaligned();
            assert_eq!(ILIsEqual(owned, list.as_ptr()), TRUE);
            ILFree(owned);
            assert_eq!(ILLoadFromStreamEx(stream, out), E_FAIL);
            assert!(out.read_unaligned().is_null());
            assert_eq!((sentinels[0], sentinels[9]), (0xab, 0xab));
            com_call_release(stream);
            let mut single = vec![];
            super::super::append_pidl_guid_item(
                &mut single,
                &super::super::CLSID_MY_COMPUTER_BYTES,
            );
            single.extend([0, 0]);
            let mut parent = null_mut();
            let mut last = null();
            assert_eq!(
                SHBindToFolderIDListParentEx(
                    null_mut(),
                    single.as_ptr(),
                    null_mut(),
                    IID_IUnknown.to_bytes().as_ptr(),
                    &mut parent,
                    &mut last
                ),
                S_OK
            );
            assert!(!parent.is_null());
            assert_eq!(last, ILFindLastID(single.as_ptr()).cast_const());
            com_call_release(parent);
            assert_eq!(
                SHBindToFolderIDListParentEx(
                    null_mut(),
                    single.as_ptr(),
                    null_mut(),
                    null(),
                    &mut parent,
                    &mut last
                ),
                E_POINTER
            );
            assert!(parent.is_null() && last.is_null());
        }
    }

    #[test]
    fn folder_setter_inherits_a_volatile_root_without_weakening_explicit_registry_options() {
        let hkcu = 0x8000_0001usize as HANDLE;
        let _user = Hive::with_options(hkcu, 1);
        let m = Mount::new();
        std::fs::create_dir(m.root.join("Redirected")).unwrap();
        let target = to_wide_z(r"Q:\TestShell\Redirected");
        let documents = guid("FDD39AD0-238F-46AF-ADB4-6C85480369C7");
        let mut out = [0; 260];
        unsafe {
            assert_eq!(
                SHSetKnownFolderPath(&documents, DONT_UNEXPAND, NULL, target.as_ptr()),
                S_OK
            );
            assert_eq!(SHGetFolderPathW(NULL, 5, NULL, 0, out.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(out.as_ptr()), r"Q:\TestShell\Redirected");
            let mut child = null_mut();
            let key = to_wide_z(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders\Test",
            );
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    hkcu,
                    key.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    2,
                    null_mut(),
                    &mut child,
                    null_mut()
                ),
                1021
            );
            assert!(child.is_null());
        }
    }

    #[test]
    fn redirect_writes_only_current_user_existing_guest_folders() {
        let _user = Hive::isolated(0x8000_0001usize as HANDLE);
        let _machine = Hive::isolated(0x8000_0002usize as HANDLE);
        let m = Mount::new();
        let docs = guid("FDD39AD0-238F-46AF-ADB4-6C85480369C7");
        let sample = to_wide_z(r"Q:\TestShell\New");
        let mut out = [0u16; 260];
        unsafe {
            assert!(SHSetKnownFolderPath(&docs, 0, NULL, sample.as_ptr()) < 0);
            assert!(!m.root.join("New").exists());
            std::fs::create_dir(m.root.join("New")).unwrap();
            assert_eq!(
                SHSetFolderPathA(5, NULL, 0, c"Q:\\TestShell".as_ptr().cast()),
                S_OK
            );
            assert_eq!(SHGetFolderPathW(NULL, 5, NULL, 0, out.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(out.as_ptr()), r"Q:\TestShell");
            assert_eq!(
                SHSetKnownFolderPath(&docs, DONT_UNEXPAND, NULL, sample.as_ptr()),
                S_OK
            );
            assert_eq!(SHSetFolderPathW(5, NULL, 2, sample.as_ptr()), E_INVALIDARG);
            assert!(SHSetFolderPathW(5, INVALID_HANDLE_VALUE, 0, sample.as_ptr()) < 0);
            assert_eq!(
                SHSetFolderPathW(0x11, NULL, 0, sample.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(SHGetFolderPathW(NULL, 5, NULL, 0, out.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(out.as_ptr()), r"Q:\TestShell\New");
            assert_eq!(
                SHSetFolderPathW(0x2005, NULL, 0, to_wide_z(r"Q:\TestShell").as_ptr()),
                S_OK
            );
            assert_eq!(SHGetFolderPathW(NULL, 5, NULL, 0, out.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(out.as_ptr()), r"Q:\TestShell");
        }
    }
}
