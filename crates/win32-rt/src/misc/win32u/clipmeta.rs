//! Verified Win64 clipboard metadata syscall (`win32u::clipmeta`):
//! - `win32u.dll!NtUserGetClipboardMetadata`
//! - `user32.dll!GetClipboardMetadata` (ordinal 2668, forwarded to
//!   `NtUserGetClipboardMetadata`)
//!
//! # Primary sources
//! - Microsoft Windows SDK `WinUser.h` (`microsoft/win32metadata`
//!   `generation/WinSDK/RecompiledIdlHeaders/um/WinUser.h:5483-5496`) and
//!   `microsoft/windows-rs` (`Win32::UI::WindowsAndMessaging::GETCLIPBMETADATA`)
//!   for the 12-byte `GETCLIPBMETADATA` layout (`UINT Version = 1`,
//!   `BOOL IsDelayRendered`, `BOOL IsSynthetic`) and
//!   `BOOL WINAPI GetClipboardMetadata(UINT format, _Inout_ PGETCLIPBMETADATA metadata)`.
//! - System Informer (`winsiderss/systeminformer` `phnt/include/ntuser.h:2782-2798`,
//!   MIT/CC0) for `BOOL NTAPI NtUserGetClipboardMetadata(ULONG Format, _Inout_ PGETCLIPBMETADATA Metadata)`
//!   as the native entry point for `USER32!GetClipboardMetadata`.
//! - Wine 12 (`dlls/user32/user32.spec:170`, `dlls/win32u/win32u.spec:992`,
//!   LGPL-2.1-or-later) for ordinal `2668` and syscall naming.
//!
//! Reads the format handle and synthesis marker under the same clipboard lock.

use crate::types::*;
use crate::user32::{guest, misc as u32_misc};

/// Current `GETCLIPBMETADATA::Version` (`WinUser.h`).
pub const GETCLIPBMETADATA_VERSION: u32 = 1;

/// Win32 `GETCLIPBMETADATA` (`WinUser.h` `tagGETCLIPBMETADATA`, 12 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetClipbMetadata {
    pub version: u32,
    pub is_delay_rendered: BOOL,
    pub is_synthetic: BOOL,
}
const _: () = assert!(std::mem::size_of::<GetClipbMetadata>() == 12);

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

