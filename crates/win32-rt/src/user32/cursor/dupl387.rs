//! Guest-only snapshot of the live visible custom alpha cursor for KMT OutputDupl
//! (`D3DKMT_OUTDUPL_POINTER_SHAPE_TYPE_COLOR` / `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR`).
//!
//! # Pixel format verification
//! Windows `win32k` premultiplies 32bpp alpha cursors before passing them to
//! `DrvSetPointerShape` with `SPS_ALPHA` (Microsoft Learn `winddi.h`:
//! *"The source alpha format is premultiplied; that is, each of the color channels
//! of the source surface has already been premultiplied with the corresponding
//! alpha value"*), which `cdd.dll` forwards through `DxgkDdiSetPointerShape`
//! (`DXGK_POINTERFLAGS::Color`) into `dxgkrnl`'s `OUTPUTDUPL_MGR` pointer buffer
//! (`D3DKMT_OUTDUPL_POINTER_SHAPE_TYPE_COLOR` = `0x2`, 32bpp top-down BGRA).
//!
//! `CustomCursorImage::rgba` already stores top-down premultiplied RGBA8 produced
//! by `bgra_to_premul_rgba`, so validating premultiplied bounds and swizzling
//! R↔B yields verified premultiplied top-down BGRA8 (`Pitch = width * 4`) with
//! zero lossy unpremultiply/repremultiply round-trip.
//!
//! # Lock ordering & side effects
//! - Never queries host AppKit/CoreGraphics state or mutates guest cursor tables
//!   (`stock_cursor::ensure` is never called).
//! - Resolves `glass297::effective_cursor_for` before acquiring any `cursor` lock.
//! - Acquires `icons()` strictly before `cursors()`, matching `stock_cursor::put`,
//!   `stock_cursor::replace`, and `CopyIcon`, and drops both locks before copying
//!   or swizzling pixels.

use super::*;
use crate::misc::win32u::{glass297, suppress293};

/// Maximum pointer width and height reported to KMT OutputDupl (256×256 pixels).
const MAX_DUPL_CURSOR_DIM: u32 = 256;

/// Live guest-only snapshot of a visible custom cursor shape for KMT OutputDupl
/// (`D3DKMT_OUTDUPL_POINTER_SHAPE_TYPE_COLOR`, premultiplied top-down 32bpp BGRA).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DuplicationCursor {
    /// Global guest desktop X coordinate of the cursor bitmap's top-left pixel
    /// (`cached_pos.x - hot_x`).
    pub x: i32,
    /// Global guest desktop Y coordinate of the cursor bitmap's top-left pixel
    /// (`cached_pos.y - hot_y`).
    pub y: i32,
    /// Hotspot X offset in pixels from the top-left of `bgra` (`0..width`).
    pub hot_x: i32,
    /// Hotspot Y offset in pixels from the top-left of `bgra` (`0..height`).
    pub hot_y: i32,
    /// Cursor bitmap width in pixels (`1..=256`).
    pub width: u32,
    /// Cursor bitmap height in pixels (`1..=256`).
    pub height: u32,
    /// Top-down premultiplied 32bpp BGRA8 pixels (`width * height * 4` bytes,
    /// `pitch = width * 4`).
    pub bgra: Vec<u8>,
}

/// Returns `true` if `handle` is an unreplaced `stock_cursor::builtin` geometric
/// drawing (e.g. a resized or monochrome stock cursor loaded via
/// `LoadImageW(NULL, ...)` when `SetSystemCursor` has not replaced that stock ID
/// with a guest cursor).
fn is_invented_stock_cursor(
    handle: usize,
    icon: &IconData,
    shapes: &HashMap<usize, Cursor>,
) -> bool {
    let Some(origin) = &icon.origin else {
        return false;
    };
    let IconResId::Int(id) = origin.resource else {
        return false;
    };
    if system_shape(id).is_none() {
        return false;
    }
    let sys_dir = crate::kernel32::sysinfo::SYSTEM_DIR;
    let is_stock_module = origin
        .module
        .strip_prefix(sys_dir)
        .is_some_and(|rest| rest.eq_ignore_ascii_case(r"\user32.dll"));
    if !is_stock_module {
        return false;
    }
    let base = SYSTEM_BASE + id as usize;
    if handle == base {
        // Base stock handles only hold `Shape::Custom` after an explicit guest
        // `SetSystemCursor` replacement; unreplaced base handles hold a stock
        // `Shape::{Arrow, IBeam, ...}` variant and are rejected before this check.
        return false;
    }
    !matches!(shapes.get(&base).map(|c| &c.shape), Some(Shape::Custom(_)))
}

