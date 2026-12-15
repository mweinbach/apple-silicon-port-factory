//! `win32u!NtHWCursorUpdatePointer` implementation and native tests.
//!
//! # Primary factual ABI & behavior evidence (Win11 `10.0.26100.863` retail PE + PDB)
//! - `win32kbase.sys!NtHWCursorUpdatePointer` (`0x16cd60..0x16d07d`, ImageBase `0x1c0000000`):
//!   - Signature: `(const Pos24 *pos, const Shape24 *shape) -> NTSTATUS`.
//!   - No DWM / Desktop Capture rights gate.
//!   - `Pos24` (required, 24 B): `+0x00 LUID (u64)`, `+0x08 VidPnSourceId (u32)`,
//!     `+0x0c X (i32)`, `+0x10 Y (i32)`, `+0x14 Flags (u32; bit 0 = Visible, upper bits masked)`.
//!   - `Shape24` (optional, 24 B): `+0x00 Type (u32: 1 => Color=2, 2 => MaskedColor=4)`,
//!     `+0x04 Width (u32)`, `+0x08 Height (u32)`, `+0x0c Pitch (u32)`, `+0x10 Pixels (*const u8)`.
//!   - Validation order before calling `dxgkrnl`:
//!     - `pos == NULL` or fault reading `Pos24` / `Shape24` -> `STATUS_INVALID_PARAMETER` (`0xc000000d`).
//!     - `Type` not in `{1, 2}`, `Pixels == NULL`, `Pitch > 0x1000`, `Width > (Pitch >> 2)`,
//!       `Height > 0x400` -> `STATUS_INVALID_PARAMETER` (`0xc000000d`).
//!     - `Width == 0 || Height == 0` (`PALLOCMEM(0)` returns NULL) -> `STATUS_UNSUCCESSFUL` (`0xc0000001`).
//!     - Row copy (`Width * 4` bytes per row at stride `Pitch`, repacked to `Pitch = Width * 4`,
//!       `HotSpot = (0, 0)`) fault -> `STATUS_INVALID_PARAMETER` (`0xc000000d`).
//! - `dxgkrnl.sys!DxgkWin32kSetPointerPosition` (`0x3d8ba0`) / `DxgkSetPointerPosition` (`0x29d650`),
//!   `DxgkWin32kSetPointerShape` (`0x3f87a0`) / `DxgkSetPointerShape` (`0x296e80`):
//!   - Validates adapter `LUID` and `VidPnSourceId`; rejects shape when `Visible == 0`.
//!   - Any negative `dxgkrnl` status is clamped by `NtHWCursorUpdatePointer` (`cmovsl`) to
//!     `STATUS_UNSUCCESSFUL` (`0xc0000001`).

use super::{
    deliver_hw_cursor, monitor_dimensions, resolve_monitor, PointerPosition, PointerShape,
    UNSUCCESSFUL,
};
use crate::dxgi::adapter as dxgi;
use crate::misc::win32u::kmt::{read, Result, INVALID};
use crate::kernel32::guest::{self, RecordInput};

const POS_PACKET_SIZE: usize = 0x18;
const SHAPE_PACKET_SIZE: usize = 0x18;
const HWCURSOR_TYPE_COLOR: u32 = 1;
const HWCURSOR_TYPE_MASKED_COLOR: u32 = 2;
const MAX_SHAPE_HEIGHT: u32 = 0x400;
const MAX_SHAPE_PITCH: u32 = 0x1000;

pub(super) const POINTER_SHAPE_TYPE_COLOR: u32 = 2;
pub(super) const POINTER_SHAPE_TYPE_MASKED_COLOR: u32 = 4;

unsafe fn copy_shape_pixels(
    src: *const u8,
    height: usize,
    src_pitch: usize,
    packed_pitch: usize,
) -> Result<Vec<u8>> {
    let total = packed_pitch.checked_mul(height).ok_or(UNSUCCESSFUL)?;
    let input = RecordInput::new(src as usize, packed_pitch).ok_or(INVALID)?;
    let mut dst = Vec::new();
    dst.try_reserve_exact(total).map_err(|_| UNSUCCESSFUL)?;
    dst.resize(total, 0);
    // Only copy active pixels. Padding after the last row may be inaccessible.
    let chunk = if src_pitch == packed_pitch { total } else { packed_pitch };
    for (row, bytes) in dst.chunks_exact_mut(chunk).enumerate() {
        let addr = (src as usize).checked_add(row * src_pitch).ok_or(INVALID)?;
        if !input.copy(addr as *const u8, bytes) {
            return Err(INVALID);
        }
    }
    Ok(dst)
}

