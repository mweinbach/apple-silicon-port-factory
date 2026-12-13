//! SetupAPI file security wrappers use the same descriptor decoder and
//! guest-only metadata store as Advapi32. Contracts adapted from Wine
//! 12.0-rc2 dlls/setupapi/misc.c, copyright 2005 Eric Kohl and 2007
//! Hans Leidekker. LGPL-2.1-or-later.
use super::*;
use crate::advapi32::{
    GetFileSecurityW, GetTokenInformation, InitializeSecurityDescriptor, OpenProcessToken,
    SetFileSecurityW, SetSecurityDescriptorOwner,
};
use crate::kernel32::threads::CloseHandle;
use crate::teb::last_error;
use std::ptr::null_mut;

// OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION
const DESCRIPTOR_PARTS: u32 = 7;

// The misspelling is part of the Windows export name. Caller uses MyFree.
pub unsafe extern "win64" fn RetreiveFileSecurity(name: LPCWSTR, out: *mut LPVOID) -> u32 {
    if name.is_null() || !cfgmgr::accessible(out as usize, std::mem::size_of::<LPVOID>(), true) {
        return ERROR_INVALID_PARAMETER;
    }
    let mut needed = 0;
    if GetFileSecurityW(name, DESCRIPTOR_PARTS, null_mut(), 0, &mut needed) == FALSE
        && last_error() != ERROR_INSUFFICIENT_BUFFER
    {
        return last_error();
    }
    if needed == 0 {
        return ERROR_INVALID_DATA;
    }
    let descriptor = MyMalloc(needed);
    if descriptor.is_null() {
        return 8;
    }
    if GetFileSecurityW(
        name,
        DESCRIPTOR_PARTS,
        descriptor.cast(),
        needed,
        &mut needed,
    ) == FALSE
    {
        let status = last_error();
        MyFree(descriptor);
        return status;
    }
    out.write_unaligned(descriptor);
    0
}

pub unsafe extern "win64" fn StampFileSecurity(name: LPCWSTR, sd: *const u8) -> u32 {
    if name.is_null() || sd.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if SetFileSecurityW(name, DESCRIPTOR_PARTS, sd) == FALSE {
        last_error()
    } else {
        0
    }
}

pub unsafe extern "win64" fn TakeOwnershipOfFile(name: LPCWSTR) -> u32 {
    if name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut token = null_mut();
    if OpenProcessToken(crate::handles::CURRENT_PROCESS, 8, &mut token) == FALSE {
        return last_error();
    }
    // TOKEN_OWNER contains one pointer followed by the actual SID. Retain
    // the backing bytes until SetFileSecurityW has consumed the descriptor.
    let mut owner = [0u8; 8 + 68]; // SECURITY_MAX_SID_SIZE
    let mut needed = 0;
    let ok = GetTokenInformation(
        token,
        4,
        owner.as_mut_ptr(),
        owner.len() as u32,
        &mut needed,
    );
    let error = last_error();
    CloseHandle(token);
    if ok == FALSE {
        return error;
    }
    let sid = owner.as_ptr().cast::<*const u8>().read_unaligned();
    let mut descriptor = [0u8; 40]; // Win64 absolute SECURITY_DESCRIPTOR
    if InitializeSecurityDescriptor(descriptor.as_mut_ptr(), 1) == FALSE
        || SetSecurityDescriptorOwner(descriptor.as_mut_ptr(), sid, FALSE) == FALSE
        || SetFileSecurityW(name, 1, descriptor.as_ptr()) == FALSE
    {
        return last_error();
    }
    0
}

