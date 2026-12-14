//! Shell helper windows, class registration and messages. Adapted from
//! Wine 12.0-rc2 dlls/shlwapi/ordinal.c, Copyright 1997 Marcus Meissner,
//! 1998 Juergen Schmied, 2001–2003 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::misc::gdi32;
use crate::types::*;
use crate::user32::{class, cursor, defproc, message, misc, window, LPARAM, LRESULT, MSG, WPARAM};
use std::mem::MaybeUninit;
use std::ptr::{null, null_mut};

// The historic ordinal tests whether the second window is *outside*
// the first, despite its name. NULL is outside, even for two NULLs.
pub unsafe extern "win64" fn SHIsChildOrSelf(parent: HWND, child: HWND) -> BOOL {
    (parent.is_null()
        || child.is_null()
        || (parent != child && window::IsChild(parent, child) == 0)) as BOOL
}

// Follow the style transitions in dlls/shlwapi/tests/ordinal.c. An
// already-parented child returns the existing parent if no repair was needed.
pub(super) unsafe extern "win64" fn SHSetParentHwnd(hwnd: HWND, parent: HWND) -> HWND {
    use crate::user32::ws;
    if window::IsWindow(hwnd) == FALSE
        || (!parent.is_null()
            && parent != -3isize as HWND
            && (window::IsWindow(parent) == FALSE
                || hwnd == parent
                || window::IsChild(hwnd, parent) != FALSE))
    {
        return null_mut();
    }
    let old = window::GetParent(hwnd);
    if parent.is_null() && old.is_null() {
        return null_mut();
    }
    let desired = if parent.is_null() {
        ws::POPUP
    } else {
        ws::CHILD
    };
    let mask = ws::CHILD | ws::POPUP;
    let style = SHSetWindowBits(hwnd, window::GWL_STYLE, mask, desired) as u32;
    crate::misc::win32u::NtUserSetParent(hwnd, parent);
    if parent.is_null() || style & mask != ws::CHILD {
        null_mut()
    } else {
        old
    }
}

pub(super) unsafe extern "win64" fn SHLoadMenuPopup(instance: HINSTANCE, name: LPCWSTR) -> BOOL {
    if name.is_null() {
        return FALSE;
    }
    let menu = misc::LoadMenuW(instance, name);
    if menu == 0 {
        return FALSE;
    }
    // This entry returns a BOOL, with no ownership transfer. DestroyMenu
    // recursively releases any first submenu as well as the parent.
    misc::DestroyMenu(menu)
}

// The ReactOS implementation in dll/win32/shlwapi/ordinal.c documents the
// charset test and PropDlgFont ownership. Use Wine's HRESULT return type.
pub(super) unsafe extern "win64" fn SHSetDefaultDialogFont(hwnd: HWND, id: i32) -> HRESULT {
    use crate::user32::{dialog, wm};
    const LOGFONTW_SIZE: usize = 92;
    const LF_CHARSET: usize = 23;
    let child = dialog::GetDlgItem(hwnd, id);
    if child.is_null() {
        return E_INVALIDARG;
    }
    let old = message::SendMessageW(hwnd, wm::GETFONT, 0, 0) as usize;
    let mut icon = [0u8; LOGFONTW_SIZE];
    if misc::SystemParametersInfoW(0x1f, LOGFONTW_SIZE as u32, icon.as_mut_ptr(), 0) == FALSE {
        return E_FAIL;
    }
    if old != 0 {
        let mut lf = [0u8; LOGFONTW_SIZE];
        if gdi32::GetObjectW(old, LOGFONTW_SIZE as i32, lf.as_mut_ptr()) != LOGFONTW_SIZE as i32 {
            return E_FAIL;
        }
        if icon[LF_CHARSET] == lf[LF_CHARSET] {
            return S_OK;
        }
        icon[..4].copy_from_slice(&lf[..4]); // lfHeight
    }
    let key = c"PropDlgFont".as_ptr().cast();
    let mut font = window::GetPropA(hwnd, key);
    if font == 0 {
        font = gdi32::CreateFontIndirectW(icon.as_ptr());
        if font == 0 {
            return E_FAIL;
        }
        if window::SetPropA(hwnd, key, font) == FALSE {
            gdi32::DeleteObject(font);
            return E_FAIL;
        }
    }
    message::SendMessageW(child, wm::SETFONT, font, 0);
    S_OK
}

