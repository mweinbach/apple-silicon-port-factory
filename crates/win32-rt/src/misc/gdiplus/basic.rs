//! GDI+ heap and device state. Adapted from Wine 12.0-rc2
//! dlls/gdiplus/{gdiplus,graphics}.c, copyright (C) 2007 Google
//! (Evan Stade) and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::guest_buffer;

// SIZE_T is pointer-sized on Win64, despite Wine's historical .spec spelling.
// Applications may use the allocator before startup and after shutdown.
pub unsafe extern "win64" fn GdipAlloc(size: usize) -> *mut c_void {
    crate::ucrt::heap::malloc(size)
}

pub unsafe extern "win64" fn GdipFree(ptr: *mut c_void) {
    crate::ucrt::heap::free(ptr);
}

pub unsafe extern "win64" fn GdipResetPageTransform(graphics: *mut c_void) -> GpStatus {
    state::with_graphics(graphics, |g| {
        g.page_unit = 1; // UnitDisplay
        g.page_scale = 1.0;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetNearestColor(
    graphics: *mut c_void,
    argb: *mut u32,
) -> GpStatus {
    if !guest_buffer(argb, 1, false) || !guest_buffer(argb, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    state::with_graphics(graphics, |g| {
        let value = argb.read_unaligned();
        if let GraphicsTarget::Image(entry) = &g.target {
            let image = entry.lock().unwrap_or_else(|e| e.into_inner());
            let result = match image.format {
                PIXEL_FORMAT_16BPP_RGB555 => (value & 0x00f8_f8f8) | 0xff00_0000,
                PIXEL_FORMAT_16BPP_RGB565 => (value & 0x00f8_fcf8) | 0xff00_0000,
                _ => value,
            };
            argb.write_unaligned(result);
        }
        STATUS_OK
    })
}

/// Wine 12.0-rc2 dlls/gdiplus/image.c exposes a historical GDI+ build
/// number to applications probing this private compatibility interface.
/// It is independent of startup state and of the host operating system.
pub unsafe extern "win64" fn GdipTestControl(control: u32, parameter: *mut c_void) -> GpStatus {
    match control {
        2 => {
            let out = parameter.cast::<u32>();
            if !guest_buffer(out, 1, true) {
                return STATUS_INVALID_PARAMETER;
            }
            out.write_unaligned(3102);
            STATUS_OK
        }
        0 | 1 => {
            // These private switches have no documented value layout. Avoid
            // inspecting an opaque parameter or changing rendering state.
            let option = if control == 0 {
                "TestControlForceBilinear"
            } else {
                "TestControlNoICM"
            };
            log::warn!("GdipTestControl: unsupported rendering override {option}");
            STATUS_NOT_IMPLEMENTED
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_control_returns_the_compatibility_build_in_one_dword() {
        unsafe {
            let mut bytes = [0xa5u8; 6];
            let p = bytes.as_mut_ptr().add(1);
            assert_eq!(
                GdipTestControl(2, std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipTestControl(2, p.cast()), STATUS_OK);
            assert_eq!(p.cast::<u32>().read_unaligned(), 3102);
            assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
            for control in [0, 1] {
                for parameter in [p.cast(), std::ptr::null_mut()] {
                    assert_eq!(GdipTestControl(control, parameter), STATUS_NOT_IMPLEMENTED);
                    assert_eq!(p.cast::<u32>().read_unaligned(), 3102);
                    assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
                }
            }
            assert_eq!(
                GdipTestControl(u32::MAX, p.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 3102);
            assert_eq!(
                crate::lookup_ordinal("gdiplus.dll", 584),
                Some(GdipTestControl as *const ())
            );
        }
    }

    #[test]
    fn allocator_is_available_before_startup_and_accepts_size_t() {
        unsafe {
            let block = GdipAlloc(19).cast::<u8>();
            assert!(!block.is_null());
            block
                .add(11)
                .cast::<u64>()
                .write_unaligned(0x1122334455667788);
            assert_eq!(
                block.add(11).cast::<u64>().read_unaligned(),
                0x1122334455667788
            );
            GdipFree(block.cast());
            GdipFree(std::ptr::null_mut());
            for (slot, ptr) in [(34, GdipAlloc as *const ()), (225, GdipFree as *const ())] {
                assert_eq!(crate::lookup_ordinal("gdiplus.dll", slot), Some(ptr));
            }
        }
    }

    #[test]
    fn page_reset_preserves_world_and_nearest_color_respects_pixel_format() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let null = std::ptr::null_mut();
            for (fmt, expected) in [
                (PIXEL_FORMAT_16BPP_RGB555, 0xffa8_c8_e8),
                (PIXEL_FORMAT_16BPP_RGB565, 0xffa8_cc_e8),
                (PIXEL_FORMAT_32BPP_ARGB, 0x12ab_cdef),
            ] {
                let (mut img, mut g) = (null, null);
                assert_eq!(
                    GdipCreateBitmapFromScan0(1, 1, 0, fmt, std::ptr::null_mut(), &mut img),
                    STATUS_OK
                );
                assert_eq!(GdipGetImageGraphicsContext(img, &mut g), STATUS_OK);
                assert_eq!(GdipTranslateWorldTransform(g, 2.0, 4.0, 0), STATUS_OK);
                assert_eq!(GdipSetPageUnit(g, 4), STATUS_OK);
                assert_eq!(gdip_set_page_scale(g, 3.0), STATUS_OK);
                assert_eq!(GdipResetPageTransform(g), STATUS_OK);
                let mut point = GpPointF::default();
                assert_eq!(GdipTransformPoints(g, 2, 0, &mut point, 1), STATUS_OK);
                assert_eq!(point, GpPointF { x: 2.0, y: 4.0 });
                let mut storage = [0xffu8; 6];
                let p = storage.as_mut_ptr().add(1).cast::<u32>();
                p.write_unaligned(0x12ab_cdef);
                assert_eq!(GdipGetNearestColor(g, p), STATUS_OK);
                assert_eq!(p.read_unaligned(), expected);
                assert_eq!((storage[0], storage[5]), (255, 255));
                assert_eq!(
                    GdipGetNearestColor(g, std::ptr::null_mut()),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
                assert_eq!(GdipResetPageTransform(g), STATUS_INVALID_PARAMETER);
                assert_eq!(GdipDisposeImage(img), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }
}
