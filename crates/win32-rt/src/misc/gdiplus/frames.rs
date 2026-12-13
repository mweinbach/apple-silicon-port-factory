//! Image frames and dimension GUIDs. Adapted from Wine 12.0-rc2
//! dlls/gdiplus/{image,tests/image}.c and include/gdiplusimaging.h,
//! copyright (C) 2007 Google (Evan Stade), 2012, 2016 Dmitry Timoshkov
//! and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::guest_buffer;

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod direct;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod icon;

type Guid = [u8; 16];
type Handle = *mut c_void;
const PAGE: Guid = guid_le(
    0x7462dc86,
    0x6180,
    0x4c7e,
    [0x8e, 0x3f, 0xee, 0x73, 0x33, 0xa7, 0xa4, 0x83],
);
const TIME: Guid = guid_le(
    0x6aedbd6d,
    0x3fb5,
    0x418a,
    [0x83, 0xa6, 0x7f, 0x45, 0x22, 0x9d, 0xc8, 0x72],
);
const RESOLUTION: Guid = guid_le(
    0x84236f7b,
    0x3bd3,
    0x428f,
    [0x8d, 0xab, 0x4e, 0xa1, 0x43, 0x9c, 0xa3, 0x15],
);
pub(super) const ICON: Guid = guid_le(
    0xb96b3cb5,
    0x0728,
    0x11d3,
    [0x9d, 0x7b, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e],
);

#[derive(Clone)]
pub(super) struct Frames {
    // Retain immutable encoded data for lazy selection of additional frames.
    // Never retain a guest stream or pointer to an external scan0 here.
    encoded: Option<Arc<Vec<u8>>>,
    current: u32,
    pub(super) count: u32,
}

impl Default for Frames {
    fn default() -> Self {
        Self {
            encoded: None,
            current: 0,
            count: 1,
        }
    }
}

fn dimension(fmt: Guid) -> Guid {
    match fmt {
        IMAGE_FORMAT_GIF => TIME,
        ICON => RESOLUTION,
        _ => PAGE,
    }
}

fn decode(bytes: &[u8], frame: u32) -> Result<GpImageObj, GpStatus> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        if bytes.len() > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let file_flags =
            IMAGE_FLAGS_READ_ONLY | IMAGE_FLAGS_HAS_REAL_DPI | IMAGE_FLAGS_HAS_REAL_PIXEL_SIZE;
        if bytes.starts_with(&[0, 0, 1, 0]) {
            let mut img = icon::decode(bytes, frame)?;
            img.properties = properties::Properties::from_bytes(bytes, ICON, frame);
            img.flags |= file_flags;
            return Ok(img);
        }
        if frame == 0 {
            if let Some(mut img) = direct::decode(bytes)? {
                img.properties = properties::Properties::from_bytes(bytes, img.raw_format, frame);
                img.flags |= file_flags;
                return Ok(img);
            }
        }
        let decoded =
            apple_imageio::decode_frame(bytes, frame).ok_or(STATUS_UNKNOWN_IMAGE_FORMAT)?;
        let mut img = GpImageObj::new(
            decoded.width,
            decoded.height,
            decoded.format,
            decoded.raw_format,
            PixelBacking::Owned {
                bytes: decoded.pixels,
                stride: decoded.width as usize * 4,
            },
        );
        img.properties = properties::Properties::from_bytes(bytes, decoded.raw_format, frame);
        img.frames.count = decoded.count;
        img.frames.current = frame;
        [img.xres, img.yres] = decoded.dpi;
        palette::restore_indexed(bytes, &mut img)?;
        palette::restore_tiff(&mut img, decoded.indices)?;
        direct::jpeg(&mut img, decoded.grayscale)?;
        // Wine 12 image.c sets these flags for decoded files, independently
        // of the alpha/indexed flags that follow the actual pixel storage.
        // WIC reports black-and-white and expanded gray+tRNS palettes as
        // RGB. Eight-bit grayscale JPEG and TIFF still report GRAY.
        let gray_indexed = img.format == PIXEL_FORMAT_8BPP_INDEXED
            && matches!(img.raw_format, IMAGE_FORMAT_JPEG | IMAGE_FORMAT_TIFF);
        let expanded_palette =
            img.raw_format == IMAGE_FORMAT_PNG && !img.palette.entries.is_empty();
        img.flags |= file_flags
            | if decoded.grayscale
                && !expanded_palette
                && (!indexed::is_indexed(img.format) || gray_indexed)
            {
                IMAGE_FLAGS_COLOR_SPACE_GRAY
            } else {
                IMAGE_FLAGS_COLOR_SPACE_RGB
            };
        Ok(img)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (bytes, frame);
        Err(STATUS_UNKNOWN_IMAGE_FORMAT)
    }
}