pub(super) unsafe fn update_pointer(pos: *const u8, shape: *const u8) -> Result {
    if pos.is_null() {
        return Err(INVALID);
    }
    let position = guest::read::<POS_PACKET_SIZE>(pos).map_err(|_| INVALID)?;
    let pos = position.as_ptr();
    let luid = read::<u64>(pos, 0x00);
    let source_id = read::<u32>(pos, 0x08);
    let x = read::<i32>(pos, 0x0c);
    let y = read::<i32>(pos, 0x10);
    let visible = (read::<u32>(pos, 0x14) & 1) != 0;

    let parsed_shape = if shape.is_null() {
        None
    } else {
        let descriptor = guest::read::<SHAPE_PACKET_SIZE>(shape).map_err(|_| INVALID)?;
        let shape = descriptor.as_ptr();
        let raw_type = read::<u32>(shape, 0x00);
        let shape_type = match raw_type {
            HWCURSOR_TYPE_COLOR => POINTER_SHAPE_TYPE_COLOR,
            HWCURSOR_TYPE_MASKED_COLOR => POINTER_SHAPE_TYPE_MASKED_COLOR,
            _ => return Err(INVALID),
        };
        let width = read::<u32>(shape, 0x04);
        let height = read::<u32>(shape, 0x08);
        let pitch = read::<u32>(shape, 0x0c);
        let pixels_ptr = read::<*const u8>(shape, 0x10);

        if pixels_ptr.is_null()
            || pitch > MAX_SHAPE_PITCH
            || width > (pitch >> 2)
            || height > MAX_SHAPE_HEIGHT
        {
            return Err(INVALID);
        }

        let packed_pitch = width.checked_mul(4).ok_or(INVALID)?;
        let packed_len = (packed_pitch as usize)
            .checked_mul(height as usize)
            .ok_or(UNSUCCESSFUL)?;
        if packed_len == 0 {
            return Err(UNSUCCESSFUL);
        }

        let pixels = copy_shape_pixels(
            pixels_ptr,
            height as usize,
            pitch as usize,
            packed_pitch as usize,
        )?;
        Some(PointerShape {
            shape_type,
            width,
            height,
            pitch: packed_pitch,
            hot_x: 0,
            hot_y: 0,
            pixels,
        })
    };

    let live_luid = dxgi::adapter_luid();
    if luid == 0 || live_luid == 0 || luid != live_luid {
        return Err(UNSUCCESSFUL);
    }
    let monitor = resolve_monitor(source_id).map_err(|_| UNSUCCESSFUL)?;
    let (mon_w, mon_h) = monitor_dimensions(&monitor).map_err(|_| UNSUCCESSFUL)?;
    if parsed_shape.is_some() && !visible {
        return Err(UNSUCCESSFUL);
    }

    deliver_hw_cursor(
        luid,
        monitor.id,
        mon_w,
        mon_h,
        PointerPosition { x, y, visible },
        parsed_shape,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        close_adapter, create_d3d11_pair, create_shared_tex2d, fill_create_packet, open_adapter,
        DuplTestGuard, PAGE_STRIDE, TIMEOUT,
    };
    use super::super::{
        dupl_state, Context, Entry, FrameSlot, NtGdiDdDDICreateOutputDupl,
        NtGdiDdDDIDestroyOutputDupl, NtGdiDdDDIOutputDuplGetFrameInfo,
        NtGdiDdDDIOutputDuplGetMetaData, NtGdiDdDDIOutputDuplGetPointerShapeData,
        NtGdiDdDDIOutputDuplReleaseFrame, NtHWCursorUpdatePointer, SurfaceSlot, BUFFER_TOO_SMALL,
        CREATE_PACKET_SIZE, DXGI_FORMAT_B8G8R8A8_UNORM, GET_FRAME_INFO_PACKET_SIZE,
        GET_META_DATA_PACKET_SIZE, META_TYPE_DIRTY_RECTS, RELEASE_FRAME_PACKET_SIZE,
    };
    use super::*;
    use crate::d3d11::com::com_release;
    use crate::d3d11::types::misc_flag;
    use crate::kernel32::memory::{
        self, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::macos::display::monitors;
    use crate::misc::gdi32::{CreateBitmap, DeleteObject};
    use crate::misc::win32u::kmt::write;
    use crate::misc::win32u::STATUS_SUCCESS;
    use crate::teb;
    use crate::types::{FALSE, TRUE};
    use crate::user32::POINT;
    use crate::user32::cursor::{
        cursor_pos, set_cached_pos, CreateIconIndirect, DestroyCursor, GetCursor, SetCursor,
        ShowCursor, ICONINFO,
    };
    use std::ptr::{null, null_mut};
    use std::thread;

    const GET_SHAPE_PACKET_SIZE: usize = 0x38;

    unsafe fn fill_pos(p: *mut u8, luid: u64, source_id: u32, x: i32, y: i32, flags: u32) {
        write(p, 0x00, luid);
        write(p, 0x08, source_id);
        write(p, 0x0c, x);
        write(p, 0x10, y);
        write(p, 0x14, flags);
    }

    unsafe fn fill_shape(
        p: *mut u8,
        shape_type: u32,
        width: u32,
        height: u32,
        pitch: u32,
        pixels: *const u8,
    ) {
        write(p, 0x00, shape_type);
        write(p, 0x04, width);
        write(p, 0x08, height);
        write(p, 0x0c, pitch);
        write(p, 0x10, pixels);
    }

    struct CursorRestoreGuard {
        saved_cursor: usize,
        saved_pos: POINT,
        show_bumps: u32,
    }

    impl CursorRestoreGuard {
        unsafe fn new() -> Self {
            // Previous synthetic touch input can suppress even a shown cursor.
            crate::misc::win32u::suppress293::reset_cursor_suppression_for_test();
            crate::misc::win32u::glass297::reset_start_glass_for_test();
            let saved_cursor = GetCursor();
            let saved_pos = cursor_pos();
            let mut show_bumps = 0u32;
            while ShowCursor(TRUE) < 0 {
                show_bumps += 1;
            }
            show_bumps += 1;
            Self {
                saved_cursor,
                saved_pos,
                show_bumps,
            }
        }
    }

    impl Drop for CursorRestoreGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = SetCursor(self.saved_cursor);
                set_cached_pos(self.saved_pos);
                for _ in 0..self.show_bumps {
                    let _ = ShowCursor(FALSE);
                }
            }
        }
    }

    #[test]
    fn hwcursor_validation_faults_formats_and_status_codes() {
        let _guard = DuplTestGuard::new();
        unsafe {
            let luid = dxgi::adapter_luid();
            let mon_list = monitors();
            if luid == 0 || mon_list.is_empty() {
                return;
            }

            let pages = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let guard_page = pages.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    guard_page.cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );

            // 1. Null and guard-page-crossing Pos24 / Shape24 return INVALID (0xc000000d).
            let mut pos_raw = [0x11u8; POS_PACKET_SIZE + 2];
            let pos = pos_raw.as_mut_ptr().add(1); // unaligned
            let mut shape_raw = [0x22u8; SHAPE_PACKET_SIZE + 2];
            let shape = shape_raw.as_mut_ptr().add(1); // unaligned
            let px4 = [1u8, 2, 3, 4];

            fill_pos(pos, luid, 0, 10, 20, 1);
            fill_shape(shape, 1, 1, 1, 4, px4.as_ptr());

            teb::set_last_error(0x4567);
            assert_eq!(NtHWCursorUpdatePointer(null(), null()), INVALID);
            assert_eq!(NtHWCursorUpdatePointer(null(), shape), INVALID);
            assert_eq!(
                NtHWCursorUpdatePointer(pages.add(PAGE_STRIDE - POS_PACKET_SIZE + 1), null()),
                INVALID
            );
            assert_eq!(
                NtHWCursorUpdatePointer(pos, pages.add(PAGE_STRIDE - SHAPE_PACKET_SIZE + 1)),
                INVALID
            );
            assert_eq!(teb::last_error(), 0x4567);

            // 2. Format / bounds violations return INVALID (0xc000000d).
            for bad_type in [0u32, 3, 4, u32::MAX] {
                fill_shape(shape, bad_type, 1, 1, 4, px4.as_ptr());
                assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);
            }
            // Pixels == NULL fails with INVALID even when W == 0, H == 0.
            fill_shape(shape, 1, 0, 0, 0, null());
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);
            // Pitch > 0x1000 -> INVALID.
            fill_shape(shape, 1, 1, 1, MAX_SHAPE_PITCH + 4, px4.as_ptr());
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);
            // Width > Pitch >> 2 -> INVALID.
            fill_shape(shape, 1, 1, 1, 3, px4.as_ptr());
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);
            fill_shape(shape, 1, 2, 1, 4, px4.as_ptr());
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);
            fill_shape(shape, 1, 0x401, 1, MAX_SHAPE_PITCH, px4.as_ptr());
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);
            // Height > 0x400 -> INVALID even when Width == 0.
            fill_shape(shape, 1, 0, MAX_SHAPE_HEIGHT + 1, 4, px4.as_ptr());
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);

            // 3. Zero width or height with valid non-null Pixels & bounds -> UNSUCCESSFUL (0xc0000001).
            for (w, h, pitch) in [(0, 1, 0), (0, 1, 4), (1, 0, 4), (0, 0, 0)] {
                fill_shape(shape, 1, w, h, pitch, px4.as_ptr());
                assert_eq!(NtHWCursorUpdatePointer(pos, shape), UNSUCCESSFUL);
            }

            // 4. Pixel row guard-page boundary:
            //    - Tightly-packed crossing into guard page -> INVALID.
            //    - Padded stride (Pitch=16, W=1, H=2): row 0 at -20 (4 B), row 1 at -4 (4 B, ends right at guard)
            //      succeeds without reading trailing 12 B padding; 1 byte closer faults with INVALID.
            fill_shape(shape, 1, 1, 2, 4, pages.add(PAGE_STRIDE - 7));
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);

            // Pixel fault is checked before LUID/source check -> still INVALID even with bad LUID.
            fill_pos(pos, 0, 999, 0, 0, 0);
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);

            fill_pos(pos, luid, 0, 10, 20, 1);
            let padded_ok = pages.add(PAGE_STRIDE - 20);
            write(padded_ok, 0, 0x1122_3344u32);
            write(padded_ok, 16, 0x5566_7788u32);
            fill_shape(shape, 2, 1, 2, 16, padded_ok);
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), STATUS_SUCCESS);

            fill_shape(shape, 2, 1, 2, 16, pages.add(PAGE_STRIDE - 19));
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), INVALID);

            // 5. PAGE_READONLY Pos24, Shape24, and Pixels all succeed cleanly.
            let ro_pos = pages.add(0x00);
            let ro_shape = pages.add(0x40);
            let ro_px = pages.add(0x80);
            fill_pos(ro_pos, luid, 0, -5, 15, 0xffff_ffff);
            write(ro_px, 0, [9u8, 8, 7, 6]);
            fill_shape(ro_shape, 1, 1, 1, 4, ro_px);
            assert_ne!(
                memory::VirtualProtect(pages.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtHWCursorUpdatePointer(ro_pos, ro_shape), STATUS_SUCCESS);
            assert_eq!(NtHWCursorUpdatePointer(ro_pos, null()), STATUS_SUCCESS);

            // 6. Bad LUID, bad VidPnSourceId, and shape-with-invisible -> UNSUCCESSFUL (0xc0000001).
            fill_pos(pos, 0, 0, 0, 0, 1);
            assert_eq!(NtHWCursorUpdatePointer(pos, null()), UNSUCCESSFUL);
            fill_shape(shape, 1, 1, 1, 4, px4.as_ptr());
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), UNSUCCESSFUL);

            fill_pos(pos, luid ^ 1, 0, 0, 0, 1);
            assert_eq!(NtHWCursorUpdatePointer(pos, null()), UNSUCCESSFUL);
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), UNSUCCESSFUL);

            fill_pos(pos, luid, mon_list.len() as u32, 0, 0, 1);
            assert_eq!(NtHWCursorUpdatePointer(pos, null()), UNSUCCESSFUL);
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), UNSUCCESSFUL);

            // Invisible (Flags & 1 == 0): shape rejected with UNSUCCESSFUL, pos-only succeeds!
            fill_pos(pos, luid, 0, 5, 6, 0x8000_0002);
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), UNSUCCESSFUL);
            assert_eq!(NtHWCursorUpdatePointer(pos, null()), STATUS_SUCCESS);

            // 7. Max legal Pitch (0x1000) and Height (0x400) boundary accepted.
            let max_src = vec![0xabu8; (MAX_SHAPE_HEIGHT as usize) * (MAX_SHAPE_PITCH as usize)];
            fill_pos(pos, luid, 0, 0, 0, 1);
            fill_shape(
                shape,
                2,
                1,
                MAX_SHAPE_HEIGHT,
                MAX_SHAPE_PITCH,
                max_src.as_ptr(),
            );
            assert_eq!(NtHWCursorUpdatePointer(pos, shape), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x4567);

            assert_ne!(memory::VirtualFree(pages.cast(), 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn hwcursor_wires_live_output_dupl_consumers_notifications_and_no_stale_recreate() {
        let _guard = DuplTestGuard::new();
        unsafe {
            let Some((h_adapter, luid)) = open_adapter() else {
                return;
            };
            let Some((d3d_dev, d3d_ctx)) = create_d3d11_pair() else {
                close_adapter(h_adapter);
                return;
            };
            let mon = monitors()[0].clone();
            let mon_w = mon.rect.width() as u32;
            let mon_h = mon.rect.height() as u32;
            let keyed_misc = misc_flag::SHARED_NTHANDLE | misc_flag::SHARED_KEYEDMUTEX;

            let (tex0, h0) =
                create_shared_tex2d(d3d_dev, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM, keyed_misc);
            let (tex1, h1) =
                create_shared_tex2d(d3d_dev, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM, keyed_misc);
            let (tex2, h2) =
                create_shared_tex2d(d3d_dev, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM, keyed_misc);

            let (_, share0) = crate::d3d11::resources::duplication_target(h0).unwrap();
            let (_, share1) = crate::d3d11::resources::duplication_target(h1).unwrap();
            let consumer0 = share0.open_local().unwrap();
            let consumer1 = share1.open_local().unwrap();

            // Create 2-slot OutputDupl and consume/release initial desktop frame 0 -> advances to slot 1.
            let mut cp = [0u8; CREATE_PACKET_SIZE];
            fill_create_packet(cp.as_mut_ptr(), h_adapter, 0, 2, 0, [h0, h1, null_mut()], 0);
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(consumer0.acquire(1, 0), STATUS_SUCCESS);
            assert_eq!(consumer0.release(0), STATUS_SUCCESS);

            let mut rlp = [0u8; RELEASE_FRAME_PACKET_SIZE];
            write(rlp.as_mut_ptr(), 0x00, [h_adapter, 0, u32::MAX]);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<u32>(rlp.as_ptr(), 0x08), 1);
            assert_eq!(consumer1.acquire(1, 0), TIMEOUT);

            // 1. Waking blocked AcquireSync(1) consumer + Type 1 => 2 (COLOR) + padded pitch repacking.
            let waiter_key = share1.open_local().unwrap();
            let waiter = thread::spawn(move || {
                let acq = waiter_key.acquire(1, 5_000);
                if acq == STATUS_SUCCESS {
                    assert_eq!(waiter_key.release(1), STATUS_SUCCESS);
                }
                acq
            });

            let mut pos_pkt = [0u8; POS_PACKET_SIZE];
            let mut shape_pkt = [0u8; SHAPE_PACKET_SIZE];
            // 2x2 pixels with Pitch=16 (8 B active + 8 B padding per row).
            let padded_color: [u8; 32] = [
                10, 20, 30, 255, 40, 50, 60, 128, 0xee, 0xee, 0xee, 0xee, 0xdd, 0xdd, 0xdd, 0xdd,
                70, 80, 90, 64, 100, 110, 120, 255, 0xcc, 0xcc, 0xcc, 0xcc, 0xbb, 0xbb, 0xbb, 0xbb,
            ];
            let expected_color: [u8; 16] = [
                10, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 64, 100, 110, 120, 255,
            ];
            fill_pos(pos_pkt.as_mut_ptr(), luid, 0, 123, -7, 1);
            fill_shape(shape_pkt.as_mut_ptr(), 1, 2, 2, 16, padded_color.as_ptr());
            assert_eq!(
                NtHWCursorUpdatePointer(pos_pkt.as_ptr(), shape_pkt.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(waiter.join().unwrap(), STATUS_SUCCESS);
            assert_eq!(consumer1.acquire(1, 0), STATUS_SUCCESS);

            let mut fp = [0u8; GET_FRAME_INFO_PACKET_SIZE];
            write(fp.as_mut_ptr(), 0x00, [h_adapter, 0]);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<i64>(fp.as_ptr(), 0x08), 0); // LastPresentTime == 0 (pointer-only)
            let t1 = read::<i64>(fp.as_ptr(), 0x10);
            assert!(t1 > 0);
            assert_eq!(read::<u32>(fp.as_ptr(), 0x18), 0); // AccumulatedFrames == 0
            assert_eq!(read::<[i32; 3]>(fp.as_ptr(), 0x24), [123, -7, 1]);
            assert_eq!(read::<u32>(fp.as_ptr(), 0x30), 0); // TotalMetadataBufferSize == 0
            assert_eq!(read::<u32>(fp.as_ptr(), 0x34), 16);

            let mut mp = [0u8; GET_META_DATA_PACKET_SIZE];
            write(mp.as_mut_ptr(), 0x00, [h_adapter, 0]);
            write(mp.as_mut_ptr(), 0x08, META_TYPE_DIRTY_RECTS);
            write(mp.as_mut_ptr(), 0x0c, 0u32);
            write(mp.as_mut_ptr(), 0x10, null_mut::<u8>());
            assert_eq!(NtGdiDdDDIOutputDuplGetMetaData(mp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<u32>(mp.as_ptr(), 0x18), 0);

            // Undersized GetPointerShapeData probe -> BUFFER_TOO_SMALL + 16 B required.
            let mut sp = [0u8; GET_SHAPE_PACKET_SIZE];
            write(sp.as_mut_ptr(), 0x00, [h_adapter, 0]);
            write(sp.as_mut_ptr(), 0x08, 8u32);
            write(sp.as_mut_ptr(), 0x10, null_mut::<u8>());
            assert_eq!(
                NtGdiDdDDIOutputDuplGetPointerShapeData(sp.as_mut_ptr()),
                BUFFER_TOO_SMALL
            );
            assert_eq!(read::<u32>(sp.as_ptr(), 0x18), 16);

            // Exact GetPointerShapeData returns Type=2, W=2, H=2, Pitch=8, HotSpot=(0,0) & repacked pixels.
            let mut shape_buf = [0u8; 16];
            write(sp.as_mut_ptr(), 0x08, 16u32);
            write(sp.as_mut_ptr(), 0x10, shape_buf.as_mut_ptr());
            assert_eq!(
                NtGdiDdDDIOutputDuplGetPointerShapeData(sp.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(sp.as_ptr(), 0x18), 16);
            assert_eq!(
                read::<[u32; 6]>(sp.as_ptr(), 0x1c),
                [POINTER_SHAPE_TYPE_COLOR, 2, 2, 8, 0, 0]
            );
            assert_eq!(shape_buf, expected_color);

            // ReleaseFrame on pointer-only update keeps NextKeyMutexIdx == 1.
            assert_eq!(consumer1.release(0), STATUS_SUCCESS);
            write(rlp.as_mut_ptr(), 0x08, u32::MAX);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<u32>(rlp.as_ptr(), 0x08), 1);

            // 2. Type 2 => 4 (MASKED_COLOR) + queued position-only hide while consumer holds frame.
            let masked_px: [u8; 12] = [1, 2, 3, 0, 4, 5, 6, 0xff, 7, 8, 9, 0];
            fill_pos(pos_pkt.as_mut_ptr(), luid, 0, 20, 30, 1);
            fill_shape(shape_pkt.as_mut_ptr(), 2, 3, 1, 12, masked_px.as_ptr());
            assert_eq!(
                NtHWCursorUpdatePointer(pos_pkt.as_ptr(), shape_pkt.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(consumer1.acquire(1, 0), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp.as_mut_ptr()), STATUS_SUCCESS);
            let t2 = read::<i64>(fp.as_ptr(), 0x10);
            assert!(t2 > t1);
            assert_eq!(read::<[i32; 3]>(fp.as_ptr(), 0x24), [20, 30, 1]);
            assert_eq!(read::<u32>(fp.as_ptr(), 0x34), 12);

            // While frame_info_read == true, queue a position-only hide update (Visible=0).
            fill_pos(pos_pkt.as_mut_ptr(), luid, 0, 40, 50, 0);
            assert_eq!(NtHWCursorUpdatePointer(pos_pkt.as_ptr(), null()), STATUS_SUCCESS);

            // Current held frame's shape must remain intact (no mid-frame tearing).
            let mut masked_out = [0u8; 12];
            write(sp.as_mut_ptr(), 0x08, 12u32);
            write(sp.as_mut_ptr(), 0x10, masked_out.as_mut_ptr());
            assert_eq!(
                NtGdiDdDDIOutputDuplGetPointerShapeData(sp.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                read::<[u32; 6]>(sp.as_ptr(), 0x1c),
                [POINTER_SHAPE_TYPE_MASKED_COLOR, 3, 1, 12, 0, 0]
            );
            assert_eq!(masked_out, masked_px);

            // ReleaseFrame promotes queued hidden-position update and signals slot 1.
            assert_eq!(consumer1.release(0), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<u32>(rlp.as_ptr(), 0x08), 1);

            assert_eq!(consumer1.acquire(1, 0), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp.as_mut_ptr()), STATUS_SUCCESS);
            let t3 = read::<i64>(fp.as_ptr(), 0x10);
            assert!(t3 > t2);
            assert_eq!(read::<[i32; 3]>(fp.as_ptr(), 0x24), [40, 50, 0]);
            assert_eq!(read::<u32>(fp.as_ptr(), 0x34), 0);

            write(sp.as_mut_ptr(), 0x08, 0u32);
            write(sp.as_mut_ptr(), 0x10, null_mut::<u8>());
            write(sp.as_mut_ptr(), 0x18, 0xffff_ffffu32);
            assert_eq!(
                NtGdiDdDDIOutputDuplGetPointerShapeData(sp.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(sp.as_ptr(), 0x18), 0);
            assert_eq!(consumer1.release(0), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp.as_mut_ptr()), STATUS_SUCCESS);

            // 3. No stale cursor across DestroyOutputDupl / recreate.
            fill_pos(pos_pkt.as_mut_ptr(), luid, 0, 77, 88, 1);
            fill_shape(shape_pkt.as_mut_ptr(), 1, 2, 2, 16, padded_color.as_ptr());
            assert_eq!(
                NtHWCursorUpdatePointer(pos_pkt.as_ptr(), shape_pkt.as_ptr()),
                STATUS_SUCCESS
            );

            let destroy_pkt = [h_adapter, 0, 0];
            assert_eq!(
                NtGdiDdDDIDestroyOutputDupl(destroy_pkt.as_ptr().cast()),
                STATUS_SUCCESS
            );

            // Recreate OutputDupl on fresh texture h2 -> must NOT inherit stale HW cursor.
            fill_create_packet(
                cp.as_mut_ptr(),
                h_adapter,
                0,
                1,
                0,
                [h2, null_mut(), null_mut()],
                0,
            );
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp.as_mut_ptr()), STATUS_SUCCESS);
            assert!(read::<i64>(fp.as_ptr(), 0x08) > 0);
            assert_eq!(read::<i64>(fp.as_ptr(), 0x10), 0);
            assert_eq!(read::<[i32; 3]>(fp.as_ptr(), 0x24), [0, 0, 0]);
            assert_eq!(read::<u32>(fp.as_ptr(), 0x34), 0);

            write(sp.as_mut_ptr(), 0x08, 0u32);
            write(sp.as_mut_ptr(), 0x10, null_mut::<u8>());
            write(sp.as_mut_ptr(), 0x18, 0xdead_beefu32);
            assert_eq!(
                NtGdiDdDDIOutputDuplGetPointerShapeData(sp.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(sp.as_ptr(), 0x18), 0);

            assert_eq!(
                NtGdiDdDDIDestroyOutputDupl(destroy_pkt.as_ptr().cast()),
                STATUS_SUCCESS
            );
            for h in [h0, h1, h2] {
                assert_ne!(CloseHandle(h), FALSE);
            }
            for tex in [tex0, tex1, tex2] {
                com_release(tex);
            }
            com_release(d3d_ctx);
            com_release(d3d_dev);
            close_adapter(h_adapter);
        }
    }

    #[test]
    fn hwcursor_preserves_guest_cursor_fallback_and_source_identity() {
        let _guard = DuplTestGuard::new();
        unsafe {
            let Some((h_adapter, luid)) = open_adapter() else {
                return;
            };
            let Some((d3d_dev, d3d_ctx)) = create_d3d11_pair() else {
                close_adapter(h_adapter);
                return;
            };
            let _cursor_restore = CursorRestoreGuard::new();
            let mon = monitors()[0].clone();
            let mon_w = mon.rect.width() as u32;
            let mon_h = mon.rect.height() as u32;
            let keyed_misc = misc_flag::SHARED_NTHANDLE | misc_flag::SHARED_KEYEDMUTEX;

            let (tex0, h0) =
                create_shared_tex2d(d3d_dev, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM, keyed_misc);
            let (tex1, h1) =
                create_shared_tex2d(d3d_dev, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM, keyed_misc);
            let (core1, share1) = crate::d3d11::resources::duplication_target(h1).unwrap();
            let (_, share0) = crate::d3d11::resources::duplication_target(h0).unwrap();
            let consumer0 = share0.open_local().unwrap();

            // Select a live custom guest alpha cursor with non-zero hotspot (1, 1).
            let guest_bgra: [u8; 16] = [
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
            ];
            let mask = [0u8; 4];
            let hbm_mask = CreateBitmap(2, 2, 1, 1, mask.as_ptr());
            let hbm_color = CreateBitmap(2, 2, 1, 32, guest_bgra.as_ptr());
            assert_ne!(hbm_mask, 0);
            assert_ne!(hbm_color, 0);
            let info = ICONINFO {
                f_icon: FALSE,
                x_hotspot: 1,
                y_hotspot: 1,
                hbm_mask,
                hbm_color,
            };
            let hcur = CreateIconIndirect(&info);
            assert_eq!(DeleteObject(hbm_color), TRUE);
            assert_eq!(DeleteObject(hbm_mask), TRUE);
            assert_ne!(hcur, 0);
            let _ = SetCursor(hcur);
            set_cached_pos(POINT {
                x: mon.rect.left + 10,
                y: mon.rect.top + 12,
            });

            // 1. CreateOutputDupl preserves existing guest cursor fallback (Type=2, HotSpot=(1,1)).
            let mut cp = [0u8; CREATE_PACKET_SIZE];
            fill_create_packet(
                cp.as_mut_ptr(),
                h_adapter,
                0,
                1,
                0,
                [h0, null_mut(), null_mut()],
                0,
            );
            assert_eq!(NtGdiDdDDICreateOutputDupl(cp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(consumer0.acquire(1, 0), STATUS_SUCCESS);

            let mut fp = [0u8; GET_FRAME_INFO_PACKET_SIZE];
            write(fp.as_mut_ptr(), 0x00, [h_adapter, 0]);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp.as_mut_ptr()), STATUS_SUCCESS);
            assert!(read::<i64>(fp.as_ptr(), 0x10) > 0);
            assert_eq!(read::<[i32; 3]>(fp.as_ptr(), 0x24), [9, 11, 1]);
            assert_eq!(read::<u32>(fp.as_ptr(), 0x34), 16);

            let mut sp = [0u8; GET_SHAPE_PACKET_SIZE];
            let mut out_px = [0u8; 16];
            write(sp.as_mut_ptr(), 0x00, [h_adapter, 0]);
            write(sp.as_mut_ptr(), 0x08, 16u32);
            write(sp.as_mut_ptr(), 0x10, out_px.as_mut_ptr());
            assert_eq!(
                NtGdiDdDDIOutputDuplGetPointerShapeData(sp.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                read::<[u32; 6]>(sp.as_ptr(), 0x1c),
                [POINTER_SHAPE_TYPE_COLOR, 2, 2, 8, 1, 1]
            );
            assert_eq!(out_px, guest_bgra);

            assert_eq!(consumer0.release(0), STATUS_SUCCESS);
            let mut rlp = [0u8; RELEASE_FRAME_PACKET_SIZE];
            write(rlp.as_mut_ptr(), 0x00, [h_adapter, 0, 0]);
            assert_eq!(NtGdiDdDDIOutputDuplReleaseFrame(rlp.as_mut_ptr()), STATUS_SUCCESS);

            // 2. Source identity isolation: insert a separate synthetic monitor context
            //    and confirm NtHWCursorUpdatePointer(source 0) does NOT touch it.
            let other_monitor_id = 0x9000_0001u32;
            {
                let other_local = share1.open_local().unwrap();
                let mut state = dupl_state();
                state.entries.insert(
                    (luid, other_monitor_id),
                    Entry::Active(Context {
                        width: mon_w,
                        height: mon_h,
                        surfaces: vec![SurfaceSlot {
                            core: core1,
                            share: share1,
                            local: std::sync::Arc::new(other_local),
                        }],
                        current_km_idx: 0,
                        frame_info_read: false,
                        last_mouse_timestamp: 0,
                        current: FrameSlot::default(),
                        accumulated: FrameSlot::default(),
                    }),
                );
            }

            let mut pos_pkt = [0u8; POS_PACKET_SIZE];
            let mut shape_pkt = [0u8; SHAPE_PACKET_SIZE];
            let hw_px: [u8; 4] = [0xaa, 0xbb, 0xcc, 0xff];
            fill_pos(pos_pkt.as_mut_ptr(), luid, 0, 33, 44, 1);
            fill_shape(shape_pkt.as_mut_ptr(), 2, 1, 1, 4, hw_px.as_ptr());
            assert_eq!(
                NtHWCursorUpdatePointer(pos_pkt.as_ptr(), shape_pkt.as_ptr()),
                STATUS_SUCCESS
            );

            // Source 0 received the HW cursor update with HotSpot=(0,0) and Type=4.
            assert_eq!(consumer0.acquire(1, 0), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIOutputDuplGetFrameInfo(fp.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read::<[i32; 3]>(fp.as_ptr(), 0x24), [33, 44, 1]);
            assert_eq!(read::<u32>(fp.as_ptr(), 0x34), 4);
            assert_eq!(consumer0.release(0), STATUS_SUCCESS);

            // Other source's context remained untouched.
            {
                let state = dupl_state();
                let Some(Entry::Active(other_ctx)) = state.entries.get(&(luid, other_monitor_id))
                else {
                    panic!("other monitor context missing");
                };
                assert!(other_ctx.current.is_empty());
                assert!(other_ctx.accumulated.is_empty());
            }

            // Cleanup.
            let destroy_pkt = [h_adapter, 0, 0];
            assert_eq!(
                NtGdiDdDDIDestroyOutputDupl(destroy_pkt.as_ptr().cast()),
                STATUS_SUCCESS
            );
            super::super::teardown_monitor(other_monitor_id);
            assert_eq!(DestroyCursor(hcur), TRUE);
            for h in [h0, h1] {
                assert_ne!(CloseHandle(h), FALSE);
            }
            for tex in [tex0, tex1] {
                com_release(tex);
            }
            com_release(d3d_ctx);
            com_release(d3d_dev);
            close_adapter(h_adapter);
        }
    }
}