/// Queries delayed-rendering and synthesis metadata for `format` on the open
/// guest clipboard without triggering `WM_RENDERFORMAT`
/// (`WinUser.h` `GetClipboardMetadata`, `phnt/include/ntuser.h`
/// `NtUserGetClipboardMetadata`).
pub unsafe extern "win64" fn NtUserGetClipboardMetadata(
    format: u32,
    metadata: *mut GetClipbMetadata,
) -> BOOL {
    if metadata.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let size = std::mem::size_of::<GetClipbMetadata>();
    if !guest::valid(metadata as usize, size, false) || !guest::valid(metadata as usize, size, true)
    {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let current = metadata.read_unaligned();
    if current.version != GETCLIPBMETADATA_VERSION || format == 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }

    let (delayed, synthetic) = match u32_misc::clipboard_metadata(format) {
        Ok(flags) => flags,
        Err(code) => return fail_bool(code),
    };
    let out = GetClipbMetadata {
        version: GETCLIPBMETADATA_VERSION,
        is_delay_rendered: if delayed { TRUE } else { FALSE },
        is_synthetic: if synthetic { TRUE } else { FALSE },
    };
    metadata.write_unaligned(out);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    const ERROR_CLIPBOARD_NOT_OPEN: u32 = 1418;
    const CF_TEXT: u32 = 1;
    const CF_OEMTEXT: u32 = 7;
    const CF_UNICODETEXT: u32 = 13;

    use crate::kernel32::memory::{VirtualAlloc, VirtualFree};
    use crate::user32::{register_typed_host_wndproc, window};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, Ordering};

    const WM_RENDERFORMAT: u32 = 0x0305;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;

    #[test]
    fn clipboard_metadata_negative_validation_and_open_checks() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled());
        unsafe {
            let fmt = u32_misc::RegisterClipboardFormatA(b"PortClipMetaNegFmt\0".as_ptr());
            assert!(fmt >= 0xC000);

            // Null metadata pointer.
            crate::teb::set_last_error(0);
            assert_eq!(NtUserGetClipboardMetadata(fmt, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Unmapped / low address.
            crate::teb::set_last_error(0);
            assert_eq!(
                NtUserGetClipboardMetadata(fmt, 0x1000usize as *mut GetClipbMetadata),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            // Read-only guest page.
            let ro = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READONLY);
            assert!(!ro.is_null());
            crate::teb::set_last_error(0);
            assert_eq!(
                NtUserGetClipboardMetadata(fmt, ro.cast::<GetClipbMetadata>()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);

            // Unsupported versions leave output untouched.
            for bad_ver in [0u32, 2, u32::MAX] {
                let mut m = GetClipbMetadata {
                    version: bad_ver,
                    is_delay_rendered: 0x55,
                    is_synthetic: 0x66,
                };
                crate::teb::set_last_error(0);
                assert_eq!(NtUserGetClipboardMetadata(fmt, &mut m), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(
                    (m.version, m.is_delay_rendered, m.is_synthetic),
                    (bad_ver, 0x55, 0x66)
                );
            }

            // Format 0 rejected.
            let mut m = GetClipbMetadata {
                version: GETCLIPBMETADATA_VERSION,
                is_delay_rendered: 0x11,
                is_synthetic: 0x22,
            };
            crate::teb::set_last_error(0);
            assert_eq!(NtUserGetClipboardMetadata(0, &mut m), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (0x11, 0x22));

            // Clipboard closed -> ERROR_CLIPBOARD_NOT_OPEN.
            crate::teb::set_last_error(0);
            assert_eq!(NtUserGetClipboardMetadata(fmt, &mut m), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_CLIPBOARD_NOT_OPEN);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (0x11, 0x22));

            // Open clipboard, empty -> format missing -> ERROR_NOT_FOUND.
            assert_eq!(u32_misc::OpenClipboard(null_mut()), TRUE);
            assert_eq!(u32_misc::EmptyClipboard(), TRUE);
            crate::teb::set_last_error(0);
            assert_eq!(NtUserGetClipboardMetadata(fmt, &mut m), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (0x11, 0x22));

            // Another thread cannot query while current thread holds clipboard open.
            let other = std::thread::spawn(move || {
                let mut om = GetClipbMetadata {
                    version: GETCLIPBMETADATA_VERSION,
                    is_delay_rendered: 7,
                    is_synthetic: 8,
                };
                crate::teb::set_last_error(0);
                let ok = NtUserGetClipboardMetadata(fmt, &mut om);
                (ok, crate::teb::last_error(), om)
            })
            .join()
            .unwrap();
            assert_eq!(other.0, FALSE);
            assert_eq!(other.1, ERROR_CLIPBOARD_NOT_OPEN);
            assert_eq!((other.2.is_delay_rendered, other.2.is_synthetic), (7, 8));

            assert_eq!(u32_misc::CloseClipboard(), TRUE);
        }
    }

    #[test]
    fn clipboard_metadata_direct_delayed_synthetic_and_unaligned() {
        static RENDER_COUNT: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn render_proc(_: HWND, msg: u32, wp: usize, _: isize) -> isize {
            if msg == WM_RENDERFORMAT {
                RENDER_COUNT.fetch_add(1, Ordering::Relaxed);
                let h = u32_misc::alloc_clipboard_bytes(b"rendered-now\0");
                u32_misc::SetClipboardData(wp as u32, h);
            }
            0
        }

        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled());
        RENDER_COUNT.store(0, Ordering::Relaxed);

        std::thread::spawn(|| unsafe {
            let proc = register_typed_host_wndproc(render_proc);
            let hwnd = window::create_virtual_dialog_hwnd("ClipMetaTestWnd", "", 0, proc) as HWND;
            assert!(!hwnd.is_null());

            let direct_fmt = u32_misc::RegisterClipboardFormatA(b"PortClipMetaDirect\0".as_ptr());
            let delayed_fmt = u32_misc::RegisterClipboardFormatA(b"PortClipMetaDelayed\0".as_ptr());
            assert!(direct_fmt >= 0xC000 && delayed_fmt >= 0xC000 && direct_fmt != delayed_fmt);

            assert_eq!(u32_misc::OpenClipboard(hwnd), TRUE);
            assert_eq!(u32_misc::EmptyClipboard(), TRUE);

            // Direct registered format + delayed registered format.
            let h_direct = u32_misc::alloc_clipboard_bytes(&[1, 2, 3, 4]);
            assert_ne!(h_direct, 0);
            assert_eq!(u32_misc::SetClipboardData(direct_fmt, h_direct), h_direct);
            assert_eq!(u32_misc::SetClipboardData(delayed_fmt, 0), 0);

            // Unaligned buffer check for direct format (preserves saved last_error).
            let mut raw = [0xA5u8; 15];
            let unaligned = raw.as_mut_ptr().add(1).cast::<GetClipbMetadata>();
            unaligned.write_unaligned(GetClipbMetadata {
                version: GETCLIPBMETADATA_VERSION,
                is_delay_rendered: 9,
                is_synthetic: 9,
            });
            crate::teb::set_last_error(4242);
            assert_eq!(NtUserGetClipboardMetadata(direct_fmt, unaligned), TRUE);
            assert_eq!(crate::teb::last_error(), 4242);
            let got = unaligned.read_unaligned();
            assert_eq!(
                got,
                GetClipbMetadata {
                    version: GETCLIPBMETADATA_VERSION,
                    is_delay_rendered: FALSE,
                    is_synthetic: FALSE,
                }
            );
            assert_eq!((raw[0], raw[13], raw[14]), (0xA5, 0xA5, 0xA5));

            // Delayed format reports IsDelayRendered=TRUE without sending WM_RENDERFORMAT.
            let mut m = GetClipbMetadata {
                version: GETCLIPBMETADATA_VERSION,
                is_delay_rendered: FALSE,
                is_synthetic: TRUE,
            };
            assert_eq!(NtUserGetClipboardMetadata(delayed_fmt, &mut m), TRUE);
            assert_eq!(
                m,
                GetClipbMetadata {
                    version: GETCLIPBMETADATA_VERSION,
                    is_delay_rendered: TRUE,
                    is_synthetic: FALSE,
                }
            );
            assert_eq!(RENDER_COUNT.load(Ordering::Relaxed), 0);

            // Trigger delayed render via GetClipboardData, then re-query metadata.
            let rendered = u32_misc::GetClipboardData(delayed_fmt);
            assert_ne!(rendered, 0);
            assert_eq!(RENDER_COUNT.load(Ordering::Relaxed), 1);
            assert_eq!(NtUserGetClipboardMetadata(delayed_fmt, &mut m), TRUE);
            assert_eq!(
                m,
                GetClipbMetadata {
                    version: GETCLIPBMETADATA_VERSION,
                    is_delay_rendered: FALSE,
                    is_synthetic: FALSE,
                }
            );

            // Text synthesis: explicit CF_UNICODETEXT -> synthesized CF_TEXT and CF_OEMTEXT.
            assert_eq!(u32_misc::EmptyClipboard(), TRUE);
            let wide: Vec<u8> = "hello\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            let h_wide = u32_misc::alloc_clipboard_bytes(&wide);
            assert_eq!(u32_misc::SetClipboardData(CF_UNICODETEXT, h_wide), h_wide);

            assert_eq!(NtUserGetClipboardMetadata(CF_UNICODETEXT, &mut m), TRUE);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (FALSE, FALSE));
            assert_eq!(NtUserGetClipboardMetadata(CF_TEXT, &mut m), TRUE);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (FALSE, TRUE));
            assert_eq!(NtUserGetClipboardMetadata(CF_OEMTEXT, &mut m), TRUE);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (FALSE, TRUE));

            // Text synthesis: explicit CF_TEXT -> synthesized CF_UNICODETEXT and CF_OEMTEXT.
            assert_eq!(u32_misc::EmptyClipboard(), TRUE);
            let h_ansi = u32_misc::alloc_clipboard_bytes(b"world\0");
            assert_eq!(u32_misc::SetClipboardData(CF_TEXT, h_ansi), h_ansi);

            assert_eq!(NtUserGetClipboardMetadata(CF_TEXT, &mut m), TRUE);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (FALSE, FALSE));
            assert_eq!(NtUserGetClipboardMetadata(CF_UNICODETEXT, &mut m), TRUE);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (FALSE, TRUE));
            assert_eq!(NtUserGetClipboardMetadata(CF_OEMTEXT, &mut m), TRUE);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (FALSE, TRUE));

            // Delayed CF_UNICODETEXT reports delayed=TRUE, synthetic=FALSE, and no CF_TEXT.
            assert_eq!(u32_misc::EmptyClipboard(), TRUE);
            assert_eq!(u32_misc::SetClipboardData(CF_UNICODETEXT, 0), 0);
            assert_eq!(NtUserGetClipboardMetadata(CF_UNICODETEXT, &mut m), TRUE);
            assert_eq!((m.is_delay_rendered, m.is_synthetic), (TRUE, FALSE));
            crate::teb::set_last_error(0);
            assert_eq!(NtUserGetClipboardMetadata(CF_TEXT, &mut m), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);

            assert_eq!(u32_misc::EmptyClipboard(), TRUE);
            assert_eq!(u32_misc::CloseClipboard(), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }
}
