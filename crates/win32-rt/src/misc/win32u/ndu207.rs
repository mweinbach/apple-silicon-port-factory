//! Verified guest-local Win64 `win32u.dll` pointer frame timing syscall
//! (`win32u::ndu207`):
//! - `win32u!NtUserGetPointerFrameTimes(pointer_id: u32, history_count: u32, frame_times: *mut u8) -> BOOL`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64:
//! - `win32u.dll` export ordinal `#1043` (`RVA 0x9db0`, syscall `0x145a`),
//!   forwarded from `user32.dll!GetPointerFrameTimes` (ordinal `#1922`, `RVA 0x74cc0`).
//! - `win32kbase.sys` (`win32kbase.pdb` CodeView key
//!   `6D76500C9E5AA59812CC93815DB95EA21`):
//!   - `NtUserGetPointerFrameTimes` (`RVA 0xc9900..0xc99f6`, SEH scope
//!     `0xc9964..0xc9997`, filter `0x254914` -> `SetLastNtError` `0x1024c4`):
//!     - 3 arguments: `(UINT pointerId /* %ecx */, UINT historyCount /* %edx */,
//!       TELEMETRY_POINTER_FRAME_TIMES *frameTimes /* %r8 */) -> BOOL`.
//!     - Upfront parameter validation (`0xc992b..0xc995e`), failing with
//!       `ERROR_INVALID_PARAMETER (0x57 = 87)` before probing `frameTimes`:
//!       - `pointerId == 0`
//!       - `(pointerId >> 16) != 0` (must fit in `u16`)
//!       - `historyCount == 0 || historyCount > 100` (`[r14 - 1] > 0x63`)
//!       - `frameTimes == NULL`
//!       - `pointerId == 1` (mouse pointer ID explicitly rejected)
//!     - Upfront SEH-guarded `ProbeForWrite(frameTimes, historyCount * 144, 4)`
//!       on native x64 (`0xc9964..0xc9997`; `144 = 0x90 = (historyCount * 9) << 4`;
//!       alignment `4` when `PsGetCurrentProcessWow64Process() == NULL`). Any
//!       misalignment (`STATUS_DATATYPE_MISALIGNMENT`) or unwritable/unmapped
//!       byte (`STATUS_ACCESS_VIOLATION`) translates via `SetLastNtError` to
//!       `ERROR_NOACCESS (998)` and returns `FALSE` before touching thread
//!       pointer state.
//!   - `CTouchProcessor::GetPointerFrameTimesInternal` (`RVA 0xc99fc..0xc9bcd`)
//!     and `CTouchProcessor::GetPointerDataTimes` (`RVA 0xca9d0..0xcae93`):
//!     - Looks up `pointerId as u16` in the calling thread's pointer data list
//!       (`FindThreadPointerData`), verifies live entry state, and checks
//!       `historyCount <= CPointerInfoNode::GetHistoryCount()` (`0x211a68`,
//!       returning `POINTER_INFO.historyCount`).
//!     - Fails with `ERROR_INVALID_PARAMETER (87)` without modifying
//!       `frameTimes` when the pointer ID is not active on the calling thread,
//!       when target ownership is no longer live, or when
//!       `historyCount > available_history`.
//!     - Copies 144-byte (`0x90`) `TELEMETRY_POINTER_FRAME_TIMES` records
//!       (`CPointerInputFrame + 0x48..+0xd8`) and preserves `LastError` on
//!       success (`0xc9a7c`).
//!   - Exact 144-byte (`0x90`, `18 * u64` LE) `TELEMETRY_POINTER_FRAME_TIMES`
//!     layout corroborated by TraceLogging metadata blobs (`0x28e212`,
//!     `0x28e301`, `0x28e54a`, `0x28e740`, `0x28ebbe`, `0x28eca6`),
//!     `TelemetryDebug::Pointer::SendFrameToUserMode` (`0x9d0ec..0x9d35e`),
//!     `rimQueueCompleteFrame` (`0x1ad708`), `CTouchProcessor::ProcessInput`
//!     (`0x1b1458`), `CTouchProcessor::ForwardInputToManipulationThread`
//!     (`0x1b0e70`), `CTouchProcessor::GenerateMessagesCore` (`0x20fa78`), and
//!     `win32kfull.sys!xxxRetrievePointerInputMessage` (`0x1b070`,
//!     `0x1b49b..0x1b4ca`, `win32kfull.pdb` `AD4A432B6CF0B6268BFD5143A39F4EFA1`):
//!     - `+0x00` (`u64`): `RimFrameStartQPC`
//!     - `+0x08` (`u64`): `RimFrameQueuedQPC`
//!     - `+0x10` (`u64`): `RimSignalReadCompleteQPC`
//!     - `+0x18` (`u64`): `InputProcessorStartQPC`
//!     - `+0x20` (`u64`): `IsmSendQPC`
//!     - `+0x28` (`u64`): `GestureTargetingSendQPC`
//!     - `+0x30` (`u64`): `GenerateMessagesQPC`
//!     - `+0x38` (`u64`): `AppInputRetrieveQPC`
//!     - `+0x40..+0x8f` (`10 * u64`): `vailFrameTimes` (child partition / VAIL
//!       container timestamps + `hostPerformanceFrequencyQPC`; all zero on
//!       non-VAIL host sessions).
//!
//! # Documented limits
//! - Strictly guest-local: backed by real `QueryPerformanceCounter` stamps
//!   measured inside `user32::input::touch` during guest touch/pen frame
//!   injection (`InputProcessorStartQPC` at `+0x18`, `GenerateMessagesQPC` at
//!   `+0x30`) and owning-thread message retrieval (`AppInputRetrieveQPC` at
//!   `+0x38`).
//! - Stages that do not exist in the guest-local injection pipeline
//!   (`RimFrameStartQPC`, `RimFrameQueuedQPC`, `RimSignalReadCompleteQPC`,
//!   `IsmSendQPC`, `GestureTargetingSendQPC`, and `vailFrameTimes[10]`) are
//!   honestly reported as `0` with no invented or duplicated timestamps.
//! - Guest pointer frames are non-coalesced (`POINTER_INFO.historyCount == 1`),
//!   so `historyCount > 1` fails with `ERROR_INVALID_PARAMETER (87)` after
//!   validating the full `historyCount * 144` writable buffer probe.