// Wine supplies a 149-pixel reference pane. Scale this baseline with the
// target's effective DPI. A missing window uses the unscaled fallback.
pub(super) unsafe extern "win64" fn ZoneComputePaneSize(hwnd: HWND) -> u32 {
    let dpi = if hwnd.is_null() {
        0
    } else {
        window::GetDpiForWindow(hwnd)
    };
    if dpi == 0 {
        149
    } else {
        ((149 * u64::from(dpi) + 48) / 96) as u32
    }
}

fn supports_help_flags(flags: u32) -> bool {
    if flags != 0 {
        log::warn!("SHWinHelpOnDemand: unsupported flags {flags:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        false
    } else {
        true
    }
}

pub(super) unsafe extern "win64" fn SHWinHelpOnDemandW(
    hwnd: HWND,
    file: LPCWSTR,
    command: u32,
    data: LPVOID,
    flags: u32,
) -> u32 {
    if !supports_help_flags(flags) {
        return 0;
    }
    misc::WinHelpW(hwnd, file, command, data as usize) as u32
}

pub(super) unsafe extern "win64" fn SHWinHelpOnDemandA(
    hwnd: HWND,
    file: LPCSTR,
    command: u32,
    data: LPVOID,
    flags: u32,
) -> u32 {
    if !supports_help_flags(flags) {
        return 0;
    }
    misc::WinHelpA(hwnd, file, command, data as usize) as u32
}

pub(super) unsafe extern "win64" fn SHFlushSFCacheWrap() -> BOOL {
    // SHELL32 queries directories afresh. The wrapper has a BOOL return
    // contract even though the underlying cache flush is a void function.
    crate::misc::shell32::SHFlushSFCache();
    TRUE
}

// The property owns a font. Claim it atomically before deleting the
// handle, so a concurrent property replacement keeps its own object.
pub(super) unsafe extern "win64" fn SHRemoveDefaultDialogFont(hwnd: HWND) -> HANDLE {
    let font = window::RemovePropA(hwnd, c"PropDlgFont".as_ptr().cast());
    if font != 0 {
        gdi32::DeleteObject(font);
    }
    font as HANDLE
}

const HWND_BROADCAST: HWND = 0xffffusize as HWND;
const SMTO_ABORTIFHUNG: u32 = 2;

// The Windows SDK (Shlwapi.h) uses LRESULT on Win64 for both APIs.
// Keep USER32's pointer-sized result even though Wine's source uses DWORD.
pub unsafe extern "win64" fn SHSendMessageBroadcastA(msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    message::SendMessageTimeoutA(
        HWND_BROADCAST,
        msg,
        wp,
        lp,
        SMTO_ABORTIFHUNG,
        2000,
        null_mut(),
    )
}

pub unsafe extern "win64" fn SHSendMessageBroadcastW(msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    message::SendMessageTimeoutW(
        HWND_BROADCAST,
        msg,
        wp,
        lp,
        SMTO_ABORTIFHUNG,
        2000,
        null_mut(),
    )
}

pub(super) unsafe extern "win64" fn SHSetWindowBits(
    hwnd: HWND,
    offset: i32,
    mask: u32,
    flags: u32,
) -> i32 {
    let old = window::GetWindowLongW(hwnd, offset);
    let new = ((old as u32 & !mask) | (flags & mask)) as i32;
    if old == new {
        old
    } else {
        window::SetWindowLongW(hwnd, offset, new)
    }
}

struct Propagate {
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    send: bool,
    wide: bool,
}

unsafe extern "win64" fn propagate_to_child(child: HWND, param: LPARAM) -> BOOL {
    // EnumChildWindows supplies our own naturally aligned stack record.
    let args = &*(param as *const Propagate);
    match (args.send, args.wide) {
        (true, true) => {
            message::SendMessageW(child, args.msg, args.wp, args.lp);
        }
        (true, false) => {
            message::SendMessageA(child, args.msg, args.wp, args.lp);
        }
        (false, true) => {
            message::PostMessageW(child, args.msg, args.wp, args.lp);
        }
        (false, false) => {
            message::PostMessageA(child, args.msg, args.wp, args.lp);
        }
    }
    TRUE
}

pub(super) unsafe extern "win64" fn SHPropagateMessage(
    parent: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    send: BOOL,
) {
    if !parent.is_null() {
        let args = Propagate {
            msg,
            wp,
            lp,
            send: send != FALSE,
            wide: window::IsWindowUnicode(parent) != FALSE,
        };
        let callback = propagate_to_child as *const () as usize;
        crate::register_native_va(callback as u64, callback);
        misc::EnumChildWindows(parent, callback, &args as *const Propagate as LPARAM);
    }
}

pub(super) unsafe extern "win64" fn SHDefWindowProc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if window::IsWindowUnicode(hwnd) != FALSE {
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    } else {
        defproc::DefWindowProcA(hwnd, msg, wp, lp)
    }
}

