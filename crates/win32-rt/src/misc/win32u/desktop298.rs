//! Guest-local Win64 `win32u.dll` default desktop thumbnail syscall
//! (`win32u::desktop298`), integrated directly with `dwmapi::dwm132`'s single
//! shared `DESKTOP_THUMBS` store and `PrintWindow` compositor (`#142`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserUpdateDefaultDesktopThumbnail(hwnd: HWND, destination: *const RECT, source: *const RECT, opacity: u8, flags: DWORD) -> BOOL`
//!   (Wine 12 `win32u.spec` line 1510 `@ stub -syscall NtUserUpdateDefaultDesktopThumbnail`;
//!   kernel backing for `dwmapi!#142` `DwmpUpdateDesktopThumbnail` ->
//!   `user32!UpdateDefaultDesktopThumbnail` -> `win32kfull!NtUserUpdateDefaultDesktopThumbnail`
//!   -> `DwmAsyncUpdateDefaultDesktopThumbnail` ALPC `0x4000004b` ->
//!   `uDWM!CWindowList::DesktopThumbnailChange`):
//!   - **No shell-process or DWM-process gate**: any guest process running on
//!     the default interactive desktop (`grpdeskIODefault`) may call it.
//!   - **Handle validation**: when `hwnd != NULL`, validates a live window
//!     handle first (invalid/destroyed handles fail with
//!     `ERROR_INVALID_WINDOW_HANDLE (1400)` before probing `RECT` pointers).
//!   - **Checked unaligned guest reads**: probes and copies 16-byte `destination`
//!     and `source` `RECT`s through `dwm132::read_guest_rect` (VM-staged guest
//!     I/O path), handling arbitrary alignment and 4 KiB subpage guard
//!     boundaries; unreadable pointers return `FALSE` preserving `LastError`
//!     (matching retail `__try { movups ... } __except(1) { return 0; }`).
//!   - **Top-level & composition validation**: when `hwnd != NULL`, enforces
//!     `_IsTopLevelWindow` (rejecting `DESKTOP_HWND`, `WS_CHILD`, and
//!     `HWND_MESSAGE` windows) and `IsWindowDesktopComposed`, returning
//!     `FALSE` with `ERROR_INVALID_HANDLE (6)` (`STATUS_INVALID_HANDLE`).
//!   - **Default-desktop privilege rule (`grpdeskIODefault`)**: enforces
//!     `dwm132::on_default_desktop` (`station::on_interactive_station()`,
//!     `station::desktop_has_windows(GetThreadDesktop(0)) == Ok(true)`, and
//!     `station::same_desktop` when `hwnd != NULL`), else fails with
//!     `ERROR_ACCESS_DENIED (5)` (`STATUS_ACCESS_DENIED`).
//!   - **Honest flags, bounded inputs & guest surface checks**: rejects
//!     unimplemented flags (`flags & !0x0020_0000 != 0`) and native
//!     AppKit/Metal windows with `ERROR_NOT_SUPPORTED (50)`, rejects
//!     unbounded/empty/off-monitor rects on attach with
//!     `ERROR_INVALID_PARAMETER (87)`, and fails with `ERROR_GEN_FAILURE (31)`
//!     when composition is disabled on the `hwnd == NULL` path.
//!   - **Single shared store & compositor (`dwm132`)**: publication and removal
//!     serialize against `DestroyWindow` teardown via `window::with_live_window`
//!     into `dwm132`'s `DESKTOP_THUMBS` store, composited by `dwm132::compose`
//!     during `dwmapi::compose_client` (`PrintWindow`) using `thumbnail::blend`,
//!     with post-callback destination, thumbnail-identity, and source
//!     revalidation.
//!
//! # Withheld candidate (verified retail PE/PDB evidence)
//! - `win32u!NtUserSetCoveredWindowStates` (`win32u.spec` line 1351) and
//!   `user32!SetCoveredWindowStates` (`user32.spec` line 56, ordinal `#2542`):
//!   - Verified in Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`
//!     (`AD4A432B6CF0B6268BFD5143A39F4EFA`, `0x2a5480..0x2a55cb`) and
//!     `win32kbase.sys` (`IsProcessDwm` `0x12620`):
//!     1. Strictly gated on `IsCurrentProcessDwm()` (`dwm.exe` only ->
//!        `ERROR_ACCESS_DENIED`), which `win32-rt` never hosts.
//!     2. Retired inert body with zero observable kernel state or consumer
//!        (absent from `19041`/`22000` `win32kfull.sys` and `22000`/`22621`
//!        `win32u.dll`).
//!     3. Reused `user32.dll` ordinal `#2542` (`10240`
//!        `NtUserRegisterShellPTPListener` vs `26100`/`28000`
//!        `SetCoveredWindowStates`).
//!   - Intentionally withheld.
//!
//! # Primary factual ABI & privilege evidence (static retail PE/PDB inspection)
//! Verified across Microsoft retail x86/x64 binaries and matching public PDBs:
//! - Windows 10 `10.0.19041` x86 `win32kfull.sys` + PDB (`1CE4F654...`):
//!   `_NtUserUpdateDefaultDesktopThumbnail@20` (5 x 4-byte args),
//!   `_DwmAsyncUpdateDefaultDesktopThumbnail@24` (6 x 4-byte args).
//! - Windows 10 `10.0.19041` x64 (`EEB95C9D...`, `0x204270..0x2043c7`, SEH
//!   filter `0x2043c7`), Windows 11 `10.0.22000` (`0E4E8B01...`,
//!   `0x2023e0..0x202534`), and Windows 11 `10.0.26100.863` (`AD4A432B...`,
//!   `0x2a9410..0x2a9580`, SEH filter `0x336170`,
//!   `DwmAsyncUpdateDefaultDesktopThumbnail` `0x314b10..0x314bd4`).
//! - Retail `win32u.dll` (`22000` ord `1440`, `22621` ord `1445`, `26100.863`
//!   ord `1478`) and `dwmapi.dll` `10.0.26100.863` (`#142` `0x13a10..0x13aae`).
//!   `user32!UpdateDefaultDesktopThumbnail` is commented out in Wine 12
//!   `user32.spec` line 1189 and shifted ordinals across retail `user32.dll`
//!   (`10240` `#2406` vs `26100`/`28000` `#2469`), so no fixed `user32` ordinal
//!   is bound.
//!
//! # Lock ordering
//! Publication and removal delegate to `dwm132::{publish,remove}_desktop_thumbnail`,
//! following `window::table() (read) -> Window::data() (released) -> DESKTOP_THUMBS`.
//! No guest callbacks execute while holding any lock.