use crate::kernel32::memory;
use crate::types::{BOOL, FALSE, TRUE};
use crate::user32::{e, guest, input, set_error};

/// Byte size of one `TELEMETRY_POINTER_FRAME_TIMES` record (`18 * u64`).
pub const POINTER_FRAME_TIMES_SIZE: usize = 0x90;

const MAX_HISTORY_COUNT: u32 = 100;
const MOUSE_POINTER_ID: u32 = 1;

const OFF_INPUT_PROCESSOR_START_QPC: usize = 0x18;
const OFF_GENERATE_MESSAGES_QPC: usize = 0x30;
const OFF_APP_INPUT_RETRIEVE_QPC: usize = 0x38;

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

/// Retrieves measured QPC pipeline timestamps for the calling thread's current
/// retrieved pointer frame (`win32kbase.sys!NtUserGetPointerFrameTimes` RVA
/// `0xc9900`, `CTouchProcessor::GetPointerFrameTimesInternal` RVA `0xc99fc`).
pub unsafe extern "win64" fn NtUserGetPointerFrameTimes(
    pointer_id: u32,
    history_count: u32,
    frame_times: *mut u8,
) -> BOOL {
    if pointer_id == 0
        || (pointer_id >> 16) != 0
        || history_count == 0
        || history_count > MAX_HISTORY_COUNT
        || frame_times.is_null()
        || pointer_id == MOUSE_POINTER_ID
    {
        return fail(e::INVALID_PARAMETER);
    }

    let Some(total_bytes) = (history_count as usize).checked_mul(POINTER_FRAME_TIMES_SIZE) else {
        return fail(e::NOACCESS);
    };
    let addr = frame_times as usize;
    if (addr & 3) != 0 || !guest::valid(addr, total_bytes, true) {
        return fail(e::NOACCESS);
    }

    let Ok((available_history, input_start_qpc, generate_msg_qpc, app_retrieve_qpc)) =
        input::current_pointer_frame_times(pointer_id)
    else {
        return fail(e::INVALID_PARAMETER);
    };
    if history_count != 1 || history_count > available_history {
        return fail(e::INVALID_PARAMETER);
    }

    let mut rec = [0u8; POINTER_FRAME_TIMES_SIZE];
    rec[OFF_INPUT_PROCESSOR_START_QPC..OFF_INPUT_PROCESSOR_START_QPC + 8]
        .copy_from_slice(&input_start_qpc.to_le_bytes());
    rec[OFF_GENERATE_MESSAGES_QPC..OFF_GENERATE_MESSAGES_QPC + 8]
        .copy_from_slice(&generate_msg_qpc.to_le_bytes());
    rec[OFF_APP_INPUT_RETRIEVE_QPC..OFF_APP_INPUT_RETRIEVE_QPC + 8]
        .copy_from_slice(&app_retrieve_qpc.to_le_bytes());

    if memory::write_guest_io_bytes(frame_times, &rec).is_err() {
        return fail(e::NOACCESS);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::time::QueryPerformanceCounter;
    use crate::misc::win32u::{NtUserInjectPointerInput, NtUserRemoveInjectionDevice};
    use crate::teb;
    use crate::types::{HANDLE, HWND};
    use crate::user32::{
        class, message, misc, window, wm, ws, MSG, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;
    const POINTER_FEEDBACK_NONE: u32 = 3;

    const WM_POINTERUPDATE: u32 = 0x0245;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERENTER: u32 = 0x0249;
    const WM_POINTERLEAVE: u32 = 0x024a;

    #[repr(align(16))]
    struct AlignedBuf<const N: usize>([u8; N]);

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn qpc() -> u64 {
        let mut v = 0i64;
        assert_eq!(QueryPerformanceCounter(&mut v), TRUE);
        v as u64
    }

    unsafe fn spin_qpc_advance(from: u64) -> u64 {
        let mut now = qpc();
        for _ in 0..100_000 {
            if now > from {
                break;
            }
            std::hint::spin_loop();
            now = qpc();
        }
        now
    }

    fn rd_u64(buf: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    fn assert_unsupported_fields_zero(rec: &[u8]) {
        assert_eq!(rec.len(), POINTER_FRAME_TIMES_SIZE);
        for off in [0x00usize, 0x08, 0x10, 0x20, 0x28] {
            assert_eq!(rd_u64(rec, off), 0, "expected zero at offset {off:#x}");
        }
        for off in (0x40..POINTER_FRAME_TIMES_SIZE).step_by(8) {
            assert_eq!(rd_u64(rec, off), 0, "expected zero vail field at offset {off:#x}");
        }
    }

    fn build_touch_info(id: u32, x: i32, y: i32, flags: u32) -> [u8; 144] {
        let mut buf = [0u8; 144];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[4..8].copy_from_slice(&id.to_le_bytes());
        buf[12..16].copy_from_slice(&flags.to_le_bytes());
        buf[32..36].copy_from_slice(&x.to_le_bytes());
        buf[36..40].copy_from_slice(&y.to_le_bytes());
        buf[100..104].copy_from_slice(&7u32.to_le_bytes());
        buf[104..108].copy_from_slice(&(x - 2).to_le_bytes());
        buf[108..112].copy_from_slice(&(y - 2).to_le_bytes());
        buf[112..116].copy_from_slice(&(x + 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y + 2).to_le_bytes());
        buf[136..140].copy_from_slice(&90u32.to_le_bytes());
        buf[140..144].copy_from_slice(&512u32.to_le_bytes());
        buf
    }

    fn build_pen_pti(x: i32, y: i32, flags: u32, pressure: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        buf[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&1u32.to_le_bytes());
        buf[112..116].copy_from_slice(&pressure.to_le_bytes());
        buf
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
            ws::POPUP | ws::VISIBLE,
            24,
            24,
            260,
            200,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        (h, cls)
    }

    #[test]
    fn pointer_frame_times_touch_pen_multicontact_and_monotonic_frames() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (hwnd, cls) = make_window("ndu207_live_wnd");
            assert_eq!(input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE), TRUE);

            // Inject a 2-contact touch DOWN frame.
            let mut down = [0u8; 144 * 2];
            down[0..144].copy_from_slice(&build_touch_info(1, 70, 80, 0x10006));
            down[144..288].copy_from_slice(&build_touch_info(2, 110, 90, 0x10006));
            let t_before_inject = qpc();
            assert_eq!(input::InjectTouchInput(2, down.as_ptr()), TRUE);
            let t_after_inject = qpc();

            // Advance QPC before retrieving so AppInputRetrieveQPC is genuinely later.
            let t_before_peek1 = spin_qpc_advance(t_after_inject);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pid1 = (msg.wparam & 0xFFFF) as u32;
            assert!((2..=0xFFFF).contains(&pid1));

            // 4-byte aligned (not 8-byte aligned!) output buffer with canary guards;
            // LastError must be preserved on success.
            let mut raw4 = AlignedBuf([0xCCu8; POINTER_FRAME_TIMES_SIZE + 8]);
            set_error(0x1357_2468);
            assert_eq!(
                NtUserGetPointerFrameTimes(pid1, 1, raw4.0.as_mut_ptr().add(4)),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1357_2468);
            assert_eq!(&raw4.0[0..4], &[0xCC; 4]);
            assert_eq!(&raw4.0[POINTER_FRAME_TIMES_SIZE + 4..], &[0xCC; 4]);

            let rec1 = &raw4.0[4..4 + POINTER_FRAME_TIMES_SIZE];
            assert_unsupported_fields_zero(rec1);
            let start1 = rd_u64(rec1, OFF_INPUT_PROCESSOR_START_QPC);
            let gen1 = rd_u64(rec1, OFF_GENERATE_MESSAGES_QPC);
            let app1 = rd_u64(rec1, OFF_APP_INPUT_RETRIEVE_QPC);
            assert!(start1 >= t_before_inject && start1 <= gen1);
            assert!(gen1 <= t_after_inject);
            assert!(app1 >= t_before_peek1 && app1 >= gen1);

            // Retrieve the second contact of the same frame after QPC advances:
            // InputProcessorStartQPC & GenerateMessagesQPC match the shared frame,
            // while AppInputRetrieveQPC advances to the new retrieval timestamp.
            let _ = spin_qpc_advance(app1);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pid2 = (msg.wparam & 0xFFFF) as u32;
            assert_ne!(pid2, pid1);

            let mut rec2 = AlignedBuf([0xAAu8; POINTER_FRAME_TIMES_SIZE]);
            assert_eq!(NtUserGetPointerFrameTimes(pid2, 1, rec2.0.as_mut_ptr()), TRUE);
            assert_unsupported_fields_zero(&rec2.0);
            assert_eq!(rd_u64(&rec2.0, OFF_INPUT_PROCESSOR_START_QPC), start1);
            assert_eq!(rd_u64(&rec2.0, OFF_GENERATE_MESSAGES_QPC), gen1);
            let app2 = rd_u64(&rec2.0, OFF_APP_INPUT_RETRIEVE_QPC);
            assert!(app2 > app1);

            // Sibling pointer ID in the same retrieved frame remains queryable and
            // SkipPointerFrameMessages / discard_pointer_frame preserves current frame.
            assert_eq!(input::discard_pointer_frame(pid2), TRUE);
            let mut rec_sib = AlignedBuf([0x55u8; POINTER_FRAME_TIMES_SIZE]);
            assert_eq!(NtUserGetPointerFrameTimes(pid1, 1, rec_sib.0.as_mut_ptr()), TRUE);
            assert_eq!(rec_sib.0, rec2.0);

            // Inject a second frame (UPDATE) after QPC advances: all 3 measured fields advance.
            let _ = spin_qpc_advance(app2);
            let mut upd = [0u8; 144 * 2];
            upd[0..144].copy_from_slice(&build_touch_info(1, 74, 84, 0x20006));
            upd[144..288].copy_from_slice(&build_touch_info(2, 114, 94, 0x20006));
            assert_eq!(input::InjectTouchInput(2, upd.as_ptr()), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERUPDATE, WM_POINTERUPDATE, message::PM_REMOVE),
                TRUE
            );
            let mut rec_upd = AlignedBuf([0u8; POINTER_FRAME_TIMES_SIZE]);
            assert_eq!(NtUserGetPointerFrameTimes(pid1, 1, rec_upd.0.as_mut_ptr()), TRUE);
            assert_unsupported_fields_zero(&rec_upd.0);
            let start_upd = rd_u64(&rec_upd.0, OFF_INPUT_PROCESSOR_START_QPC);
            let gen_upd = rd_u64(&rec_upd.0, OFF_GENERATE_MESSAGES_QPC);
            let app_upd = rd_u64(&rec_upd.0, OFF_APP_INPUT_RETRIEVE_QPC);
            assert!(start_upd > gen1 && gen_upd >= start_upd && app_upd >= gen_upd);

            // Finish touch contacts cleanly (UP).
            let mut up = [0u8; 144 * 2];
            up[0..144].copy_from_slice(&build_touch_info(1, 74, 84, 0x40000));
            up[144..288].copy_from_slice(&build_touch_info(2, 114, 94, 0x40000));
            assert_eq!(input::InjectTouchInput(2, up.as_ptr()), TRUE);
            while message::PeekMessageW(&mut msg, hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE, message::PM_REMOVE) != FALSE {}

            // Synthetic pen device also produces genuine measured frame times.
            let screen = misc::virtual_screen();
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE) as HANDLE;
            assert!(!pen_dev.is_null());
            let pen_down = build_pen_pti(90 - screen.left, 90 - screen.top, 0x10006, 700);
            let t_pen = qpc();
            assert_eq!(NtUserInjectPointerInput(pen_dev, pen_down.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pen_pid = (msg.wparam & 0xFFFF) as u32;
            let mut rec_pen = AlignedBuf([0x77u8; POINTER_FRAME_TIMES_SIZE]);
            assert_eq!(NtUserGetPointerFrameTimes(pen_pid, 1, rec_pen.0.as_mut_ptr()), TRUE);
            assert_unsupported_fields_zero(&rec_pen.0);
            let pen_start = rd_u64(&rec_pen.0, OFF_INPUT_PROCESSOR_START_QPC);
            let pen_gen = rd_u64(&rec_pen.0, OFF_GENERATE_MESSAGES_QPC);
            let pen_app = rd_u64(&rec_pen.0, OFF_APP_INPUT_RETRIEVE_QPC);
            assert!(pen_start >= t_pen && pen_gen >= pen_start && pen_app >= pen_gen);

            let pen_up = build_pen_pti(90 - screen.left, 90 - screen.top, 0x40000, 0);
            assert_eq!(NtUserInjectPointerInput(pen_dev, pen_up.as_ptr(), 1), TRUE);
            while message::PeekMessageW(&mut msg, hwnd, WM_POINTERUPDATE, WM_POINTERLEAVE, message::PM_REMOVE) != FALSE {}
            assert_eq!(NtUserRemoveInjectionDevice(pen_dev), TRUE);

            // Retrieving a non-pointer message clears the thread's active pointer frame.
            assert_eq!(message::PostMessageW(hwnd, wm::USER + 7, 0, 0), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, wm::USER + 7, wm::USER + 7, message::PM_REMOVE),
                TRUE
            );
            let mut stale = AlignedBuf([0xEEu8; POINTER_FRAME_TIMES_SIZE]);
            assert_eq!(NtUserGetPointerFrameTimes(pen_pid, 1, stale.0.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(stale.0, [0xEEu8; POINTER_FRAME_TIMES_SIZE]);

            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn pointer_frame_times_validation_bounds_alignment_ownership_and_guards() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (hwnd, cls) = make_window("ndu207_neg_wnd");
            assert_eq!(input::InitializeTouchInjection(2, POINTER_FEEDBACK_NONE), TRUE);

            let down = build_touch_info(1, 80, 80, 0x10006);
            assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pid = (msg.wparam & 0xFFFF) as u32;

            // Parameter validation precedes ProbeForWrite (even with bogus ptr 0x1).
            let bogus_ptr = 1usize as *mut u8;
            for (bad_id, bad_cnt, bad_ptr) in [
                (0u32, 1u32, bogus_ptr),
                (MOUSE_POINTER_ID, 1u32, bogus_ptr),
                (0x0001_0000u32 | pid, 1u32, bogus_ptr),
                (pid, 0u32, bogus_ptr),
                (pid, MAX_HISTORY_COUNT + 1, bogus_ptr),
                (pid, 1u32, null_mut()),
            ] {
                assert_eq!(NtUserGetPointerFrameTimes(bad_id, bad_cnt, bad_ptr), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            }

            // Misaligned buffers (+1, +2, +3) fail ProbeForWrite(..., 4) with ERROR_NOACCESS.
            let mut unaligned = AlignedBuf([0x99u8; POINTER_FRAME_TIMES_SIZE + 8]);
            for off in [1usize, 2, 3] {
                assert_eq!(
                    NtUserGetPointerFrameTimes(pid, 1, unaligned.0.as_mut_ptr().add(off)),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::NOACCESS);
            }
            assert_eq!(unaligned.0, [0x99u8; POINTER_FRAME_TIMES_SIZE + 8]);

            // Virtual memory guard tests: PAGE_READONLY, PAGE_NOACCESS, exact-fit, straddle.
            let ro_page = memory::VirtualAlloc(null_mut(), GUARD_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            let pair = memory::VirtualAlloc(null_mut(), GUARD_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null() && !pair.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(ro_page, GUARD_STRIDE, PAGE_READONLY, &mut old_prot), TRUE);
            let guard_page = pair.cast::<u8>().add(GUARD_STRIDE);
            assert_eq!(
                memory::VirtualProtect(guard_page.cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            assert_eq!(NtUserGetPointerFrameTimes(pid, 1, ro_page.cast()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(NtUserGetPointerFrameTimes(pid, 1, guard_page), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            // ProbeForWrite runs BEFORE pointer lookup: unknown valid u16 ID + RO -> ERROR_NOACCESS.
            assert_eq!(NtUserGetPointerFrameTimes(0x2345, 1, ro_page.cast()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            // Straddle RW -> PAGE_NOACCESS (4-byte aligned at guard - 140) -> ERROR_NOACCESS, untouched.
            let straddle = guard_page.sub(POINTER_FRAME_TIMES_SIZE - 4);
            std::ptr::write_bytes(straddle, 0xAB, POINTER_FRAME_TIMES_SIZE - 4);
            assert_eq!(NtUserGetPointerFrameTimes(pid, 1, straddle), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            for i in 0..(POINTER_FRAME_TIMES_SIZE - 4) {
                assert_eq!(*straddle.add(i), 0xAB);
            }

            // Exact fit before PAGE_NOACCESS (guard - 144) succeeds for historyCount == 1,
            // while historyCount == 2 at the same address fails ProbeForWrite with ERROR_NOACCESS.
            let exact_fit = guard_page.sub(POINTER_FRAME_TIMES_SIZE);
            assert_eq!(NtUserGetPointerFrameTimes(pid, 2, exact_fit), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(NtUserGetPointerFrameTimes(pid, 1, exact_fit), TRUE);

            // Requesting historyCount > available (1) on a valid writable buffer fails with
            // ERROR_INVALID_PARAMETER and leaves the buffer untouched.
            let mut multi = AlignedBuf([0xDDu8; POINTER_FRAME_TIMES_SIZE * 2]);
            assert_eq!(NtUserGetPointerFrameTimes(pid, 2, multi.0.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(multi.0, [0xDDu8; POINTER_FRAME_TIMES_SIZE * 2]);

            // Unknown pointer ID on a valid writable buffer fails with ERROR_INVALID_PARAMETER.
            assert_eq!(NtUserGetPointerFrameTimes(0x2345, 1, multi.0.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Cross-thread isolation: a different thread cannot read this thread's active frame.
            let foreign = std::thread::spawn(move || {
                let mut fbuf = AlignedBuf([0x44u8; POINTER_FRAME_TIMES_SIZE]);
                let ok = NtUserGetPointerFrameTimes(pid, 1, fbuf.0.as_mut_ptr());
                (ok, teb::last_error(), fbuf.0[OFF_INPUT_PROCESSOR_START_QPC])
            })
            .join()
            .unwrap();
            assert_eq!(foreign, (FALSE, e::INVALID_PARAMETER, 0x44));

            // Destroying the owning window invalidates live ownership immediately.
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let mut dead_buf = AlignedBuf([0x33u8; POINTER_FRAME_TIMES_SIZE]);
            assert_eq!(NtUserGetPointerFrameTimes(pid, 1, dead_buf.0.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(dead_buf.0, [0x33u8; POINTER_FRAME_TIMES_SIZE]);

            assert_eq!(memory::VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(memory::VirtualFree(pair, 0, MEM_RELEASE), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
