//! mpr.dll x64 10.0.10240.18158 and 10.0.26100.1882 agree on #13-18.
//! #19-21 changed when WNetAddConnection4 was added. The error text
//! routines use four pointers on Win64 despite Wine's three-DWORD stubs.
use super::{
    finish_wnet, LAST_WNET_ERROR, WN_BAD_POINTER, WN_MORE_DATA, WN_NOT_SUPPORTED, WN_SUCCESS,
};
use crate::kernel32::guest::writable;
use crate::kernel32::process::{
    ExpandEnvironmentStringsW, FormatMessageW, GetEnvironmentVariableW,
};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{DWORD, LPCWSTR, LPSTR, LPWSTR};
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null, null_mut, read_unaligned, write_unaligned};

const ERROR_EXTENDED_ERROR: DWORD = 1208; // 0x4b8
const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0200;
const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x1000;

const HOMEPATH_LITERAL: [u16; 10] = [
    b'%' as u16,
    b'H' as u16,
    b'O' as u16,
    b'M' as u16,
    b'E' as u16,
    b'P' as u16,
    b'A' as u16,
    b'T' as u16,
    b'H' as u16,
    b'%' as u16,
];

unsafe fn format_system_error(code: DWORD) -> String {
    let mut buf = [0u16; 512];
    let len = FormatMessageW(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        null(),
        code,
        0,
        buf.as_mut_ptr(),
        buf.len() as u32,
        null(),
    ) as usize;
    if len > 0 && len <= buf.len() {
        String::from_utf16_lossy(&buf[..len])
    } else {
        format!("Network error {code}.")
    }
}

unsafe fn resolve_error_and_provider(saved_err: DWORD) -> (String, String) {
    if saved_err == ERROR_EXTENDED_ERROR {
        let ext = LAST_WNET_ERROR.with(|slot| slot.borrow().clone());
        let text = if !ext.description.is_empty() {
            ext.description
        } else {
            format_system_error(ext.code)
        };
        (text, ext.provider)
    } else {
        (format_system_error(saved_err), String::new())
    }
}

