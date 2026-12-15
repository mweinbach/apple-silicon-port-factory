//! Software cursor composition for `win32u::cap171::NtDesktopCaptureBits`.
//!
//! When the guest-local compositor has enabled software cursor capture via
//! `NtUserEnableSoftwareCursorForScreenCapture(TRUE)` (queried through
//! `win32u::dconn::software_cursor_enabled()`), retail Windows `win32kfull`
//! (`ChangeComposableCursor` `0x253598` -> `SetPointerInternal` `0x4e300`, flag
//! `0x20`) switches from a hardware display-driver pointer to a DWM-composited
//! cursor.
//!
//! Uses only real live guest cursor data (`user32::cursor::duplication_cursor`
//! for visibility, suppression, StartGlass, non-stock/non-icon validation, and
//! hotspot, paired with `user32::cursor::icon_frame` / `win32u::icon_step` to
//! match `gdi32::icon_draw::DrawIconEx` for both 32-bpp alpha source-over and
//! monochrome / legacy AND+XOR masks). Never queries host AppKit state, never
//! mutates `LastError` or stock cursor tables, and never synthesizes stock
//! cursor geometry.

use crate::user32::cursor;

enum CursorPixels {
    /// Premultiplied top-down 32-bpp BGRA8 pixels (`width * height * 4`).
    PremulBgra(Vec<u8>),
    /// Legacy AND-mask + XOR-color planes matching `gdi32::icon_draw` `DI_NORMAL`.
    Masked {
        color_bgra: Vec<u8>,
        and_mask: Vec<u8>,
        mask_stride: usize,
    },
}

struct SoftwareCursor {
    /// Exact top-left X coordinate in guest desktop space (`pos.x - hot_x`).
    x: i64,
    /// Exact top-left Y coordinate in guest desktop space (`pos.y - hot_y`).
    y: i64,
    width: usize,
    height: usize,
    pixels: CursorPixels,
}

fn snapshot_software_cursor() -> Option<SoftwareCursor> {
    let (raw_before, visible_before) = cursor::raw_cursor_state();
    if !visible_before || super::super::suppress293::is_cursor_suppressed() {
        return None;
    }
    let effective_before = super::super::glass297::effective_cursor_for(raw_before, true);
    if effective_before == 0 {
        return None;
    }
    let pos_before = cursor::cursor_pos();

    // `duplication_cursor()` enforces real live guest cursor eligibility:
    // visible, unsuppressed, non-blank, non-icon, non-invented-stock, bounded
    // to 1..=256, and premultiplied-valid, with clamped hotspot.
    let dupl = cursor::duplication_cursor()?;
    let width = dupl.width as usize;
    let height = dupl.height as usize;
    let expected_len = width.checked_mul(height)?.checked_mul(4)?;
    if width == 0 || height == 0 || dupl.bgra.len() != expected_len {
        return None;
    }

    // Recover exact i64 top-left coordinate without `i32::saturating_sub`
    // clamping near `i32::MIN`.
    let x = if pos_before.x.saturating_sub(dupl.hot_x) == dupl.x {
        i64::from(pos_before.x).checked_sub(i64::from(dupl.hot_x))?
    } else {
        i64::from(dupl.x)
    };
    let y = if pos_before.y.saturating_sub(dupl.hot_y) == dupl.y {
        i64::from(pos_before.y).checked_sub(i64::from(dupl.hot_y))?
    } else {
        i64::from(dupl.y)
    };

    // Consult the live icon frame for monochrome and non-alpha AND+XOR masks
    // (preserving `AND=1, XOR=1` screen inversion that `NSCursor` flattens).
    let (raw_after, visible_after) = cursor::raw_cursor_state();
    let pixels = if visible_after
        && super::super::glass297::effective_cursor_for(raw_after, true) == effective_before
    {
        match super::super::icon_step(effective_before, 0).and_then(cursor::icon_frame) {
            Some((fw, fh, color, mask, depth)) if fw == dupl.width && fh == dupl.height => {
                let mask_stride = width.div_ceil(16).checked_mul(2)?;
                let mask_len = mask_stride.checked_mul(height)?;
                let has_alpha = depth == 32 && color.chunks_exact(4).any(|p| p[3] != 0);
                if !has_alpha && color.len() == expected_len && mask.len() == mask_len {
                    CursorPixels::Masked {
                        color_bgra: color,
                        and_mask: mask,
                        mask_stride,
                    }
                } else {
                    CursorPixels::PremulBgra(dupl.bgra)
                }
            }
            _ => CursorPixels::PremulBgra(dupl.bgra),
        }
    } else {
        CursorPixels::PremulBgra(dupl.bgra)
    };

    Some(SoftwareCursor {
        x,
        y,
        width,
        height,
        pixels,
    })
}

