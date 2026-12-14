//! Verified guest-local Win64 `win32u.dll` gesture injection and inertia
//! reporting syscalls (`win32u::gesture86`).
//!
//! # Implemented exports (2 `win32u.dll` syscalls)
//! - `win32u!NtUserInjectGesture(hwnd: HWND, flags: u32, reserved: usize, gesture_info: *const u8, extra_args: *const u8) -> BOOL`:
//!   validates the target window, interactive station, reserved arguments,
//!   56-byte (`0x38`) `GESTUREINFO` descriptor (`cbSize == 0x38`,
//!   `dwInstanceID != 0`, `cbExtraArgs <= 0x400`), and optional 4-byte-aligned
//!   extra-argument buffer (`(cbExtraArgs == 0) == extra_args.is_null()`),
//!   allocates a target-thread-owned `HGESTUREINFO` packet in
//!   `user32::input::touch::legacy`, and posts `WM_GESTURE (0x0119)` with
//!   `wParam = dwID` and `lParam = HGESTUREINFO`.
//! - `win32u!NtUserReportInertia(inertia_id: u64, flags: u32, hwnd: HWND, sink_info: *const u8, inertia_info: *const u8, modifier: *const u8) -> BOOL`:
//!   implements the process-local `CInertiaManager` start/end state machine
//!   (`flags & 1` = START, `flags & 2` = END, `flags & 4` = DWM-only global
//!   inertia), validating window ownership, recent guest input (`<= 2000 ms`),
//!   12-byte (`0x0c`) velocity/source payload (`source in {1, 2, 4, 8}`,
//!   positive finite speed), optional 40-byte (`0x28`) bounds + invertible 2D
//!   affine transform, 100 ms same-process speed arbitration (`ERROR_ACCESS_DENIED`),
//!   and matching-ID clear on `END`.
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32kfull.sys`
//! (`ImageBase 0x1c0000000`), `win32kbase.sys` (`ImageBase 0x1c0000000`),
//! `user32.dll` (`ImageBase 0x180000000`), and Windows 10 x64 `win32kbase.sys`
//! (`ImageBase 0x1c0000000`) plus `db/wine12_exports.tsv`:
//! - `win32kfull.sys!NtUserInjectGesture` (`0x1c02a1d80..0x1c02a2039`, access
//!   check `0x1c02be1dc`, validator `0x1c0281098`, packet allocator
//!   `0x1c0279d04`, `_FreeGestureInfo` `0x1c027afc0`, SEH scope
//!   `0x1c02a1e69..0x1c02a1f52` filter `0x1c033646e` -> handler `0x1c02a1fca`):
//!   - 5 arguments `(HWND hwnd, UINT flags, ULONG_PTR reserved, const GESTUREINFO *info, const BYTE *extra) -> BOOL`.
//!   - Validates `hwnd` via `ValidateHwnd` (`ERROR_INVALID_WINDOW_HANDLE = 0x578`),
//!     requires `reserved == 0`, `info != NULL`, `flags == 0` (`ERROR_INVALID_PARAMETER = 0x57`),
//!     rejects destroying/destroyed windows (`0x578`), and checks interactive
//!     desktop/UIPI via `0x1c02be1dc` (`ERROR_ACCESS_DENIED = 5`).
//!   - Copies 56-byte `GESTUREINFO` under SEH scope 0 (`0x1c02a1fca` sets
//!     `ERROR_INVALID_ADDRESS = 0x1e7` on fault), requires
//!     `(cbExtraArgs == 0) == (extra == NULL)` (`0x57`), probes `extra` via
//!     `ProbeForRead(extra, cbExtraArgs, 4)` under SEH scope 0 (`0x1e7` on
//!     misalignment or fault), then validates via `0x1c0281098`:
//!     `cbSize == 0x38`, `dwInstanceID (+0x1c) != 0`, `cbExtraArgs (+0x30) <= 0x400`
//!     (`0x57`).
//!   - Allocates target-thread-owned `HGESTUREINFO` (`pwnd->head.pti`) copying
//!     all 56 bytes + `cbExtraArgs` payload (`0x1c0279d04`), posts
//!     `WM_GESTURE (0x0119)` with `wParam = dwID (+0x08)` and
//!     `lParam = HGESTUREINFO` (`0x1c02a1fa3..0x1c02a1fb2`), and frees the
//!     handle if posting fails (`0x1c02a1fbd`).
//! - `win32kfull.sys!NtUserGetGestureExtArgs` (`0x1c029f720..0x1c029f836`):
//!   confirms `cbExtraArgs` copy with `ERROR_INVALID_PARAMETER (0x57)` on null
//!   output, `ERROR_INSUFFICIENT_BUFFER (0x7a)` when `count < cbExtraArgs`, and
//!   `ERROR_INVALID_ADDRESS (0x1e7)` on unwritable output.
//! - `win32kbase.sys!NtUserReportInertia` (`0x1c00fe3b0..0x1c00ff45a`, input
//!   dest resolver `0x1c00ff5cc`, validator `0x1c00ffa64`, matrix invertibility
//!   helper `0x1c00ffbe8`, `AddInertiaInfo` `0x1c00ff7f4`, `RemoveInertiaInfo`
//!   `0x1c00ffe1c`, `InertiaSourceFromPointerType` `0x1c0220bd0`, SEH scope
//!   `0x1c00fe7c0..0x1c00fe8e3` filter `0x1c0254cda` -> `0x1c01024c4`
//!   `RtlNtStatusToDosError`), corroborated by `user32.dll!ReportInertia`
//!   (`0x180060250..0x180060276`, forwarding `(a1, a2, a3, NULL, a4, a5)`):
//!   - 6 arguments `(u64 id, u32 flags, HWND hwnd, const void *sink_info, const void *inertia_info, const void *modifier) -> BOOL`.
//!   - Rejects `id == 0`, `(flags & !7) != 0`, or `(flags & 3) != 1 && (flags & 3) != 2`
//!     with `ERROR_INVALID_PARAMETER (0x57)`.
//!   - `flags & 4` (DWM global inertia): rejects `hwnd != NULL` with `0x57`,
//!     then gates on `UserUnsafeIsProcessDwm` (`0x1c00125a8` -> `0x1c0012620`)
//!     failing with `ERROR_ACCESS_DENIED (5)` in non-DWM processes.
//!   - `flags == 2` (END): clears the active inertia record iff `active.id == id`
//!     (and same process) and returns `TRUE` regardless (`0x1c00ffe1c..0x1c00ffee0`).
//!   - `flags == 1` (START): requires `inertia_info != NULL` (`0x57`), validates
//!     `hwnd` (`ValidateHwndEx` when `sink_info == NULL`, `ValidateHbwnd` when
//!     `sink_info != NULL` -> `ERROR_INVALID_WINDOW_HANDLE = 0x578`), requires
//!     calling thread ownership (`0x57`), requires recent input within `2000 ms`
//!     (`0x7d0` -> `ERROR_ACCESS_DENIED = 5`), reads 12-byte `inertia_info` and
//!     optional 40-byte `modifier` under SEH (`ERROR_NOACCESS = 0x3e6` on fault),
//!     validates `source in {1, 2, 4, 8}` (bitmask `0x116`), finite `speed > 0.0`,
//!     and (when `modifier != NULL`) finite invertible 2D affine matrix
//!     (`+0x10..+0x28`, `1.0f / |m00*m11 - m01*m10|` finite -> else `0x57`).
//!     Tracks `effective_speed = if modifier != NULL { speed } else { 0.0 }`
//!     (`0x1c00ffb82..0x1c00ffbdf`) and rejects replacement within `100 ms`
//!     (`0x1c00ff9b5..0x1c00ffa2e`) when `new_effective_speed <= active.speed`
//!     with `ERROR_ACCESS_DENIED (5)`.
//!
//! # Documented limits
//! - Strictly single-process, guest-local state: never touches host HID/trackpad
//!   services or external `dwm.exe` / `Edgy` shell services.
//! - `NtUserReportInertia` checks guest-local `user32::input::GetLastInputInfo`
//!   against `user32::tick_ms()` for the `2000 ms` freshness window (and
//!   `NtUserInjectGesture` updates that timestamp on delivery). Composition
//!   bridge windows (`HBWND` when `sink_info != NULL`) do not exist in the
//!   guest window table and therefore fail with `ERROR_INVALID_WINDOW_HANDLE`,
//!   matching `ValidateHbwnd` failure.
//!
//! # Audited remaining inertia syscall intentionally left untouched
//! - `NtUserStopAndEndInertia` (Win11 `win32kbase.sys` `0x1c01d73d0..0x1c01d7479`,
//!   helper `0x1c021af7c`; Win10 `win32kbase.sys` `0x1c00fd4a0..0x1c00fd5f7`):
//!   immediately gates on `UserUnsafeIsProcessDwm(PsGetCurrentProcess())`
//!   (`0x1c00125a8` -> `0x1c0012620`; Win10 `0x1c00fd5ac`), failing with
//!   `ERROR_ACCESS_DENIED (5)` for every non-DWM process. Left unimplemented
//!   to avoid adding a failure-only syscall body.

use crate::kernel32::memory;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, guest, input, misc, set_error, tick_ms, window};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const GESTURE_INFO_SIZE: usize = 0x38;
const MAX_GESTURE_EXTRA_ARGS: usize = 0x400;

const INERTIA_INFO_SIZE: usize = 0x0c;
const INERTIA_MODIFIER_SIZE: usize = 0x28;
const INERTIA_FLAG_START: u32 = 0x1;
const INERTIA_FLAG_END: u32 = 0x2;
const INERTIA_FLAG_DWM_GLOBAL: u32 = 0x4;
const INERTIA_ALLOWED_FLAGS: u32 =
    INERTIA_FLAG_START | INERTIA_FLAG_END | INERTIA_FLAG_DWM_GLOBAL;
const INERTIA_SOURCE_BITMASK: u32 = 0x116; // bits 1, 2, 4, 8
const INERTIA_INPUT_WINDOW_MS: u32 = 2000; // 0x7d0
const INERTIA_ARBITRATION_WINDOW: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
struct ActiveInertia {
    id: u64,
    speed: f64,
    started_at: Instant,
}

static ACTIVE_INERTIA: OnceLock<Mutex<Option<ActiveInertia>>> = OnceLock::new();

fn active_inertia() -> &'static Mutex<Option<ActiveInertia>> {
    ACTIVE_INERTIA.get_or_init(|| Mutex::new(None))
}

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

/// Injects a `GESTUREINFO` packet (plus optional extra arguments up to 1024
/// bytes) to `hwnd`, allocating a target-thread-owned `HGESTUREINFO` handle
/// and posting `WM_GESTURE (0x0119)` (`win32kfull.sys` `0x1c02a1d80`).
pub unsafe extern "win64" fn NtUserInjectGesture(
    hwnd: HWND,
    flags: u32,
    reserved: usize,
    gesture_info: *const u8,
    extra_args: *const u8,
) -> BOOL {
    let hwnd_val = hwnd as usize;
    if hwnd_val == 0 || hwnd_val == window::DESKTOP_HWND {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(hwnd_val) else {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    };

    if reserved != 0 || gesture_info.is_null() || flags != 0 {
        return fail(e::INVALID_PARAMETER);
    }

    if w.data().destroying {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let target_tid = w.tid;
    drop(w);

    if !misc::station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }

    if !guest::valid(gesture_info as usize, GESTURE_INFO_SIZE, false) {
        return fail(err::ERROR_INVALID_ADDRESS);
    }
    let mut raw_info = [0u8; GESTURE_INFO_SIZE];
    if memory::read_guest_io_bytes(gesture_info, &mut raw_info).is_err() {
        return fail(err::ERROR_INVALID_ADDRESS);
    }

    let cb_extra = u32::from_le_bytes(raw_info[0x30..0x34].try_into().unwrap());
    if (cb_extra == 0) != extra_args.is_null() {
        return fail(e::INVALID_PARAMETER);
    }

    let extra = if !extra_args.is_null() {
        let extra_len = cb_extra as usize;
        let extra_addr = extra_args as usize;
        if (extra_addr & 3) != 0
            || extra_addr.checked_add(extra_len).is_none()
            || !guest::valid(extra_addr, extra_len, false)
        {
            return fail(err::ERROR_INVALID_ADDRESS);
        }
        if extra_len > MAX_GESTURE_EXTRA_ARGS {
            // Match retail ProbeForRead before 0x1c0281098's <= 0x400 check
            // without allocating an unbounded buffer.
            let mut edge = [0u8; 1];
            if memory::read_guest_io_bytes(extra_args, &mut edge).is_err()
                || memory::read_guest_io_bytes(extra_args.add(extra_len - 1), &mut edge).is_err()
            {
                return fail(err::ERROR_INVALID_ADDRESS);
            }
            return fail(e::INVALID_PARAMETER);
        }
        let mut buf = vec![0u8; extra_len];
        if memory::read_guest_io_bytes(extra_args, &mut buf).is_err() {
            return fail(err::ERROR_INVALID_ADDRESS);
        }
        buf
    } else {
        Vec::new()
    };

    let cb_size = u32::from_le_bytes(raw_info[0x00..0x04].try_into().unwrap());
    let instance_id = u32::from_le_bytes(raw_info[0x1c..0x20].try_into().unwrap());
    if cb_size != GESTURE_INFO_SIZE as u32
        || instance_id == 0
        || cb_extra as usize > MAX_GESTURE_EXTRA_ARGS
    {
        return fail(e::INVALID_PARAMETER);
    }

    match input::inject_gesture_packet(hwnd_val, target_tid, &raw_info, &extra) {
        Ok(()) => TRUE,
        Err(code) => fail(code),
    }
}

/// Validates and records or clears process-local inertia state in
/// `CInertiaManager` (`win32kbase.sys` `0x1c00fe3b0`, `user32.dll!ReportInertia`
/// `0x180060250`).
pub unsafe extern "win64" fn NtUserReportInertia(
    inertia_id: u64,
    flags: u32,
    hwnd: HWND,
    sink_info: *const u8,
    inertia_info: *const u8,
    modifier: *const u8,
) -> BOOL {
    if inertia_id == 0 || (flags & !INERTIA_ALLOWED_FLAGS) != 0 {
        return fail(e::INVALID_PARAMETER);
    }

    let is_start = (flags & INERTIA_FLAG_START) != 0;
    let is_end = (flags & INERTIA_FLAG_END) != 0;
    if is_start == is_end {
        return fail(e::INVALID_PARAMETER);
    }

    if (flags & INERTIA_FLAG_DWM_GLOBAL) != 0 {
        if !hwnd.is_null() {
            return fail(e::INVALID_PARAMETER);
        }
        return fail(err::ERROR_ACCESS_DENIED);
    }

    if is_end {
        let mut slot = active_inertia()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if matches!(*slot, Some(entry) if entry.id == inertia_id) {
            *slot = None;
        }
        return TRUE;
    }

    if inertia_info.is_null() {
        return fail(e::INVALID_PARAMETER);
    }

    // Non-null `sink_info` selects `ValidateHbwnd` (composition bridge window)
    // in `0x1c00ff5cc`, which has no matching handle in the guest window table.
    let hwnd_val = hwnd as usize;
    if !sink_info.is_null() || hwnd_val == 0 || hwnd_val == window::DESKTOP_HWND {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(hwnd_val) else {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.data().destroying {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let owner_tid = w.tid;
    drop(w);

    if owner_tid != teb::thread_id() {
        return fail(e::INVALID_PARAMETER);
    }

    let mut lii = [0u8; 8];
    lii[0..4].copy_from_slice(&8u32.to_le_bytes());
    if input::GetLastInputInfo(lii.as_mut_ptr()) == FALSE {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let last_input_ms = u32::from_le_bytes(lii[4..8].try_into().unwrap());
    if tick_ms().wrapping_sub(last_input_ms) > INERTIA_INPUT_WINDOW_MS {
        return fail(err::ERROR_ACCESS_DENIED);
    }

    if !guest::valid(inertia_info as usize, INERTIA_INFO_SIZE, false) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut raw_info = [0u8; INERTIA_INFO_SIZE];
    if memory::read_guest_io_bytes(inertia_info, &mut raw_info).is_err() {
        return fail(err::ERROR_NOACCESS);
    }

    let raw_mod = if !modifier.is_null() {
        if !guest::valid(modifier as usize, INERTIA_MODIFIER_SIZE, false) {
            return fail(err::ERROR_NOACCESS);
        }
        let mut buf = [0u8; INERTIA_MODIFIER_SIZE];
        if memory::read_guest_io_bytes(modifier, &mut buf).is_err() {
            return fail(err::ERROR_NOACCESS);
        }
        Some(buf)
    } else {
        None
    };

    let vx = f32::from_le_bytes(raw_info[0x00..0x04].try_into().unwrap()) as f64;
    let vy = f32::from_le_bytes(raw_info[0x04..0x08].try_into().unwrap()) as f64;
    let source = u32::from_le_bytes(raw_info[0x08..0x0c].try_into().unwrap());
    if source > 8 || ((INERTIA_SOURCE_BITMASK >> source) & 1) == 0 {
        return fail(e::INVALID_PARAMETER);
    }

    let speed = (vx * vx + vy * vy).sqrt();
    if !speed.is_finite() || speed <= 0.0 {
        return fail(e::INVALID_PARAMETER);
    }

    let effective_speed = if let Some(m) = raw_mod {
        let m00 = f32::from_le_bytes(m[0x10..0x14].try_into().unwrap());
        let m01 = f32::from_le_bytes(m[0x14..0x18].try_into().unwrap());
        let m10 = f32::from_le_bytes(m[0x18..0x1c].try_into().unwrap());
        let m11 = f32::from_le_bytes(m[0x1c..0x20].try_into().unwrap());
        let m30 = f32::from_le_bytes(m[0x20..0x24].try_into().unwrap());
        let m31 = f32::from_le_bytes(m[0x24..0x28].try_into().unwrap());
        if !(m00.is_finite()
            && m01.is_finite()
            && m10.is_finite()
            && m11.is_finite()
            && m30.is_finite()
            && m31.is_finite())
        {
            return fail(e::INVALID_PARAMETER);
        }
        let det = (m00 * m11 - m01 * m10).abs();
        let inv_det = 1.0_f32 / det;
        if !det.is_finite() || !inv_det.is_finite() {
            return fail(e::INVALID_PARAMETER);
        }
        speed
    } else {
        0.0
    };

    let now = Instant::now();
    let mut slot = active_inertia()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if let Some(prev) = *slot {
        if now.saturating_duration_since(prev.started_at) <= INERTIA_ARBITRATION_WINDOW
            && effective_speed <= prev.speed
        {
            return fail(err::ERROR_ACCESS_DENIED);
        }
    }
    *slot = Some(ActiveInertia {
        id: inertia_id,
        speed: effective_speed,
        started_at: now,
    });
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{NtUserGetGestureExtArgs, NtUserGetGestureInfo};
    use crate::user32::{
        class, defproc, message, ws, MSG, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const WM_GESTURE: u32 = 0x0119;
    const GID_PAN: u32 = 4;
    const GID_ZOOM: u32 = 3;
    const GF_BEGIN: u32 = 1;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            // Activation sends a synchronous message to the previous window's
            // owner, which is waiting for this test worker to publish its HWND.
            ws::POPUP,
            20,
            20,
            160,
            120,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        (h, cls)
    }

    fn build_gesture_info(
        cb_size: u32,
        flags: u32,
        id: u32,
        target: HWND,
        x: i16,
        y: i16,
        instance_id: u32,
        sequence_id: u32,
        args: u64,
        cb_extra: u32,
    ) -> [u8; GESTURE_INFO_SIZE] {
        let mut buf = [0u8; GESTURE_INFO_SIZE];
        buf[0x00..0x04].copy_from_slice(&cb_size.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&flags.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&id.to_le_bytes());
        buf[0x10..0x18].copy_from_slice(&(target as usize as u64).to_le_bytes());
        buf[0x18..0x1a].copy_from_slice(&x.to_le_bytes());
        buf[0x1a..0x1c].copy_from_slice(&y.to_le_bytes());
        buf[0x1c..0x20].copy_from_slice(&instance_id.to_le_bytes());
        buf[0x20..0x24].copy_from_slice(&sequence_id.to_le_bytes());
        buf[0x28..0x30].copy_from_slice(&args.to_le_bytes());
        buf[0x30..0x34].copy_from_slice(&cb_extra.to_le_bytes());
        buf
    }

    fn build_inertia_info(vx: f32, vy: f32, source: u32) -> [u8; INERTIA_INFO_SIZE] {
        let mut buf = [0u8; INERTIA_INFO_SIZE];
        buf[0x00..0x04].copy_from_slice(&vx.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&vy.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&source.to_le_bytes());
        buf
    }

    fn build_modifier(
        m00: f32,
        m01: f32,
        m10: f32,
        m11: f32,
        dx: f32,
        dy: f32,
    ) -> [u8; INERTIA_MODIFIER_SIZE] {
        let mut buf = [0u8; INERTIA_MODIFIER_SIZE];
        buf[0x00..0x04].copy_from_slice(&10i32.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&20i32.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&300i32.to_le_bytes());
        buf[0x0c..0x10].copy_from_slice(&200i32.to_le_bytes());
        buf[0x10..0x14].copy_from_slice(&m00.to_le_bytes());
        buf[0x14..0x18].copy_from_slice(&m01.to_le_bytes());
        buf[0x18..0x1c].copy_from_slice(&m10.to_le_bytes());
        buf[0x1c..0x20].copy_from_slice(&m11.to_le_bytes());
        buf[0x20..0x24].copy_from_slice(&dx.to_le_bytes());
        buf[0x24..0x28].copy_from_slice(&dy.to_le_bytes());
        buf
    }

    unsafe fn refresh_input_tick() {
        let mut inp = [0u8; 40];
        // INPUT_MOUSE (0), MOUSEEVENTF_MOVE (1), dx = 0, dy = 0.
        inp[20..24].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(misc::SendInput(1, inp.as_ptr(), 40), 1);
    }

    #[test]
    fn inject_gesture_validates_inputs_and_delivers_packets_and_extra_args() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (hwnd, cls) = make_window("gesture86_inj_wnd");
            let noacc = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            let ro = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!noacc.is_null() && !ro.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(ro, 4096, PAGE_READONLY, &mut old_prot), TRUE);

            let gi_ok = build_gesture_info(
                GESTURE_INFO_SIZE as u32,
                GF_BEGIN,
                GID_PAN,
                hwnd,
                123,
                -45,
                77,
                9,
                0x1122_3344_5566_7788,
                0,
            );

            // Invalid/null/desktop HWND -> ERROR_INVALID_WINDOW_HANDLE (1400).
            assert_eq!(NtUserInjectGesture(null_mut(), 0, 0, gi_ok.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserInjectGesture(window::DESKTOP_HWND as HWND, 0, 0, gi_ok.as_ptr(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserInjectGesture(0xDEADusize as HWND, 0, 0, gi_ok.as_ptr(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Non-zero flags/reserved, null gesture_info -> ERROR_INVALID_PARAMETER (87).
            assert_eq!(NtUserInjectGesture(hwnd, 1, 0, gi_ok.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserInjectGesture(hwnd, 0, 1, gi_ok.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserInjectGesture(hwnd, 0, 0, null(), null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Unreadable gesture_info -> ERROR_INVALID_ADDRESS (487).
            assert_eq!(NtUserInjectGesture(hwnd, 0, 0, noacc.cast(), null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);

            // Invalid cbSize, zero dwInstanceID, mismatched extra_args -> ERROR_INVALID_PARAMETER.
            let bad_size = build_gesture_info(52, GF_BEGIN, GID_PAN, hwnd, 1, 2, 1, 1, 0, 0);
            assert_eq!(NtUserInjectGesture(hwnd, 0, 0, bad_size.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            let zero_inst = build_gesture_info(56, GF_BEGIN, GID_PAN, hwnd, 1, 2, 0, 1, 0, 0);
            assert_eq!(NtUserInjectGesture(hwnd, 0, 0, zero_inst.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            let aligned_extra = [0x11u32, 0x2233_4455, 0x6677_8899];
            assert_eq!(
                NtUserInjectGesture(hwnd, 0, 0, gi_ok.as_ptr(), aligned_extra.as_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            let gi_extra = build_gesture_info(
                56,
                GF_BEGIN,
                GID_ZOOM,
                hwnd,
                -10,
                25,
                91,
                14,
                0xAABB_CCDD_EEFF_0011,
                12,
            );
            assert_eq!(NtUserInjectGesture(hwnd, 0, 0, gi_extra.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Misaligned or PAGE_NOACCESS extra_args -> ERROR_INVALID_ADDRESS (487).
            let mut unaligned_extra = [0u8; 16];
            assert_eq!(
                NtUserInjectGesture(hwnd, 0, 0, gi_extra.as_ptr(), unaligned_extra.as_mut_ptr().add(1)),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(NtUserInjectGesture(hwnd, 0, 0, gi_extra.as_ptr(), noacc.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);

            // Oversized cbExtraArgs (> 0x400) with readable aligned buffer -> ERROR_INVALID_PARAMETER.
            let big_buf = [0u32; 260]; // 1040 bytes
            let gi_big = build_gesture_info(56, GF_BEGIN, GID_PAN, hwnd, 0, 0, 5, 1, 0, 1028);
            assert_eq!(
                NtUserInjectGesture(hwnd, 0, 0, gi_big.as_ptr(), big_buf.as_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Live injection with unaligned GESTUREINFO and cbExtraArgs == 0.
            let mut unaligned_gi = [0x55u8; GESTURE_INFO_SIZE + 2];
            unaligned_gi[1..1 + GESTURE_INFO_SIZE].copy_from_slice(&gi_ok);
            set_error(0x1357);
            assert_eq!(
                NtUserInjectGesture(hwnd, 0, 0, unaligned_gi.as_ptr().add(1), null()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1357);

            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_GESTURE, WM_GESTURE, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(msg.wparam, GID_PAN as usize);
            let hgesture = msg.lparam as usize;
            assert_ne!(hgesture, 0);

            let mut out_gi = [0u8; GESTURE_INFO_SIZE];
            out_gi[0..4].copy_from_slice(&(GESTURE_INFO_SIZE as u32).to_le_bytes());
            assert_eq!(NtUserGetGestureInfo(hgesture, out_gi.as_mut_ptr()), TRUE);
            assert_eq!(out_gi, gi_ok);
            assert_eq!(NtUserGetGestureExtArgs(hgesture, 0, null_mut()), TRUE);
            // DefWindowProcW consumes the handle.
            assert_eq!(defproc::DefWindowProcW(hwnd, WM_GESTURE, msg.wparam, msg.lparam), 0);
            assert_eq!(input::CloseGestureInfoHandle(hgesture), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Live injection with cbExtraArgs == 12 + payload snapshot isolation + read/error checks.
            let mut mutable_extra = [0x1122_3344u32, 0x5566_7788, 0x99AA_BBCC];
            assert_eq!(
                NtUserInjectGesture(hwnd, 0, 0, gi_extra.as_ptr(), mutable_extra.as_ptr().cast()),
                TRUE
            );
            mutable_extra.fill(0);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_GESTURE, WM_GESTURE, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(msg.wparam, GID_ZOOM as usize);
            let hgesture2 = msg.lparam as usize;
            let mut out_gi2 = [0u8; GESTURE_INFO_SIZE];
            out_gi2[0..4].copy_from_slice(&(GESTURE_INFO_SIZE as u32).to_le_bytes());
            assert_eq!(input::GetGestureInfo(hgesture2, out_gi2.as_mut_ptr()), TRUE);
            assert_eq!(out_gi2, gi_extra);

            let mut short_buf = [0u8; 8];
            assert_eq!(NtUserGetGestureExtArgs(hgesture2, 12, null_mut()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserGetGestureExtArgs(hgesture2, 8, short_buf.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(NtUserGetGestureExtArgs(hgesture2, 12, ro.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_ADDRESS);

            let mut out_extra = [0u8; 12];
            assert_eq!(NtUserGetGestureExtArgs(hgesture2, 12, out_extra.as_mut_ptr()), TRUE);
            assert_eq!(u32::from_le_bytes(out_extra[0..4].try_into().unwrap()), 0x1122_3344);
            assert_eq!(u32::from_le_bytes(out_extra[4..8].try_into().unwrap()), 0x5566_7788);
            assert_eq!(u32::from_le_bytes(out_extra[8..12].try_into().unwrap()), 0x99AA_BBCC);
            assert_eq!(input::CloseGestureInfoHandle(hgesture2), TRUE);

            // Cross-thread injection transfers handle ownership to target window's thread.
            let (tx_hwnd, rx_hwnd) = mpsc::channel::<usize>();
            let (tx_go, rx_go) = mpsc::channel::<()>();
            let (tx_h, rx_h) = mpsc::channel::<usize>();
            let (tx_done, rx_done) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let (wh, wcls) = make_window("gesture86_worker_wnd");
                tx_hwnd.send(wh as usize).unwrap();
                rx_go.recv().unwrap();
                let mut wmsg = MSG::default();
                assert_eq!(
                    message::PeekMessageW(&mut wmsg, wh, WM_GESTURE, WM_GESTURE, message::PM_REMOVE),
                    TRUE
                );
                assert_eq!(wmsg.wparam, GID_ZOOM as usize);
                tx_h.send(wmsg.lparam as usize).unwrap();
                rx_done.recv().unwrap();
                let mut wextra = [0u8; 4];
                assert_eq!(
                    NtUserGetGestureExtArgs(wmsg.lparam as usize, 4, wextra.as_mut_ptr()),
                    TRUE
                );
                assert_eq!(wextra, [0xde, 0xad, 0xbe, 0xef]);
                assert_eq!(input::CloseGestureInfoHandle(wmsg.lparam as usize), TRUE);
                let _ = window::DestroyWindow(wh);
                let _ = class::UnregisterClassW(wcls.as_ptr(), null_mut());
            });
            let worker_hwnd = rx_hwnd.recv_timeout(std::time::Duration::from_secs(5)).unwrap() as HWND;
            let payload = [0xefbe_addeu32];
            let gi_x = build_gesture_info(56, GF_BEGIN, GID_ZOOM, worker_hwnd, 5, 6, 42, 7, 99, 4);
            assert_eq!(
                NtUserInjectGesture(worker_hwnd, 0, 0, gi_x.as_ptr(), payload.as_ptr().cast()),
                TRUE
            );
            tx_go.send(()).unwrap();
            let remote_h = rx_h.recv().unwrap();
            let mut probe = [0u8; GESTURE_INFO_SIZE];
            probe[0..4].copy_from_slice(&56u32.to_le_bytes());
            assert_eq!(input::GetGestureInfo(remote_h, probe.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            tx_done.send(()).unwrap();
            worker.join().unwrap();

            assert_eq!(memory::VirtualFree(noacc, 0, MEM_RELEASE), TRUE);
            assert_eq!(memory::VirtualFree(ro, 0, MEM_RELEASE), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn report_inertia_validates_contracts_and_arbitrates_state() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *active_inertia().lock().unwrap_or_else(|p| p.into_inner()) = None;
        unsafe {
            let (hwnd, cls) = make_window("gesture86_inertia_wnd");
            let noacc = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            assert!(!noacc.is_null());

            refresh_input_tick();

            let ok_info = build_inertia_info(3.0, 4.0, 1); // speed = 5.0, touch
            let ok_mod = build_modifier(1.0, 0.0, 0.0, 1.0, 10.0, -5.0);

            // Parameter and flag validation.
            assert_eq!(
                NtUserReportInertia(0, INERTIA_FLAG_START, hwnd, null(), ok_info.as_ptr(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            for bad_flags in [0u32, 3, 8, 0x10] {
                assert_eq!(
                    NtUserReportInertia(1, bad_flags, hwnd, null(), ok_info.as_ptr(), null()),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            }

            // DWM global flag (0x4): non-null hwnd -> INVALID_PARAMETER, null hwnd -> ACCESS_DENIED.
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START | INERTIA_FLAG_DWM_GLOBAL, hwnd, null(), ok_info.as_ptr(), ok_mod.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START | INERTIA_FLAG_DWM_GLOBAL, null_mut(), null(), ok_info.as_ptr(), ok_mod.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Null inertia_info, bad/desktop/bridge HWND.
            assert_eq!(NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, null(), null(), null()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START, null_mut(), null(), ok_info.as_ptr(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserReportInertia(
                    1,
                    INERTIA_FLAG_START,
                    window::DESKTOP_HWND as HWND,
                    null(),
                    ok_info.as_ptr(),
                    null(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            let dummy_sink = [0u8; 48];
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, dummy_sink.as_ptr(), ok_info.as_ptr(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Cross-thread window ownership -> ERROR_INVALID_PARAMETER.
            let (tx_h, rx_h) = mpsc::channel::<usize>();
            let (tx_end, rx_end) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let (wh, wcls) = make_window("gesture86_inertia_worker");
                tx_h.send(wh as usize).unwrap();
                rx_end.recv().unwrap();
                let _ = window::DestroyWindow(wh);
                let _ = class::UnregisterClassW(wcls.as_ptr(), null_mut());
            });
            let other_hwnd = rx_h.recv().unwrap() as HWND;
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START, other_hwnd, null(), ok_info.as_ptr(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            tx_end.send(()).unwrap();
            worker.join().unwrap();

            // Unreadable guest buffers -> ERROR_NOACCESS (998).
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, null(), noacc.cast(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, null(), ok_info.as_ptr(), noacc.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Invalid source, zero/NaN/Inf velocity, singular/NaN modifier matrix -> INVALID_PARAMETER.
            for bad_src in [0u32, 3, 5, 7, 9, 16] {
                let bad = build_inertia_info(1.0, 0.0, bad_src);
                assert_eq!(
                    NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, null(), bad.as_ptr(), null()),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            }
            for (vx, vy) in [(0.0f32, 0.0f32), (f32::NAN, 1.0), (f32::INFINITY, 0.0)] {
                let bad = build_inertia_info(vx, vy, 1);
                assert_eq!(
                    NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, null(), bad.as_ptr(), null()),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            }
            let singular_mod = build_modifier(1.0, 2.0, 2.0, 4.0, 0.0, 0.0);
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, null(), ok_info.as_ptr(), singular_mod.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            let nan_tx_mod = build_modifier(1.0, 0.0, 0.0, 1.0, f32::NAN, 0.0);
            assert_eq!(
                NtUserReportInertia(1, INERTIA_FLAG_START, hwnd, null(), ok_info.as_ptr(), nan_tx_mod.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Live START with modifier (speed = 5.0), LastError preserved.
            set_error(0x4242);
            assert_eq!(
                NtUserReportInertia(101, INERTIA_FLAG_START, hwnd, null(), ok_info.as_ptr(), ok_mod.as_ptr()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x4242);

            // Equal/lower speed within 100ms rejected with ERROR_ACCESS_DENIED.
            let slower = build_inertia_info(2.0, 2.0, 2); // speed ~ 2.83, pen
            assert_eq!(
                NtUserReportInertia(102, INERTIA_FLAG_START, hwnd, null(), slower.as_ptr(), ok_mod.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Higher speed within 100ms replaces active inertia.
            let faster = build_inertia_info(6.0, 8.0, 4); // speed = 10.0, touchpad
            assert_eq!(
                NtUserReportInertia(103, INERTIA_FLAG_START, hwnd, null(), faster.as_ptr(), ok_mod.as_ptr()),
                TRUE
            );

            // END with non-matching ID succeeds but leaves id=103 active.
            assert_eq!(
                NtUserReportInertia(999, INERTIA_FLAG_END, null_mut(), null(), null(), null()),
                TRUE
            );
            assert_eq!(
                NtUserReportInertia(104, INERTIA_FLAG_START, hwnd, null(), ok_info.as_ptr(), ok_mod.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // END with matching ID clears active inertia; subsequent START (wheel, no modifier) succeeds.
            set_error(0x5151);
            assert_eq!(
                NtUserReportInertia(103, INERTIA_FLAG_END, null_mut(), null(), null(), null()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x5151);

            let wheel = build_inertia_info(0.0, -3.0, 8); // wheel
            assert_eq!(
                NtUserReportInertia(105, INERTIA_FLAG_START, hwnd, null(), wheel.as_ptr(), null()),
                TRUE
            );
            // Second no-modifier START (effective_speed 0.0 <= 0.0) within 100ms fails ACCESS_DENIED.
            assert_eq!(
                NtUserReportInertia(106, INERTIA_FLAG_START, hwnd, null(), wheel.as_ptr(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                NtUserReportInertia(105, INERTIA_FLAG_END, null_mut(), null(), null(), null()),
                TRUE
            );

            assert_eq!(memory::VirtualFree(noacc, 0, MEM_RELEASE), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
