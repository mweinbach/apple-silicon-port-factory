//! GDI+ ICO files use WIC's straight BGRA pixel format and expose one
//! FrameDimensionResolution entry per icon. See Wine 12.0-rc2
//! dlls/gdiplus/image.c and dlls/windowscodecs/icoformat.c.
//! Copyright (C) 2007 Google (Evan Stade), 2009 Vincent Povirk for CodeWeavers,
//! 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::windowscodecs as wic;

pub(super) fn decode(bytes: &[u8], index: u32) -> Result<GpImageObj, GpStatus> {
    let (frame, count) = wic::decode_ico_frame(bytes, index).map_err(|hr| {
        if hr == crate::types::E_OUTOFMEMORY {
            STATUS_OUT_OF_MEMORY
        } else {
            STATUS_UNKNOWN_IMAGE_FORMAT
        }
    })?;
    let stride = frame.stride as usize;
    if !(1..=MAX_IMAGE_DIM).contains(&frame.width)
        || !(1..=MAX_IMAGE_DIM).contains(&frame.height)
        || frame.pixel_format != wic::GUID_WICPixelFormat32bppBGRA
        || stride < 4 * frame.width as usize
        || stride.checked_mul(frame.height as usize) != Some(frame.pixels.len())
        || frame.pixels.len() > MAX_OWNED_BYTES
    {
        return Err(STATUS_UNKNOWN_IMAGE_FORMAT);
    }
    let mut img = GpImageObj::new(
        frame.width,
        frame.height,
        PIXEL_FORMAT_32BPP_ARGB,
        ICON,
        PixelBacking::Owned {
            bytes: frame.pixels,
            stride,
        },
    );
    img.flags |= IMAGE_FLAGS_COLOR_SPACE_RGB;
    img.xres = frame.dpi_x as f32;
    img.yres = frame.dpi_y as f32;
    img.frames.count = count;
    img.frames.current = index;
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    fn icon() -> Vec<u8> {
        // A bottom-up 2x1 DIB, with combined XOR + AND height, and a
        // 1x1 PNG with a nearly transparent non-premultiplied color.
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 2;
        dib[8] = 2;
        dib[12] = 1;
        dib[14] = 24;
        dib.extend_from_slice(&[0x33, 0x22, 0x11, 3, 2, 1, 0, 0]);
        dib.extend_from_slice(&[0x40, 0, 0, 0]);
        let png = wic::encode_png(
            1,
            1,
            &wic::GUID_WICPixelFormat32bppBGRA,
            4,
            &[0x78, 0x56, 0x34, 1],
            &[],
            96.0,
            96.0,
        )
        .unwrap();
        let mut data = vec![0u8; 38];
        data[2] = 1;
        data[4] = 2;
        for (offset, width, depth, payload) in [(6, 2, 24, dib), (22, 1, 32, png)] {
            let start = data.len() as u32;
            let dir = &mut data[offset..offset + 16];
            dir[0] = width;
            dir[1] = 1;
            dir[4] = 1;
            dir[6] = depth;
            dir[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            dir[12..].copy_from_slice(&start.to_le_bytes());
            data.extend_from_slice(&payload);
        }
        data
    }

    #[test]
    fn ico_advertises_dib_and_png_resolutions_and_keeps_the_selected_frame() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let mut image = ptr::null_mut();
            assert_eq!(load(icon(), &mut image), STATUS_OK);
            let mut guid = [0u8; 16];
            let mut count = 0;
            assert_eq!(GdipGetImageRawFormat(image, &mut guid), STATUS_OK);
            assert_eq!(guid, ICON);
            assert_eq!(
                GdipImageGetFrameDimensionsList(image, &mut guid, 1),
                STATUS_OK
            );
            assert_eq!(guid, RESOLUTION);
            assert_eq!(GdipImageGetFrameCount(image, &guid, &mut count), STATUS_OK);
            assert_eq!(count, 2);
            let mut color = 0;
            assert_eq!(GdipBitmapGetPixel(image, 1, 0, &mut color), STATUS_OK);
            assert_eq!(color, 0);
            for (index, width, sample) in [(1, 1, 0x01345678), (0, 2, 0xff112233)] {
                assert_eq!(GdipImageSelectActiveFrame(image, &guid, index), STATUS_OK);
                let mut w = 0;
                assert_eq!(GdipGetImageWidth(image, &mut w), STATUS_OK);
                assert_eq!(w, width);
                assert_eq!(GdipBitmapGetPixel(image, 0, 0, &mut color), STATUS_OK);
                assert_eq!(color, sample);
            }
            assert_eq!(
                GdipImageSelectActiveFrame(image, &guid, 2),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn invalid_ico_entries_fail_lazily_and_do_not_clobber_prior_pixels() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let mut image = ptr::null_mut();
            let mut input = icon();
            input[34..38].copy_from_slice(&u32::MAX.to_le_bytes());
            assert_eq!(load(input, &mut image), STATUS_OK);
            assert_eq!(
                GdipImageSelectActiveFrame(image, &RESOLUTION, 1),
                STATUS_UNKNOWN_IMAGE_FORMAT
            );
            let mut value = 0;
            assert_eq!(GdipBitmapGetPixel(image, 0, 0, &mut value), STATUS_OK);
            assert_eq!(value, 0xff112233);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
        let mut input = icon();
        assert!(decode(&input[..37], 0).is_err());
        assert!(decode(&input, 2).is_err());
        input[18..22].copy_from_slice(&6u32.to_le_bytes());
        assert!(decode(&input, 0).is_err());
        input[18..22].copy_from_slice(&38u32.to_le_bytes());
        input[14..18].copy_from_slice(&2u32.to_le_bytes());
        assert!(decode(&input, 0).is_err());
    }
}