pub(super) unsafe fn load(bytes: Vec<u8>, out: *mut Handle) -> GpStatus {
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    if metafile::is_metafile(&bytes) {
        return metafile::load(bytes, out);
    }
    let mut img = match decode(&bytes, 0) {
        Ok(img) => img,
        Err(status) => return status,
    };
    if img.frames.count > 1 {
        img.frames.encoded = Some(Arc::new(bytes));
    }
    out.write_unaligned(insert_image(img) as Handle);
    STATUS_OK
}

fn with_image(h: Handle, f: impl FnOnce(&mut GpImageObj) -> GpStatus) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_image(h) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut img = entry.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut img)
}

fn with_info(h: Handle, f: impl FnOnce(ImageInfo) -> GpStatus) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    image_info(h).map_or(STATUS_INVALID_PARAMETER, f)
}

pub unsafe extern "win64" fn GdipImageGetFrameCount(
    h: Handle,
    id: *const Guid,
    count: *mut u32,
) -> GpStatus {
    if !guest_buffer(count, 1, true) || (!id.is_null() && !guest_buffer(id, 1, false)) {
        return STATUS_INVALID_PARAMETER;
    }
    with_info(h, |img| {
        if !id.is_null() {
            let id = id.read_unaligned();
            if id != img.raw_format && id != dimension(img.raw_format) && id != PAGE && id != TIME {
                return STATUS_INVALID_PARAMETER;
            }
        }
        count.write_unaligned(img.frames);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipImageGetFrameDimensionsCount(
    h: Handle,
    count: *mut u32,
) -> GpStatus {
    if !guest_buffer(count, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    with_info(h, |_| {
        // GDI+ supports one dimension, which can contain multiple frames.
        count.write_unaligned(1);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipImageGetFrameDimensionsList(
    h: Handle,
    ids: *mut Guid,
    count: u32,
) -> GpStatus {
    if count != 1 || !guest_buffer(ids, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    with_info(h, |img| {
        ids.write_unaligned(dimension(img.raw_format));
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipImageSelectActiveFrame(
    h: Handle,
    id: *const Guid,
    frame: u32,
) -> GpStatus {
    if !guest_buffer(id, 1, false) {
        return STATUS_INVALID_PARAMETER;
    }
    if is_initialized() && metafile::get(h).is_some() {
        // A loaded metafile is validated during decoding and has no frame decoder.
        return STATUS_OK;
    }
    with_image(h, |img| {
        if img.lock_state.is_some() {
            return STATUS_OBJECT_BUSY;
        }
        // Selecting the current frame must not erase edits. In-memory
        // bitmaps have no decoder and Windows ignores the requested index.
        if frame == img.frames.current || img.raw_format == IMAGE_FORMAT_MEMORY_BMP {
            return STATUS_OK;
        }
        if frame >= img.frames.count {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(data) = img.frames.encoded.clone() else {
            return STATUS_WRONG_STATE;
        };
        match decode(&data, frame) {
            Ok(mut next) => {
                next.frames.encoded = Some(data);
                *img = next;
                STATUS_OK
            }
            Err(status) => status,
        }
    })
}

pub unsafe extern "win64" fn GdipImageForceValidation(h: Handle) -> GpStatus {
    if is_initialized() && metafile::get(h).is_some() {
        // A loaded metafile is validated during decoding and has no frame decoder.
        return STATUS_OK;
    }
    with_image(h, |img| {
        if img.lock_state.is_some() {
            return STATUS_OBJECT_BUSY;
        }
        // Decoded images are eager. External images can outlive the source
        // allocation, so validate every referenced row, including negative strides.
        let Some(len) = pixel_format_bpp(img.format).and_then(|bpp| min_row_bytes(img.width, bpp))
        else {
            return STATUS_UNKNOWN_IMAGE_FORMAT;
        };
        let mut row = vec![0; len];
        for y in 0..img.height {
            if !read_scanline(img, y, len, &mut row) {
                return STATUS_GENERIC_ERROR;
            }
            if indexed::is_indexed(img.format)
                && (0..img.width as usize).any(|x| decode_image_pixel(img, &row, x).is_none())
            {
                return STATUS_GENERIC_ERROR;
            }
        }
        STATUS_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_frame_is_stable_and_dimension_outputs_are_unaligned() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut img = std::ptr::null_mut();
            let mut raw = [0x5au8; 22];
            let p = raw.as_mut_ptr().add(1).cast::<Guid>();
            let n = raw.as_mut_ptr().add(17).cast::<u32>();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    2,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    std::ptr::null_mut(),
                    &mut img
                ),
                STATUS_OK
            );
            assert_eq!(GdipImageGetFrameDimensionsCount(img, n), STATUS_OK);
            assert_eq!(n.read_unaligned(), 1);
            assert_eq!(
                GdipImageGetFrameDimensionsList(img, p, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipImageGetFrameDimensionsList(img, p, 1), STATUS_OK);
            assert_eq!(p.read_unaligned(), PAGE);
            n.write_unaligned(999);
            assert_eq!(
                GdipImageGetFrameCount(img, &[1; 16], n),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(n.read_unaligned(), 999);
            assert_eq!(GdipImageGetFrameCount(img, p, n), STATUS_OK);
            assert_eq!(n.read_unaligned(), 1);
            assert_eq!(GdipBitmapSetPixel(img, 1, 0, 0xffab1234), STATUS_OK);
            assert_eq!(GdipImageSelectActiveFrame(img, p, 1), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(img, 1, 0, n), STATUS_OK);
            assert_eq!(n.read_unaligned(), 0xffab1234);
            assert_eq!(GdipImageForceValidation(img), STATUS_OK);
            assert_eq!((raw[0], raw[21]), (0x5a, 0x5a));
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
            assert_eq!(GdipImageForceValidation(img), STATUS_INVALID_PARAMETER);
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn imageio_selects_two_distinct_pages_and_invalid_selection_is_atomic() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let page = |color: u32, xres, yres| EncodingFrame {
                width: 1,
                height: 1,
                format: PIXEL_FORMAT_32BPP_ARGB,
                rgba: color.to_be_bytes().to_vec(),
                xres,
                yres,
                properties: properties::Properties::default(),
            };
            let codec = BUILTIN_CODECS
                .iter()
                .find(|c| c.clsid == CLSID_TIFF_CODEC)
                .unwrap();
            let mut bytes = Vec::new();
            assert!(apple_imageio::encode_frames(
                &mut bytes,
                &[page(0xff0000ff, 144.0, 120.0), page(0x00ff00ff, 72.0, 96.0)],
                codec,
                None
            ));
            let mut img = std::ptr::null_mut();
            assert_eq!(load(bytes, &mut img), STATUS_OK);
            let mut count = 0;
            assert_eq!(GdipImageGetFrameCount(img, &PAGE, &mut count), STATUS_OK);
            assert_eq!(count, 2);
            for (index, color) in [(0, 0xffff0000), (1, 0xff00ff00), (0, 0xffff0000)] {
                assert_eq!(GdipImageSelectActiveFrame(img, &PAGE, index), STATUS_OK);
                let mut flags = 0;
                let (mut xres, mut yres) = (0.0, 0.0);
                assert_eq!(GdipGetImageFlags(img, &mut flags), STATUS_OK);
                assert_eq!(
                    flags,
                    IMAGE_FLAGS_COLOR_SPACE_RGB
                        | IMAGE_FLAGS_HAS_ALPHA
                        | IMAGE_FLAGS_HAS_REAL_DPI
                        | IMAGE_FLAGS_HAS_REAL_PIXEL_SIZE
                        | IMAGE_FLAGS_READ_ONLY
                );
                assert_eq!(GdipGetImageHorizontalResolution(img, &mut xres), STATUS_OK);
                assert_eq!(GdipGetImageVerticalResolution(img, &mut yres), STATUS_OK);
                assert_eq!(
                    (xres, yres),
                    if index == 0 {
                        (144.0, 120.0)
                    } else {
                        (72.0, 96.0)
                    }
                );
                assert_eq!(
                    GdipImageSelectActiveFrame(img, &PAGE, count),
                    STATUS_INVALID_PARAMETER
                );
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(img, 0, 0, &mut pixel), STATUS_OK);
                assert_eq!(pixel, color);
            }
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