/// Retail `mpr.dll` `#47` (`WNetGetHomeDirectoryW`, RVA `0x11000`).
pub unsafe extern "win64" fn WNetGetHomeDirectoryW(
    _lp_provider_name: LPCWSTR,
    lp_directory: LPWSTR,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if lp_buffer_size.is_null() || !writable(lp_buffer_size, size_of::<DWORD>()) {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = read_unaligned(lp_buffer_size) as usize;
    if cap > 0 {
        let Some(cap_bytes) = cap.checked_mul(size_of::<u16>()) else {
            return finish_wnet(WN_BAD_POINTER);
        };
        if lp_directory.is_null() || !writable(lp_directory, cap_bytes) {
            return finish_wnet(WN_BAD_POINTER);
        }
    }

    let homeshare = to_wide_z("HOMESHARE");
    let has_homeshare = GetEnvironmentVariableW(homeshare.as_ptr(), null_mut(), 0) != 0;
    let template = if has_homeshare {
        to_wide_z("%HOMESHARE%%HOMEPATH%")
    } else {
        to_wide_z("%HOMEDRIVE%%HOMEPATH%")
    };

    let needed = ExpandEnvironmentStringsW(template.as_ptr(), null_mut(), 0) as usize;
    if needed == 0 {
        return last_error();
    }
    if needed > cap {
        write_unaligned(lp_buffer_size, needed as DWORD);
        return WN_MORE_DATA;
    }

    let mut expanded = vec![0u16; needed];
    let written =
        ExpandEnvironmentStringsW(template.as_ptr(), expanded.as_mut_ptr(), needed as u32) as usize;
    if written == 0 {
        return last_error();
    }
    if written > cap || written > expanded.len() {
        write_unaligned(lp_buffer_size, written as DWORD);
        return WN_MORE_DATA;
    }

    let copy_units = written.min(expanded.len());
    copy_nonoverlapping(
        expanded.as_ptr().cast::<u8>(),
        lp_directory.cast::<u8>(),
        copy_units * size_of::<u16>(),
    );

    let body = &expanded[..copy_units.saturating_sub(1)];
    if body.starts_with(&HOMEPATH_LITERAL)
        || (copy_units > HOMEPATH_LITERAL.len() + 1 && body.ends_with(&HOMEPATH_LITERAL))
    {
        return WN_NOT_SUPPORTED;
    }
    WN_SUCCESS
}

/// Retail `mpr.dll` `#14` (`MultinetGetErrorTextW`, RVA `0xc280`).
pub(super) unsafe extern "win64" fn multinet_get_error_text_w(
    lp_error_text_buf: LPWSTR,
    lpn_error_buf_size: *mut DWORD,
    lp_provider_name_buf: LPWSTR,
    lpn_provider_name_buf_size: *mut DWORD,
) -> DWORD {
    let saved = last_error();

    let mut err_cap = 0usize;
    if !lp_error_text_buf.is_null() {
        if lpn_error_buf_size.is_null() || !writable(lpn_error_buf_size, size_of::<DWORD>()) {
            set_last_error(saved);
            return WN_BAD_POINTER;
        }
        err_cap = read_unaligned(lpn_error_buf_size) as usize;
        if err_cap > 0 {
            let Some(bytes) = err_cap.checked_mul(size_of::<u16>()) else {
                set_last_error(saved);
                return WN_BAD_POINTER;
            };
            if !writable(lp_error_text_buf, bytes) {
                set_last_error(saved);
                return WN_BAD_POINTER;
            }
        }
    }

    let mut prov_cap = 0usize;
    if !lp_provider_name_buf.is_null() {
        if lpn_provider_name_buf_size.is_null()
            || !writable(lpn_provider_name_buf_size, size_of::<DWORD>())
        {
            set_last_error(saved);
            return WN_BAD_POINTER;
        }
        prov_cap = read_unaligned(lpn_provider_name_buf_size) as usize;
        if prov_cap > 0 {
            let Some(bytes) = prov_cap.checked_mul(size_of::<u16>()) else {
                set_last_error(saved);
                return WN_BAD_POINTER;
            };
            if !writable(lp_provider_name_buf, bytes) {
                set_last_error(saved);
                return WN_BAD_POINTER;
            }
        }
    }

    if !lp_error_text_buf.is_null() && err_cap > 0 {
        write_unaligned(lp_error_text_buf, 0u16);
    }
    if !lp_provider_name_buf.is_null() && prov_cap > 0 {
        write_unaligned(lp_provider_name_buf, 0u16);
    }

    let (text, provider) = resolve_error_and_provider(saved);
    let err_u16 = to_wide_z(&text);
    let prov_u16 = to_wide_z(&provider);

    let mut status = WN_SUCCESS;
    if !lp_error_text_buf.is_null() && err_u16.len() > err_cap {
        write_unaligned(lpn_error_buf_size, err_u16.len() as DWORD);
        status = WN_MORE_DATA;
    }
    if !lp_provider_name_buf.is_null() && prov_u16.len() > prov_cap {
        write_unaligned(lpn_provider_name_buf_size, prov_u16.len() as DWORD);
        status = WN_MORE_DATA;
    }

    if status == WN_SUCCESS {
        if !lp_error_text_buf.is_null() {
            copy_nonoverlapping(
                err_u16.as_ptr().cast::<u8>(),
                lp_error_text_buf.cast::<u8>(),
                err_u16.len() * size_of::<u16>(),
            );
        }
        if !lp_provider_name_buf.is_null() {
            copy_nonoverlapping(
                prov_u16.as_ptr().cast::<u8>(),
                lp_provider_name_buf.cast::<u8>(),
                prov_u16.len() * size_of::<u16>(),
            );
        }
    }

    set_last_error(saved);
    status
}

/// Retail `mpr.dll` `#13` (`MultinetGetErrorTextA`, RVA `0xcfd0`).
pub(super) unsafe extern "win64" fn multinet_get_error_text_a(
    lp_error_text_buf: LPSTR,
    lpn_error_buf_size: *mut DWORD,
    lp_provider_name_buf: LPSTR,
    lpn_provider_name_buf_size: *mut DWORD,
) -> DWORD {
    let saved = last_error();

    let mut err_cap = 0usize;
    if !lp_error_text_buf.is_null() {
        if lpn_error_buf_size.is_null() || !writable(lpn_error_buf_size, size_of::<DWORD>()) {
            return finish_wnet(WN_BAD_POINTER);
        }
        err_cap = read_unaligned(lpn_error_buf_size) as usize;
        if err_cap > 0 && !writable(lp_error_text_buf, err_cap) {
            return finish_wnet(WN_BAD_POINTER);
        }
    }

    let mut prov_cap = 0usize;
    if !lp_provider_name_buf.is_null() {
        if lpn_provider_name_buf_size.is_null()
            || !writable(lpn_provider_name_buf_size, size_of::<DWORD>())
        {
            return finish_wnet(WN_BAD_POINTER);
        }
        prov_cap = read_unaligned(lpn_provider_name_buf_size) as usize;
        if prov_cap > 0 && !writable(lp_provider_name_buf, prov_cap) {
            return finish_wnet(WN_BAD_POINTER);
        }
    }

    if !lp_error_text_buf.is_null() && err_cap > 0 {
        write_unaligned(lp_error_text_buf, 0u8);
    }
    if !lp_provider_name_buf.is_null() && prov_cap > 0 {
        write_unaligned(lp_provider_name_buf, 0u8);
    }

    let (text, provider) = resolve_error_and_provider(saved);
    let mut err_bytes = text.into_bytes();
    err_bytes.push(0);
    let mut prov_bytes = provider.into_bytes();
    prov_bytes.push(0);

    let mut status = WN_SUCCESS;
    if !lp_error_text_buf.is_null() && err_bytes.len() > err_cap {
        write_unaligned(lpn_error_buf_size, err_bytes.len() as DWORD);
        status = WN_MORE_DATA;
    }
    if !lp_provider_name_buf.is_null() && prov_bytes.len() > prov_cap {
        write_unaligned(lpn_provider_name_buf_size, prov_bytes.len() as DWORD);
        status = WN_MORE_DATA;
    }

    if status == WN_SUCCESS {
        if !lp_error_text_buf.is_null() {
            copy_nonoverlapping(err_bytes.as_ptr(), lp_error_text_buf, err_bytes.len());
        }
        if !lp_provider_name_buf.is_null() {
            copy_nonoverlapping(prov_bytes.as_ptr(), lp_provider_name_buf, prov_bytes.len());
        }
        set_last_error(saved);
        WN_SUCCESS
    } else {
        finish_wnet(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::misc::mpr::WNetSetLastErrorW;
    use crate::strings::read_wide_z;
    use std::sync::Mutex;

    static RETAIL_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        saved: Vec<(String, Option<String>)>,
    }

    impl EnvGuard {
        fn capture(names: &[&str]) -> Self {
            let saved = names
                .iter()
                .map(|&name| (name.to_owned(), crate::process::get_env(name)))
                .collect();
            Self { saved }
        }

        unsafe fn set(name: &str, value: Option<&str>) {
            let n = to_wide_z(name);
            match value {
                Some(v) => {
                    let vw = to_wide_z(v);
                    assert_ne!(SetEnvironmentVariableW(n.as_ptr(), vw.as_ptr()), 0);
                }
                None => {
                    let _ = SetEnvironmentVariableW(n.as_ptr(), null());
                }
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (name, val) in &self.saved {
                unsafe {
                    Self::set(name, val.as_deref());
                }
            }
        }
    }

    #[test]
    fn home_directory_w_expands_guest_env_and_validates_bounds() {
        let _lock = RETAIL_TEST_LOCK.lock().unwrap();
        let _env = EnvGuard::capture(&["HOMESHARE", "HOMEDRIVE", "HOMEPATH"]);

        unsafe {
            // Pointer validation.
            let mut buf = [0u16; 64];
            let mut cap: DWORD = 64;
            assert_eq!(
                WNetGetHomeDirectoryW(null(), buf.as_mut_ptr(), null_mut()),
                WN_BAD_POINTER
            );
            assert_eq!(
                WNetGetHomeDirectoryW(null(), null_mut(), &mut cap),
                WN_BAD_POINTER
            );
            assert_eq!(
                WNetGetHomeDirectoryW(null(), 0x1234usize as LPWSTR, &mut cap),
                WN_BAD_POINTER
            );
            assert_eq!(
                WNetGetHomeDirectoryW(null(), buf.as_mut_ptr(), 0x1234usize as *mut DWORD),
                WN_BAD_POINTER
            );

            // HOMEDRIVE + HOMEPATH without HOMESHARE.
            EnvGuard::set("HOMESHARE", None);
            EnvGuard::set("HOMEDRIVE", Some("Z:"));
            EnvGuard::set("HOMEPATH", Some(r"\Users\guest"));

            // Query required size with cap == 0 and NULL lpDirectory.
            let mut needed: DWORD = 0;
            assert_eq!(
                WNetGetHomeDirectoryW(null(), null_mut(), &mut needed),
                WN_MORE_DATA
            );
            assert_eq!(needed, 15); // "Z:\Users\guest" (14) + NUL (1)

            // Unaligned odd-offset buffer and size pointer with sentinel guards.
            let mut raw = [0x5au8; 64];
            let mut size_raw = [0xa5u8; 8];
            let cap_ptr = size_raw.as_mut_ptr().add(1).cast::<DWORD>();
            write_unaligned(cap_ptr, 14); // 1 WCHAR too short
            let dir_ptr = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                WNetGetHomeDirectoryW(null(), dir_ptr, cap_ptr),
                WN_MORE_DATA
            );
            assert_eq!(read_unaligned(cap_ptr), 15);
            assert_eq!(raw, [0x5au8; 64]);

            // Exact fit succeeds without modifying *lpBufferSize.
            write_unaligned(cap_ptr, 20);
            assert_eq!(WNetGetHomeDirectoryW(null(), dir_ptr, cap_ptr), WN_SUCCESS);
            assert_eq!(read_unaligned(cap_ptr), 20);
            assert_eq!(raw[0], 0x5a);
            assert_eq!(raw[1 + 15 * 2], 0x5a);
            assert_eq!(read_wide_z(dir_ptr, 20), r"Z:\Users\guest");

            // HOMESHARE overrides HOMEDRIVE; lpProviderName is ignored per retail 0x180011012.
            EnvGuard::set("HOMESHARE", Some(r"\\filesrv\homes"));
            let prov_name = to_wide_z("Microsoft Windows Network");
            cap = buf.len() as DWORD;
            assert_eq!(
                WNetGetHomeDirectoryW(prov_name.as_ptr(), buf.as_mut_ptr(), &mut cap),
                WN_SUCCESS
            );
            assert_eq!(cap, buf.len() as DWORD);
            assert_eq!(
                read_wide_z(buf.as_ptr(), buf.len()),
                r"\\filesrv\homes\Users\guest"
            );

            // Missing HOMEPATH -> WN_NOT_SUPPORTED (both suffix and prefix cases).
            EnvGuard::set("HOMESHARE", None);
            EnvGuard::set("HOMEDRIVE", Some("C:"));
            EnvGuard::set("HOMEPATH", None);
            cap = buf.len() as DWORD;
            assert_eq!(
                WNetGetHomeDirectoryW(null(), buf.as_mut_ptr(), &mut cap),
                WN_NOT_SUPPORTED
            );

            EnvGuard::set("HOMESHARE", Some(""));
            EnvGuard::set("HOMEPATH", None);
            cap = buf.len() as DWORD;
            assert_eq!(
                WNetGetHomeDirectoryW(null(), buf.as_mut_ptr(), &mut cap),
                WN_NOT_SUPPORTED
            );
        }
    }

    #[test]
    fn multinet_get_error_text_a_and_w_preserve_last_error_and_size_buffers() {
        let _lock = RETAIL_TEST_LOCK.lock().unwrap();

        unsafe {
            // Extended error path (ERROR_EXTENDED_ERROR = 1208).
            let desc = to_wide_z("Synthetic WNet failure");
            let prov = to_wide_z("GuestLanMan");
            WNetSetLastErrorW(0x1234, desc.as_ptr(), prov.as_ptr());
            set_last_error(ERROR_EXTENDED_ERROR);

            // NULL both buffers succeeds and preserves LastError.
            assert_eq!(
                multinet_get_error_text_w(null_mut(), null_mut(), null_mut(), null_mut()),
                WN_SUCCESS
            );
            assert_eq!(last_error(), ERROR_EXTENDED_ERROR);

            // Non-null buffer with NULL size pointer -> WN_BAD_POINTER.
            let mut w_err = [0u16; 64];
            let mut w_prov = [0u16; 64];
            assert_eq!(
                multinet_get_error_text_w(w_err.as_mut_ptr(), null_mut(), null_mut(), null_mut()),
                WN_BAD_POINTER
            );
            assert_eq!(last_error(), ERROR_EXTENDED_ERROR);

            // Both buffers too small -> WN_MORE_DATA updates both sizes.
            let mut err_sz: DWORD = 4;
            let mut prov_sz: DWORD = 2;
            assert_eq!(
                multinet_get_error_text_w(
                    w_err.as_mut_ptr(),
                    &mut err_sz,
                    w_prov.as_mut_ptr(),
                    &mut prov_sz,
                ),
                WN_MORE_DATA
            );
            assert_eq!(err_sz, 23); // "Synthetic WNet failure" (22) + NUL
            assert_eq!(prov_sz, 12); // "GuestLanMan" (11) + NUL
            assert_eq!(last_error(), ERROR_EXTENDED_ERROR);

            // Sufficient unaligned wide buffers succeed and preserve LastError.
            let mut raw_e = [0x5au8; 64];
            let mut raw_p = [0x5au8; 64];
            let ue = raw_e.as_mut_ptr().add(1).cast::<u16>();
            let up = raw_p.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                multinet_get_error_text_w(ue, &mut err_sz, up, &mut prov_sz),
                WN_SUCCESS
            );
            assert_eq!(last_error(), ERROR_EXTENDED_ERROR);
            assert_eq!(raw_e[0], 0x5a);
            assert_eq!(raw_p[0], 0x5a);
            assert_eq!(read_wide_z(ue, 32), "Synthetic WNet failure");
            assert_eq!(read_wide_z(up, 32), "GuestLanMan");

            // ANSI counterpart: short buffer returns WN_MORE_DATA & sets LastError, then succeeds.
            let mut a_err = [0u8; 64];
            let mut a_prov = [0u8; 64];
            let mut a_err_sz: DWORD = 5;
            let mut a_prov_sz: DWORD = 64;
            assert_eq!(
                multinet_get_error_text_a(
                    a_err.as_mut_ptr(),
                    &mut a_err_sz,
                    a_prov.as_mut_ptr(),
                    &mut a_prov_sz,
                ),
                WN_MORE_DATA
            );
            assert_eq!(a_err_sz, 23);
            assert_eq!(last_error(), WN_MORE_DATA);

            set_last_error(ERROR_EXTENDED_ERROR);
            assert_eq!(
                multinet_get_error_text_a(
                    a_err.as_mut_ptr(),
                    &mut a_err_sz,
                    a_prov.as_mut_ptr(),
                    &mut a_prov_sz,
                ),
                WN_SUCCESS
            );
            assert_eq!(last_error(), ERROR_EXTENDED_ERROR);
            assert_eq!(&a_err[..23], b"Synthetic WNet failure\0");
            assert_eq!(&a_prov[..12], b"GuestLanMan\0");

            // Non-extended Win32 system error formats text and returns empty provider.
            set_last_error(5); // ERROR_ACCESS_DENIED
            let mut sys_err_sz: DWORD = w_err.len() as DWORD;
            let mut sys_prov_sz: DWORD = w_prov.len() as DWORD;
            assert_eq!(
                multinet_get_error_text_w(
                    w_err.as_mut_ptr(),
                    &mut sys_err_sz,
                    w_prov.as_mut_ptr(),
                    &mut sys_prov_sz,
                ),
                WN_SUCCESS
            );
            assert_eq!(last_error(), 5);
            assert!(!read_wide_z(w_err.as_ptr(), w_err.len()).is_empty());
            assert_eq!(read_wide_z(w_prov.as_ptr(), w_prov.len()), "");
        }
    }

    #[test]
    fn retail_exports_and_ordinals_resolve_with_withheld_thunks_preserved() {
        assert_eq!(
            crate::lookup("mpr.dll", "WNetGetHomeDirectoryW"),
            Some(WNetGetHomeDirectoryW as *const ())
        );
        let retail_ordinals: &[(u16, &str)] = &[
            (13, "MultinetGetErrorTextA"),
            (14, "MultinetGetErrorTextW"),
            (15, "WNetAddConnection2A"),
            (16, "WNetAddConnection2W"),
            (17, "WNetAddConnection3A"),
            (18, "WNetAddConnection3W"),
        ];
        for &(ord, name) in retail_ordinals {
            let target = crate::lookup("mpr.dll", name).expect("named mpr export");
            assert!(!crate::is_wine_stub(target));
            assert_eq!(crate::lookup_ordinal("mpr.dll", ord), Some(target));
        }

        // Wine 12 ordinals #22..#25 stay bound to MPR_Alloc/ReAlloc/Free/_MPR_25.
        for &(ord, name) in &[
            (22u16, "MPR_Alloc"),
            (23, "MPR_ReAlloc"),
            (24, "MPR_Free"),
            (25, "_MPR_25"),
        ] {
            let target = crate::lookup("mpr.dll", name).expect("wine mpr ordinal");
            assert_eq!(crate::lookup_ordinal("mpr.dll", ord), Some(target));
        }

        // Withheld UI/external/absent exports remain Wine exception thunks.
        for ord in (1u16..=9).chain(19..=21) {
            let thunk = crate::lookup_ordinal("mpr.dll", ord).expect("withheld ordinal thunk");
            assert!(
                crate::is_wine_stub(thunk),
                "mpr.dll!#{ord} must stay a stub"
            );
        }
        for name in [
            "WNetFMXEditPerm",
            "WNetFMXGetPermHelp",
            "WNetGetHomeDirectoryA",
            "WNetPropertyDialogA",
        ] {
            let thunk = crate::lookup("mpr.dll", name).expect("withheld named thunk");
            assert!(
                crate::is_wine_stub(thunk),
                "mpr.dll!{name} must stay a stub"
            );
        }
    }
}
