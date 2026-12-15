//! Private ordinal-only USER32 desktop redirection and magnification input
//! transform wrappers (`user32::desktop400`), replacing verified Wine 12
//! `-noname` stub slots by forwarding to `win32u::target86` and `win32u::mag68`:
//! - `#1550` (`0x8d680`) `DwmGetRedirSurfaceUpdateId(hwnd: HWND, out_update_id: *mut u64, out_revision: *mut u64) -> BOOL`:
//!   queries `win32u!NtUserHwndQueryRedirectionInfo(hwnd, 1, &local_16, &size)`
//!   (`size = 0x10`) and, on non-zero `BOOL` when both output pointers are
//!   non-null, performs checked unaligned writes of `update_id` (`[0..8]`) and
//!   `revision` (`[8..16]`).
//! - `#1551` (`0x8d710`) `DwmSetRedirSurfacePresentFlags(hwnd: HWND, flags: u32) -> BOOL`:
//!   spills by-value `flags` (`u32`) onto the stack and calls
//!   `win32u!NtUserHwndSetRedirectionInfo(hwnd, 2, &flags, 4)`.
//! - `#1552` (`0x8d630`) `DwmGetRedirSurfacePresentFlags(hwnd: HWND, out_flags: *mut u32) -> BOOL`:
//!   queries `win32u!NtUserHwndQueryRedirectionInfo(hwnd, 2, &local_4, &size)`
//!   (`size = 4`) and, on non-zero `BOOL` when `out_flags` is non-null, performs
//!   a checked unaligned 4-byte write.
//! - `#2001` (`0x663e0`) `SetMagnificationInputTransform(transform: *const u8) -> BOOL`:
//!   validates non-null `transform` and leading `cbSize == 0x28` (40 bytes;
//!   rejects null or wrong `cbSize` with `ERROR_INVALID_PARAMETER = 0x57`),
//!   copies the 36-byte payload (`src: RECT`, `dst: RECT`, `op: u32`) at
//!   offsets `+0x04..+0x28`, and calls
//!   `win32u!NtUserMagSetContextInformation(NULL, 4, &local_36, 0x24)`.
//! - `#2002` (`0x62880`) `GetMagnificationInputTransform(transform: *mut u8) -> BOOL`:
//!   validates non-null `transform` and leading `cbSize == 0x28` (40 bytes;
//!   rejects null or wrong `cbSize` with `ERROR_INVALID_PARAMETER = 0x57`),
//!   calls `win32u!NtUserMagGetContextInformation(NULL, 4, &local_36, &size)`
//!   (`size = 0x24`), and on non-zero `BOOL` writes the 36-byte payload back to
//!   offsets `+0x04..+0x28` while preserving `cbSize` at `+0x00..+0x04`.
//!
//! # Primary factual ABI & status evidence (static retail PE analysis)
//! Verified against Microsoft retail Windows 11 `10.0.26100.712` x64
//! `user32.dll` (ImageBase `0x180000000`, `.pdata` bounds and IAT thunks),
//! cross-checked against `db/wine12_exports.tsv`:
//! - `#1550` (`.pdata` `0x8d680..0x8d701`): calls
//!   `__imp_NtUserHwndQueryRedirectionInfo` (`0x1800a7d00`), tests `eax != 0`,
//!   writes both `u64` outputs only when both `rdx` and `r8` are non-null, and
//!   returns `BOOL` in `eax`.
//! - `#1551` (`.pdata` `0x8d710..0x8d739`): spills `edx` to `[rsp+0x10]`, calls
//!   `__imp_NtUserHwndSetRedirectionInfo` (`0x1800a7d08`) with class `2` and
//!   size `4`, and returns `BOOL` in `eax`.
//! - `#1552` (`.pdata` `0x8d630..0x8d675`): calls
//!   `__imp_NtUserHwndQueryRedirectionInfo` (`0x1800a7d00`) with class `2` and
//!   size `4`, tests `eax != 0`, writes `u32` only when `rdx != NULL`, and
//!   returns `BOOL` in `eax`.
//! - `#2001` (`.pdata` `0x663e0..0x66472`): rejects `rcx == NULL` or
//!   `*(u32*)rcx != 0x28` via `ntdll!RtlSetLastWin32Error(0x57)` returning
//!   `FALSE`, otherwise calls `__imp_NtUserMagSetContextInformation`
//!   (`0x1800a8770`) with `(NULL, 4, &local_36, 0x24)` and returns `BOOL`.
//! - `#2002` (`.pdata` `0x62880..0x62923`): rejects `rcx == NULL` or
//!   `*(u32*)rcx != 0x28` via `ntdll!RtlSetLastWin32Error(0x57)` returning
//!   `FALSE`, otherwise calls `__imp_NtUserMagGetContextInformation`
//!   (`0x1800a8d50`) with `(NULL, 4, &local_36, &size36)`, copies 36 bytes into
//!   `[rcx+0x04..rcx+0x28]` on `eax != 0`, and returns `BOOL`.
//! - All five ordinals return Win32 `BOOL` (`TRUE`/`FALSE`), not `NTSTATUS`;
//!   underlying `win32u` failures populate `TEB.LastStatusValue` (`NTSTATUS`)
//!   and `TEB.LastErrorValue` (Win32 error), while wrapper-level null / wrong
//!   `cbSize` checks set `ERROR_INVALID_PARAMETER` (`0x57`) without clobbering
//!   `TEB.LastStatusValue`.
//!
//! All five entry points are declared `pub(super)` so `win32-rt/build.rs` keeps
//! them out of USER32's PE export name table; parent wires them strictly by
//! ordinal (`#1550`, `#1551`, `#1552`, `#2001`, `#2002`) in
//! `user32::EXTRA_EXPORTS` and `user32::ORDINALS`.

