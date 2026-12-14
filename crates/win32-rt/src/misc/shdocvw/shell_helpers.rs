//! SHDOCVW ordinal-only PIDL, shell-folder binding, DPA cleanup, and path
//! creation helpers (`#145`-`#149`, `#171`, `#221`-`#222`).
//!
//! Ordinal slots follow Wine 12.0-rc2 `dlls/shdocvw/shdocvw.spec` and
//! `include/shdeprecated.idl` (`IEGetDisplayName`). ABI cross-checks
//! (declarations only) for undocumented ordinal helpers follow ReactOS
//! `shdocvw`/`browseui` and Geoff Chappell's `SHDOCVW` export catalog.
//! `IShellFolder` and PIDL delegation uses the runtime's local `shell32` and
//! `shlwapi` providers. LGPL-2.1-or-later. See `THIRD_PARTY_NOTICES.md`.

use super::*;
use crate::com::ComPtr;
use crate::kernel32::string::mb_to_wide;
use crate::misc::{comctl32_v6, shlwapi};
use std::ptr::{addr_of_mut, null_mut, read_unaligned, write_unaligned};

const IID_ISHELLFOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const INTERNET_MAX_URL_LENGTH: u32 = 2084;

unsafe fn bind_parent(pidl: *const u8) -> Result<(ComPtr, *const u8), HRESULT> {
    if pidl.is_null() {
        return Err(E_INVALIDARG);
    }
    let iid = IID_ISHELLFOLDER.to_bytes();
    let mut parent: *mut c_void = null_mut();
    let mut child: *const u8 = std::ptr::null();
    let hr = shell32::SHBindToParent(pidl, iid.as_ptr(), &mut parent, &mut child);
    if hr < 0 {
        return Err(hr);
    }
    let folder = ComPtr::from_raw(parent).ok_or(E_NOINTERFACE)?;
    Ok((folder, child))
}

unsafe fn query_attributes(folder: &ComPtr, child: *const u8, rgf_in_out: *mut u32) -> HRESULT {
    let mut attrs = read_unaligned(rgf_in_out);
    let empty_desktop = child.is_null() || read_unaligned(child.cast::<u16>()) == 0;
    let hr = if empty_desktop {
        com_call_slot_raw(
            folder.as_ptr(),
            9,
            &[0, 0, addr_of_mut!(attrs) as u64],
        )
    } else {
        let mut child_ptr = child;
        com_call_slot_raw(
            folder.as_ptr(),
            9,
            &[1, addr_of_mut!(child_ptr) as u64, addr_of_mut!(attrs) as u64],
        )
    }
    .map_or(E_FAIL, |v| v as HRESULT);
    if hr >= 0 {
        write_unaligned(rgf_in_out, attrs);
    }
    hr
}

/// `SHDOCVW.#145` (`IEGetAttributesOf`): query `SFGAOF` attributes for an
/// absolute PIDL through its parent `IShellFolder`.
pub(super) unsafe extern "win64" fn ie_get_attributes_of(
    pidl: *const u8,
    rgf_in_out: *mut u32,
) -> HRESULT {
    if pidl.is_null() || rgf_in_out.is_null() || !shell32::accessible(rgf_in_out, 1, true) {
        return E_INVALIDARG;
    }
    let (folder, child) = match bind_parent(pidl) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    query_attributes(&folder, child, rgf_in_out)
}

/// `SHDOCVW.#149` (`IEBindToObjectEx`): bind an absolute PIDL to a requested
/// interface with an optional `IBindCtx`.
pub(super) unsafe extern "win64" fn ie_bind_to_object_ex(
    pidl: *const u8,
    pbc: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    if pidl.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let iid_bytes = iid.to_bytes();
    shell32::SHBindToObject(null_mut(), pidl, pbc, iid_bytes.as_ptr(), ppv)
}

/// `SHDOCVW.#146` (`IEBindToObject`): bind an absolute PIDL to a requested
/// interface without a bind context.
pub(super) unsafe extern "win64" fn ie_bind_to_object(
    pidl: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ie_bind_to_object_ex(pidl, null_mut(), riid, ppv)
}

