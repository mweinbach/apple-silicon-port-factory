//! Verified Win64 `dcomp.dll` ordinal-only (`-noname`) forwarder/thunk exports
//! (`dcomp::ord307`):
//! - `#1019` (`dcomp_ord_1019`, export forwarder `win32u.NtCreateCompositionInputSink`)
//! - `#1028` (`dcomp_ord_1028`, export forwarder `win32u.NtDesktopCaptureBits`)
//! - `#1033` (`dcomp_ord_1033`, direct IAT tail-jump `win32u.dll!NtVisualCaptureBits`)
//!
//! # Primary factual ABI & binary evidence (static read-only PE + PDB inspection)
//! - Retail x64 Windows 10 `10.0.17763.592` `dcomp.dll`
//!   (SHA-256 `0ae9af544fdc5ba624f3dbd8a9ca3ed72ac293cdeaae1ccd5c4b104231115b54`,
//!   `ImageBase 0x180000000`, RSDS `dcomp.pdb 127D433736066D1C21F2B1B09140E23E1`,
//!   export directory `0x18d6f0..0x18e860`):
//!   - `#1019` (RVA `0x18e81d`, ordinal-only): PE export forwarder
//!     `"win32u.NtCreateCompositionInputSink"`.
//!   - `#1028` (RVA `0x18e841`, ordinal-only): PE export forwarder
//!     `"win32u.NtDesktopCaptureBits"`.
//!   - `#1033` (RVA `0x06dc30`, ordinal-only): 6-byte direct IAT tail-jump
//!     `ff 25 62 60 0f 00` (`jmp qword ptr [0x180163c98]`) ->
//!     `win32u.dll!NtVisualCaptureBits` (also called internally at `0x9e2cc`).
//! - Corroborated `win32u.dll` / `win32k.sys` / `win32kbase.sys` targets across
//!   retail builds `16299`, `17763`, `18362`, `19041`, `22000`, `22621`, `26100`:
//!   - `NtCreateCompositionInputSink(params: *const u8, out_handle: *mut HANDLE) -> NTSTATUS`
//!     (`win32u::sink68`, V1 `0xe8` / V2 `0x120` / V3 `0x128` descriptors,
//!     checked unaligned guest I/O, live `CompositionInputSinkObject` handles).
//!   - `NtDesktopCaptureBits(display_id: *const u64, x: i32, y: i32, width: u32, height: u32, format: u32, event_handle: HANDLE, section_handle: HANDLE) -> NTSTATUS`
//!     (`win32u::cap171`, matching `teb::OS_BUILD = 19045` `const LUID *` ABI,
//!     checked unaligned 8-byte LUID read, live guest window compositing).
//!   - `NtVisualCaptureBits(channel: u32, visual: u32, x: i32, y: i32, width: u32, height: u32, format: u32, event_handle: HANDLE, section_handle: HANDLE) -> NTSTATUS`
//!     (`win32u::cap171`, identical 9-argument ABI across `17763..26100`, live
//!     `batch132` visual capture queued to `NtDCompositionCommitChannel` /
//!     `NtDCompositionDestroyChannel`).
//! - Wine 12 `third_party/wine-12/dlls/dcomp/dcomp.spec`:
//!   `1019 stub @`, `1028 stub @`, `1033 stub @`.
//!
//! See `effect463` for the post-17763 shared-visual thunk at `#1040`.
//!
//! # Withheld ordinal
//! - `#1042` (RVA `0x0ae690` in `dcomp.dll` `10.0.17763.592`): 9-byte function
//!   `mov dword ptr [0x18019a73c], ecx; xor eax, eax; ret`. Its sole consumer in
//!   `dcomp.dll` (`0x1800bbf58`, `wrtcompositor.cpp`
//!   `Compositor::CreateTargetForCurrentView`) switches between `CoreWindow`
//!   resolution (`0x1800bc210`) and private internal compositor callout hooks
//!   (`0x1800bbfec`, `"Begin callout counts"` / `"End callout counts"`).
//!   `dcomp::composition` marks `CreateTargetForCurrentView` as `unavailable`,
//!   so `#1042` would mutate an unobserved global and return fake `S_OK`.
//!
//! # Documented limits
//! - Inherits the strictly guest-local scope of `win32u::sink68` and
//!   `win32u::cap171`: process-local composition input sinks, guest desktop
//!   window pixels only, and hierarchy-only `batch132` visual captures; never
//!   reads host macOS surfaces or invokes guest callbacks.