use super::{e, set_error};
use crate::kernel32::memory;
use crate::misc::win32u;
use crate::types::{BOOL, FALSE, HWND};
use std::ffi::c_void;
use std::ptr::null_mut;

const REDIR_CLASS_UPDATE_ID: u32 = 1;
const REDIR_CLASS_PRESENT_FLAGS: u32 = 2;
const REDIR_CLASS1_SIZE: usize = 16;
const REDIR_CLASS2_SIZE: usize = 4;

const MAG_INFO_INPUT_TRANSFORM: u32 = 4;
const MAG_INPUT_TRANSFORM_WRAPPER_SIZE: usize = 40;
const MAG_INPUT_TRANSFORM_PAYLOAD_SIZE: usize = 36;

unsafe fn range_accessible(base: usize, offset: usize, len: usize, write: bool) -> bool {
    if base <= u16::MAX as usize {
        return false;
    }
    let Some(total) = offset.checked_add(len) else {
        return false;
    };
    let Some(addr) = base.checked_add(offset) else {
        return false;
    };
    let Some(end) = addr.checked_add(len) else {
        return false;
    };
    if end > isize::MAX as usize {
        return false;
    }
    if crate::heap::size(base as *mut c_void).is_some_and(|limit| total > limit) {
        return false;
    }
    memory::guest_io_accessible(addr, len, write)
}

unsafe fn read_guest_bytes(base: *const u8, offset: usize, dst: &mut [u8]) -> bool {
    let base_addr = base as usize;
    if !range_accessible(base_addr, offset, dst.len(), false) {
        return false;
    }
    memory::read_guest_io_bytes((base_addr + offset) as *const u8, dst).is_ok()
}

unsafe fn write_guest_bytes(base: *mut u8, offset: usize, src: &[u8]) -> bool {
    let base_addr = base as usize;
    if !range_accessible(base_addr, offset, src.len(), true) {
        return false;
    }
    memory::write_guest_io_bytes((base_addr + offset) as *mut u8, src).is_ok()
}

