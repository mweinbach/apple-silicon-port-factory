//! Win32 activation context queries. Adapted from Wine 12.0-rc2
//! dlls/kernelbase/loader.c (Robert J. Amstadt, Mike McCormack,
//! Alexandre Julliard) and dlls/kernel32/process.c (Alexandre Julliard).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::guest;
use crate::ntdll::{self, UNICODE_STRING};
use crate::types::{err, BOOL, HANDLE, NTSTATUS, TRUE};
use std::ffi::c_void;

unsafe fn result(status: NTSTATUS) -> BOOL {
    if status < 0 {
        guest::fail(ntdll::RtlNtStatusToDosError(status))
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn FindActCtxSectionGuid(
    flags: u32,
    extension: *const c_void,
    section: u32,
    key: *const c_void,
    info: *mut c_void,
) -> BOOL {
    result(ntdll::RtlFindActivationContextSectionGuid(
        flags, extension, section, key, info,
    ))
}

unsafe fn find_string(
    flags: u32,
    extension: *const c_void,
    section: u32,
    key: *const u8,
    wide: bool,
    info: *mut c_void,
) -> BOOL {
    if info.is_null() || key.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut text = match guest::text(key, wide, 32767) {
        Ok(s) => s,
        Err(e) => return guest::fail(e),
    };
    let len = (text.len() * 2) as u16;
    text.push(0);
    let string = UNICODE_STRING {
        len,
        max: len + 2,
        buf: text.as_mut_ptr(),
    };
    result(ntdll::RtlFindActivationContextSectionString(
        flags, extension, section, &string, info,
    ))
}

pub unsafe extern "win64" fn FindActCtxSectionStringW(
    flags: u32,
    extension: *const c_void,
    section: u32,
    key: *const u16,
    info: *mut c_void,
) -> BOOL {
    find_string(flags, extension, section, key.cast(), true, info)
}

pub unsafe extern "win64" fn FindActCtxSectionStringA(
    flags: u32,
    extension: *const c_void,
    section: u32,
    key: *const u8,
    info: *mut c_void,
) -> BOOL {
    find_string(flags, extension, section, key, false, info)
}

pub unsafe extern "win64" fn QueryActCtxW(
    flags: u32,
    ctx: HANDLE,
    index: *const c_void,
    class: u32,
    buffer: *mut c_void,
    capacity: usize,
    required: *mut usize,
) -> BOOL {
    result(ntdll::RtlQueryInformationActivationContext(
        flags, ctx, index, class, buffer, capacity, required,
    ))
}

pub unsafe extern "win64" fn QueryActCtxSettingsW(
    flags: u32,
    ctx: HANDLE,
    namespace: *const u16,
    name: *const u16,
    buffer: *mut u16,
    capacity: usize,
    required: *mut usize,
) -> BOOL {
    result(ntdll::RtlQueryActivationContextApplicationSettings(
        flags, ctx, namespace, name, buffer, capacity, required,
    ))
}

pub unsafe extern "win64" fn ZombifyActCtx(ctx: HANDLE) -> BOOL {
    result(ntdll::RtlZombifyActivationContext(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn basic_query_handles_short_buffers_and_takes_a_reference() {
        let xml = br#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
            <assemblyIdentity name="ActivationTest" type="win32" version="1.0.0.0"/>
        </assembly>"#;
        let h = ntdll::activation::context_from_xml(xml).unwrap() as HANDLE;
        let mut data = [0xccu8; 18];
        let mut n = 0;
        unsafe {
            let out = data.as_mut_ptr().add(1).cast();
            assert_eq!(QueryActCtxW(0, h, null(), 1, out, 15, &mut n), 0);
            assert_eq!(n, 16);
            assert_eq!(data, [0xcc; 18]);
            assert_eq!(QueryActCtxW(0, h, null(), 1, out, 16, &mut n), TRUE);
            assert_eq!((data[0], data[17]), (0xcc, 0xcc));
            assert_eq!(out.cast::<HANDLE>().read_unaligned(), h);
            super::super::ReleaseActCtx(h);
            assert_eq!(ZombifyActCtx(h), TRUE);
            super::super::ReleaseActCtx(h);
            assert_eq!(ZombifyActCtx(h), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                FindActCtxSectionStringA(0, null(), 2, b"test\0".as_ptr(), null_mut()),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