// Adding a CTL to the guest catalog store does not mark it trusted. All
// decoding, basename checks and store mutations belong to Wintrust.
unsafe fn install_catalog<T: cfgmgr::Unit>(
    source: *const T,
    selected: *const T,
    output: *mut T,
) -> Result<(), u32> {
    use crate::misc::wintrust::{
        CryptCATAdminAcquireContext, CryptCATAdminAddCatalog, CryptCATAdminReleaseCatalogContext,
        CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
    };
    use crate::strings::to_wide_z;
    use std::ptr::null;
    if !output.is_null()
        && !cfgmgr::accessible(output as usize, 260 * std::mem::size_of::<T>(), true)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = T::input(source)
        .filter(|s| !s.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let selected = if selected.is_null() {
        None
    } else {
        Some(to_wide_z(
            &T::input(selected).ok_or(ERROR_INVALID_PARAMETER)?,
        ))
    };
    let mut admin = null_mut();
    if CryptCATAdminAcquireContext(&mut admin, null(), 0) == FALSE {
        return Err(last_error());
    }
    let catalog = CryptCATAdminAddCatalog(
        admin,
        to_wide_z(&name).as_ptr(),
        selected.as_ref().map_or(null(), |s| s.as_ptr()),
        0,
    );
    let result = (|| {
        if catalog.is_null() {
            return Err(last_error());
        }
        if !output.is_null() {
            let mut info = [0u16; 262];
            info[0] = 524; // CATALOG_INFO.cbStruct
            if CryptCATCatalogInfoFromContext(catalog, info.as_mut_ptr().cast(), 0) == FALSE {
                return Err(last_error());
            }
            let name =
                String::from_utf16_lossy(info[2..].split(|&c| c == 0).next().unwrap_or_default());
            let mut bytes = T::encode(&name);
            bytes.push(T::default());
            if bytes.len() > 260 {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            cfgmgr::copy_units(output, &bytes);
        }
        Ok(())
    })();
    if !catalog.is_null() {
        CryptCATAdminReleaseCatalogContext(admin, catalog, 0);
    }
    CryptCATAdminReleaseContext(admin, 0);
    result
}
pub unsafe extern "win64" fn pSetupInstallCatalog(
    source: LPCWSTR,
    selected: LPCWSTR,
    output: LPWSTR,
) -> u32 {
    install_catalog(source, selected, output).err().unwrap_or(0)
}
pub unsafe extern "win64" fn InstallCatalog(
    source: LPCSTR,
    selected: LPCSTR,
    output: LPSTR,
) -> u32 {
    install_catalog(source, selected, output).err().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn self_relative_guest_descriptor_roundtrips_and_invalid_ctl_is_rejected() {
        use crate::strings::to_wide_z;
        let mut files = file_sections::tests::TestMount::new();
        let file = to_wide_z(&files.write("settings.cat", b"not a catalog"));
        unsafe {
            let mut value = null_mut();
            assert_eq!(TakeOwnershipOfFile(file.as_ptr()), 0);
            assert_eq!(RetreiveFileSecurity(file.as_ptr(), &mut value), 0);
            assert!(!value.is_null());
            assert_eq!(value.cast::<u8>().read(), 1);
            assert_eq!(StampFileSecurity(file.as_ptr(), value.cast()), 0);
            MyFree(value);
            let mut output = [0xababu16; 260];
            assert_ne!(
                pSetupInstallCatalog(file.as_ptr(), null(), output.as_mut_ptr()),
                0
            );
            assert_eq!(output, [0xabab; 260]);
        }
    }

    #[test]
    fn absent_security_target_preserves_unaligned_output() {
        unsafe {
            let mut sentinel = [0xcdu8; 10];
            let out = sentinel.as_mut_ptr().add(1).cast::<LPVOID>();
            assert_eq!(RetreiveFileSecurity(null(), out), ERROR_INVALID_PARAMETER);
            assert_eq!(StampFileSecurity(null(), null()), ERROR_INVALID_PARAMETER);
            assert_eq!(TakeOwnershipOfFile(null()), ERROR_INVALID_PARAMETER);
            let absent =
                crate::strings::to_wide_z(r"C:\Windows\Temp\setup-security-no-such-file-51a0.tmp");
            assert_ne!(RetreiveFileSecurity(absent.as_ptr(), out), 0);
            assert_eq!(sentinel, [0xcd; 10]);
        }
    }
}