/// Validate premultiplied RGBA8 pixels and swizzle to premultiplied BGRA8 for
/// `D3DKMT_OUTDUPL_POINTER_SHAPE_TYPE_COLOR`.
///
/// Rejects empty or misaligned buffers, straight-alpha pixels violating
/// `rgb <= a`, and fully transparent bitmaps.
fn premul_rgba_to_bgra(rgba: &[u8]) -> Option<Vec<u8>> {
    if rgba.is_empty() || rgba.len() % 4 != 0 {
        return None;
    }
    let mut bgra = Vec::with_capacity(rgba.len());
    let mut any_visible = false;
    for px in rgba.chunks_exact(4) {
        let [r, g, b, a] = [px[0], px[1], px[2], px[3]];
        if r > a || g > a || b > a {
            return None;
        }
        any_visible |= a != 0;
        bgra.extend_from_slice(&[b, g, r, a]);
    }
    any_visible.then_some(bgra)
}

/// Snapshot the currently active, visible, unsuppressed custom guest cursor
/// for KMT OutputDupl (`D3DKMT_OUTDUPL_POINTER_SHAPE_TYPE_COLOR`).
///
/// Returns `None` when:
/// - the cursor is hidden (`SetCursor(NULL)`, `ShowCursor < 0`,
///   `NtUserHideCursorNoCapture`) or suppressed (`suppress293` / `ink323`);
/// - the effective guest cursor (including `glass297` StartGlass substitution)
///   is absent, destroyed, an icon (`f_icon`), blank/all-transparent, a stock
///   cursor, or an unreplaced `stock_cursor::builtin` drawing;
/// - the cursor dimensions fall outside `1..=256` on either axis or its pixel
///   buffer fails premultiplied-alpha validation.
pub(crate) fn duplication_cursor() -> Option<DuplicationCursor> {
    let (raw, visible) = raw_cursor_state();
    if !visible || suppress293::is_cursor_suppressed() {
        return None;
    }

    // Resolve StartGlass effective cursor before touching `icons()` / `cursors()`.
    let effective = glass297::effective_cursor_for(raw, true);
    if effective == 0 {
        return None;
    }

    // Cached guest pointer position (no host queries or side effects).
    let pos = cursor_pos();

    let (width, height, hotspot_x, hotspot_y, rgba) = {
        // Strict lock order: `icons()` before `cursors()` (matches `stock_cursor` & `CopyIcon`).
        let images = icons().lock().unwrap_or_else(|e| e.into_inner());
        let shapes = cursors().lock().unwrap_or_else(|e| e.into_inner());
        let cursor = shapes.get(&effective)?;
        let Shape::Custom(ref custom) = cursor.shape else {
            return None;
        };
        let icon = images.get(&effective)?;
        if icon.f_icon || is_invented_stock_cursor(effective, icon, &shapes) {
            return None;
        }
        if custom.width == 0
            || custom.height == 0
            || custom.width > MAX_DUPL_CURSOR_DIM
            || custom.height > MAX_DUPL_CURSOR_DIM
        {
            return None;
        }
        let expected_len = (custom.width as usize)
            .checked_mul(custom.height as usize)?
            .checked_mul(4)?;
        if custom.rgba.len() != expected_len {
            return None;
        }
        (
            custom.width,
            custom.height,
            custom.hotspot_x,
            custom.hotspot_y,
            Arc::clone(&custom.rgba),
        )
    };

    let bgra = premul_rgba_to_bgra(&rgba)?;
    let hot_x = hotspot_x.min(width - 1) as i32;
    let hot_y = hotspot_y.min(height - 1) as i32;
    Some(DuplicationCursor {
        x: pos.x.saturating_sub(hot_x),
        y: pos.y.saturating_sub(hot_y),
        hot_x,
        hot_y,
        width,
        height,
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{CreateBitmap, DeleteObject};
    use crate::misc::win32u::glass297::{reset_start_glass_for_test, NtUserShowStartGlass};
    use crate::misc::win32u::suppress293::{
        on_guest_mouse_move, reset_cursor_suppression_for_test,
        NtUserEnableMouseInputForCursorSuppression,
    };
    use std::ptr::{null, null_mut};

    struct CursorDuplGuard {
        saved_current: usize,
        saved_show: i32,
        saved_no_cap: bool,
        saved_pos: POINT,
        saved_clip: Option<RECT>,
    }

    impl CursorDuplGuard {
        fn new() -> Self {
            let saved = Self {
                saved_current: CURRENT.load(Ordering::Acquire),
                saved_show: SHOW_COUNT.load(Ordering::Acquire),
                saved_no_cap: NO_CAPTURE_HIDDEN.load(Ordering::Acquire),
                saved_pos: cursor_pos(),
                saved_clip: clip_rect(),
            };
            reset_start_glass_for_test();
            reset_cursor_suppression_for_test();
            reset_system_cursors();
            unsafe {
                ClipCursor(null());
            }
            SHOW_COUNT.store(0, Ordering::Release);
            NO_CAPTURE_HIDDEN.store(false, Ordering::Release);
            CURRENT.store(SYSTEM_BASE + 32512, Ordering::Release);
            set_cached_pos(POINT { x: 0, y: 0 });
            saved
        }
    }

    impl Drop for CursorDuplGuard {
        fn drop(&mut self) {
            reset_start_glass_for_test();
            reset_cursor_suppression_for_test();
            reset_system_cursors();
            SHOW_COUNT.store(self.saved_show, Ordering::Release);
            NO_CAPTURE_HIDDEN.store(self.saved_no_cap, Ordering::Release);
            CURRENT.store(self.saved_current, Ordering::Release);
            unsafe {
                ClipCursor(null());
            }
            set_cached_pos(self.saved_pos);
            if let Some(rect) = self.saved_clip {
                unsafe {
                    ClipCursor(&rect);
                }
            }
        }
    }

    unsafe fn make_alpha_cursor(
        w: i32,
        h: i32,
        hot_x: u32,
        hot_y: u32,
        f_icon: BOOL,
        bgra: &[u8],
    ) -> usize {
        let mask_stride = (w as usize).div_ceil(16) * 2;
        let mask = vec![0u8; mask_stride * (h as usize)];
        let hbm_mask = CreateBitmap(w, h, 1, 1, mask.as_ptr());
        let hbm_color = CreateBitmap(w, h, 1, 32, bgra.as_ptr());
        assert_ne!(hbm_mask, 0);
        assert_ne!(hbm_color, 0);
        let info = ICONINFO {
            f_icon,
            x_hotspot: hot_x,
            y_hotspot: hot_y,
            hbm_mask,
            hbm_color,
        };
        let handle = CreateIconIndirect(&info);
        assert_eq!(DeleteObject(hbm_color), TRUE);
        assert_eq!(DeleteObject(hbm_mask), TRUE);
        assert_ne!(handle, 0);
        handle
    }

    #[test]
    fn rejects_auto_default_stock_and_invented_resized_stock_cursors() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = CursorDuplGuard::new();

        unsafe {
            // Startup default IDC_ARROW (never explicitly selected or replaced).
            assert_eq!(duplication_cursor(), None);

            // Explicitly selected stock cursors must not synthesize geometric shapes.
            let arrow = LoadCursorW(null_mut(), 32512 as LPCWSTR);
            assert_ne!(arrow, 0);
            let _ = SetCursor(arrow);
            assert_eq!(duplication_cursor(), None);

            let ibeam = LoadCursorW(null_mut(), 32513 as LPCWSTR);
            assert_ne!(ibeam, 0);
            let _ = SetCursor(ibeam);
            assert_eq!(duplication_cursor(), None);

            // Resized and monochrome unreplaced stock cursors are built from local
            // `stock_cursor::builtin` drawings and must remain excluded.
            let resized_stock = LoadImageW(null_mut(), 32512 as LPCWSTR, 2, 48, 48, 0);
            assert_ne!(resized_stock, 0);
            let _ = SetCursor(resized_stock);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(DestroyCursor(resized_stock), TRUE);

            let mono_stock = LoadImageW(null_mut(), 32512 as LPCWSTR, 2, 32, 32, 1);
            assert_ne!(mono_stock, 0);
            let _ = SetCursor(mono_stock);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(DestroyCursor(mono_stock), TRUE);

            // Icon handles (`f_icon = TRUE`) are not cursors.
            let icon = make_alpha_cursor(2, 2, 0, 0, TRUE, &[10, 20, 30, 255].repeat(4));
            let _ = SetCursor(icon);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(DestroyIcon(icon), TRUE);
        }
    }

    #[test]
    fn snapshots_live_custom_alpha_cursor_premultiplied_bgra_position_and_hotspot() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = CursorDuplGuard::new();

        unsafe {
            // Straight BGRA8 input: semi-transparent, opaque, transparent with RGB bleed,
            // and quarter-alpha pixel.
            let straight_bgra: [u8; 16] = [
                200, 100, 50, 128, // -> premul [100, 50, 25, 128]
                10, 20, 30, 255,   // -> premul [10, 20, 30, 255]
                99, 88, 77, 0,     // -> premul [0, 0, 0, 0]
                255, 0, 128, 64,   // -> premul [64, 0, 32, 64]
            ];
            let hcur = make_alpha_cursor(2, 2, 1, 1, FALSE, &straight_bgra);

            // Creating a cursor without selecting it must not expose it.
            assert_eq!(duplication_cursor(), None);

            set_cached_pos(POINT { x: 100, y: 200 });
            let _ = SetCursor(hcur);
            let snap = duplication_cursor().expect("live custom cursor must snapshot");
            assert_eq!(snap.clone(), snap);
            assert_eq!(
                snap,
                DuplicationCursor {
                    x: 99,
                    y: 199,
                    hot_x: 1,
                    hot_y: 1,
                    width: 2,
                    height: 2,
                    bgra: vec![
                        100, 50, 25, 128,
                        10, 20, 30, 255,
                        0, 0, 0, 0,
                        64, 0, 32, 64,
                    ],
                }
            );

            // Cached position near origin yields negative top-left after subtracting hotspot.
            set_cached_pos(POINT { x: 0, y: 0 });
            let moved = duplication_cursor().unwrap();
            assert_eq!((moved.x, moved.y, moved.hot_x, moved.hot_y), (-1, -1, 1, 1));
            assert_eq!(moved.bgra, snap.bgra);

            // Out-of-bounds hotspot clamps to `(width - 1, height - 1)`.
            let oob_hot = make_alpha_cursor(4, 6, 999, 777, FALSE, &[1, 2, 3, 255].repeat(24));
            set_cached_pos(POINT { x: 50, y: 60 });
            let _ = SetCursor(oob_hot);
            let clamped = duplication_cursor().unwrap();
            assert_eq!((clamped.hot_x, clamped.hot_y), (3, 5));
            assert_eq!((clamped.x, clamped.y), (47, 55));

            // In-place `set_cursor_contents` updates the next polled snapshot.
            let new_mask = [0u8; 2];
            let new_color = [5u8, 15, 25, 255];
            let hbm_mask = CreateBitmap(1, 1, 1, 1, new_mask.as_ptr());
            let hbm_color = CreateBitmap(1, 1, 1, 32, new_color.as_ptr());
            let updated_info = ICONINFO {
                f_icon: FALSE,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask,
                hbm_color,
            };
            assert_eq!(set_cursor_contents(oob_hot, &updated_info), TRUE);
            assert_eq!(DeleteObject(hbm_color), TRUE);
            assert_eq!(DeleteObject(hbm_mask), TRUE);
            let updated = duplication_cursor().unwrap();
            assert_eq!(
                updated,
                DuplicationCursor {
                    x: 50,
                    y: 60,
                    hot_x: 0,
                    hot_y: 0,
                    width: 1,
                    height: 1,
                    bgra: vec![5, 15, 25, 255],
                }
            );

            // Destroying the currently selected cursor drops the live snapshot.
            assert_eq!(DestroyCursor(oob_hot), TRUE);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(DestroyCursor(hcur), TRUE);
        }
    }

    #[test]
    fn respects_visibility_suppression_blank_and_start_glass_effective_cursor() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = CursorDuplGuard::new();

        unsafe {
            let hcur = make_alpha_cursor(2, 2, 0, 1, FALSE, &[12, 34, 56, 255].repeat(4));
            set_cached_pos(POINT { x: 40, y: 80 });
            let _ = SetCursor(hcur);
            assert!(duplication_cursor().is_some());

            // ShowCursor < 0 hides the cursor; returning to >= 0 restores it.
            assert_eq!(ShowCursor(FALSE), -1);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(ShowCursor(TRUE), 0);
            assert!(duplication_cursor().is_some());

            // NtUserHideCursorNoCapture hides until cursor state is restored.
            assert_eq!(hide_cursor_no_capture(), 1);
            assert_eq!(duplication_cursor(), None);
            let _ = SetCursor(hcur);
            assert!(duplication_cursor().is_some());

            // SetCursor(NULL) hides.
            let _ = SetCursor(0);
            assert_eq!(duplication_cursor(), None);
            let _ = SetCursor(hcur);
            assert!(duplication_cursor().is_some());

            // All-transparent blank cursor maps to Shape::Blank and stays hidden.
            let blank = CreateCursor(null_mut(), 0, 0, 2, 2, [0xFFu8; 4].as_ptr(), [0u8; 4].as_ptr());
            assert_ne!(blank, 0);
            let _ = SetCursor(blank);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(DestroyCursor(blank), TRUE);

            // Cursor suppression hides until guest mouse movement unsuppresses.
            let _ = SetCursor(hcur);
            assert!(duplication_cursor().is_some());
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            assert_eq!(duplication_cursor(), None);
            on_guest_mouse_move();
            assert!(duplication_cursor().is_some());

            // SetSystemCursor custom replacement + StartGlass effective cursor substitution.
            let arrow = LoadCursorW(null_mut(), 32512 as LPCWSTR);
            let _ = SetCursor(arrow);
            assert_eq!(duplication_cursor(), None);

            let custom_arrow = make_alpha_cursor(2, 2, 1, 0, FALSE, &[90, 80, 70, 255].repeat(4));
            assert_eq!(SetSystemCursor(custom_arrow, 32512), TRUE);
            let arrow_snap = duplication_cursor().expect("replaced IDC_ARROW must snapshot");
            assert_eq!((arrow_snap.x, arrow_snap.y, arrow_snap.hot_x, arrow_snap.hot_y), (39, 80, 1, 0));
            assert_eq!(&arrow_snap.bgra[..4], &[90, 80, 70, 255]);

            // StartGlass overrides IDC_ARROW -> unreplaced stock IDC_APPSTARTING -> None.
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(duplication_cursor(), None);

            // Replacing IDC_APPSTARTING with a custom cursor makes StartGlass snapshot it.
            let custom_appstart = make_alpha_cursor(2, 2, 0, 1, FALSE, &[11, 22, 33, 255].repeat(4));
            assert_eq!(SetSystemCursor(custom_appstart, 32650), TRUE);
            let glass_snap = duplication_cursor().expect("replaced IDC_APPSTARTING must snapshot");
            assert_eq!((glass_snap.x, glass_snap.y, glass_snap.hot_x, glass_snap.hot_y), (40, 79, 0, 1));
            assert_eq!(&glass_snap.bgra[..4], &[11, 22, 33, 255]);

            // Cancelling StartGlass reverts to the replaced IDC_ARROW, and reset clears both.
            assert_eq!(NtUserShowStartGlass(0), TRUE);
            assert_eq!(duplication_cursor(), Some(arrow_snap));
            reset_system_cursors();
            assert_eq!(duplication_cursor(), None);

            assert_eq!(DestroyCursor(hcur), TRUE);
        }
    }

    #[test]
    fn enforces_256x256_cap_and_premultiplied_validation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = CursorDuplGuard::new();

        // Direct premultiplied RGBA -> BGRA validation checks.
        assert_eq!(premul_rgba_to_bgra(&[]), None);
        assert_eq!(premul_rgba_to_bgra(&[1, 2, 3]), None);
        assert_eq!(premul_rgba_to_bgra(&[0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(premul_rgba_to_bgra(&[200, 0, 0, 128]), None);
        assert_eq!(premul_rgba_to_bgra(&[0, 200, 0, 128]), None);
        assert_eq!(premul_rgba_to_bgra(&[0, 0, 200, 128]), None);
        assert_eq!(
            premul_rgba_to_bgra(&[25, 50, 100, 128, 0, 0, 0, 0]),
            Some(vec![100, 50, 25, 128, 0, 0, 0, 0])
        );

        unsafe {
            // Exact 256×256 boundary is accepted.
            let max_pixels = [4u8, 8, 12, 255].repeat(256 * 256);
            let h256 = make_alpha_cursor(256, 256, 12, 34, FALSE, &max_pixels);
            set_cached_pos(POINT { x: 300, y: 400 });
            let _ = SetCursor(h256);
            let snap = duplication_cursor().expect("256x256 cursor must be accepted");
            assert_eq!((snap.width, snap.height, snap.hot_x, snap.hot_y), (256, 256, 12, 34));
            assert_eq!((snap.x, snap.y), (288, 366));
            assert_eq!(snap.bgra.len(), 256 * 256 * 4);
            assert_eq!(&snap.bgra[..4], &[4, 8, 12, 255]);
            assert_eq!(DestroyCursor(h256), TRUE);

            // Exceeding 256 in either axis is rejected cleanly.
            let wide_pixels = [4u8, 8, 12, 255].repeat(257);
            let h_wide = make_alpha_cursor(257, 1, 0, 0, FALSE, &wide_pixels);
            let _ = SetCursor(h_wide);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(DestroyCursor(h_wide), TRUE);

            let h_tall = make_alpha_cursor(1, 257, 0, 0, FALSE, &wide_pixels);
            let _ = SetCursor(h_tall);
            assert_eq!(duplication_cursor(), None);
            assert_eq!(DestroyCursor(h_tall), TRUE);
        }
    }
}