/// `SHDOCVW.#147` (`IEGetNameAndFlags`): retrieve a shell item's display name
/// (`IShellFolder::GetDisplayNameOf`) and optional `SFGAOF` attributes.
pub(super) unsafe extern "win64" fn ie_get_name_and_flags(
    pidl: *const u8,
    flags: u32,
    psz_buf: LPWSTR,
    cch_buf: u32,
    rgf_in_out: *mut u32,
) -> HRESULT {
    if pidl.is_null() {
        return E_INVALIDARG;
    }
    if !psz_buf.is_null() {
        if cch_buf == 0 || !shell32::accessible(psz_buf, 1, true) {
            return E_INVALIDARG;
        }
        write_unaligned(psz_buf, 0);
    }
    if !rgf_in_out.is_null() && !shell32::accessible(rgf_in_out, 1, true) {
        return E_INVALIDARG;
    }
    let (folder, child) = match bind_parent(pidl) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !psz_buf.is_null() {
        // Win64 STRRET is 272 bytes and 8-byte aligned.
        let mut strret = [0u64; 34];
        let strret_ptr = strret.as_mut_ptr().cast::<u8>();
        let hr = com_call_slot_raw(
            folder.as_ptr(),
            11,
            &[child as u64, flags as u64, strret_ptr as u64],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if hr < 0 {
            return hr;
        }
        let conv = shlwapi::StrRetToBufW(strret_ptr, child, psz_buf, cch_buf);
        if conv < 0 {
            return conv;
        }
    }
    if !rgf_in_out.is_null() {
        return query_attributes(&folder, child, rgf_in_out);
    }
    S_OK
}

/// `SHDOCVW.#148` (`IEGetDisplayName`): retrieve a shell item's display name
/// into a caller-supplied wide buffer.
pub(super) unsafe extern "win64" fn ie_get_display_name(
    pidl: *const u8,
    pwsz_name: LPWSTR,
    flags: u32,
) -> HRESULT {
    if pidl.is_null() || pwsz_name.is_null() {
        return E_INVALIDARG;
    }
    ie_get_name_and_flags(pidl, flags, pwsz_name, INTERNET_MAX_URL_LENGTH, null_mut())
}

/// `SHDOCVW.#171` (`_DeletePidlDPA`): destroy a `comctl32` DPA and free every
/// non-null PIDL element via `shell32::ILFree`.
pub(super) unsafe extern "win64" fn delete_pidl_dpa(hdpa: *mut c_void) {
    if hdpa.is_null() || !shell32::accessible(hdpa, 4, false) {
        return;
    }
    let count = read_unaligned(hdpa.cast::<i32>()).max(0) as usize;
    let mut pidls = Vec::with_capacity(count.min(4096));
    for i in 0..count {
        let item = comctl32_v6::DPA_GetPtr(hdpa, i as isize);
        if !item.is_null() {
            pidls.push(item.cast::<u8>());
        }
    }
    if comctl32_v6::DPA_Destroy(hdpa) != FALSE {
        for pidl in pidls {
            shell32::ILFree(pidl);
        }
    }
}

/// `SHDOCVW.#222` (`IECreateFromPathCPWithBCW`): create a guest-local PIDL
/// from a local filesystem path or `file:` URL using the desktop `IShellFolder`
/// and optional `IBindCtx`.
pub(super) unsafe extern "win64" fn ie_create_from_path_cp_with_bc_w(
    _cp: u32,
    psz_path: LPCWSTR,
    pbc: *mut c_void,
) -> *mut u8 {
    let Some(raw) = strings::read_wide_z_opt(psz_path, strings::DEFAULT_MAX_STR_LEN) else {
        return null_mut();
    };
    if raw.is_empty() {
        return null_mut();
    }
    let wide_path: Vec<u16> = if is_file_url_str(&raw) {
        let mut buf = [0u16; INTERNET_MAX_URL_LENGTH as usize];
        let mut cap = buf.len() as u32;
        let hr = shell32::PathCreateFromUrlW(psz_path, buf.as_mut_ptr(), &mut cap, 0);
        if hr < 0 {
            return null_mut();
        }
        let len = (cap as usize).min(buf.len().saturating_sub(1));
        let mut v = buf[..len].to_vec();
        v.push(0);
        v
    } else if is_file_path_str(&raw) {
        strings::to_wide_z(&raw)
    } else {
        return null_mut();
    };
    let mut desktop: *mut c_void = null_mut();
    if shell32::SHGetDesktopFolder(&mut desktop) < 0 {
        return null_mut();
    }
    let Some(folder) = ComPtr::from_raw(desktop) else {
        return null_mut();
    };
    let mut pidl: *mut u8 = null_mut();
    let hr = com_call_slot_raw(
        folder.as_ptr(),
        3,
        &[
            0,
            pbc as u64,
            wide_path.as_ptr() as u64,
            0,
            addr_of_mut!(pidl) as u64,
            0,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if hr >= 0 && !pidl.is_null() {
        return pidl;
    }
    null_mut()
}

/// `SHDOCVW.#221` (`IECreateFromPathCPWithBCA`): convert an ANSI/codepage path
/// or `file:` URL using `uiCP` and delegate to `IECreateFromPathCPWithBCW`.
pub(super) unsafe extern "win64" fn ie_create_from_path_cp_with_bc_a(
    cp: u32,
    psz_path: LPCSTR,
    pbc: *mut c_void,
) -> *mut u8 {
    if psz_path.is_null() {
        return null_mut();
    }
    let bytes = strings::cstr_slice(psz_path);
    if bytes.is_empty() || bytes.len() > strings::DEFAULT_MAX_STR_LEN {
        return null_mut();
    }
    let Ok(mut wide) = mb_to_wide(cp, 0, bytes) else {
        return null_mut();
    };
    wide.push(0);
    ie_create_from_path_cp_with_bc_w(cp, wide.as_ptr(), pbc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn ie_pidl_helpers_roundtrip_bind_name_attributes_and_dpa_cleanup() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pf_shdocvw_{}_{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ShdocvwTest", &dir);
        unsafe {
            let root = strings::to_wide_z(r"Q:\ShdocvwTest");
            let pidl = ie_create_from_path_cp_with_bc_w(65001, root.as_ptr(), null_mut());
            assert!(!pidl.is_null());

            // Reject remote URLs and invalid inputs cleanly.
            let remote = strings::to_wide_z("https://example.invalid/doc");
            assert!(ie_create_from_path_cp_with_bc_w(0, remote.as_ptr(), null_mut()).is_null());
            assert!(ie_create_from_path_cp_with_bc_a(0, null(), null_mut()).is_null());
            assert_eq!(ie_get_attributes_of(null(), null_mut()), E_INVALIDARG);
            assert_eq!(ie_get_display_name(null(), null_mut(), 0), E_INVALIDARG);

            // File URL via ANSI + UTF-8 codepage.
            let file_url = b"file:///Q:/ShdocvwTest\0";
            let from_url = ie_create_from_path_cp_with_bc_a(65001, file_url.as_ptr(), null_mut());
            assert!(!from_url.is_null());

            // Unaligned SFGAOF and unaligned wide output buffer checks.
            let mut attr_bytes = [0x5au8; 8];
            let attr_ptr = attr_bytes.as_mut_ptr().add(1).cast::<u32>();
            write_unaligned(attr_ptr, 0x2000_0000u32); // SFGAO_FOLDER
            assert_eq!(ie_get_attributes_of(pidl, attr_ptr), S_OK);
            assert_ne!(read_unaligned(attr_ptr) & 0x2000_0000u32, 0);
            assert_eq!((attr_bytes[0], attr_bytes[5]), (0x5a, 0x5a));

            let mut name_bytes = [0xa5u8; 520];
            let name_ptr = name_bytes.as_mut_ptr().add(1).cast::<u16>();
            write_unaligned(attr_ptr, 0x2000_0000u32);
            assert_eq!(
                ie_get_name_and_flags(pidl, 0x8000, name_ptr, 256, attr_ptr),
                S_OK
            );
            assert!(strings::from_wide(name_ptr).eq_ignore_ascii_case(r"Q:\ShdocvwTest"));
            assert_ne!(read_unaligned(attr_ptr) & 0x2000_0000u32, 0);
            assert_eq!(name_bytes[0], 0xa5);

            // Short buffer fails cleanly without writing past bounds.
            let mut short_buf = [0u16; 2];
            assert!(ie_get_name_and_flags(pidl, 0x8000, short_buf.as_mut_ptr(), 2, null_mut()) < 0);
            assert_eq!(
                ie_get_name_and_flags(pidl, 0x8000, short_buf.as_mut_ptr(), 0, null_mut()),
                E_INVALIDARG
            );

            let mut disp = [0u16; 260];
            assert_eq!(ie_get_display_name(pidl, disp.as_mut_ptr(), 0x8000), S_OK);
            assert!(strings::from_wide(disp.as_ptr()).eq_ignore_ascii_case(r"Q:\ShdocvwTest"));

            // Bind via both #146 and #149 with unaligned GUID and output pointer.
            let mut iid_bytes = [0u8; 20];
            iid_bytes[1..17].copy_from_slice(&IID_ISHELLFOLDER.to_bytes());
            let unaligned_iid = iid_bytes.as_ptr().add(1).cast::<Guid>();
            let mut out_bytes = [0u8; 16];
            let unaligned_out = out_bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(ie_bind_to_object(pidl, unaligned_iid, unaligned_out), S_OK);
            let folder1 = read_unaligned(unaligned_out);
            assert!(!folder1.is_null());
            com_call_release(folder1);

            assert_eq!(
                ie_bind_to_object_ex(pidl, null_mut(), unaligned_iid, unaligned_out),
                S_OK
            );
            let folder2 = read_unaligned(unaligned_out);
            assert!(!folder2.is_null());
            com_call_release(folder2);

            // Destroy PIDL DPA safely, including null handle and populated DPA.
            delete_pidl_dpa(null_mut());
            let dpa = comctl32_v6::DPA_Create(4);
            assert!(!dpa.is_null());
            assert_eq!(comctl32_v6::DPA_InsertPtr(dpa, 0, pidl.cast()), 0);
            assert_eq!(comctl32_v6::DPA_InsertPtr(dpa, 1, from_url.cast()), 1);
            assert_eq!(comctl32_v6::DPA_InsertPtr(dpa, 2, null_mut()), 2);
            delete_pidl_dpa(dpa);
            assert_eq!(comctl32_v6::DPA_Destroy(dpa), FALSE);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