/// Ordinal `#1550` (`DwmGetRedirSurfaceUpdateId`, `-noname`):
/// queries `NtUserHwndQueryRedirectionInfo` class `1` (16 bytes) and writes
/// `(update_id, revision)` when both output pointers are non-null.
pub(super) unsafe extern "win64" fn dwm_get_redir_surface_update_id(
    hwnd: HWND,
    out_update_id: *mut u64,
    out_revision: *mut u64,
) -> BOOL {
    let mut buf = [0u8; REDIR_CLASS1_SIZE];
    let mut size = REDIR_CLASS1_SIZE as u32;
    let ok = win32u::NtUserHwndQueryRedirectionInfo(
        hwnd,
        REDIR_CLASS_UPDATE_ID,
        buf.as_mut_ptr(),
        &mut size,
    );
    if ok != FALSE && !out_update_id.is_null() && !out_revision.is_null() {
        if !range_accessible(out_update_id as usize, 0, 8, true)
            || !range_accessible(out_revision as usize, 0, 8, true)
            || !write_guest_bytes(out_update_id.cast(), 0, &buf[0..8])
            || !write_guest_bytes(out_revision.cast(), 0, &buf[8..16])
        {
            set_error(e::NOACCESS);
            return FALSE;
        }
    }
    ok
}

/// Ordinal `#1551` (`DwmSetRedirSurfacePresentFlags`, `-noname`):
/// spills by-value `flags` and forwards to `NtUserHwndSetRedirectionInfo`
/// class `2` (4 bytes).
pub(super) unsafe extern "win64" fn dwm_set_redir_surface_present_flags(
    hwnd: HWND,
    flags: u32,
) -> BOOL {
    let raw = flags.to_le_bytes();
    win32u::NtUserHwndSetRedirectionInfo(
        hwnd,
        REDIR_CLASS_PRESENT_FLAGS,
        raw.as_ptr(),
        REDIR_CLASS2_SIZE as u32,
    )
}

/// Ordinal `#1552` (`DwmGetRedirSurfacePresentFlags`, `-noname`):
/// queries `NtUserHwndQueryRedirectionInfo` class `2` (4 bytes) and writes
/// `flags` when `out_flags` is non-null.
pub(super) unsafe extern "win64" fn dwm_get_redir_surface_present_flags(
    hwnd: HWND,
    out_flags: *mut u32,
) -> BOOL {
    let mut buf = [0u8; REDIR_CLASS2_SIZE];
    let mut size = REDIR_CLASS2_SIZE as u32;
    let ok = win32u::NtUserHwndQueryRedirectionInfo(
        hwnd,
        REDIR_CLASS_PRESENT_FLAGS,
        buf.as_mut_ptr(),
        &mut size,
    );
    if ok != FALSE && !out_flags.is_null() && !write_guest_bytes(out_flags.cast(), 0, &buf) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    ok
}

/// Ordinal `#2001` (`SetMagnificationInputTransform`, `-noname`):
/// validates the 40-byte `{ cbSize = 40, src: RECT, dst: RECT, op: u32 }`
/// wrapper and forwards the 36-byte payload to
/// `NtUserMagSetContextInformation(NULL, 4, &payload, 36)`.
pub(super) unsafe extern "win64" fn set_magnification_input_transform(
    transform: *const u8,
) -> BOOL {
    if transform.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut cb_raw = [0u8; 4];
    if !read_guest_bytes(transform, 0, &mut cb_raw) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if u32::from_le_bytes(cb_raw) != MAG_INPUT_TRANSFORM_WRAPPER_SIZE as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut payload = [0u8; MAG_INPUT_TRANSFORM_PAYLOAD_SIZE];
    if !read_guest_bytes(transform, 4, &mut payload) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    win32u::NtUserMagSetContextInformation(
        null_mut(),
        MAG_INFO_INPUT_TRANSFORM,
        payload.as_ptr(),
        MAG_INPUT_TRANSFORM_PAYLOAD_SIZE as u32,
    )
}

