//! Decoder-only entries for byte-backed WMF, EMF and ICO images.
//! Codec identifiers and signatures follow Wine 12.0-rc2 dlls/gdiplus/image.c
//! and include/gdiplusimaging.h. Copyright (C) 2007 Google (Evan Stade),
//! 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const fn clsid(id: u32) -> [u8; 16] {
    guid_le(
        id,
        0x1a04,
        0x11d3,
        [0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e],
    )
}

// Preserve the Wine decoder order. No encoder UTI exists for the three
// read-only entries, and none can be selected by GdipSaveImageTo*.
pub(super) const ALL: &[CodecDesc] = &[
    BUILTIN_CODECS[0], // BMP
    BUILTIN_CODECS[1], // JPEG
    BUILTIN_CODECS[2], // GIF
    BUILTIN_CODECS[3], // TIFF
    CodecDesc {
        clsid: clsid(0x557c_f403),
        format_id: metafile::FORMAT_EMF,
        codec_name: "Built-in EMF",
        format_desc: "EMF",
        extensions: "*.EMF",
        mime_type: "image/x-emf",
        encoder_uti: None,
        supports_alpha: false,
        sig_count: 1,
        sig_size: 4,
        sig_pattern: &[1, 0, 0, 0],
        sig_mask: &[0xff; 4],
    },
    CodecDesc {
        clsid: clsid(0x557c_f404),
        format_id: metafile::FORMAT_WMF,
        codec_name: "Built-in WMF",
        format_desc: "WMF",
        extensions: "*.WMF",
        mime_type: "image/x-wmf",
        encoder_uti: None,
        supports_alpha: false,
        sig_count: 3,
        sig_size: 4,
        sig_pattern: &[0xd7, 0xcd, 0xc6, 0x9a, 1, 0, 9, 0, 2, 0, 9, 0],
        sig_mask: &[0xff; 12],
    },
    BUILTIN_CODECS[4], // PNG
    CodecDesc {
        clsid: clsid(0x557c_f407),
        format_id: frames::ICON,
        codec_name: "Built-in ICO",
        format_desc: "ICO",
        extensions: "*.ICO",
        mime_type: "image/x-icon",
        encoder_uti: None,
        supports_alpha: true,
        sig_count: 1,
        sig_size: 4,
        sig_pattern: &[0, 0, 1, 0],
        sig_mask: &[0xff; 4],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn vector_and_icon_records_are_decoder_only_and_packed_inside_the_buffer() {
        unsafe {
            let mut token = 0;
            let input = [1usize, 0, 0];
            assert_eq!(
                GdiplusStartup(&mut token, input.as_ptr().cast(), ptr::null_mut()),
                STATUS_OK
            );
            let (mut count, mut len) = (0, 0);
            assert_eq!(GdipGetImageDecodersSize(&mut count, &mut len), STATUS_OK);
            assert_eq!(count, 8);
            let mut buf = vec![0xa5; len as usize + 2];
            let out = buf.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(
                GdipGetImageDecoders(count, len - 1, out),
                STATUS_INSUFFICIENT_BUFFER
            );
            assert_eq!(
                GdipGetImageDecoders(count + 1, len, out),
                STATUS_INVALID_PARAMETER
            );
            assert!(buf.iter().all(|&b| b == 0xa5));
            assert_eq!(GdipGetImageDecoders(count, len, out), STATUS_OK);
            assert_eq!((buf[0], buf[len as usize + 1]), (0xa5, 0xa5));
            let info = |i| out.cast::<ImageCodecInfo>().add(i).read_unaligned();
            let lo = out as usize + count as usize * std::mem::size_of::<ImageCodecInfo>();
            let hi = out as usize + len as usize;
            for i in 0..count as usize {
                let c = info(i);
                let bytes = (c.sig_count * c.sig_size) as usize;
                assert!(bytes > 0 && bytes <= 12);
                for p in [c.sig_mask, c.sig_pattern] {
                    assert!((lo..=hi - bytes).contains(&(p as usize)));
                }
                for p in [
                    c.codec_name,
                    c.filename_extension,
                    c.mime_type,
                    c.format_description,
                ] {
                    assert!((lo..hi).contains(&(p as usize)));
                    let units = (hi - p as usize) / 2;
                    assert!((0..units).any(|j| p.add(j).read_unaligned() == 0));
                }
                assert!(c.dll_name.is_null());
                assert_eq!(c.version, 1);
                let writable = BUILTIN_CODECS.iter().any(|e| e.clsid == c.clsid);
                assert_eq!(writable, !matches!(i, 4 | 5 | 7));
                assert_eq!(c.flags & 1 != 0, writable);
                assert_eq!(
                    std::slice::from_raw_parts(c.sig_mask, bytes),
                    &[0xff; 12][..bytes]
                );
            }
            let expected: [(usize, u32, _, _, u32, &[u8]); 4] = [
                (
                    3,
                    0x557c_f405,
                    IMAGE_FORMAT_TIFF,
                    "image/tiff",
                    0x10007,
                    b"II*\0MM\0*",
                ),
                (
                    4,
                    0x557c_f403,
                    metafile::FORMAT_EMF,
                    "image/x-emf",
                    0x1000a,
                    &[1, 0, 0, 0],
                ),
                (
                    5,
                    0x557c_f404,
                    metafile::FORMAT_WMF,
                    "image/x-wmf",
                    0x1000a,
                    &[0xd7, 0xcd, 0xc6, 0x9a, 1, 0, 9, 0, 2, 0, 9, 0],
                ),
                (
                    7,
                    0x557c_f407,
                    frames::ICON,
                    "image/x-icon",
                    0x10006,
                    &[0, 0, 1, 0],
                ),
            ];
            for (i, id, format, mime, flags, pattern) in expected {
                let c = info(i);
                assert_eq!(c.clsid, clsid(id));
                assert_eq!(c.format_id, format);
                assert_eq!(crate::strings::from_wide(c.mime_type), mime);
                assert_eq!(c.flags, flags);
                assert_eq!(c.sig_size, 4);
                assert_eq!(c.sig_count as usize * 4, pattern.len());
                assert_eq!(
                    std::slice::from_raw_parts(c.sig_pattern, pattern.len()),
                    pattern
                );
            }
            GdiplusShutdown(token);
        }
    }
}