pub(super) use crate::misc::win32u::{
    NtCreateCompositionInputSink as dcomp_ord_1019,
    NtDesktopCaptureBits as dcomp_ord_1028,
    NtVisualCaptureBits as dcomp_ord_1033,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::kernel32::file::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, INVALID_HANDLE_VALUE,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::process::GetCurrentProcessId;
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, DuplicateHandle, ResetEvent, WaitForSingleObject,
    };
    use crate::misc::dwmapi::DwmSetWindowAttribute;
    use crate::misc::gdi32::{CreateSolidBrush, DeleteObject, PatBlt, SelectObject};
    use crate::misc::win32u::{
        NtCloseCompositionInputSink, NtDCompositionCommitChannel,
        NtDCompositionCreateAndBindSharedSection, NtDCompositionCreateChannel,
        NtDCompositionDestroyChannel, NtDCompositionProcessChannelBatchBuffer,
        NtDuplicateCompositionInputSink, NtQueryCompositionInputIsImplicit,
        NtQueryCompositionInputQueueAndTransform, NtQueryCompositionInputSink,
        NtQueryCompositionInputSinkLuid, NtQueryCompositionInputSinkViewId,
    };
    use crate::ntdll::{
        STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
        STATUS_INVALID_PARAMETER, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
    };
    use crate::teb;
    use crate::types::{FALSE, HANDLE, HWND, S_OK, TRUE};
    use crate::user32::{class, window, ws, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const PAGE_STRIDE: usize = 0x4000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const FILE_MAP_WRITE: u32 = 0x0002;
    const FILE_MAP_READ: u32 = 0x0004;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const PATCOPY: u32 = 0x00F0_0021;
    const DWMWA_CLOAK: u32 = 13;

    const DEFAULT_DESKTOP_LUID: u64 = 0xFFFF_FFFE_0000_0000;
    const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
    const DXGI_FORMAT_R8_UNORM: u32 = 61;
    const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;

    const SINK_V1_SIZE: usize = 0xe8;
    const SINK_V2_SIZE: usize = 0x120;
    const SINK_V3_SIZE: usize = 0x128;
    const QUEUE_SIZE: usize = 0x38;
    const QUERY_V2_SIZE: usize = 0x18;
    const TRANSFORM_SIZE: usize = 0x40;

    const CIQ_NONE: u32 = 0;
    const CIQ_MESSAGE: u32 = 1;
    const CIQ_WINDOW: u32 = 2;
    const CIQ_COREMESSAGING: u32 = 3;

    struct TestWindow(HWND);

    impl TestWindow {
        unsafe fn new(class_name: &str, x: i32, y: i32, w: i32, h: i32, colorref: u32) -> Self {
            let name = crate::strings::to_wide_z(class_name);
            if class::find(&class::ClassName::Name(class_name.into())).is_none() {
                let mut wc: class::WNDCLASS = std::mem::zeroed();
                wc.class_name = name.as_ptr() as usize;
                wc.wndproc = WNDPROC_HANDLE_DEF_WINDOW_W;
                assert_ne!(class::RegisterClassW(&wc), 0);
            }
            let hwnd = window::CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                ws::POPUP | ws::VISIBLE,
                x,
                y,
                w,
                h,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            let hdc = window::GetWindowDC(hwnd);
            assert_ne!(hdc, 0);
            let brush = CreateSolidBrush(colorref);
            assert_ne!(brush, 0);
            let old = SelectObject(hdc, brush);
            assert_ne!(PatBlt(hdc, 0, 0, w, h, PATCOPY), FALSE);
            let _ = SelectObject(hdc, old);
            let _ = DeleteObject(brush);
            let _ = window::ReleaseDC(hwnd, hdc);
            Self(hwnd)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = window::DestroyWindow(self.0);
            }
        }
    }

    fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u64_le(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    fn set_queue_slot(buf: &mut [u8], slot: usize, qtype: u32, hwnd: HWND, payload: &[u8; 0x28]) {
        let base = 0x08 + slot * QUEUE_SIZE;
        write_u32_le(buf, base, qtype);
        write_u32_le(buf, base + 4, 0);
        write_u64_le(buf, base + 8, hwnd as usize as u64);
        buf[base + 0x10..base + 0x38].copy_from_slice(payload);
    }

    unsafe fn make_section(protect: u32, size: u32) -> HANDLE {
        let h = CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), protect, 0, size, null());
        assert!(!h.is_null());
        h
    }

    unsafe fn fill_section(sec: HANDLE, size: usize, byte: u8) {
        let view = MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, size);
        assert!(!view.is_null());
        std::ptr::write_bytes(view.cast::<u8>(), byte, size);
        assert_ne!(UnmapViewOfFile(view), FALSE);
    }

    unsafe fn read_section(sec: HANDLE, size: usize) -> Vec<u8> {
        let view = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, size);
        assert!(!view.is_null());
        let out = std::slice::from_raw_parts(view.cast::<u8>(), size).to_vec();
        assert_ne!(UnmapViewOfFile(view), FALSE);
        out
    }

    unsafe fn create_batch_visual(cid: u32, map: *mut c_void, id: u32) {
        let words: [u32; 4] = [2, id, 0xB5, 0];
        for (i, w) in words.iter().enumerate() {
            map.cast::<u8>()
                .add(i * 4)
                .copy_from_nonoverlapping(w.to_le_bytes().as_ptr(), 4);
        }
        let mut processed = 0u32;
        let mut has_del = 0xAAu8;
        assert_eq!(
            NtDCompositionProcessChannelBatchBuffer(cid, 16, &mut processed, &mut has_del),
            STATUS_SUCCESS
        );
        assert_eq!(processed, 1);
    }

    #[test]
    fn ord_1019_creates_live_input_sinks_with_odd_alignment_guard_pages_and_interop() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let win = TestWindow::new("Ord307SinkWin", 10, 10, 32, 32, 0x0011_2233);
            let pid = GetCurrentProcessId();

            // Guard-page pair (RW + NOACCESS) and read-only output page.
            let pair = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(pair.cast::<u8>().add(PAGE_STRIDE).cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            assert_ne!(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &mut old_prot), FALSE);

            let mut v3 = [0u8; SINK_V3_SIZE];
            write_u32_le(&mut v3, 0x00, SINK_V3_SIZE as u32);
            write_u32_le(&mut v3, 0x04, 0x3070_0001);
            let mut p_win = [0u8; 0x28];
            for (i, b) in p_win.iter_mut().enumerate() {
                *b = (0x10 + i) as u8;
            }
            let mut p_core = [0u8; 0x28];
            p_core[0..4].copy_from_slice(&pid.to_le_bytes());
            p_core[4..8].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
            set_queue_slot(&mut v3, 0, CIQ_NONE, null_mut(), &[0u8; 0x28]);
            set_queue_slot(&mut v3, 1, CIQ_MESSAGE, null_mut(), &[0u8; 0x28]);
            set_queue_slot(&mut v3, 2, CIQ_WINDOW, win.0, &p_win);
            set_queue_slot(&mut v3, 3, CIQ_COREMESSAGING, win.0, &p_core);
            set_queue_slot(&mut v3, 4, CIQ_WINDOW, win.0, &p_win);
            write_u32_le(&mut v3, 0x120, 0);

            teb::set_last_error(0x3070_1019);
            let mut sentinel_h: HANDLE = 0x1234_5678usize as HANDLE;

            // Negative & guard-page checks.
            assert_eq!(dcomp_ord_1019(null(), &mut sentinel_h), STATUS_INVALID_PARAMETER);
            assert_eq!(dcomp_ord_1019(v3.as_ptr(), null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                dcomp_ord_1019(pair.cast::<u8>().add(PAGE_STRIDE), &mut sentinel_h),
                STATUS_ACCESS_VIOLATION
            );
            // Straddling descriptor with valid cbSize header in RW page, tail in NOACCESS page.
            let straddle = pair.cast::<u8>().add(PAGE_STRIDE - 16);
            straddle.copy_from_nonoverlapping((SINK_V3_SIZE as u32).to_le_bytes().as_ptr(), 4);
            assert_eq!(dcomp_ord_1019(straddle, &mut sentinel_h), STATUS_ACCESS_VIOLATION);
            assert_eq!(dcomp_ord_1019(v3.as_ptr(), ro_page.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(sentinel_h, 0x1234_5678usize as HANDLE);

            let mut bad = v3;
            write_u32_le(&mut bad, 0x00, 0x100);
            assert_eq!(dcomp_ord_1019(bad.as_ptr(), &mut sentinel_h), STATUS_INVALID_PARAMETER);
            let mut bad_q = v3;
            set_queue_slot(&mut bad_q, 1, 4, win.0, &p_win);
            assert_eq!(dcomp_ord_1019(bad_q.as_ptr(), &mut sentinel_h), STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), 0x3070_1019);

            // Odd-aligned V3 descriptor and odd-aligned out_handle with sentinel guard bytes.
            let mut odd_in = [0xA5u8; SINK_V3_SIZE + 2];
            odd_in[1..1 + SINK_V3_SIZE].copy_from_slice(&v3);
            let mut odd_out = [0x5Au8; std::mem::size_of::<HANDLE>() + 2];
            assert_eq!(
                dcomp_ord_1019(odd_in.as_ptr().add(1), odd_out.as_mut_ptr().add(1).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(odd_in[0], 0xA5);
            assert_eq!(odd_in[SINK_V3_SIZE + 1], 0xA5);
            assert_eq!(odd_out[0], 0x5A);
            assert_eq!(odd_out[std::mem::size_of::<HANDLE>() + 1], 0x5A);
            let h_v3 = usize::from_le_bytes(
                odd_out[1..1 + std::mem::size_of::<HANDLE>()].try_into().unwrap(),
            ) as HANDLE;
            assert!(!h_v3.is_null());

            // Also verify V1 (0xe8) and V2 (0x120) layouts + V3 implicit flag.
            let mut v1 = [0u8; SINK_V1_SIZE];
            write_u32_le(&mut v1, 0x00, SINK_V1_SIZE as u32);
            write_u32_le(&mut v1, 0x04, 0x3070_0002);
            set_queue_slot(&mut v1, 0, CIQ_WINDOW, win.0, &p_win);
            let mut h_v1: HANDLE = null_mut();
            assert_eq!(dcomp_ord_1019(v1.as_ptr(), &mut h_v1), STATUS_SUCCESS);

            let mut v2 = [0u8; SINK_V2_SIZE];
            write_u32_le(&mut v2, 0x00, SINK_V2_SIZE as u32);
            write_u32_le(&mut v2, 0x04, 0x3070_0003);
            set_queue_slot(&mut v2, 4, CIQ_WINDOW, win.0, &p_win);
            let mut h_v2: HANDLE = null_mut();
            assert_eq!(dcomp_ord_1019(v2.as_ptr(), &mut h_v2), STATUS_SUCCESS);

            let mut v3_imp = v3;
            write_u32_le(&mut v3_imp, 0x120, 1);
            let mut h_imp: HANDLE = null_mut();
            assert_eq!(dcomp_ord_1019(v3_imp.as_ptr(), &mut h_imp), STATUS_SUCCESS);

            // Interop with win32u query / duplicate / close syscalls.
            let mut view_id = 0u32;
            let mut luid_v3 = 0u64;
            let mut luid_v1 = 0u64;
            let mut is_imp = 99u32;
            assert_eq!(NtQueryCompositionInputSinkViewId(h_v3, &mut view_id), STATUS_SUCCESS);
            assert_eq!(view_id, 0x3070_0001);
            assert_eq!(NtQueryCompositionInputSinkLuid(h_v3, &mut luid_v3), STATUS_SUCCESS);
            assert_eq!(NtQueryCompositionInputSinkLuid(h_v1, &mut luid_v1), STATUS_SUCCESS);
            assert_ne!(luid_v3, 0);
            assert_ne!(luid_v1, 0);
            assert_ne!(luid_v3, luid_v1);
            assert_eq!(NtQueryCompositionInputIsImplicit(h_v3, &mut is_imp), STATUS_SUCCESS);
            assert_eq!(is_imp, 0);
            assert_eq!(NtQueryCompositionInputIsImplicit(h_imp, &mut is_imp), STATUS_SUCCESS);
            assert_eq!(is_imp, 1);

            let mut qbuf = [0u8; QUERY_V2_SIZE];
            write_u32_le(&mut qbuf, 0, QUERY_V2_SIZE as u32);
            assert_eq!(NtQueryCompositionInputSink(h_v3, qbuf.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&qbuf, 0x04), CIQ_NONE);
            assert_eq!(read_u32_le(&qbuf, 0x08), CIQ_MESSAGE);
            assert_eq!(read_u32_le(&qbuf, 0x0c), CIQ_WINDOW);
            assert_eq!(read_u32_le(&qbuf, 0x10), CIQ_COREMESSAGING);
            assert_eq!(read_u32_le(&qbuf, 0x14), CIQ_WINDOW);

            let mut q_out = [0u8; QUEUE_SIZE];
            let mut xform = [0u8; TRANSFORM_SIZE];
            assert_eq!(
                NtQueryCompositionInputQueueAndTransform(h_v3, 4, q_out.as_mut_ptr(), xform.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read_u32_le(&q_out, 0), CIQ_COREMESSAGING);
            assert_eq!(&q_out[0x10..0x38], &p_core);
            assert_eq!(read_u32_le(&xform, 0), 1.0f32.to_bits());
            assert_eq!(read_u32_le(&xform, 60), 1.0f32.to_bits());

            // Duplicate keeps sink alive after original closes.
            let mut h_dup: HANDLE = null_mut();
            assert_eq!(NtDuplicateCompositionInputSink(h_v3, &mut h_dup), STATUS_SUCCESS);
            assert_ne!(h_dup, h_v3);
            assert_eq!(NtCloseCompositionInputSink(h_v3), STATUS_SUCCESS);
            assert_eq!(NtQueryCompositionInputSinkLuid(h_v3, &mut luid_v1), STATUS_INVALID_HANDLE);
            let mut luid_dup = 0u64;
            assert_eq!(NtQueryCompositionInputSinkLuid(h_dup, &mut luid_dup), STATUS_SUCCESS);
            assert_eq!(luid_dup, luid_v3);

            assert_eq!(NtCloseCompositionInputSink(h_dup), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(h_v1), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(h_v2), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(h_imp), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x3070_1019);

            assert_ne!(VirtualFree(ro_page, 0, MEM_RELEASE), FALSE);
            assert_ne!(VirtualFree(pair, 0, MEM_RELEASE), FALSE);
        }
    }

    #[test]
    fn ord_1028_captures_live_guest_desktop_zorder_cloaking_formats_and_guard_pages() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            let sec_rw = make_section(PAGE_READWRITE, 4096);
            let sec_ro = make_section(PAGE_READONLY, 4096);
            let mut sec_dup_ro: HANDLE = null_mut();
            assert_ne!(
                DuplicateHandle(
                    CURRENT_PROCESS,
                    sec_rw,
                    CURRENT_PROCESS,
                    &mut sec_dup_ro,
                    FILE_MAP_READ,
                    FALSE,
                    0,
                ),
                FALSE
            );

            let pair = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(pair.cast::<u8>().add(PAGE_STRIDE).cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );

            teb::set_last_error(0x3070_1028);

            // Negative, guard-page straddle, handle-type, and rights checks.
            assert_eq!(
                dcomp_ord_1028(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, null_mut(), sec_rw),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1028(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1028(
                    pair.cast::<u8>().add(PAGE_STRIDE).cast::<u64>(),
                    0,
                    0,
                    4,
                    4,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    ev,
                    sec_rw,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1028(
                    pair.cast::<u8>().add(PAGE_STRIDE - 4).cast::<u64>(),
                    0,
                    0,
                    4,
                    4,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    ev,
                    sec_rw,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1028(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, sec_rw, sec_rw),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                dcomp_ord_1028(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, ev),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                dcomp_ord_1028(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, CURRENT_PROCESS, sec_rw),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                dcomp_ord_1028(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec_ro),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                dcomp_ord_1028(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec_dup_ro),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(teb::last_error(), 0x3070_1028);

            // Live overlapping painted windows: back RGB(0x20,0x40,0x60), front RGB(0xAA,0xBB,0xCC).
            let _back = TestWindow::new("Ord307CapBack", 50, 50, 24, 24, 0x0060_4020);
            let front = TestWindow::new("Ord307CapFront", 60, 50, 14, 24, 0x00CC_BBAA);

            let mut odd_luid = [0x5Au8; 10];
            odd_luid[1..9].copy_from_slice(&DEFAULT_DESKTOP_LUID.to_le_bytes());
            fill_section(sec_rw, 4096, 0x77);
            assert_eq!(
                dcomp_ord_1028(
                    odd_luid.as_ptr().add(1).cast::<u64>(),
                    50,
                    50,
                    20,
                    4,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    ev,
                    sec_rw,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(odd_luid[0], 0x5A);
            assert_eq!(odd_luid[9], 0x5A);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let bgra = read_section(sec_rw, 336);
            assert_eq!(&bgra[2 * 4..3 * 4], &[0x60, 0x40, 0x20, 0xFF]);
            assert_eq!(&bgra[12 * 4..13 * 4], &[0xCC, 0xBB, 0xAA, 0xFF]);
            assert_eq!(bgra[320], 0x77);

            // Cloak front window -> back window visible at col 12 in RGBA order.
            let cloak = 1u32;
            assert_eq!(
                DwmSetWindowAttribute(front.0, DWMWA_CLOAK, (&cloak as *const u32).cast(), 4),
                S_OK
            );
            assert_ne!(ResetEvent(ev), FALSE);
            assert_eq!(
                dcomp_ord_1028(null(), 50, 50, 20, 4, DXGI_FORMAT_R8G8B8A8_UNORM, ev, sec_rw),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let rgba = read_section(sec_rw, 320);
            assert_eq!(&rgba[12 * 4..13 * 4], &[0x20, 0x40, 0x60, 0xFF]);

            // Uncloak + R8_UNORM odd width 3 -> 4-byte stride alignment and zero padding.
            let uncloak = 0u32;
            assert_eq!(
                DwmSetWindowAttribute(front.0, DWMWA_CLOAK, (&uncloak as *const u32).cast(), 4),
                S_OK
            );
            assert_ne!(ResetEvent(ev), FALSE);
            fill_section(sec_rw, 64, 0xEE);
            assert_eq!(
                dcomp_ord_1028(null(), 60, 50, 3, 2, DXGI_FORMAT_R8_UNORM, ev, sec_rw),
                STATUS_SUCCESS
            );
            let r8 = read_section(sec_rw, 16);
            assert_eq!(&r8[0..8], &[0xAA, 0xAA, 0xAA, 0x00, 0xAA, 0xAA, 0xAA, 0x00]);
            assert_eq!(r8[8], 0xEE);

            // Unknown LUID signals event without overwriting section.
            let unknown_luid = 0x1111_2222_3333_4444u64;
            assert_ne!(ResetEvent(ev), FALSE);
            fill_section(sec_rw, 64, 0xA5);
            assert_eq!(
                dcomp_ord_1028(&unknown_luid, 50, 50, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec_rw),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(read_section(sec_rw, 4)[0], 0xA5);
            assert_eq!(teb::last_error(), 0x3070_1028);

            assert_ne!(VirtualFree(pair, 0, MEM_RELEASE), FALSE);
            assert_ne!(CloseHandle(sec_dup_ro), FALSE);
            assert_ne!(CloseHandle(sec_ro), FALSE);
            assert_ne!(CloseHandle(sec_rw), FALSE);
            assert_ne!(CloseHandle(ev), FALSE);
        }
    }

    #[test]
    fn ord_1033_queues_visual_capture_and_executes_on_commit_and_teardown() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut ch: HANDLE = null_mut();
            let mut ch_sz: usize = PAGE_STRIDE;
            let mut ch_map: *mut c_void = null_mut();
            assert_eq!(
                NtDCompositionCreateChannel(&mut ch, &mut ch_sz, &mut ch_map),
                STATUS_SUCCESS
            );
            assert!(!ch.is_null() && !ch_map.is_null());
            let cid = ch as usize as u32;

            create_batch_visual(cid, ch_map, 1);
            let mut shared_sec: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid, 2, 4096, &mut shared_sec),
                STATUS_SUCCESS
            );

            let ev1 = CreateEventW(null_mut(), TRUE, FALSE, null());
            let ev2 = CreateEventW(null_mut(), TRUE, FALSE, null());
            let sec1 = make_section(PAGE_READWRITE, 4096);
            let sec2 = make_section(PAGE_READWRITE, 4096);
            let sec_ro = make_section(PAGE_READONLY, 4096);
            fill_section(sec1, 128, 0xCC);
            fill_section(sec2, 128, 0xDD);

            teb::set_last_error(0x3070_1033);

            // Negative checks.
            assert_eq!(
                dcomp_ord_1033(0, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                dcomp_ord_1033(cid, 2, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1033(cid, 99, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1033(cid, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, null_mut(), sec1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1033(cid, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec_ro),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                dcomp_ord_1033(cid, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, sec1, sec1),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // Queue #1: stays pending until commit.
            assert_eq!(
                dcomp_ord_1033(cid, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(read_section(sec1, 4)[0], 0xCC);

            // Overwrite with #2 (3x2 R8_UNORM = 8 bytes); close caller's sec2 before commit.
            assert_eq!(
                dcomp_ord_1033(cid, 1, 0, 0, 3, 2, DXGI_FORMAT_R8_UNORM, ev2, sec2),
                STATUS_SUCCESS
            );
            let mut sec2_ro: HANDLE = null_mut();
            assert_ne!(
                DuplicateHandle(
                    CURRENT_PROCESS,
                    sec2,
                    CURRENT_PROCESS,
                    &mut sec2_ro,
                    FILE_MAP_READ,
                    FALSE,
                    0,
                ),
                FALSE
            );
            assert_ne!(CloseHandle(sec2), FALSE);

            // Commit executes #2 only; #1 remains unsignaled and untouched.
            let mut batch_id = 0u32;
            let mut in_sync = 0x55u8;
            assert_eq!(
                NtDCompositionCommitChannel(ch, &mut batch_id, &mut in_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_OBJECT_0);
            assert_eq!(read_section(sec1, 4)[0], 0xCC);
            let cap2 = read_section(sec2_ro, 16);
            assert_eq!(&cap2[0..8], &[0u8; 8]);
            assert_eq!(&cap2[8..16], &[0xDDu8; 8]);

            // Pending capture signals on channel teardown, and post-destroy rejects.
            assert_eq!(
                dcomp_ord_1033(cid, 1, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_OBJECT_0);
            assert_eq!(
                dcomp_ord_1033(cid, 1, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(teb::last_error(), 0x3070_1033);

            assert_ne!(CloseHandle(sec2_ro), FALSE);
            assert_ne!(CloseHandle(sec_ro), FALSE);
            assert_ne!(CloseHandle(sec1), FALSE);
            assert_ne!(CloseHandle(ev2), FALSE);
            assert_ne!(CloseHandle(ev1), FALSE);
            assert_ne!(CloseHandle(shared_sec), FALSE);
        }
    }
}