pub(in crate::misc) unsafe extern "win64" fn SHGetCurColorRes() -> u32 {
    let dc = window::GetDC(null_mut());
    if dc == 0 {
        return 0;
    }
    let depth = gdi32::GetDeviceCaps(dc, 12) * gdi32::GetDeviceCaps(dc, 14);
    window::ReleaseDC(null_mut(), dc);
    depth as u32
}

pub(super) unsafe extern "win64" fn SHFillRectClr(
    dc: usize,
    rect: *const gdi32::GdiRect,
    color: u32,
) -> u32 {
    const ETO_OPAQUE: u32 = 2;
    let old = gdi32::SetBkColor(dc, color);
    gdi32::ExtTextOutA(dc, 0, 0, ETO_OPAQUE, rect, null(), 0, null());
    gdi32::SetBkColor(dc, old);
    0
}

pub(super) unsafe extern "win64" fn SHSearchMapInt(
    keys: *const i32,
    values: *const i32,
    count: i32,
    key: i32,
) -> i32 {
    if keys.is_null() || values.is_null() {
        return -1;
    }
    for i in 0..count {
        if keys.add(i as usize).read_unaligned() == key {
            return values.add(i as usize).read_unaligned();
        }
    }
    -1
}

pub(in crate::misc) unsafe extern "win64" fn SHWaitForSendMessageThread(
    handle: HANDLE,
    timeout: u32,
) -> u32 {
    const QS_SENDMESSAGE: u32 = 0x40;
    SHWaitForThreadWithWakeMask(handle, timeout, QS_SENDMESSAGE)
}