fn blend_software_cursor(
    cap_x: i32,
    cap_y: i32,
    width: u32,
    height: u32,
    dib_slice: &mut [u8],
    cursor: &SoftwareCursor,
) {
    let w = width as usize;
    let h = height as usize;
    let Some(expected_len) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
        return;
    };
    if w == 0
        || h == 0
        || cursor.width == 0
        || cursor.height == 0
        || dib_slice.len() < expected_len
    {
        return;
    }

    let Some(cur_bgra_len) = cursor
        .width
        .checked_mul(cursor.height)
        .and_then(|px| px.checked_mul(4))
    else {
        return;
    };
    match &cursor.pixels {
        CursorPixels::PremulBgra(src) => {
            if src.len() != cur_bgra_len {
                return;
            }
        }
        CursorPixels::Masked {
            color_bgra,
            and_mask,
            mask_stride,
        } => {
            let Some(min_stride) = cursor.width.div_ceil(16).checked_mul(2) else {
                return;
            };
            let Some(mask_len) = mask_stride.checked_mul(cursor.height) else {
                return;
            };
            if *mask_stride < min_stride
                || color_bgra.len() != cur_bgra_len
                || and_mask.len() != mask_len
            {
                return;
            }
        }
    }

    let cap_x0 = i64::from(cap_x);
    let cap_y0 = i64::from(cap_y);
    let Some(cap_x1) = cap_x0.checked_add(i64::from(width)) else {
        return;
    };
    let Some(cap_y1) = cap_y0.checked_add(i64::from(height)) else {
        return;
    };
    let Ok(cur_w) = i64::try_from(cursor.width) else {
        return;
    };
    let Ok(cur_h) = i64::try_from(cursor.height) else {
        return;
    };
    let Some(cur_x1) = cursor.x.checked_add(cur_w) else {
        return;
    };
    let Some(cur_y1) = cursor.y.checked_add(cur_h) else {
        return;
    };
    let Some((ix0, iy0, ix1, iy1)) = super::intersect_rect_i64(
        (cap_x0, cap_y0, cap_x1, cap_y1),
        (cursor.x, cursor.y, cur_x1, cur_y1),
    ) else {
        return;
    };

    let (
        Some(dst_x0),
        Some(dst_y0),
        Some(src_x0),
        Some(src_y0),
        Some(copy_w),
        Some(copy_h),
    ) = (
        ix0.checked_sub(cap_x0).and_then(|v| usize::try_from(v).ok()),
        iy0.checked_sub(cap_y0).and_then(|v| usize::try_from(v).ok()),
        ix0.checked_sub(cursor.x).and_then(|v| usize::try_from(v).ok()),
        iy0.checked_sub(cursor.y).and_then(|v| usize::try_from(v).ok()),
        ix1.checked_sub(ix0).and_then(|v| usize::try_from(v).ok()),
        iy1.checked_sub(iy0).and_then(|v| usize::try_from(v).ok()),
    ) else {
        return;
    };

    match &cursor.pixels {
        CursorPixels::PremulBgra(src_bgra) => {
            for row in 0..copy_h {
                let dst_row = (dst_y0 + row) * w * 4;
                let src_row = (src_y0 + row) * cursor.width * 4;
                for col in 0..copy_w {
                    let s = src_row + (src_x0 + col) * 4;
                    let sa = src_bgra[s + 3];
                    if sa == 0 {
                        continue;
                    }
                    let d = dst_row + (dst_x0 + col) * 4;
                    if sa == 255 {
                        dib_slice[d..d + 4].copy_from_slice(&src_bgra[s..s + 4]);
                    } else {
                        let inv_a = 255 - u32::from(sa);
                        dib_slice[d] = (u32::from(src_bgra[s])
                            + (u32::from(dib_slice[d]) * inv_a + 127) / 255)
                            .min(255) as u8;
                        dib_slice[d + 1] = (u32::from(src_bgra[s + 1])
                            + (u32::from(dib_slice[d + 1]) * inv_a + 127) / 255)
                            .min(255) as u8;
                        dib_slice[d + 2] = (u32::from(src_bgra[s + 2])
                            + (u32::from(dib_slice[d + 2]) * inv_a + 127) / 255)
                            .min(255) as u8;
                        dib_slice[d + 3] = (u32::from(sa)
                            + (u32::from(dib_slice[d + 3]) * inv_a + 127) / 255)
                            .min(255) as u8;
                    }
                }
            }
        }
        CursorPixels::Masked {
            color_bgra,
            and_mask,
            mask_stride,
        } => {
            for row in 0..copy_h {
                let dst_row = (dst_y0 + row) * w * 4;
                let sy = src_y0 + row;
                let src_row = sy * cursor.width * 4;
                let mask_row = sy * mask_stride;
                for col in 0..copy_w {
                    let sx = src_x0 + col;
                    let bit = (and_mask[mask_row + (sx >> 3)] >> (7 - (sx & 7))) & 1;
                    let mask = 0u8.wrapping_sub(bit);
                    let s = src_row + sx * 4;
                    let d = dst_row + (dst_x0 + col) * 4;
                    dib_slice[d] = (dib_slice[d] & mask) ^ color_bgra[s];
                    dib_slice[d + 1] = (dib_slice[d + 1] & mask) ^ color_bgra[s + 1];
                    dib_slice[d + 2] = (dib_slice[d + 2] & mask) ^ color_bgra[s + 2];
                    dib_slice[d + 3] = if bit != 0 { dib_slice[d + 3] } else { 0xFF };
                }
            }
        }
    }
}