use crate::misc::dwmapi::{
    self,
    dwm132::{self, DesktopThumbError, DWM_DESKTOP_THUMBNAIL_REMOVE},
    thumbnail,
};
use crate::teb;
use crate::types::{err, BOOL, DWORD, FALSE, HWND, TRUE};
use crate::user32::{window, RECT};

fn map_thumb_error(error: DesktopThumbError) -> BOOL {
    let code = match error {
        DesktopThumbError::InvalidWindow => err::ERROR_INVALID_WINDOW_HANDLE,
        DesktopThumbError::InvalidHandle => err::ERROR_INVALID_HANDLE,
        DesktopThumbError::NotSupported => {
            log::warn!(
                "win32u!NtUserUpdateDefaultDesktopThumbnail: native window lacks a guest GDI surface"
            );
            err::ERROR_NOT_SUPPORTED
        }
        DesktopThumbError::OutOfMemory => err::ERROR_OUTOFMEMORY,
    };
    teb::set_last_error(code);
    FALSE
}

/// Retail `win32u!NtUserUpdateDefaultDesktopThumbnail` (`win32kfull.sys`
/// `19041` `0x204270`, `22000` `0x2023e0`, `26100.863` `0x2a9410`).
///
/// Attaches, updates, or detaches (`flags == 0x0020_0000`) a live guest default
/// desktop thumbnail visual on a top-level virtual guest window on the default
/// interactive desktop, sharing `dwmapi::dwm132`'s single `DESKTOP_THUMBS`
/// store and `PrintWindow` compositor with `dwmapi!#142`.
pub unsafe extern "win64" fn NtUserUpdateDefaultDesktopThumbnail(
    hwnd: HWND,
    destination: *const RECT,
    source: *const RECT,
    opacity: u8,
    flags: DWORD,
) -> BOOL {
    // 1. ValidateHwnd(hwnd) before probing user RECT pointers (retail 0x2a9445..0x2a9468).
    let target = if hwnd.is_null() {
        None
    } else if hwnd as usize == window::DESKTOP_HWND {
        // Desktop window passes ValidateHwnd and is rejected later by _IsTopLevelWindow.
        Some(None)
    } else {
        match window::get(hwnd as usize) {
            Some(win) if !win.data().destroying => Some(Some(win)),
            _ => {
                teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
                return FALSE;
            }
        }
    };

    // 2. Checked unaligned read of destination and source RECTs (retail __try movups;
    //    __except(1) returns FALSE preserving LastError).
    let Some(dst) = dwm132::read_guest_rect(destination) else {
        return FALSE;
    };
    let Some(src) = dwm132::read_guest_rect(source) else {
        return FALSE;
    };

    // 3. When hwnd != NULL, require _IsTopLevelWindow and IsWindowDesktopComposed
    //    (retail STATUS_INVALID_HANDLE -> ERROR_INVALID_HANDLE).
    let win = match target {
        None => None,
        Some(None) => {
            teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        }
        Some(Some(w)) => {
            if !dwm132::is_top_level_window(&w) || !dwmapi::composition_enabled() {
                teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
            Some(w)
        }
    };

    // 4. Default interactive desktop privilege check (retail grpdeskIODefault ->
    //    STATUS_ACCESS_DENIED -> ERROR_ACCESS_DENIED), using real
    //    station::desktop_has_windows semantics.
    if !dwm132::on_default_desktop(win.as_deref()) {
        teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    // 5. ReferenceDwmApiPort -> DwmAsyncUpdateDefaultDesktopThumbnail
    //    (NULL port -> STATUS_UNSUCCESSFUL -> ERROR_GEN_FAILURE).
    if !dwmapi::composition_enabled() {
        teb::set_last_error(err::ERROR_GEN_FAILURE);
        return FALSE;
    }

    // 6. Reject unimplemented flags honestly (no silent success for unknown bits).
    if flags & !DWM_DESKTOP_THUMBNAIL_REMOVE != 0 {
        log::warn!(
            "win32u!NtUserUpdateDefaultDesktopThumbnail: unsupported flags {flags:#x}"
        );
        teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }

    let Some(win) = win else {
        // NULL hwnd: remove is a no-op; attach validates bounded monitor-intersecting rects.
        if flags & DWM_DESKTOP_THUMBNAIL_REMOVE == 0
            && (!dwm132::source_on_live_monitor(src) || !thumbnail::valid_region(dst))
        {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        return TRUE;
    };

    if win.data().native {
        return map_thumb_error(DesktopThumbError::NotSupported);
    }

    // 7. Serialize removal/publication against teardown via window::with_live_window
    //    into dwm132's single shared DESKTOP_THUMBS store.
    if flags & DWM_DESKTOP_THUMBNAIL_REMOVE != 0 {
        return match dwm132::remove_desktop_thumbnail(&win) {
            Ok(()) => TRUE,
            Err(e) => map_thumb_error(e),
        };
    }

    if !dwm132::source_on_live_monitor(src) || !thumbnail::valid_region(dst) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    match dwm132::publish_desktop_thumbnail(&win, dst, src, opacity) {
        Ok(()) => TRUE,
        Err(e) => map_thumb_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32 as gdi;
    use crate::strings::to_wide_z;
    use crate::types::{HRESULT, S_OK};
    use crate::user32::{
        class, defproc, misc as u32_misc, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT,
        TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::Arc;

    const DWMWA_EXCLUDED_FROM_PEEK: u32 = 12;
    const DWMWA_CLOAK: u32 = 13;
    const PW_CLIENTONLY: u32 = 1;
    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const BLACKNESS: u32 = 0x0000_0042;
    const WINSTA_ALL_ACCESS: u32 = 0x000F_037F;
    const DESKTOP_WRITEOBJECTS: u32 = 0x0080;

    struct TestWindow(HWND);

    impl TestWindow {
        fn new_with_proc(class_name: &str, wndproc: usize, rect: RECT) -> Self {
            let wide = to_wide_z(class_name);
            let h = unsafe {
                if class::find(&class::ClassName::Name(class_name.into())).is_none() {
                    let mut wc: class::WNDCLASS = std::mem::zeroed();
                    wc.class_name = wide.as_ptr() as usize;
                    wc.wndproc = wndproc;
                    assert_ne!(class::RegisterClassW(&wc), 0);
                }
                window::CreateWindowExW(
                    0,
                    wide.as_ptr(),
                    null(),
                    ws::POPUP | ws::VISIBLE,
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height(),
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                ) as usize
            };
            assert_ne!(h, 0);
            let win = window::get(h).unwrap();
            {
                let mut data = win.data();
                data.style = ws::POPUP | ws::VISIBLE;
                data.visible = true;
                data.minimized = false;
                data.native = false;
                data.rect = rect;
                data.client = rect;
            }
            Self(h as HWND)
        }

        fn new(rect: RECT) -> Self {
            Self::new_with_proc("Desktop298Test", WNDPROC_HANDLE_DEF_WINDOW_W, rect)
        }

        fn object(&self) -> Arc<window::Window> {
            window::get(self.0 as usize).unwrap()
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_null() && window::exists(self.0 as usize) {
                    window::DestroyWindow(self.0);
                }
            }
        }
    }

    struct StationGuard {
        prev: usize,
        temp: usize,
    }

    impl Drop for StationGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = u32_misc::station::SetProcessWindowStation(self.prev);
                if self.temp != 0 {
                    let _ = u32_misc::station::CloseWindowStation(self.temp);
                }
            }
        }
    }

    struct DesktopGuard {
        prev: usize,
        temp: usize,
    }

    impl Drop for DesktopGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = u32_misc::station::SetThreadDesktop(self.prev);
                if self.temp != 0 {
                    let _ = u32_misc::station::CloseDesktop(self.temp);
                }
            }
        }
    }

    unsafe fn make_dib32(width: i32, height: i32, fill: u32) -> (usize, *mut u32) {
        let mut info = [0u32; 10];
        info[..4].copy_from_slice(&[40, width as u32, (-height) as u32, 0x0020_0001]);
        let mut bits = null_mut();
        let bitmap = gdi::CreateDIBSection(0, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
        assert!(bitmap != 0 && !bits.is_null());
        for i in 0..(width * height) as usize {
            bits.cast::<u32>().add(i).write_unaligned(fill);
        }
        (bitmap, bits.cast())
    }

    unsafe fn paint_solid(hwnd: HWND, w: i32, h: i32, color: u32) {
        let dc = window::GetWindowDC(hwnd);
        assert_ne!(dc, 0);
        for y in 0..h {
            for x in 0..w {
                gdi::SetPixel(dc, x, y, color);
            }
        }
        window::ReleaseDC(hwnd, dc);
    }

    #[test]
    fn desktop298_validates_handles_pointers_flags_bounds_and_desktop_privilege() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dest = TestWindow::new(RECT::new(220, 220, 260, 260));
        let child = TestWindow::new(RECT::new(0, 0, 12, 12));
        {
            let win = child.object();
            let mut d = win.data();
            d.style = ws::CHILD | ws::VISIBLE;
            d.parent = dest.0 as usize;
        }
        let msg_only = TestWindow::new(RECT::new(0, 0, 10, 10));
        msg_only.object().data().message_only = true;

        unsafe {
            let valid_dst = RECT::new(0, 0, 20, 20);
            let valid_src = RECT::new(0, 0, 40, 40);
            let empty_rc = RECT::new(10, 10, 10, 20);
            let huge_rc = RECT::new(0, 0, 40_000, 10);
            let overflow_rc = RECT::new(i32::MIN, 0, 10, 10);
            let off_monitor = RECT::new(-50_000, -50_000, -49_980, -49_980);
            let sentinel = 0x2980_0001u32;

            // 1. ValidateHwnd runs BEFORE probing destination/source pointers.
            teb::set_last_error(sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(
                    0xdead_beefusize as HWND,
                    null(),
                    null(),
                    255,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // 2. Bad/low pointers preserve LastError (retail __except(1) -> return 0).
            teb::set_last_error(sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, null(), &valid_src, 255, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, &valid_dst, null(), 255, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(
                    dest.0,
                    0x100usize as *const RECT,
                    &valid_src,
                    255,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(
                    null_mut(),
                    &valid_dst,
                    0x100usize as *const RECT,
                    255,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), sentinel);

            // 3. _IsTopLevelWindow rejects DESKTOP_HWND, child, and message-only windows
            //    with ERROR_INVALID_HANDLE (6) AFTER reading dst/src.
            teb::set_last_error(sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(
                    window::DESKTOP_HWND as HWND,
                    null(),
                    &valid_src,
                    255,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), sentinel);

            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(
                    window::DESKTOP_HWND as HWND,
                    &valid_dst,
                    &valid_src,
                    255,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(child.0, &valid_dst, &valid_src, 255, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(msg_only.0, &valid_dst, &valid_src, 255, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // 4. Native window fails honestly with ERROR_NOT_SUPPORTED (50).
            dest.object().data().native = true;
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, &valid_dst, &valid_src, 255, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            dest.object().data().native = false;

            // 5. Unsupported flags fail honestly with ERROR_NOT_SUPPORTED (no fake success).
            for bad_flags in [1u32, DWM_DESKTOP_THUMBNAIL_REMOVE | 1, 0x8000_0000] {
                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(
                        dest.0,
                        &valid_dst,
                        &valid_src,
                        255,
                        bad_flags
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(
                        null_mut(),
                        &valid_dst,
                        &valid_src,
                        255,
                        bad_flags
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }

            // 6. Bounded inputs: empty, oversized, overflowing, and off-monitor rects fail.
            for (bad_dst, bad_src) in [
                (empty_rc, valid_src),
                (huge_rc, valid_src),
                (overflow_rc, valid_src),
                (valid_dst, empty_rc),
                (valid_dst, huge_rc),
                (valid_dst, overflow_rc),
                (valid_dst, off_monitor),
            ] {
                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(dest.0, &bad_dst, &bad_src, 255, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(null_mut(), &bad_dst, &bad_src, 255, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 7. NULL hwnd on default interactive desktop succeeds and preserves LastError.
            teb::set_last_error(sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(null_mut(), &valid_dst, &valid_src, 255, 0),
                TRUE
            );
            assert_eq!(teb::last_error(), sentinel);

            // Attach valid thumbnail and capture its identity.
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, &valid_dst, &valid_src, 255, 0),
                TRUE
            );
            let attached_id =
                dwm132::desktop_thumb_identity(dest.0 as usize).expect("attached identity");

            // Rejected flag / rect leaves existing thumbnail and identity unchanged.
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, &valid_dst, &valid_src, 255, 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), Some(attached_id));

            // 8. Default-desktop gate (a): non-interactive station -> ERROR_ACCESS_DENIED (5).
            {
                let prev = u32_misc::station::GetProcessWindowStation();
                let ws_name = to_wide_z("Desktop298NonInteractive");
                let non_inter = u32_misc::station::CreateWindowStationW(
                    ws_name.as_ptr(),
                    0,
                    WINSTA_ALL_ACCESS,
                    null(),
                );
                assert_ne!(non_inter, 0);
                let _guard = StationGuard {
                    prev,
                    temp: non_inter,
                };
                assert_eq!(u32_misc::station::SetProcessWindowStation(non_inter), TRUE);

                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(
                        dest.0,
                        &valid_dst,
                        &valid_src,
                        0,
                        DWM_DESKTOP_THUMBNAIL_REMOVE
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), Some(attached_id));

                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(
                        null_mut(),
                        &valid_dst,
                        &valid_src,
                        255,
                        0
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            }

            // 9. Default-desktop gate (b): real station::desktop_has_windows semantics —
            //    a thread desktop handle lacking DESKTOP_READOBJECTS fails desktop_has_windows
            //    with ERROR_ACCESS_DENIED and is rejected without disturbing existing state.
            {
                let prev_desk = u32_misc::station::GetThreadDesktop(0);
                assert_ne!(prev_desk, 0);
                let def_name = to_wide_z("Default");
                let write_only = u32_misc::station::CreateDesktopW(
                    def_name.as_ptr(),
                    null(),
                    null(),
                    0,
                    DESKTOP_WRITEOBJECTS,
                    null(),
                );
                assert_ne!(write_only, 0);
                let _desk_guard = DesktopGuard {
                    prev: prev_desk,
                    temp: write_only,
                };
                assert_eq!(u32_misc::station::SetThreadDesktop(write_only), TRUE);
                assert_eq!(
                    u32_misc::station::desktop_has_windows(write_only),
                    Err(err::ERROR_ACCESS_DENIED)
                );

                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(
                        dest.0,
                        &valid_dst,
                        &valid_src,
                        0,
                        DWM_DESKTOP_THUMBNAIL_REMOVE
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), Some(attached_id));

                assert_eq!(
                    NtUserUpdateDefaultDesktopThumbnail(
                        null_mut(),
                        &valid_dst,
                        &valid_src,
                        255,
                        0
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            }
        }
    }

    #[test]
    fn desktop298_composites_through_shared_dwm132_store_and_interops_with_ord142() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dest = TestWindow::new(RECT::new(240, 240, 280, 280));
        let src_back = TestWindow::new(RECT::new(10, 10, 34, 34));
        let src_front = TestWindow::new(RECT::new(18, 18, 34, 34));

        unsafe {
            let color_back = 0x00CC_4422u32; // BGR
            let color_front = 0x0022_CC44u32; // BGR
            paint_solid(src_back.0, 24, 24, color_back);
            paint_solid(src_front.0, 16, 16, color_front);

            // Odd-aligned RECT buffers surrounded by sentinel guard bytes.
            let valid_dst = RECT::new(0, 0, 20, 20);
            let valid_src = RECT::new(0, 0, 40, 40);
            let mut raw = [0x5au8; 40];
            let p_dst = raw.as_mut_ptr().add(1).cast::<RECT>();
            let p_src = raw.as_mut_ptr().add(19).cast::<RECT>();
            p_dst.write_unaligned(valid_dst);
            p_src.write_unaligned(valid_src);

            let sentinel = 0x2980_0002u32;
            teb::set_last_error(sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, p_dst, p_src, 255, 0),
                TRUE
            );
            assert_eq!(teb::last_error(), sentinel);
            assert_eq!((raw[0], raw[17], raw[18], raw[35]), (0x5a, 0x5a, 0x5a, 0x5a));

            let dc = gdi::CreateCompatibleDC(0);
            let (dib, bits) = make_dib32(40, 40, 0xFF00_0000);
            let old = gdi::SelectObject(dc, dib);

            // src_back (10..34) -> (5..17); src_front (18..34) -> (9..17) on top,
            // rendered via the shared dwmapi::compose_client -> dwm132::compose path.
            assert!(dwmapi::compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0);
            assert_eq!(gdi::GetPixel(dc, 6, 6), color_back);
            assert_eq!(gdi::GetPixel(dc, 12, 12), color_front);

            // Partial opacity blends over black background via existing thumbnail::blend.
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, p_dst, p_src, 128, 0),
                TRUE
            );
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(dwmapi::compose_client(&dest.object(), dc));
            let blended = gdi::GetPixel(dc, 12, 12);
            assert_ne!(blended, 0);
            assert_ne!(blended, color_front);

            // Opacity 0 skips compositing while keeping attachment alive.
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, p_dst, p_src, 0, 0),
                TRUE
            );
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(dwmapi::compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 12, 12), 0);

            // Restore opacity 255, then cloak src_front -> reveals src_back underneath.
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, p_dst, p_src, 255, 0),
                TRUE
            );
            let one = 1u32;
            let zero = 0u32;
            assert_eq!(
                dwmapi::DwmSetWindowAttribute(
                    src_front.0,
                    DWMWA_CLOAK,
                    std::ptr::addr_of!(one).cast(),
                    4
                ),
                S_OK
            );
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(dwmapi::compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 12, 12), color_back);
            assert_eq!(
                dwmapi::DwmSetWindowAttribute(
                    src_front.0,
                    DWMWA_CLOAK,
                    std::ptr::addr_of!(zero).cast(),
                    4
                ),
                S_OK
            );

            // DWMWA_EXCLUDED_FROM_PEEK hides src_front from the desktop thumbnail.
            assert_eq!(
                dwmapi::DwmSetWindowAttribute(
                    src_front.0,
                    DWMWA_EXCLUDED_FROM_PEEK,
                    std::ptr::addr_of!(one).cast(),
                    4
                ),
                S_OK
            );
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(dwmapi::compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 12, 12), color_back);
            assert_eq!(
                dwmapi::DwmSetWindowAttribute(
                    src_front.0,
                    DWMWA_EXCLUDED_FROM_PEEK,
                    std::ptr::addr_of!(zero).cast(),
                    4
                ),
                S_OK
            );

            // Hiding src_front via ShowWindow hides it from desktop thumbnail.
            window::ShowWindow(src_front.0, SW_HIDE);
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(dwmapi::compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 12, 12), color_back);
            window::ShowWindow(src_front.0, SW_SHOW);

            // Remove flag (0x0020_0000) detaches even with zeroed RECTs.
            let zero_rc = RECT::new(0, 0, 0, 0);
            teb::set_last_error(sentinel);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(
                    dest.0,
                    &zero_rc,
                    &zero_rc,
                    0,
                    DWM_DESKTOP_THUMBNAIL_REMOVE
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), sentinel);
            assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), None);
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(dwmapi::compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 6, 6), 0);

            // Direct single-store interop: attach via dwmapi!#142, update & detach via syscall.
            let ord142_ptr = crate::lookup_ordinal("dwmapi.dll", 142).expect("dwmapi!#142");
            let ord142: unsafe extern "win64" fn(
                HWND,
                *const RECT,
                *const RECT,
                u8,
                DWORD,
            ) -> HRESULT = std::mem::transmute(ord142_ptr);
            assert_eq!(ord142(dest.0, p_dst, p_src, 255, 0), S_OK);
            let id_ord142 =
                dwm132::desktop_thumb_identity(dest.0 as usize).expect("ord142 identity");
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert!(dwmapi::compose_client(&dest.object(), dc));
            assert_eq!(gdi::GetPixel(dc, 12, 12), color_front);

            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, p_dst, p_src, 255, 0),
                TRUE
            );
            let id_sys =
                dwm132::desktop_thumb_identity(dest.0 as usize).expect("syscall identity");
            assert_ne!(id_sys, id_ord142);

            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(
                    dest.0,
                    &zero_rc,
                    &zero_rc,
                    0,
                    DWM_DESKTOP_THUMBNAIL_REMOVE
                ),
                TRUE
            );
            assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), None);

            // Re-attach and verify DestroyWindow teardown removes the shared store entry.
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, p_dst, p_src, 255, 0),
                TRUE
            );
            let raw_dest = dest.0 as usize;
            drop(dest);
            assert_eq!(dwm132::desktop_thumb_identity(raw_dest), None);

            gdi::SelectObject(dc, old);
            gdi::DeleteObject(dib);
            gdi::DeleteDC(dc);
        }
    }

    static CB_ACTION: AtomicU32 = AtomicU32::new(0);
    static CB_TARGET: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn reentrant_paint_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::ERASEBKGND {
            return 1;
        }
        if msg == wm::PAINT {
            let action = CB_ACTION.swap(0, Ordering::SeqCst);
            if action == 1 {
                // Re-entrantly move thumbnail destination from (0..20) to (20..40).
                let shifted_dst = RECT::new(20, 20, 40, 40);
                let src = RECT::new(0, 0, 40, 40);
                let _ = NtUserUpdateDefaultDesktopThumbnail(hwnd, &shifted_dst, &src, 255, 0);
            } else if action == 2 {
                // Re-entrantly remove thumbnail during WM_PAINT.
                let z = RECT::new(0, 0, 0, 0);
                let _ = NtUserUpdateDefaultDesktopThumbnail(
                    hwnd,
                    &z,
                    &z,
                    0,
                    DWM_DESKTOP_THUMBNAIL_REMOVE,
                );
            } else if action == 3 {
                // Re-entrantly destroy target window during WM_PAINT.
                let target = CB_TARGET.load(Ordering::SeqCst) as HWND;
                if !target.is_null() {
                    window::DestroyWindow(target);
                }
                return 0;
            } else if action == 4 {
                // Re-entrant unsupported flag fails without changing thumbnail identity.
                let shifted_dst = RECT::new(20, 20, 40, 40);
                let src = RECT::new(0, 0, 40, 40);
                let _ = NtUserUpdateDefaultDesktopThumbnail(hwnd, &shifted_dst, &src, 255, 1);
            }
            let mut ps: window::PAINTSTRUCT = std::mem::zeroed();
            let dc = window::BeginPaint(hwnd, &mut ps);
            if dc != 0 {
                gdi::PatBlt(dc, 0, 0, 40, 40, BLACKNESS);
                window::EndPaint(hwnd, &ps);
            }
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    #[test]
    fn desktop298_revalidates_across_wm_paint_and_identity_changes() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let proc_h = register_typed_host_wndproc(reentrant_paint_wndproc);
        let dest = TestWindow::new_with_proc(
            "Desktop298CallbackTest",
            proc_h,
            RECT::new(260, 260, 300, 300),
        );
        let src = TestWindow::new(RECT::new(10, 10, 30, 30));

        unsafe {
            let paint = 0x0044_99EEu32;
            paint_solid(src.0, 20, 20, paint);

            let init_dst = RECT::new(0, 0, 20, 20);
            let full_src = RECT::new(0, 0, 40, 40);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, &init_dst, &full_src, 255, 0),
                TRUE
            );
            let init_id = dwm132::desktop_thumb_identity(dest.0 as usize).expect("initial id");

            let dc = gdi::CreateCompatibleDC(0);
            let (dib, bits) = make_dib32(40, 40, 0xFF00_0000);
            let old = gdi::SelectObject(dc, dib);

            // Action 0: normal WM_PAINT leaves thumbnail identity unchanged and composites.
            CB_ACTION.store(0, Ordering::SeqCst);
            assert_eq!(window::PrintWindow(dest.0, dc, PW_CLIENTONLY), TRUE);
            assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), Some(init_id));
            assert_eq!(gdi::GetPixel(dc, 10, 10), paint);
            assert_eq!(gdi::GetPixel(dc, 30, 30), 0);

            // Action 4: rejected unsupported flag inside WM_PAINT keeps identity unchanged.
            CB_ACTION.store(4, Ordering::SeqCst);
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert_eq!(window::PrintWindow(dest.0, dc, PW_CLIENTONLY), TRUE);
            assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), Some(init_id));
            assert_eq!(gdi::GetPixel(dc, 10, 10), paint);
            assert_eq!(gdi::GetPixel(dc, 30, 30), 0);

            // Action 1: WM_PAINT shifts destination to (20..40, 20..40) with a new identity.
            CB_ACTION.store(1, Ordering::SeqCst);
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert_eq!(window::PrintWindow(dest.0, dc, PW_CLIENTONLY), TRUE);
            let shifted_id =
                dwm132::desktop_thumb_identity(dest.0 as usize).expect("shifted id");
            assert_ne!(shifted_id, init_id);
            assert_eq!(gdi::GetPixel(dc, 10, 10), 0);
            assert_eq!(gdi::GetPixel(dc, 30, 30), paint);

            // Action 2: WM_PAINT removes thumbnail.
            CB_ACTION.store(2, Ordering::SeqCst);
            for i in 0..1600usize {
                bits.add(i).write_unaligned(0xFF00_0000);
            }
            assert_eq!(window::PrintWindow(dest.0, dc, PW_CLIENTONLY), TRUE);
            assert_eq!(dwm132::desktop_thumb_identity(dest.0 as usize), None);
            assert_eq!(gdi::GetPixel(dc, 30, 30), 0);

            // Action 3: re-attach, then destroy window inside WM_PAINT during PrintWindow.
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, &init_dst, &full_src, 255, 0),
                TRUE
            );
            let raw_dest = dest.0 as usize;
            CB_TARGET.store(raw_dest, Ordering::SeqCst);
            CB_ACTION.store(3, Ordering::SeqCst);
            assert_eq!(window::PrintWindow(dest.0, dc, PW_CLIENTONLY), FALSE);
            assert_eq!(dwm132::desktop_thumb_identity(raw_dest), None);
            assert_eq!(
                NtUserUpdateDefaultDesktopThumbnail(dest.0, &init_dst, &full_src, 255, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            CB_ACTION.store(0, Ordering::SeqCst);
            CB_TARGET.store(0, Ordering::SeqCst);
            gdi::SelectObject(dc, old);
            gdi::DeleteObject(dib);
            gdi::DeleteDC(dc);
        }
    }

    #[test]
    fn desktop298_concurrent_updates_composites_and_teardown_are_serialized() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dest = TestWindow::new(RECT::new(280, 280, 320, 320));
        let src = TestWindow::new(RECT::new(10, 10, 30, 30));
        let raw_dest = dest.0 as usize;

        unsafe {
            paint_solid(src.0, 20, 20, 0x00AA_5511u32);
            let dc = gdi::CreateCompatibleDC(0);
            let (dib, _) = make_dib32(40, 40, 0xFF00_0000);
            let old = gdi::SelectObject(dc, dib);

            let worker = std::thread::spawn(move || {
                let dst = RECT::new(0, 0, 20, 20);
                let src_rc = RECT::new(0, 0, 40, 40);
                let zero = RECT::new(0, 0, 0, 0);
                for i in 0..64u32 {
                    if i % 2 == 0 {
                        assert_eq!(
                            NtUserUpdateDefaultDesktopThumbnail(
                                raw_dest as HWND,
                                &dst,
                                &src_rc,
                                255,
                                0
                            ),
                            TRUE
                        );
                    } else {
                        assert_eq!(
                            NtUserUpdateDefaultDesktopThumbnail(
                                raw_dest as HWND,
                                &zero,
                                &zero,
                                0,
                                DWM_DESKTOP_THUMBNAIL_REMOVE
                            ),
                            TRUE
                        );
                    }
                }
            });

            for _ in 0..64 {
                assert!(dwmapi::compose_client(&dest.object(), dc));
            }
            worker.join().unwrap();

            // Serialize publication against DestroyWindow teardown via with_live_window:
            // once both threads finish, no stale entry may remain in DESKTOP_THUMBS.
            for _ in 0..16 {
                let victim = TestWindow::new(RECT::new(300, 300, 340, 340));
                let raw_victim = victim.0 as usize;
                let publisher = std::thread::spawn(move || {
                    let dst = RECT::new(0, 0, 20, 20);
                    let src_rc = RECT::new(0, 0, 40, 40);
                    for _ in 0..32 {
                        let _ = NtUserUpdateDefaultDesktopThumbnail(
                            raw_victim as HWND,
                            &dst,
                            &src_rc,
                            255,
                            0,
                        );
                    }
                });
                drop(victim);
                publisher.join().unwrap();
                assert_eq!(dwm132::desktop_thumb_identity(raw_victim), None);
            }

            gdi::SelectObject(dc, old);
            gdi::DeleteObject(dib);
            gdi::DeleteDC(dc);
        }
    }
}
