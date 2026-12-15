// Wine 12.0-rc2 dlls/win32u/dib.c and include/{ddk/d3dkmthk,d3dukmdt}.h
// define the DC-from-memory descriptors, formats and top-down storage.
// Copyright 1993, 1994 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

const INVALID_PARAMETER: i32 = 0xc000000du32 as i32;

// The allocation is owned by the caller. Tag its GDI identity separately
// from other external owners (DXGI, mapped DIBs and window subviews).
struct BorrowedPixels {
    hdc: usize,
}

pub(super) fn owner(bm: &BitmapData) -> Option<usize> {
    bm.backing
        .external_owner
        .as_deref()?
        .downcast_ref::<BorrowedPixels>()
        .map(|owner| owner.hdc)
}

pub(super) fn owns_bitmap(objects: &HashMap<usize, Obj>, hdc: usize, dc: &DcData) -> bool {
    matches!(objects.get(&dc.bitmap),Some(Obj::Bitmap(bm)) if owner(bm)==Some(hdc))
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CreateInfo {
    memory: usize,
    format: u32,
    width: u32,
    height: u32,
    pitch: u32,
    device_dc: usize,
    table: usize,
    dc: usize,
    bitmap: usize,
}
const _: () =
    assert!(std::mem::size_of::<CreateInfo>() == 56 && std::mem::offset_of!(CreateInfo, dc) == 40);

pub unsafe extern "win64" fn D3DKMTCreateDCFromMemory(desc: *mut u8) -> i32 {
    if !guest_buffer(desc, 40, false) || !guest_buffer(desc.wrapping_add(40), 16, true) {
        return INVALID_PARAMETER;
    }
    // Read only the input fields. The two output handles may be uninitialized.
    let memory = desc.cast::<usize>().read_unaligned();
    let [format, width, height, pitch] = desc.add(8).cast::<[u32; 4]>().read_unaligned();
    let device = desc.add(24).cast::<usize>().read_unaligned();
    let table = desc.add(32).cast::<*const u8>().read_unaligned();
    let (bpp, masks) = match format {
        20 => (24, None),
        21 | 22 => (32, None),
        23 => (16, Some(dib::Masks([0xf800, 0x07e0, 0x001f]))),
        24 | 25 => (16, Some(dib::Masks([0x7c00, 0x03e0, 0x001f]))),
        26 | 30 => (16, Some(dib::Masks([0x0f00, 0x00f0, 0x000f]))),
        41 => (8, None),
        _ => return INVALID_PARAMETER,
    };
    let Some(size) = pitch.checked_mul(height) else {
        return INVALID_PARAMETER;
    };
    if width == 0
        || height == 0
        || width > i32::MAX as u32
        || height > i32::MAX as u32
        || pitch > i32::MAX as u32
        || (pitch as usize) < dib_stride(width as usize, bpp)
        || device == 0
        || !guest_buffer(memory as *const u8, size as usize, true)
    {
        return INVALID_PARAMETER;
    }
    let colors: Arc<[u32]> = if bpp == 8 && !table.is_null() {
        if !guest_buffer(table, 256 * 4, false) {
            return INVALID_PARAMETER;
        }
        (0..256)
            .map(|i| table.cast::<u32>().add(i).read_unaligned() & 0xffffff)
            .collect()
    } else {
        palette::default_table(bpp)
    };
    let mut objects = objs().lock().unwrap();
    if !matches!(objects.get(&device), Some(Obj::Dc(_)))
        || super::dx_bitmap::overlaps_active(&objects, memory, size as usize) {
        return INVALID_PARAMETER;
    }
    let hdc = NEXT.fetch_add(4, Ordering::Relaxed);
    let bitmap = NEXT.fetch_add(4, Ordering::Relaxed);
    let backing = BitmapBuffer::external(memory, Some(Arc::new(BorrowedPixels { hdc })));
    let image = BitmapData {
        dimension: (0, 0),
        width: width as usize,
        height: height as usize,
        bpp,
        planes: 1,
        top_down: true,
        is_dib: true,
        masks,
        colors,
        backing,
        stride: pitch as usize,
        byte_len: size as usize,
    };
    let mut dc = DcData::new(0);
    dc.bitmap = bitmap;
    objects.insert(bitmap, Obj::Bitmap(image));
    objects.insert(hdc, Obj::Dc(dc));
    desc.add(40)
        .cast::<[usize; 2]>()
        .write_unaligned([hdc, bitmap]);
    0
}

pub unsafe extern "win64" fn D3DKMTDestroyDCFromMemory(desc: *const u8) -> i32 {
    if !guest_buffer(desc, 16, false) {
        return INVALID_PARAMETER;
    }
    let [hdc, bitmap] = desc.cast::<[usize; 2]>().read_unaligned();
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return INVALID_PARAMETER;
    };
    // Do not let a mismatched pair destroy unrelated GDI handles.
    if dc.window != 0 || dc.bitmap != bitmap || !owns_bitmap(&m, hdc, dc) {
        return INVALID_PARAMETER;
    }
    let removed = (m.remove(&hdc), m.remove(&bitmap));
    drop(m);
    drop(removed);
    super::super::opengl32::forget_dc_pixel_format(hdc);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn memory_dc_uses_pitched_pixels_without_taking_ownership() {
        unsafe {
            let device = CreateCompatibleDC(0);
            let mut pixels = [0xa5u8; 49];
            let mut desc = [0u8; 57];
            let p = desc.as_mut_ptr().add(1);
            let base = pixels.as_mut_ptr().add(1);
            let mut table = [0u32; 256];
            table[133] = 0x0100ff00;
            for (format, bpp) in [
                (20, 24),
                (21, 32),
                (22, 32),
                (23, 16),
                (24, 16),
                (25, 16),
                (26, 16),
                (30, 16),
                (41, 8),
            ] {
                pixels.fill(0xa5);
                p.cast::<CreateInfo>().write_unaligned(CreateInfo {
                    memory: base as usize,
                    format,
                    width: 3,
                    height: 2,
                    pitch: 24,
                    device_dc: device,
                    table: table.as_ptr() as usize,
                    dc: 0,
                    bitmap: 0,
                });
                assert_eq!(D3DKMTCreateDCFromMemory(p), 0);
                let pair = p.add(40);
                let [dc, bm] = pair.cast::<[usize; 2]>().read_unaligned();
                assert_eq!(GetObjectType(dc), OBJ_MEMDC);
                assert_eq!(GetObjectType(bm), OBJ_BITMAP);
                assert_eq!(GetCurrentObject(dc, OBJ_BITMAP), bm);
                assert_eq!(SetPixel(dc, 0, 1, 0x00ff00), 0x00ff00);
                assert_eq!(GetPixel(dc, 0, 1), 0x00ff00);
                assert_eq!(&pixels[..25], &[0xa5; 25]);
                match format {
                    20..=22 => assert_eq!(&pixels[25..28], &[0, 255, 0]),
                    23 => assert_eq!(&pixels[25..27], &0x7e0u16.to_le_bytes()),
                    24 | 25 => assert_eq!(&pixels[25..27], &0x3e0u16.to_le_bytes()),
                    26 | 30 => assert_eq!(&pixels[25..27], &0xf0u16.to_le_bytes()),
                    41 => assert_eq!(pixels[25], 133),
                    _ => unreachable!(),
                }
                let mut section = [0u8; 104];
                assert_eq!(GetObjectW(bm, 104, section.as_mut_ptr()), 104);
                assert_eq!(
                    section.as_ptr().add(12).cast::<u32>().read_unaligned(),
                    dib_stride(3, bpp) as u32
                );
                assert_eq!(
                    section.as_ptr().add(24).cast::<usize>().read_unaligned(),
                    base as usize
                );
                assert_eq!(&section[52..56], &[0; 4]);
                assert_eq!(DeleteDC(dc), FALSE);
                assert_eq!(DeleteObject(bm), FALSE);
                assert_eq!(SelectObject(dc, stock_handle(DEFAULT_STOCK_BITMAP)), 0);
                assert_eq!(
                    D3DKMTDestroyDCFromMemory([device, bm].as_ptr().cast()),
                    INVALID_PARAMETER
                );
                let copy = pixels;
                assert_eq!(D3DKMTDestroyDCFromMemory(pair), 0);
                assert_eq!(D3DKMTDestroyDCFromMemory(pair), INVALID_PARAMETER);
                assert_eq!(pixels, copy);
                assert_eq!(GetObjectType(dc), 0);
                assert_eq!(GetObjectType(bm), 0);
            }
            assert_eq!(DeleteDC(device), TRUE);
        }
    }

    #[test]
    fn rejected_borrowed_surface_cannot_be_partially_painted_or_copied() {
        unsafe {
            let mut original = [0xa5u8; 24];
            // Two rows would need 16 bytes. Limit the drawable backing to the
            // first row while retaining a full canary allocation in the test.
            let (dc, bitmap) = create_external_surface_dc(
                2,
                2,
                8,
                original.as_mut_ptr().add(1) as usize,
                8,
                Arc::new(()),
            );
            let r = CreateRectRgn(0, 0, 2, 2);
            let line = [POINT { x: 0, y: 0 }, POINT { x: 1, y: 1 }];
            let vertices = [0u32, 0, u32::MAX, 0, 2, 2, 0, u32::MAX];
            assert_eq!(
                GdiGradientFill(dc, vertices.as_ptr().cast(), 2, [0, 1].as_ptr(), 1, 0),
                FALSE
            );
            assert_eq!(PatBlt(dc, 0, 0, 2, 2, BLACKNESS), FALSE);
            assert_eq!(BitBlt(dc, 0, 0, 2, 2, 0, 0, 0, WHITENESS), FALSE);
            assert_eq!(Rectangle(dc, 0, 0, 2, 2), FALSE);
            assert_eq!(PaintRgn(dc, r), FALSE);
            assert_eq!(InvertRgn(dc, r), FALSE);
            assert_eq!(Polyline(dc, line.as_ptr(), 2), FALSE);
            assert!(!blit_rgba_top_down_to_dc_bitmap(dc, 1, 1, &[1, 2, 3, 4]));
            assert_eq!(original, [0xa5; 24]);
            assert_eq!(DeleteObject(r), TRUE);
            destroy_external_surface_dc(dc, bitmap);
        }
    }

    #[test]
    fn device_blits_require_storage_on_both_devices() {
        unsafe {
            let target = CreateCompatibleDC(0);
            let uncaptured = CreateICA(b"DISPLAY\0".as_ptr().cast(), null(), null(), null());
            let bm = CreateBitmap(2, 2, 1, 32, null());
            let old = SelectObject(target, bm);
            assert_ne!(uncaptured, 0);
            assert_eq!(SetPixel(target, 0, 0, 0x991122), 0x991122);
            for (dst, src) in [(target, uncaptured), (uncaptured, target)] {
                assert_eq!(BitBlt(dst, 0, 0, 1, 1, src, 0, 0, SRCCOPY), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(StretchBlt(dst, 0, 0, 2, 2, src, 0, 0, 1, 1, SRCCOPY), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }
            assert_eq!(GetPixel(target, 0, 0), 0x991122);
            // A source-independent raster operation still needs only the target.
            assert_eq!(BitBlt(target, 0, 0, 1, 1, 0, 0, 0, BLACKNESS), TRUE);
            assert_eq!(GetPixel(target, 0, 0), 0);
            assert_eq!(SelectObject(target, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(uncaptured), TRUE);
            assert_eq!(DeleteDC(target), TRUE);
        }
    }

    #[test]
    fn invalid_descriptor_leaves_both_outputs_untouched() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut pixels = [0u8; 16];
            let info = CreateInfo {
                memory: pixels.as_mut_ptr() as usize,
                format: 21,
                width: 2,
                height: 2,
                pitch: 8,
                device_dc: dc,
                table: 0,
                dc: 100,
                bitmap: 200,
            };
            assert_eq!(D3DKMTCreateDCFromMemory(null_mut()), INVALID_PARAMETER);
            assert_eq!(D3DKMTDestroyDCFromMemory(null()), INVALID_PARAMETER);
            for mut invalid in [
                CreateInfo { format: 32, ..info },
                CreateInfo { pitch: 7, ..info },
                CreateInfo {
                    device_dc: 0,
                    ..info
                },
                CreateInfo { memory: 0, ..info },
                CreateInfo {
                    height: u32::MAX,
                    ..info
                },
                CreateInfo {
                    format: 41,
                    table: 1,
                    ..info
                },
            ] {
                assert_eq!(
                    D3DKMTCreateDCFromMemory((&mut invalid as *mut CreateInfo).cast()),
                    INVALID_PARAMETER
                );
                assert_eq!((invalid.dc, invalid.bitmap), (100, 200));
            }
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