pub(in crate::misc) unsafe extern "win64" fn SHWaitForThreadWithWakeMask(
    handle: HANDLE, timeout: u32, mask: u32,
) -> u32 {
    const WAIT_TIMEOUT: u32 = 258;
    let start = std::time::Instant::now();
    let mut remaining = timeout;
    loop {
        let result = message::MsgWaitForMultipleObjectsEx(1, &handle, remaining, mask, 0);
        if result != 1 {
            return result;
        }
        let mut message = MSG::default();
        message::PeekMessageW(&mut message, null_mut(), 0, 0, 0);
        if timeout != u32::MAX {
            let elapsed = start.elapsed().as_millis();
            if elapsed >= u128::from(timeout) {
                return WAIT_TIMEOUT;
            }
            remaining = timeout - elapsed as u32;
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn SHRegisterClassW(ptr: *const class::WNDCLASS) -> u32 {
    if ptr.is_null() {
        return 0;
    }
    let wc = ptr.read_unaligned();
    let mut found = MaybeUninit::uninit();
    if class::GetClassInfoW(
        wc.instance as HINSTANCE,
        wc.class_name as LPCWSTR,
        found.as_mut_ptr(),
    ) != 0
    {
        return 1;
    }
    class::RegisterClassW(&wc) as u32
}

pub(super) unsafe extern "win64" fn SHRegisterClassA(ptr: *const class::WNDCLASS) -> u32 {
    if ptr.is_null() {
        return 0;
    }
    let wc = ptr.read_unaligned();
    let mut found = MaybeUninit::uninit();
    if class::GetClassInfoA(
        wc.instance as HINSTANCE,
        wc.class_name as LPCSTR,
        found.as_mut_ptr(),
    ) != 0
    {
        return 1;
    }
    class::RegisterClassA(&wc) as u32
}

pub(super) unsafe extern "win64" fn SHUnregisterClassesA(
    inst: HINSTANCE,
    classes: *const LPCSTR,
    count: i32,
) {
    if classes.is_null() {
        return;
    }
    let mut found = MaybeUninit::uninit();
    for i in 0..count {
        let name = classes.add(i as usize).read_unaligned();
        if class::GetClassInfoA(inst, name, found.as_mut_ptr()) != 0 {
            class::UnregisterClassA(name, inst);
        }
    }
}

pub(super) unsafe extern "win64" fn SHUnregisterClassesW(
    inst: HINSTANCE,
    classes: *const LPCWSTR,
    count: i32,
) {
    if classes.is_null() {
        return;
    }
    let mut found = MaybeUninit::uninit();
    for i in 0..count {
        let name = classes.add(i as usize).read_unaligned();
        if class::GetClassInfoW(inst, name, found.as_mut_ptr()) != 0 {
            class::UnregisterClassW(name, inst);
        }
    }
}

unsafe fn create_worker(
    wide: bool,
    proc: usize,
    parent: HWND,
    ex: u32,
    style: u32,
    menu: usize,
    extra: isize,
) -> HWND {
    const CLASS_A: &[u8] = b"WorkerA\0";
    const CLASS_W: &[u16] = &[87, 111, 114, 107, 101, 114, 87, 0];
    let instance = crate::try_loader()
        .and_then(|l| l.get_module_handle(Some("shlwapi.dll")))
        .unwrap_or(0);
    // USER32 only dispatches typed proc handles or validated guest code.
    // Keeping the native address private also prevents it escaping through
    // GetWindowLongPtr(GWLP_WNDPROC) when the caller supplies no subclass.
    let default_proc = if wide {
        crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W
    } else {
        crate::user32::WNDPROC_HANDLE_DEF_WINDOW_A
    };
    let wc = class::WNDCLASS {
        style: 0,
        wndproc: default_proc,
        cls_extra: 0,
        wnd_extra: size_of::<isize>() as i32,
        instance,
        icon: 0,
        cursor: cursor::LoadCursorW(null_mut(), 32512usize as LPCWSTR),
        background: 16,
        menu_name: 0,
        class_name: if wide {
            CLASS_W.as_ptr() as usize
        } else {
            CLASS_A.as_ptr() as usize
        },
    };
    let hwnd = if wide {
        SHRegisterClassW(&wc);
        window::CreateWindowExW(
            ex,
            CLASS_W.as_ptr(),
            null(),
            style,
            0,
            0,
            0,
            0,
            parent,
            menu,
            instance as HINSTANCE,
            null_mut(),
        )
    } else {
        SHRegisterClassA(&wc);
        window::CreateWindowExA(
            ex,
            CLASS_A.as_ptr(),
            null(),
            style,
            0,
            0,
            0,
            0,
            parent,
            menu,
            instance as HINSTANCE,
            null_mut(),
        )
    };
    if !hwnd.is_null() {
        window::SetWindowLongPtrW(hwnd, 0, extra);
        if proc != 0 {
            if wide {
                window::SetWindowLongPtrW(hwnd, -4, proc as isize);
            } else {
                window::SetWindowLongPtrA(hwnd, -4, proc as isize);
            }
        }
    }
    hwnd
}

pub(super) unsafe extern "win64" fn SHCreateWorkerWindowA(
    proc: usize,
    parent: HWND,
    ex: u32,
    style: u32,
    menu: usize,
    extra: isize,
) -> HWND {
    create_worker(false, proc, parent, ex, style, menu, extra)
}

pub(in crate::misc) unsafe extern "win64" fn SHCreateWorkerWindowW(
    proc: usize,
    parent: HWND,
    ex: u32,
    style: u32,
    menu: usize,
    extra: isize,
) -> HWND {
    create_worker(true, proc, parent, ex, style, menu, extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reparent_and_dialog_font_follow_child_lifetime() {
        use crate::user32::{wm, ws};
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = SHCreateWorkerWindowW(0, -3isize as HWND, 0, 0, 0, 0);
            let class = crate::strings::to_wide_z("Button");
            let child = window::CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::CHILD,
                0,
                0,
                5,
                5,
                hwnd,
                42,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null() && !child.is_null());
            assert!(SHSetParentHwnd(null_mut(), hwnd).is_null());
            assert_eq!(SHSetParentHwnd(child, hwnd), hwnd);
            assert!(SHSetParentHwnd(child, null_mut()).is_null());
            assert_eq!(
                window::GetWindowLongW(child, window::GWL_STYLE) as u32 & (ws::CHILD | ws::POPUP),
                ws::POPUP
            );
            assert!(window::GetParent(child).is_null());
            assert!(SHSetParentHwnd(child, hwnd).is_null());
            assert_eq!(window::GetParent(child), hwnd);
            assert_eq!(SHSetDefaultDialogFont(hwnd, 41), E_INVALIDARG);
            assert_eq!(SHSetDefaultDialogFont(hwnd, 42), S_OK);
            let font = message::SendMessageW(child, wm::GETFONT, 0, 0) as usize;
            assert_ne!(font, 0);
            assert_eq!(SHSetDefaultDialogFont(hwnd, 42), S_OK);
            assert_eq!(window::GetPropA(hwnd, c"PropDlgFont".as_ptr().cast()), font);
            message::SendMessageW(child, wm::SETFONT, 0, 0);
            assert_eq!(SHRemoveDefaultDialogFont(hwnd), font as HANDLE);
            assert_eq!(gdi32::GetObjectType(font), 0);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
        }
    }

    #[test]
    fn menu_help_and_zone_boundaries() {
        unsafe {
            assert_eq!(SHLoadMenuPopup(null_mut(), null()), FALSE);
            assert_eq!(SHWinHelpOnDemandA(null_mut(), null(), 2, null_mut(), 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(ZoneComputePaneSize(null_mut()), 149);
            assert_eq!(SHFlushSFCacheWrap(), TRUE);
            assert_eq!(
                crate::lookup_ordinal("shlwapi.dll", 149),
                Some(misc::WinHelpW as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("shlwapi.dll", 333),
                Some(crate::misc::shell32::SHBrowseForFolderW as *const ())
            );
        }
    }

    #[test]
    fn broadcast_ordinals_preserve_the_sdk_result_width() {
        let apis: [unsafe extern "win64" fn(u32, WPARAM, LPARAM) -> LRESULT; 2] =
            [SHSendMessageBroadcastA, SHSendMessageBroadcastW];
        for (ordinal, proc) in [432, 433].into_iter().zip(apis) {
            assert_eq!(
                crate::lookup_ordinal("shlwapi.dll", ordinal),
                Some(proc as *const ())
            );
        }
    }

    #[test]
    fn unaligned_search_uses_first_key_and_ignores_negative_lengths() {
        unsafe {
            let mut keys = [0u8; 13];
            let mut values = [0u8; 13];
            let k = keys.as_mut_ptr().add(1).cast::<i32>();
            let v = values.as_mut_ptr().add(1).cast::<i32>();
            k.cast::<[i32; 3]>().write_unaligned([2, -4, 2]);
            v.cast::<[i32; 3]>().write_unaligned([71, 55, 77]);
            assert_eq!(SHSearchMapInt(k, v, 3, 2), 71);
            assert_eq!(SHSearchMapInt(k, v, 3, -4), 55);
            assert_eq!(SHSearchMapInt(k, v, 3, 5), -1);
            assert_eq!(SHSearchMapInt(k, v, -1, 2), -1);
            assert_eq!(SHSearchMapInt(null(), v, 3, 2), -1);
        }
    }

    #[test]
    fn wait_checks_an_event_and_preserves_the_wait_result() {
        use crate::kernel32::threads;
        unsafe {
            let handle = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!handle.is_null());
            assert_eq!(SHWaitForSendMessageThread(handle, 0), 258);
            assert_ne!(threads::SetEvent(handle), FALSE);
            assert_eq!(SHWaitForSendMessageThread(handle, 100), 0);
            assert_ne!(threads::CloseHandle(handle), FALSE);
            assert_eq!(SHWaitForSendMessageThread(null_mut(), 0), u32::MAX);
        }
    }

    #[test]
    fn dialog_font_property_releases_only_the_associated_object() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let target: unsafe extern "win64" fn(HWND) -> HANDLE = SHRemoveDefaultDialogFont;
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 221),
            Some(target as *const ())
        );
        assert_eq!(crate::lookup("shlwapi.dll", "#221"), None);
        assert_eq!(
            crate::lookup("shlwapi.dll", "SHRemoveDefaultDialogFont"),
            None
        );
        unsafe {
            let hwnd = SHCreateWorkerWindowW(0, -3isize as HWND, 0, 0, 0, 0);
            assert!(!hwnd.is_null());
            assert!(target(hwnd).is_null());
            let font = gdi32::CreateFontW(-14, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, null());
            assert_ne!(font, 0);
            let key = c"PropDlgFont".as_ptr().cast();
            let other = c"OtherProp".as_ptr().cast();
            assert_ne!(window::SetPropA(hwnd, key, font), FALSE);
            assert_ne!(window::SetPropA(hwnd, other, 0x1234), FALSE);
            assert_eq!(gdi32::GetObjectType(font), 6);
            assert_eq!(target(hwnd), font as HANDLE);
            assert_eq!(gdi32::GetObjectType(font), 0);
            assert_eq!(window::GetPropA(hwnd, key), 0);
            assert!(target(hwnd).is_null());
            assert_eq!(window::RemovePropA(hwnd, other), 0x1234);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
        }
    }

    #[test]
    fn worker_window_keeps_pointer_width_and_reuses_its_class() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let parent = -3isize as HWND; // HWND_MESSAGE
            let big = 0x7123_4567_89ab_cdef;
            for create in [SHCreateWorkerWindowW, SHCreateWorkerWindowA] {
                let hwnd = create(0, parent, 0, 0, 0, big);
                assert!(!hwnd.is_null());
                assert_eq!(window::GetWindowLongPtrW(hwnd, 0), big);
                assert_eq!(SHIsChildOrSelf(hwnd, hwnd), FALSE);
                assert_eq!(SHIsChildOrSelf(null_mut(), hwnd), TRUE);
                assert_eq!(SHSetWindowBits(hwnd, 0, 0xf, 5) as u32, 0x89ab_cdef);
                assert_eq!(window::GetWindowLongPtrW(hwnd, 0), big - 10);
                assert_ne!(window::DestroyWindow(hwnd), FALSE);
            }
        }
    }
}