/// Composites the live guest software cursor (if visible, unsuppressed, and
/// backed by real guest cursor data) into a top-down 32-bpp BGRA capture buffer
/// covering `[cap_x, cap_x + width) x [cap_y, cap_y + height)`.
pub(in crate::misc::win32u) fn compose_desktop_bgra(
    cap_x: i32,
    cap_y: i32,
    width: u32,
    height: u32,
    dib_slice: &mut [u8],
) {
    let Some(cursor) = snapshot_software_cursor() else {
        return;
    };
    blend_software_cursor(cap_x, cap_y, width, height, dib_slice, &cursor);
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{DXGI_FORMAT_B8G8R8A8_UNORM, NtDesktopCaptureBits};
    use super::super::super::dconn::{
        NtDCompositionCreateConnection, NtUserDwmKernelShutdown,
        NtUserEnableSoftwareCursorForScreenCapture,
    };
    use super::super::super::glass297::reset_start_glass_for_test;
    use super::super::super::suppress293::{
        on_guest_mouse_move, reset_cursor_suppression_for_test,
        NtUserEnableMouseInputForCursorSuppression,
    };
    use crate::handles;
    use crate::kernel32::file::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, INVALID_HANDLE_VALUE,
    };
    use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
    use crate::misc::gdi32 as gdi;
    use crate::ntdll::STATUS_SUCCESS;
    use crate::teb;
    use crate::types::{FALSE, HANDLE, HWND, LPCWSTR, TRUE};
    use crate::user32::{
        class, cursor::ICONINFO, window, ws, POINT, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::{null, null_mut};

    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_READ: u32 = 0x0004;
    const WAIT_OBJECT_0: u32 = 0;
    const PATCOPY: u32 = 0x00F0_0021;

    struct CursorCaptureGuard {
        saved_cursor: usize,
        saved_pos: POINT,
        peer: HANDLE,
    }

    impl CursorCaptureGuard {
        fn new() -> Self {
            let saved_cursor = cursor::raw_cursor_state().0;
            let saved_pos = cursor::cursor_pos();
            reset_start_glass_for_test();
            reset_cursor_suppression_for_test();
            Self {
                saved_cursor,
                saved_pos,
                peer: null_mut(),
            }
        }

        unsafe fn connect_compositor(&mut self) {
            assert!(self.peer.is_null());
            assert_eq!(
                NtDCompositionCreateConnection(TRUE, null_mut(), &mut self.peer),
                STATUS_SUCCESS
            );
            assert!(!self.peer.is_null());
        }

        fn disconnect_compositor(&mut self) {
            if !self.peer.is_null() {
                assert!(handles::close(self.peer));
                self.peer = null_mut();
            }
        }
    }

    impl Drop for CursorCaptureGuard {
        fn drop(&mut self) {
            self.disconnect_compositor();
            reset_start_glass_for_test();
            reset_cursor_suppression_for_test();
            cursor::set_cached_pos(self.saved_pos);
            unsafe {
                let _ = cursor::SetCursor(self.saved_cursor);
            }
        }
    }

    struct SolidWindow(HWND);

    impl SolidWindow {
        unsafe fn new(x: i32, y: i32, w: i32, h: i32, colorref: u32) -> Self {
            let name = crate::strings::to_wide_z("Cap171CursorWin");
            if class::find(&class::ClassName::Name("Cap171CursorWin".into())).is_none() {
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
            let brush = gdi::CreateSolidBrush(colorref);
            assert_ne!(brush, 0);
            let old = gdi::SelectObject(hdc, brush);
            assert_ne!(gdi::PatBlt(hdc, 0, 0, w, h, PATCOPY), FALSE);
            let _ = gdi::SelectObject(hdc, old);
            let _ = gdi::DeleteObject(brush);
            let _ = window::ReleaseDC(hwnd, hdc);
            Self(hwnd)
        }
    }

    impl Drop for SolidWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = window::DestroyWindow(self.0);
            }
        }
    }

    unsafe fn capture_bgra(x: i32, y: i32, w: u32, h: u32) -> Vec<u8> {
        let size = (w as usize) * (h as usize) * 4;
        let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
        let sec = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            null_mut(),
            PAGE_READWRITE,
            0,
            size.max(4096) as u32,
            null(),
        );
        assert!(!ev.is_null() && !sec.is_null());
        assert_ne!(ResetEvent(ev), FALSE);
        // Mapping creation and teardown can set LastError independently.
        teb::set_last_error(0x5A5A);
        assert_eq!(
            NtDesktopCaptureBits(null(), x, y, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec),
            STATUS_SUCCESS
        );
        assert_eq!(teb::last_error(), 0x5A5A);
        assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
        let view = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, size);
        assert!(!view.is_null());
        let out = std::slice::from_raw_parts(view.cast::<u8>(), size).to_vec();
        assert_ne!(UnmapViewOfFile(view), FALSE);
        assert_ne!(CloseHandle(sec), FALSE);
        assert_ne!(CloseHandle(ev), FALSE);
        out
    }

    unsafe fn make_color_cursor(
        w: i32,
        h: i32,
        hot_x: u32,
        hot_y: u32,
        and_mask: &[u8],
        bgra: &[u8],
    ) -> usize {
        let hbm_mask = gdi::CreateBitmap(w, h, 1, 1, and_mask.as_ptr());
        let hbm_color = gdi::CreateBitmap(w, h, 1, 32, bgra.as_ptr());
        assert!(hbm_mask != 0 && hbm_color != 0);
        let info = ICONINFO {
            f_icon: FALSE,
            x_hotspot: hot_x,
            y_hotspot: hot_y,
            hbm_mask,
            hbm_color,
        };
        let handle = cursor::CreateIconIndirect(&info);
        assert_eq!(gdi::DeleteObject(hbm_color), TRUE);
        assert_eq!(gdi::DeleteObject(hbm_mask), TRUE);
        assert_ne!(handle, 0);
        handle
    }

    fn px(buf: &[u8], stride_px: usize, x: usize, y: usize) -> [u8; 4] {
        let off = (y * stride_px + x) * 4;
        [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]
    }

    #[test]
    fn software_cursor_gate_alpha_hotspot_and_visibility() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut guard = CursorCaptureGuard::new();
        unsafe {
            // Window painted COLORREF 0x0033_2211 -> BGRA [0x33, 0x22, 0x11, 0xFF].
            let bg = [0x33u8, 0x22, 0x11, 0xFF];
            let _win = SolidWindow::new(40, 40, 20, 20, 0x0033_2211);

            let straight_bgra: [u8; 16] = [
                200, 100, 50, 128, // (0,0) semi-transparent -> premul [100, 50, 25, 128]
                10, 20, 30, 255, // (1,0) opaque
                99, 88, 77, 0, // (0,1) transparent
                0xAA, 0xBB, 0xCC, 255, // (1,1) hotspot opaque
            ];
            let hcur = make_color_cursor(2, 2, 1, 1, &[0u8; 4], &straight_bgra);
            cursor::set_cached_pos(POINT { x: 45, y: 45 });
            let _ = cursor::SetCursor(hcur);

            // Disabled before compositor enables software cursor.
            let before = capture_bgra(40, 40, 10, 10);
            assert_eq!(px(&before, 10, 4, 4), bg);
            assert_eq!(px(&before, 10, 5, 5), bg);

            guard.connect_compositor();
            teb::set_last_error(0x5A5A);
            assert_eq!(NtUserEnableSoftwareCursorForScreenCapture(TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x5A5A);

            // Cursor top-left is (45 - 1, 45 - 1) = (44, 44) -> capture (4, 4)..(6, 6).
            let with_cursor = capture_bgra(40, 40, 10, 10);
            assert_eq!(px(&with_cursor, 10, 3, 4), bg);
            assert_eq!(px(&with_cursor, 10, 4, 4), [125, 67, 33, 255]);
            assert_eq!(px(&with_cursor, 10, 5, 4), [10, 20, 30, 255]);
            assert_eq!(px(&with_cursor, 10, 4, 5), bg);
            assert_eq!(px(&with_cursor, 10, 5, 5), [0xAA, 0xBB, 0xCC, 255]);

            // ShowCursor < 0 hides the software cursor; restoring brings it back.
            assert_eq!(cursor::ShowCursor(FALSE), -1);
            let hidden = capture_bgra(40, 40, 10, 10);
            assert_eq!(px(&hidden, 10, 5, 5), bg);
            assert_eq!(cursor::ShowCursor(TRUE), 0);
            let shown = capture_bgra(40, 40, 10, 10);
            assert_eq!(px(&shown, 10, 5, 5), [0xAA, 0xBB, 0xCC, 255]);

            // Cursor suppression hides until guest mouse movement unsuppresses.
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            let suppressed = capture_bgra(40, 40, 10, 10);
            assert_eq!(px(&suppressed, 10, 5, 5), bg);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            on_guest_mouse_move();
            let unsuppressed = capture_bgra(40, 40, 10, 10);
            assert_eq!(px(&unsuppressed, 10, 5, 5), [0xAA, 0xBB, 0xCC, 255]);

            // Unreplaced stock cursor must not draw synthesized geometric pixels.
            let stock_arrow = cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR);
            assert_ne!(stock_arrow, 0);
            let _ = cursor::SetCursor(stock_arrow);
            let stock_cap = capture_bgra(40, 40, 10, 10);
            assert!(stock_cap.chunks_exact(4).all(|p| p == bg));

            // Disabling via NtUserEnableSoftwareCursorForScreenCapture(FALSE) or
            // DWM shutdown stops software cursor composition.
            let _ = cursor::SetCursor(hcur);
            assert_eq!(NtUserEnableSoftwareCursorForScreenCapture(FALSE), TRUE);
            let disabled = capture_bgra(40, 40, 10, 10);
            assert_eq!(px(&disabled, 10, 5, 5), bg);

            assert_eq!(NtUserEnableSoftwareCursorForScreenCapture(TRUE), TRUE);
            assert_eq!(
                px(&capture_bgra(40, 40, 10, 10), 10, 5, 5),
                [0xAA, 0xBB, 0xCC, 255]
            );
            assert_eq!(NtUserDwmKernelShutdown(), TRUE);
            assert_eq!(px(&capture_bgra(40, 40, 10, 10), 10, 5, 5), bg);

            assert_eq!(NtUserEnableSoftwareCursorForScreenCapture(TRUE), TRUE);
            assert_eq!(
                px(&capture_bgra(40, 40, 10, 10), 10, 5, 5),
                [0xAA, 0xBB, 0xCC, 255]
            );
            guard.disconnect_compositor();
            assert_eq!(px(&capture_bgra(40, 40, 10, 10), 10, 5, 5), bg);

            assert_eq!(cursor::DestroyCursor(hcur), TRUE);
        }
    }

    #[test]
    fn software_cursor_monochrome_and_masked_color_truth_table() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut guard = CursorCaptureGuard::new();
        unsafe {
            // Window painted COLORREF 0x0012_3456 -> BGRA [0x12, 0x34, 0x56, 0xFF].
            let bg = [0x12u8, 0x34, 0x56, 0xFF];
            let _win = SolidWindow::new(60, 60, 16, 16, 0x0012_3456);
            guard.connect_compositor();
            assert_eq!(NtUserEnableSoftwareCursorForScreenCapture(TRUE), TRUE);

            // Monochrome 4x1 cursor exercising all 4 AND/XOR combinations with hotspot (2, 0):
            // AND = 0,0,1,1 (0x30), XOR = 0,1,0,1 (0x50).
            let and = [0x30u8, 0];
            let xor = [0x50u8, 0];
            let mono = cursor::CreateCursor(null_mut(), 2, 0, 4, 1, and.as_ptr(), xor.as_ptr());
            assert_ne!(mono, 0);
            cursor::set_cached_pos(POINT { x: 64, y: 63 });
            let _ = cursor::SetCursor(mono);

            // Top-left is (64 - 2, 63 - 0) = (62, 63) -> capture cols 2..6, row 3.
            let cap = capture_bgra(60, 60, 8, 6);
            assert_eq!(px(&cap, 8, 1, 3), bg);
            assert_eq!(px(&cap, 8, 2, 3), [0x00, 0x00, 0x00, 0xFF]); // AND=0, XOR=0 -> black
            assert_eq!(px(&cap, 8, 3, 3), [0xFF, 0xFF, 0xFF, 0xFF]); // AND=0, XOR=1 -> white
            assert_eq!(px(&cap, 8, 4, 3), bg); // AND=1, XOR=0 -> transparent (hotspot)
            assert_eq!(px(&cap, 8, 5, 3), [0xED, 0xCB, 0xA9, 0xFF]); // AND=1, XOR=1 -> invert
            assert_eq!(px(&cap, 8, 6, 3), bg);
            assert_eq!(cursor::DestroyCursor(mono), TRUE);

            // Non-alpha 32-bpp masked color cursor (all alpha=0) retains legacy SRCAND/SRCINVERT.
            let _white = SolidWindow::new(60, 60, 16, 16, 0x00FF_FFFF);
            let colors: [u8; 8] = [0xC0, 0xB0, 0xA0, 0x00, 0xC0, 0xB0, 0xA0, 0x00];
            let masked = make_color_cursor(2, 1, 0, 0, &[0x40, 0], &colors);
            cursor::set_cached_pos(POINT { x: 62, y: 62 });
            let _ = cursor::SetCursor(masked);

            let cap2 = capture_bgra(60, 60, 6, 4);
            assert_eq!(px(&cap2, 6, 2, 2), [0xC0, 0xB0, 0xA0, 0xFF]); // AND=0 -> opaque color
            assert_eq!(px(&cap2, 6, 3, 2), [0x3F, 0x4F, 0x5F, 0xFF]); // AND=1 -> white ^ color
            assert_eq!(cursor::DestroyCursor(masked), TRUE);
        }
    }

    #[test]
    fn software_cursor_clips_edges_and_checked_extreme_coordinates() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut guard = CursorCaptureGuard::new();
        unsafe {
            let bg = [0x20u8, 0x40, 0x60, 0xFF];
            let _win = SolidWindow::new(80, 80, 16, 16, 0x0020_4060);
            guard.connect_compositor();
            assert_eq!(NtUserEnableSoftwareCursorForScreenCapture(TRUE), TRUE);

            // Distinct 2x2 opaque cursor pixels.
            let p00 = [1u8, 2, 3, 255];
            let p10 = [4u8, 5, 6, 255];
            let p01 = [7u8, 8, 9, 255];
            let p11 = [10u8, 11, 12, 255];
            let mut bits = Vec::with_capacity(16);
            bits.extend_from_slice(&p00);
            bits.extend_from_slice(&p10);
            bits.extend_from_slice(&p01);
            bits.extend_from_slice(&p11);
            let hcur = make_color_cursor(2, 2, 1, 1, &[0u8; 4], &bits);
            let _ = cursor::SetCursor(hcur);

            // Straddling top-left of capture (80, 80): pos=(80, 80), hot=(1, 1) -> cursor at (79, 79).
            // Only bottom-right pixel p11 lands at capture (0, 0).
            cursor::set_cached_pos(POINT { x: 80, y: 80 });
            let tl = capture_bgra(80, 80, 4, 4);
            assert_eq!(px(&tl, 4, 0, 0), p11);
            assert_eq!(px(&tl, 4, 1, 0), bg);
            assert_eq!(px(&tl, 4, 0, 1), bg);

            // Straddling bottom-right of capture (80, 80, 4, 4): pos=(84, 84), hot=(1, 1) -> cursor at (83, 83).
            // Only top-left pixel p00 lands at capture (3, 3).
            cursor::set_cached_pos(POINT { x: 84, y: 84 });
            let br = capture_bgra(80, 80, 4, 4);
            assert_eq!(px(&br, 4, 3, 3), p00);
            assert_eq!(px(&br, 4, 2, 3), bg);
            assert_eq!(px(&br, 4, 3, 2), bg);

            // Extreme i32::MIN position recovers exact `i32::MIN - 1` top-left so p11 lands at (0, 0).
            cursor::set_cached_pos(POINT {
                x: i32::MIN,
                y: i32::MIN,
            });
            let at_min = capture_bgra(i32::MIN, i32::MIN, 2, 2);
            assert_eq!(px(&at_min, 2, 0, 0), p11);
            assert_eq!(px(&at_min, 2, 1, 0), [0, 0, 0, 0]);
            assert_eq!(px(&at_min, 2, 0, 1), [0, 0, 0, 0]);

            assert_eq!(cursor::DestroyCursor(hcur), TRUE);
        }

        // Direct checked-arithmetic bounds checks at i32::MAX and i64 extremes.
        let cursor_max = SoftwareCursor {
            x: i64::from(i32::MAX),
            y: i64::from(i32::MAX),
            width: 2,
            height: 2,
            pixels: CursorPixels::PremulBgra(vec![
                1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255,
            ]),
        };
        let mut buf = vec![0x55u8; 4 * 4 * 4];
        blend_software_cursor(i32::MAX - 1, i32::MAX - 1, 4, 4, &mut buf, &cursor_max);
        assert_eq!(px(&buf, 4, 0, 0), [0x55; 4]);
        assert_eq!(px(&buf, 4, 1, 1), [1, 2, 3, 255]);
        assert_eq!(px(&buf, 4, 2, 1), [4, 5, 6, 255]);
        assert_eq!(px(&buf, 4, 1, 2), [7, 8, 9, 255]);
        assert_eq!(px(&buf, 4, 2, 2), [10, 11, 12, 255]);

        // Overflowing cursor.x + width must safely no-op without panicking.
        let cursor_overflow = SoftwareCursor {
            x: i64::MAX,
            y: 0,
            width: 2,
            height: 2,
            pixels: CursorPixels::PremulBgra(vec![255; 16]),
        };
        let mut untouched = vec![0x33u8; 16];
        blend_software_cursor(0, 0, 2, 2, &mut untouched, &cursor_overflow);
        assert_eq!(untouched, vec![0x33u8; 16]);
    }
}
