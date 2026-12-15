//! Input context syscalls use IMM32's handle table and owner-thread cleanup.
//! Adapted from Wine 12.0-rc2 dlls/win32u/imm.c, include/ntuser.h, and
//! native expectations in dlls/{win32u/tests/win32u,imm32/tests/imm32}.c.
//! Copyright 1998 Patrik Stridvall, 2002, 2003, 2007 CodeWeavers, Aric Stewart,
//! 2008 Michael Jung, 2021-2022 Jacek Caban for CodeWeavers.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use crate::misc::imm32;

// Win32k signature from ReactOS win32ss/user/ntuser/ime.c. Reuse the
// same guest bindings as ImmGetHotKey and input dispatch.
pub unsafe extern "win64" fn NtUserSetImeHotKey(
    id: u32,
    modifiers: u32,
    key: u32,
    layout: usize,
    action: u32,
) -> BOOL {
    imm32::set_ime_hot_key(id, modifiers, key, layout, action)
}

pub unsafe extern "win64" fn NtUserCreateInputContext(client: usize) -> usize {
    if !imm463::require_imm() {
        return 0;
    }
    if client == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let last = crate::teb::last_error();
    let handle = imm32::create_input_context(client);
    // The movable memory blocks used internally can clear LastError.
    crate::teb::set_last_error(if handle == 0 {
        err::ERROR_NOT_ENOUGH_MEMORY
    } else {
        last
    });
    handle
}

pub unsafe extern "win64" fn NtUserDestroyInputContext(handle: usize) -> BOOL {
    if !imm463::require_imm() {
        return FALSE;
    }
    // ImmLockIMC exposes the actual backing buffer, so keep it live while
    // locked. IMM32 also protects the thread default and foreign owners.
    imm32::destroy_input_context(handle, true)
}

pub unsafe extern "win64" fn NtUserUpdateInputContext(
    handle: usize,
    attribute: u32,
    value: usize,
) -> BOOL {
    if !imm463::require_imm() {
        return FALSE;
    }
    // Wine's private update selector zero writes a client cookie. Query's
    // native selector zero remains the owning PID, never a guest address.
    if attribute != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match imm32::replace_context_client(handle, value) {
        Ok(_) => TRUE,
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

/// Like Wine's winemac.drv/ime.c, discard marked text on close. Do not
/// change the context's open flag here, as this is a driver notification.
pub unsafe extern "win64" fn NtUserNotifyIMEStatus(hwnd: HWND, status: u32) {
    if window::get(hwnd as usize).is_none_or(|w| w.tid != crate::teb::thread_id())
        || !imm463::require_imm() || status != 0
    {
        return;
    }
    let saved = crate::teb::last_error();
    let context = imm32::window_input_context(hwnd);
    if context != 0 {
        imm32::ImmNotifyIME(
            context, 0x15, /* NI_COMPOSITIONSTR */
            4,    /* CPS_CANCEL */
            0,
        );
    }
    crate::teb::set_last_error(saved);
}

pub unsafe extern "win64" fn NtUserQueryInputContext(handle: usize, attribute: u32) -> usize {
    if !imm463::require_imm() {
        return 0;
    }
    let Some(owner) = imm32::context_owner(handle) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    // test_NtUserCreateInputContext observes process/thread IDs on Windows.
    // Wine uses a private client pointer for selector zero instead. Avoid
    // disclosing that value under an incompatible native selector.
    match attribute {
        0 => std::process::id() as usize,
        1 => owner as usize,
        2 => 0,
        3 => {
            log::debug!("NtUserQueryInputContext: selector 3 is unsupported on Windows");
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            0
        }
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

pub unsafe extern "win64" fn NtUserAssociateInputContext(
    hwnd: HWND,
    handle: usize,
    flags: u32,
) -> u32 {
    const AICR_OK: u32 = 0;
    const AICR_FOCUS_CHANGED: u32 = 1;
    const AICR_FAILED: u32 = 2;
    let Some((old, new)) = imm32::associate_context(hwnd, handle, flags) else {
        return AICR_FAILED;
    };
    if old != new && input::GetFocus() == hwnd {
        AICR_FOCUS_CHANGED
    } else {
        AICR_OK
    }
}

pub unsafe extern "win64" fn NtUserBuildHimcList(
    thread: u32,
    count: u32,
    out: *mut usize,
    size: *mut u32,
) -> NTSTATUS {
    const STATUS_UNSUCCESSFUL: NTSTATUS = 0xc000_0001u32 as i32;
    const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as i32;
    if !imm463::require_imm() || out.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    if !gdi32::guest_buffer(size, 1, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let current = crate::teb::thread_id();
    let tid = if thread == 0 { current } else { thread };
    if tid == current || tid == u32::MAX {
        imm32::initialize_window_context();
    }
    let contexts = imm32::context_handles(tid);
    if contexts.is_empty()
        && tid != current
        && tid != u32::MAX
        && crate::thread::find_by_tid(tid).is_none()
        && message::queue_of(tid).is_none()
    {
        return STATUS_INVALID_PARAMETER;
    }
    // Unlike NtUserBuildHwndList this returns a prefix and no sentinel.
    let n = contexts.len().min(count as usize);
    if !gdi32::guest_buffer(out, n, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    for (i, &h) in contexts[..n].iter().enumerate() {
        out.add(i).write_unaligned(h);
    }
    size.write_unaligned(n as u32);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ime_hotkey_actions_share_imm_state_and_validate_outputs() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let id = 0x108;
            let mut modifiers = !0;
            let mut key = !0;
            let mut layout = !0;
            assert_eq!(NtUserSetImeHotKey(id, 5, 0x70, 0x04090409, 2), TRUE);
            assert_eq!(
                NtUserGetImeHotKey(id, &mut modifiers, std::ptr::null_mut(), &mut layout),
                FALSE
            );
            assert_eq!((modifiers, layout), (!0, !0));
            assert_eq!(
                NtUserGetImeHotKey(id, &mut modifiers, &mut key, &mut layout),
                TRUE
            );
            assert_eq!((modifiers, key, layout), (5, 0x70, 0x04090409));
            assert_eq!(NtUserSetImeHotKey(id, 0, 0, 0, 1), TRUE);
            assert_eq!(
                NtUserGetImeHotKey(id, &mut modifiers, &mut key, &mut layout),
                FALSE
            );
        }
    }

    #[test]
    fn input_client_cookie_tracks_owner_and_context_lifetime() {
        unsafe {
            let context = NtUserCreateInputContext(0xdead_beef);
            assert_ne!(context, 0);
            crate::teb::set_last_error(0x1bad_b002);
            assert_eq!(NtUserUpdateInputContext(context, 0, usize::MAX), TRUE);
            assert_eq!(crate::teb::last_error(), 0x1bad_b002);
            assert_eq!(
                NtUserQueryInputContext(context, 0),
                std::process::id() as usize
            );
            assert_eq!(NtUserUpdateInputContext(context, 1, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            std::thread::spawn(move || {
                assert_eq!(NtUserUpdateInputContext(context, 0, 42), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            })
            .join()
            .unwrap();
            assert_eq!(imm32::replace_context_client(context, 0), Ok(usize::MAX));
            assert_eq!(NtUserDestroyInputContext(context), TRUE);
            assert_eq!(NtUserUpdateInputContext(context, 0, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            crate::teb::set_last_error(0x1bad_b002);
            NtUserNotifyIMEStatus(std::ptr::null_mut(), 0);
            assert_eq!(crate::teb::last_error(), 0x1bad_b002);
        }
    }
}
