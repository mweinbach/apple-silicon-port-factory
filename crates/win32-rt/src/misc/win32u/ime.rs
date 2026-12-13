//! Input context syscalls use IMM32's handle table and owner-thread cleanup.
//! Adapted from Wine 12.0-rc2 dlls/win32u/imm.c, include/ntuser.h, and
//! native expectations in dlls/{win32u/tests/win32u,imm32/tests/imm32}.c.
//! Copyright 1998 Patrik Stridvall, 2002, 2003, 2007 CodeWeavers, Aric Stewart,
//! 2008 Michael Jung, 2021-2022 Jacek Caban for CodeWeavers.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use crate::misc::imm32;

pub unsafe extern "win64" fn NtUserCreateInputContext(client: usize) -> usize {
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
    // ImmLockIMC exposes the actual backing buffer, so keep it live while
    // locked. IMM32 also protects the thread default and foreign owners.
    imm32::destroy_input_context(handle, true)
}

pub unsafe extern "win64" fn NtUserQueryInputContext(handle: usize, attribute: u32) -> usize {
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
    if out.is_null() {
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