/// Ordinal `#2002` (`GetMagnificationInputTransform`, `-noname`):
/// validates the 40-byte `{ cbSize = 40, ... }` wrapper, queries
/// `NtUserMagGetContextInformation(NULL, 4, &payload, &size)`, and writes the
/// 36-byte payload back to offsets `+4..+40` while preserving `cbSize`.
pub(super) unsafe extern "win64" fn get_magnification_input_transform(
    transform: *mut u8,
) -> BOOL {
    if transform.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut cb_raw = [0u8; 4];
    if !read_guest_bytes(transform.cast_const(), 0, &mut cb_raw) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if u32::from_le_bytes(cb_raw) != MAG_INPUT_TRANSFORM_WRAPPER_SIZE as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut payload = [0u8; MAG_INPUT_TRANSFORM_PAYLOAD_SIZE];
    let mut size = MAG_INPUT_TRANSFORM_PAYLOAD_SIZE as u32;
    let ok = win32u::NtUserMagGetContextInformation(
        null_mut(),
        MAG_INFO_INPUT_TRANSFORM,
        payload.as_mut_ptr(),
        &mut size,
    );
    if ok != FALSE && !write_guest_bytes(transform, 4, &payload) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::ntdll::{RtlGetLastNtStatus, STATUS_INVALID_PARAMETER, STATUS_UNSUCCESSFUL};
    use crate::teb;
    use crate::types::{err, LPCWSTR, NTSTATUS, TRUE};
    use crate::user32::{
        class, cursor, window, ws, RECT, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::null;

    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const PAGE_STRIDE: usize = 0x4000;

    const STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED: NTSTATUS = 0xC01E_000Bu32 as i32;
    const STATUS_DEVICE_NOT_READY: NTSTATUS = 0xC000_00A3u32 as i32;
    const ERROR_NOT_READY: u32 = 21;
    const ERROR_MR_MID_NOT_FOUND: u32 = 317;

    const MAG_CONTROL_INITIALIZE: u32 = 0;
    const MAG_CONTROL_UNINITIALIZE: u32 = 1;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class(name: &str) -> Vec<u16> {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        cls
    }

    unsafe fn create_win(
        cls: &[u16],
        ex_style: u32,
        style: u32,
        width: i32,
        height: i32,
        parent: HWND,
    ) -> HWND {
        window::CreateWindowExW(
            ex_style,
            cls.as_ptr(),
            null(),
            style,
            0,
            0,
            width,
            height,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    fn encode_rect(r: RECT) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&r.left.to_le_bytes());
        out[4..8].copy_from_slice(&r.top.to_le_bytes());
        out[8..12].copy_from_slice(&r.right.to_le_bytes());
        out[12..16].copy_from_slice(&r.bottom.to_le_bytes());
        out
    }

    fn decode_rect(raw: &[u8]) -> RECT {
        RECT::new(
            i32::from_le_bytes(raw[0..4].try_into().unwrap()),
            i32::from_le_bytes(raw[4..8].try_into().unwrap()),
            i32::from_le_bytes(raw[8..12].try_into().unwrap()),
            i32::from_le_bytes(raw[12..16].try_into().unwrap()),
        )
    }

    fn build_mag_wrapper(cb_size: u32, src: RECT, dst: RECT, op: u32) -> [u8; 40] {
        let mut buf = [0u8; 40];
        buf[0..4].copy_from_slice(&cb_size.to_le_bytes());
        buf[4..20].copy_from_slice(&encode_rect(src));
        buf[20..36].copy_from_slice(&encode_rect(dst));
        buf[36..40].copy_from_slice(&op.to_le_bytes());
        buf
    }

    #[test]
    fn redirection_ordinals_1550_1551_1552_live_state_statuses_and_bounds() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("desktop400_redir_cls");
            let w_top = create_win(&cls, 0, ws::POPUP, 120, 80, null_mut());
            let w_child = create_win(&cls, 0, ws::CHILD, 60, 40, w_top);
            let w_layered_child = create_win(&cls, WS_EX_LAYERED, ws::CHILD, 40, 30, w_top);
            let w_zero = create_win(&cls, 0, ws::POPUP, 0, 0, null_mut());
            let w_noredir =
                create_win(&cls, WS_EX_NOREDIRECTIONBITMAP, ws::POPUP, 100, 80, null_mut());
            let w_msg = create_win(&cls, 0, 0, 32, 32, window::HWND_MESSAGE as HWND);
            assert!(!w_top.is_null() && !w_child.is_null() && !w_layered_child.is_null());
            assert!(!w_zero.is_null() && !w_noredir.is_null() && !w_msg.is_null());

            // 1. Positive live state: #1550 returns BOOL TRUE with real update_id & revision.
            let mut uid0 = 0u64;
            let mut rev0 = 0u64;
            assert_eq!(dwm_get_redir_surface_update_id(w_top, &mut uid0, &mut rev0), TRUE);
            assert_ne!(uid0, 0);
            assert_eq!(uid0 & (1u64 << 63), 0);
            assert_ne!(rev0, 0);

            // #1551 sets present_flags on non-layered child -> visible on ancestor w_top via #1552,
            // while layered child keeps independent redirection state.
            assert_eq!(dwm_set_redir_surface_present_flags(w_child, 0x0000_0007), TRUE);

            let mut flags_top = 0u32;
            assert_eq!(dwm_get_redir_surface_present_flags(w_top, &mut flags_top), TRUE);
            assert_eq!(flags_top, 0x0000_0007);

            let mut flags_layered = 0xDEAD_BEEFu32;
            assert_eq!(
                dwm_get_redir_surface_present_flags(w_layered_child, &mut flags_layered),
                TRUE
            );
            assert_eq!(flags_layered, 0);

            // Bit 1 of present_flags sets bit 63 on class 1 update_id; resize advances both counters.
            let mut uid1 = 0u64;
            let mut rev1 = 0u64;
            assert_eq!(dwm_get_redir_surface_update_id(w_top, &mut uid1, &mut rev1), TRUE);
            assert_eq!(uid1, uid0 | (1u64 << 63));
            assert_eq!(rev1, rev0);

            assert_eq!(
                window::SetWindowPos(w_top, null_mut(), 0, 0, 180, 110, SWP_NOMOVE | SWP_NOZORDER),
                TRUE
            );
            let mut uid2 = 0u64;
            let mut rev2 = 0u64;
            assert_eq!(dwm_get_redir_surface_update_id(w_top, &mut uid2, &mut rev2), TRUE);
            assert_ne!(uid2 & (1u64 << 63), 0);
            assert!((uid2 & !(1u64 << 63)) > uid0);
            assert!(rev2 > rev1);

            // 2. Unrealized 0x0 window: #1551 stores flags, #1550 fails with 0xC01E000B,
            // #1552 succeeds with NO_SURFACE (1); realizing via SetWindowPos reveals stored flags.
            assert_eq!(dwm_set_redir_surface_present_flags(w_zero, 0x15), TRUE);
            let mut sentinel_u = 0x1111_2222_3333_4444u64;
            let mut sentinel_r = 0x5555_6666_7777_8888u64;
            assert_eq!(
                dwm_get_redir_surface_update_id(w_zero, &mut sentinel_u, &mut sentinel_r),
                FALSE
            );
            assert_eq!(RtlGetLastNtStatus(), STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);
            assert_eq!(sentinel_u, 0x1111_2222_3333_4444);
            assert_eq!(sentinel_r, 0x5555_6666_7777_8888);

            let mut zero_flags = 0u32;
            assert_eq!(dwm_get_redir_surface_present_flags(w_zero, &mut zero_flags), TRUE);
            assert_eq!(zero_flags, 1);

            assert_eq!(
                window::SetWindowPos(w_zero, null_mut(), 0, 0, 64, 48, SWP_NOMOVE | SWP_NOZORDER),
                TRUE
            );
            assert_eq!(dwm_get_redir_surface_present_flags(w_zero, &mut zero_flags), TRUE);
            assert_eq!(zero_flags, 0x15);
            assert_eq!(
                dwm_get_redir_surface_update_id(w_zero, &mut sentinel_u, &mut sentinel_r),
                TRUE
            );
            assert_ne!(sentinel_u, 0);
            assert_ne!(sentinel_r, 0);

            // 3. Eligibility & NTSTATUS vs BOOL contract on invalid/message-only/noredir handles.
            set_error(0);
            assert_eq!(dwm_get_redir_surface_present_flags(null_mut(), &mut zero_flags), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            set_error(0);
            assert_eq!(dwm_get_redir_surface_update_id(null_mut(), &mut uid0, &mut rev0), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(dwm_set_redir_surface_present_flags(null_mut(), 1), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(dwm_get_redir_surface_present_flags(w_msg, &mut zero_flags), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
            assert_eq!(dwm_set_redir_surface_present_flags(w_msg, 1), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);

            assert_eq!(dwm_get_redir_surface_present_flags(w_noredir, &mut zero_flags), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);
            assert_eq!(teb::last_error(), ERROR_MR_MID_NOT_FOUND);

            assert_eq!(dwm_get_redir_surface_update_id(w_noredir, &mut uid0, &mut rev0), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);

            assert_eq!(dwm_set_redir_surface_present_flags(w_noredir, 1), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 4. Retail NULL-output skip semantics + unaligned & guarded guest writes.
            assert_eq!(dwm_get_redir_surface_present_flags(w_top, null_mut()), TRUE);
            let mut keep_a = 0xAAAA_BBBB_CCCC_DDDDu64;
            let mut keep_b = 0x1234_5678_9ABC_DEF0u64;
            assert_eq!(dwm_get_redir_surface_update_id(w_top, null_mut(), &mut keep_b), TRUE);
            assert_eq!(keep_b, 0x1234_5678_9ABC_DEF0);
            assert_eq!(dwm_get_redir_surface_update_id(w_top, &mut keep_a, null_mut()), TRUE);
            assert_eq!(keep_a, 0xAAAA_BBBB_CCCC_DDDD);

            // Unaligned outputs at odd offsets succeed cleanly.
            let mut unaligned = [0xEEu8; 32];
            let p_u = unaligned.as_mut_ptr().add(1).cast::<u64>();
            let p_r = unaligned.as_mut_ptr().add(11).cast::<u64>();
            let p_f = unaligned.as_mut_ptr().add(23).cast::<u32>();
            assert_eq!(dwm_get_redir_surface_update_id(w_top, p_u, p_r), TRUE);
            assert_eq!(u64::from_le_bytes(unaligned[1..9].try_into().unwrap()), uid2);
            assert_eq!(u64::from_le_bytes(unaligned[11..19].try_into().unwrap()), rev2);
            assert_eq!(dwm_get_redir_surface_present_flags(w_top, p_f), TRUE);
            assert_eq!(u32::from_le_bytes(unaligned[23..27].try_into().unwrap()), 0x0000_0007);

            // Two-page RW + RO boundary: atomic rejection on PAGE_READONLY and straddling writes.
            let pages = VirtualAlloc(
                null_mut(),
                2 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_READONLY,
                    &mut old_prot,
                ),
                TRUE
            );

            // #1550 with NULL first pointer skips dereferencing bad second pointer (matches retail).
            assert_eq!(
                dwm_get_redir_surface_update_id(
                    w_top,
                    null_mut(),
                    pages.add(PAGE_STRIDE).cast::<u64>(),
                ),
                TRUE
            );

            // #1550 with valid first output and RO second output fails atomically without writing first.
            let mut untouched = 0xCAFE_BABE_DEAD_BEEFu64;
            set_error(0);
            assert_eq!(
                dwm_get_redir_surface_update_id(
                    w_top,
                    &mut untouched,
                    pages.add(PAGE_STRIDE).cast::<u64>(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(untouched, 0xCAFE_BABE_DEAD_BEEF);

            // #1550 straddling RW -> RO page boundary fails cleanly.
            set_error(0);
            assert_eq!(
                dwm_get_redir_surface_update_id(
                    w_top,
                    pages.add(PAGE_STRIDE - 4).cast::<u64>(),
                    &mut untouched,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOACCESS);

            // #1552 on RO page, straddling RW -> RO boundary, and low invalid pointer fails cleanly.
            set_error(0);
            assert_eq!(
                dwm_get_redir_surface_present_flags(w_top, pages.add(PAGE_STRIDE).cast::<u32>()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOACCESS);

            set_error(0);
            assert_eq!(
                dwm_get_redir_surface_present_flags(
                    w_top,
                    pages.add(PAGE_STRIDE - 2).cast::<u32>(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOACCESS);

            set_error(0);
            assert_eq!(dwm_get_redir_surface_present_flags(w_top, 0x100usize as *mut u32), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            assert_eq!(VirtualFree(pages.cast::<c_void>(), 0, MEM_RELEASE), TRUE);
            assert_eq!(window::DestroyWindow(w_top), TRUE);
            assert_eq!(window::DestroyWindow(w_zero), TRUE);
            assert_eq!(window::DestroyWindow(w_noredir), TRUE);
            assert_eq!(window::DestroyWindow(w_msg), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn magnification_input_transform_2001_2002_live_state_statuses_and_bounds() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let src0 = RECT::new(0, 0, 400, 300);
            let dst0 = RECT::new(0, 0, 800, 600);
            let src1 = RECT::new(10, 20, 410, 320);
            let dst1 = RECT::new(50, 60, 850, 660);
            let src2 = RECT::new(25, 35, 425, 335);

            // 1. Wrapper-level NULL and wrong cbSize validation (sets ERROR_INVALID_PARAMETER,
            // preserving LastStatusValue, and returns BOOL FALSE).
            teb::set_last_status(0x1357_2468);
            set_error(0);
            assert_eq!(set_magnification_input_transform(null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(RtlGetLastNtStatus(), 0x1357_2468i32);

            set_error(0);
            assert_eq!(get_magnification_input_transform(null_mut()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(RtlGetLastNtStatus(), 0x1357_2468i32);

            let mut bad_cb = build_mag_wrapper(36, src0, dst0, 0);
            set_error(0);
            assert_eq!(set_magnification_input_transform(bad_cb.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(RtlGetLastNtStatus(), 0x1357_2468i32);

            set_error(0);
            assert_eq!(get_magnification_input_transform(bad_cb.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // 2. Pre-context eligibility: without NtUserMagControl(0, NULL), both fail with
            // STATUS_DEVICE_NOT_READY / ERROR_NOT_READY (21) and BOOL FALSE.
            let install = build_mag_wrapper(40, src0, dst0, 0);
            set_error(0);
            assert_eq!(set_magnification_input_transform(install.as_ptr()), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_DEVICE_NOT_READY);
            assert_eq!(teb::last_error(), ERROR_NOT_READY);

            let mut query = build_mag_wrapper(40, RECT::new(1, 2, 3, 4), RECT::new(5, 6, 7, 8), 9);
            set_error(0);
            assert_eq!(get_magnification_input_transform(query.as_mut_ptr()), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_DEVICE_NOT_READY);
            assert_eq!(teb::last_error(), ERROR_NOT_READY);
            assert_eq!(decode_rect(&query[4..20]), RECT::new(1, 2, 3, 4));

            // 3. Initialize live magnification context on this thread.
            assert_eq!(win32u::NtUserMagControl(MAG_CONTROL_INITIALIZE, null_mut()), TRUE);

            // Query before install -> STATUS_UNSUCCESSFUL / ERROR_GEN_FAILURE.
            set_error(0);
            assert_eq!(get_magnification_input_transform(query.as_mut_ptr()), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_UNSUCCESSFUL);
            assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);

            // Empty rect rejected by win32u class 4.
            let empty_src = build_mag_wrapper(40, RECT::new(10, 10, 10, 50), dst0, 0);
            set_error(0);
            assert_eq!(set_magnification_input_transform(empty_src.as_ptr()), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_UNSUCCESSFUL);
            assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);

            // Positive lifecycle via unaligned 40-byte buffers:
            // install (op=0), update src+dst (op=1), update src-only (op=2), query (#2002).
            let mut unaligned_in = [0xAAu8; 48];
            unaligned_in[3..43].copy_from_slice(&install);
            assert_eq!(set_magnification_input_transform(unaligned_in.as_ptr().add(3)), TRUE);

            let update_both = build_mag_wrapper(40, src1, dst1, 1);
            unaligned_in[1..41].copy_from_slice(&update_both);
            assert_eq!(set_magnification_input_transform(unaligned_in.as_ptr().add(1)), TRUE);

            let update_src = build_mag_wrapper(40, src2, RECT::new(1, 1, 2, 2), 2);
            assert_eq!(set_magnification_input_transform(update_src.as_ptr()), TRUE);

            let mut unaligned_out = [0xFFu8; 48];
            unaligned_out[1..5].copy_from_slice(&40u32.to_le_bytes());
            assert_eq!(get_magnification_input_transform(unaligned_out.as_mut_ptr().add(1)), TRUE);
            assert_eq!(u32::from_le_bytes(unaligned_out[1..5].try_into().unwrap()), 40);
            assert_eq!(decode_rect(&unaligned_out[5..21]), src2);
            // op=2 updates src while preserving dst1!
            assert_eq!(decode_rect(&unaligned_out[21..37]), dst1);
            // Retail class 4 getter clears trailing u32 at +0x24.
            assert_eq!(u32::from_le_bytes(unaligned_out[37..41].try_into().unwrap()), 0);
            // Guard bytes outside [1..41) remain untouched.
            assert_eq!(unaligned_out[0], 0xFF);
            assert_eq!(unaligned_out[41], 0xFF);

            // 4. Bounded guest memory checks: PAGE_READONLY, PAGE_NOACCESS, page-straddling,
            // low invalid pointers, and truncated Win32 heap blocks.
            let pages = VirtualAlloc(
                null_mut(),
                2 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            // Place a valid 40-byte wrapper straddling RW -> RO boundary (bytes 0..16 in RW, 16..40 in RO).
            let straddle = pages.add(PAGE_STRIDE - 16);
            std::ptr::copy_nonoverlapping(install.as_ptr(), straddle, 40);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_READONLY,
                    &mut old_prot,
                ),
                TRUE
            );

            // #2002 rejects straddling RW -> RO output cleanly without partial writes or faulting.
            set_error(0);
            assert_eq!(get_magnification_input_transform(straddle), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(std::slice::from_raw_parts(straddle.add(4), 12), &install[4..16]);

            // Switch second page to PAGE_NOACCESS: both #2001 and #2002 reject straddling reads.
            assert_eq!(
                VirtualProtect(
                    pages.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(set_magnification_input_transform(straddle.cast_const()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            set_error(0);
            assert_eq!(get_magnification_input_transform(pages.add(PAGE_STRIDE)), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            // Low non-null pointer rejected with ERROR_NOACCESS.
            set_error(0);
            assert_eq!(set_magnification_input_transform(0x100usize as *const u8), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            set_error(0);
            assert_eq!(get_magnification_input_transform(0x100usize as *mut u8), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            // Truncated Win32 heap allocation (20 bytes claiming cbSize=40) rejected safely.
            let heap = GetProcessHeap();
            let short_blk = HeapAlloc(heap, 0, 20) as *mut u8;
            assert!(!short_blk.is_null());
            short_blk.cast::<u32>().write_unaligned(40);
            set_error(0);
            assert_eq!(set_magnification_input_transform(short_blk.cast_const()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            set_error(0);
            assert_eq!(get_magnification_input_transform(short_blk), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(HeapFree(heap, 0, short_blk.cast::<c_void>()), TRUE);

            // 5. Revoke (op=3) via #2001 removes active transform cleanly.
            let revoke = build_mag_wrapper(40, RECT::default(), RECT::default(), 3);
            assert_eq!(set_magnification_input_transform(revoke.as_ptr()), TRUE);
            set_error(0);
            assert_eq!(get_magnification_input_transform(query.as_mut_ptr()), FALSE);
            assert_eq!(RtlGetLastNtStatus(), STATUS_UNSUCCESSFUL);
            assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);

            assert_eq!(VirtualFree(pages.cast::<c_void>(), 0, MEM_RELEASE), TRUE);
            assert_eq!(win32u::NtUserMagControl(MAG_CONTROL_UNINITIALIZE, null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }
}
