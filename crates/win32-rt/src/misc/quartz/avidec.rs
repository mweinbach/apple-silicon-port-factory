// Adapted from Wine 12.0-rc2 dlls/quartz/avidec.c, Copyright 2004-2005
// Christian Costa. SPDX-License-Identifier: LGPL-2.1-or-later
//! AVI decompressor pin negotiation. A live VCM driver determines whether a
//! proposed output can be used and supplies the final, driver-specific format.
//! The filter does not implement the IMemInputPin streaming path.

use super::abi::*;
use crate::com::{guid, Guid};
use crate::misc::mfplat::format_helpers::{
    MEDIASUBTYPE_RGB555, MEDIASUBTYPE_RGB565, MEDIASUBTYPE_RGB8,
};
use crate::misc::msvfw32::{
    BitmapInfoHeader, ICClose, ICLocate, ICSendMessage, BI_BITFIELDS, BI_RGB, FCC_UYVY, FCC_YUY2,
    ICERR_OK, ICMODE_DECOMPRESS, ICM_DECOMPRESS_GET_FORMAT, ICM_DECOMPRESS_QUERY, ICTYPE_VIDEO,
};
use crate::types::HRESULT;
use std::sync::{Arc, Mutex};

pub(super) const TYPE_NOT_ACCEPTED: HRESULT = 0x8004_022au32 as HRESULT;
pub(super) const INVALID_DIRECTION: HRESULT = 0x8004_0208u32 as HRESULT;
const VIDEO_INFO2: Guid = guid("f72a76a0-eb0a-11d0-ace4-0000c0cc16ba");
const VIDEO_PREFIX: usize = 48;
const VIDEO2_PREFIX: usize = 72;
const MAX_FORMAT: usize = 16 * 1024 * 1024;

pub(super) type AviConnection = Arc<Mutex<Option<Arc<AviInput>>>>;

pub(super) struct AviInput {
    hic: usize,
    prefix: [u8; VIDEO_PREFIX],
    bitmap: Vec<u8>,
    header: BitmapInfoHeader,
}

impl Drop for AviInput {
    fn drop(&mut self) {
        // ICClose can enter a guest driver. Never drop the last reference
        // while holding a pin or connection mutex.
        unsafe { ICClose(self.hic) };
    }
}

fn fourcc_subtype(compression: u32) -> Guid {
    Guid {
        d1: compression,
        ..MEDIATYPE_Video
    }
}

fn output_subtype(header: &BitmapInfoHeader) -> Option<Guid> {
    if header.bi_compression != BI_RGB {
        return Some(fourcc_subtype(header.bi_compression));
    }
    match header.bi_bit_count {
        32 => Some(MEDIASUBTYPE_RGB32),
        24 => Some(MEDIASUBTYPE_RGB24),
        16 => Some(MEDIASUBTYPE_RGB555),
        8 => Some(MEDIASUBTYPE_RGB8),
        _ => None,
    }
}

fn bitmap_header(bytes: &[u8]) -> Option<BitmapInfoHeader> {
    let size = std::mem::size_of::<BitmapInfoHeader>();
    if bytes.len() < size {
        return None;
    }
    let bi = unsafe { bytes.as_ptr().cast::<BitmapInfoHeader>().read_unaligned() };
    let header_size = bi.bi_size as usize;
    if header_size < size
        || header_size > bytes.len()
        || bi.bi_width <= 0
        || bi.bi_height == 0
        || bi.bi_height == i32::MIN
        || bi.bi_planes != 1
    {
        return None;
    }
    let masks = if bi.bi_compression == BI_BITFIELDS && header_size == size {
        12
    } else {
        0
    };
    if header_size
        .checked_add(masks)?
        .checked_add((bi.bi_clr_used as usize).checked_mul(4)?)?
        > bytes.len()
    {
        return None;
    }
    Some(bi)
}

fn image_size(width: i32, height: i32, depth: u16) -> Option<u32> {
    let stride = (width as u64 * depth as u64).div_ceil(32) * 4;
    u32::try_from(stride.checked_mul(height.unsigned_abs() as u64)?).ok()
}

impl AviInput {
    pub(super) unsafe fn open(mt: &OwnedMediaType) -> Option<Self> {
        if mt.majortype != MEDIATYPE_Video || mt.subtype != fourcc_subtype(mt.subtype.d1) {
            return None;
        }
        let offset = match mt.formattype {
            FORMAT_VideoInfo => VIDEO_PREFIX,
            VIDEO_INFO2 => VIDEO2_PREFIX,
            _ => return None,
        };
        let bytes = mt.format.get(offset..)?;
        let header = bitmap_header(bytes)?;
        // The VCM returns DWORD image lengths. Do not advertise truncated
        // buffers when a forged header would wrap the scanline calculation.
        image_size(header.bi_width, header.bi_height, 8)?;
        let bitmap = bytes.to_vec();
        let prefix = mt.format.get(..VIDEO_PREFIX)?.try_into().ok()?;
        let hic = ICLocate(
            ICTYPE_VIDEO,
            mt.subtype.d1,
            bitmap.as_ptr().cast(),
            std::ptr::null(),
            ICMODE_DECOMPRESS as u16,
        );
        if hic == 0 {
            return None;
        }
        Some(Self {
            hic,
            prefix,
            bitmap,
            header,
        })
    }

    fn media_type(&self, bitmap: &[u8], subtype: Guid, sample_size: u32) -> OwnedMediaType {
        let mut format = Vec::with_capacity(VIDEO_PREFIX + bitmap.len());
        format.extend_from_slice(&self.prefix);
        format.extend_from_slice(bitmap);
        OwnedMediaType {
            majortype: MEDIATYPE_Video,
            subtype,
            l_sample_size: sample_size,
            formattype: FORMAT_VideoInfo,
            format,
            ..Default::default()
        }
    }

    unsafe fn driver_format(&self) -> Option<OwnedMediaType> {
        let input = self.bitmap.as_ptr() as usize;
        let size =
            usize::try_from(ICSendMessage(self.hic, ICM_DECOMPRESS_GET_FORMAT, input, 0)).ok()?;
        if !(40..=MAX_FORMAT - VIDEO_PREFIX).contains(&size) {
            return None;
        }
        let mut bytes = Vec::<u8>::new();
        bytes.try_reserve_exact(size).ok()?;
        bytes.resize(size, 0);
        if ICSendMessage(
            self.hic,
            ICM_DECOMPRESS_GET_FORMAT,
            input,
            bytes.as_mut_ptr() as usize,
        ) != ICERR_OK
        {
            return None;
        }
        let bi = bitmap_header(&bytes)?;
        if bi.bi_compression == BI_RGB {
            image_size(bi.bi_width, bi.bi_height, bi.bi_bit_count)?;
            // Built-in RLE and indexed DIB codecs preserve their source palette.
            let src = self.header.bi_size as usize;
            let dst = bi.bi_size as usize;
            if bi.bi_bit_count == 8
                && self.header.bi_bit_count == 8
                && bytes[dst..].iter().all(|c| *c == 0)
            {
                let n = (self.bitmap.len() - src)
                    .min(bytes.len() - dst)
                    .min(256 * 4);
                bytes[dst..dst + n].copy_from_slice(&self.bitmap[src..src + n]);
            }
        }
        Some(self.media_type(&bytes, output_subtype(&bi)?, bi.bi_size_image))
    }

    pub(super) unsafe fn formats(&self) -> Vec<OwnedMediaType> {
        // DirectShow enumerates these proposals before the codec default.
        // QueryAccept/Connect must still ask VCM about each specific proposal.
        let cljr = u32::from_le_bytes(*b"CLJR");
        let formats = [
            (fourcc_subtype(cljr), cljr, 8),
            (fourcc_subtype(FCC_UYVY), FCC_UYVY, 16),
            (fourcc_subtype(FCC_YUY2), FCC_YUY2, 16),
            (MEDIASUBTYPE_RGB32, BI_RGB, 32),
            (MEDIASUBTYPE_RGB24, BI_RGB, 24),
            (MEDIASUBTYPE_RGB565, BI_BITFIELDS, 16),
            (MEDIASUBTYPE_RGB555, BI_RGB, 16),
            (MEDIASUBTYPE_RGB8, BI_RGB, 8),
        ];
        let mut out = Vec::with_capacity(formats.len() + 1);
        for (subtype, compression, depth) in formats {
            let Some(size) = image_size(self.header.bi_width, self.header.bi_height, depth) else {
                continue;
            };
            let bi = BitmapInfoHeader {
                bi_size: 40,
                bi_width: self.header.bi_width,
                bi_height: self.header.bi_height,
                bi_planes: 1,
                bi_bit_count: depth,
                bi_compression: compression,
                bi_size_image: size,
                ..Default::default()
            };
            let mut bytes = [0u8; 52];
            bytes
                .as_mut_ptr()
                .cast::<BitmapInfoHeader>()
                .write_unaligned(bi);
            let len = if compression == BI_BITFIELDS {
                for (mask, chunk) in [0xf800u32, 0x07e0, 0x001f]
                    .into_iter()
                    .zip(bytes[40..].chunks_exact_mut(4))
                {
                    chunk.copy_from_slice(&mask.to_le_bytes());
                }
                52
            } else {
                40
            };
            out.push(self.media_type(&bytes[..len], subtype, size));
        }
        if let Some(mt) = self.driver_format() {
            out.push(mt);
        }
        out
    }

    pub(super) unsafe fn accepts(&self, mt: &OwnedMediaType) -> bool {
        if mt.majortype != MEDIATYPE_Video || mt.formattype != FORMAT_VideoInfo {
            return false;
        }
        let Some(bitmap) = mt.format.get(VIDEO_PREFIX..) else {
            return false;
        };
        let Some(bi) = bitmap_header(bitmap) else {
            return false;
        };
        if bi.bi_compression == BI_RGB
            && (output_subtype(&bi) != Some(mt.subtype)
                || image_size(bi.bi_width, bi.bi_height, bi.bi_bit_count).is_none())
        {
            return false;
        }
        // Cropping or scaling requires ICDecompressEx, which our VCM does
        // not provide. A plain ICDecompressQuery cannot validate that case.
        for rect in mt.format[..32].chunks_exact(16) {
            let value = |i| i32::from_le_bytes(rect[i..i + 4].try_into().unwrap());
            if value(0) != 0
                || value(4) != 0
                || (value(8) != 0 && value(8) != bi.bi_width)
                || (value(12) != 0 && value(12) != bi.bi_height.abs())
            {
                return false;
            }
        }
        ICSendMessage(
            self.hic,
            ICM_DECOMPRESS_QUERY,
            self.bitmap.as_ptr() as usize,
            bitmap.as_ptr() as usize,
        ) == ICERR_OK
    }
}

#[cfg(test)]
mod tests {
    use super::super::filters::{create_pin, create_standard_filter};
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::msvfw32::{BI_RLE8, FCC_DIB, FCC_MRLE};
    use crate::misc::ole32::CoTaskMemFree;
    use crate::types::{S_FALSE, S_OK};
    use std::ffi::c_void;

    fn video(compression: u32, handler: u32, bpp: u16, info2: bool) -> OwnedMediaType {
        let start = if info2 { VIDEO2_PREFIX } else { VIDEO_PREFIX };
        let palette = if bpp == 8 { 256 * 4 } else { 0 };
        let mut format = vec![0u8; start + 40 + palette];
        format[40..48].copy_from_slice(&333_667i64.to_le_bytes());
        let header = BitmapInfoHeader {
            bi_size: 40,
            bi_width: 6,
            bi_height: 3,
            bi_planes: 1,
            bi_bit_count: bpp,
            bi_compression: compression,
            ..Default::default()
        };
        unsafe {
            format
                .as_mut_ptr()
                .add(start)
                .cast::<BitmapInfoHeader>()
                .write_unaligned(header);
        }
        if palette != 0 {
            format[start + 40..start + 44].copy_from_slice(&[4, 5, 6, 0]);
        }
        OwnedMediaType {
            majortype: MEDIATYPE_Video,
            subtype: fourcc_subtype(handler),
            formattype: if info2 { VIDEO_INFO2 } else { FORMAT_VideoInfo },
            format,
            ..Default::default()
        }
    }

    #[test]
    fn codec_default_uses_rgb_subtypes_and_keeps_non_rgb_fourcc() {
        unsafe {
            for (compression, handler, bpp, subtype, sample_size) in [
                (BI_RLE8, FCC_MRLE, 8, MEDIASUBTYPE_RGB8, 24),
                (BI_RGB, FCC_DIB, 16, MEDIASUBTYPE_RGB555, 36),
                (BI_RGB, FCC_DIB, 24, MEDIASUBTYPE_RGB24, 60),
                (BI_RGB, FCC_DIB, 32, MEDIASUBTYPE_RGB32, 72),
                (FCC_YUY2, FCC_YUY2, 16, MEDIASUBTYPE_RGB24, 60),
                (FCC_UYVY, FCC_UYVY, 16, MEDIASUBTYPE_RGB24, 60),
            ] {
                let source = video(compression, handler, bpp, true);
                let input = AviInput::open(&source).unwrap();
                let formats = input.formats();
                assert_eq!(formats.len(), 9);
                let out = formats.last().unwrap();
                assert_eq!(out.subtype, subtype);
                assert_eq!(out.formattype, FORMAT_VideoInfo);
                assert_eq!(out.l_sample_size, sample_size);
                assert_eq!(&out.format[..48], &source.format[..48]);
                assert_eq!(
                    &formats[5].format[88..100],
                    &[0, 248, 0, 0, 224, 7, 0, 0, 31, 0, 0, 0]
                );
                if bpp == 8 {
                    assert_eq!(&out.format[88..92], &[4, 5, 6, 0]);
                }
                assert!(input.accepts(out));
                assert!(!input.accepts(&formats[0]));
            }
            let mut hdr = BitmapInfoHeader {
                bi_bit_count: 4,
                ..Default::default()
            };
            assert_eq!(output_subtype(&hdr), None);
            hdr.bi_compression = FCC_YUY2;
            assert_eq!(output_subtype(&hdr), Some(fourcc_subtype(FCC_YUY2)));
        }
    }

    unsafe fn pin(filter: *mut c_void, name: &str) -> *mut c_void {
        let name: Vec<_> = name.encode_utf16().chain([0]).collect();
        let mut pin = std::ptr::null_mut::<c_void>();
        assert_eq!(
            com_call_slot(
                filter,
                11,
                name.as_ptr() as u64,
                (&mut pin as *mut _) as u64,
                0
            ),
            S_OK
        );
        pin
    }

    unsafe fn enumerate(pin: *mut c_void) -> Vec<OwnedMediaType> {
        let mut enumerator = std::ptr::null_mut::<c_void>();
        assert_eq!(
            com_call_slot(pin, 12, (&mut enumerator as *mut _) as u64, 0, 0),
            S_OK
        );
        let mut out = Vec::new();
        loop {
            let mut wire = std::ptr::null_mut::<AmMediaType>();
            let hr = com_call_slot(enumerator, 3, 1, (&mut wire as *mut _) as u64, 0);
            if hr == S_FALSE {
                break;
            }
            assert_eq!(hr, S_OK);
            out.push(OwnedMediaType::read_from(wire).unwrap());
            CoTaskMemFree(wire.read_unaligned().pb_format.cast());
            CoTaskMemFree(wire.cast());
        }
        com_call_release(enumerator);
        out
    }

    #[test]
    fn pin_negotiation_opens_vcm_and_invalidates_formats_on_disconnect() {
        unsafe {
            let mut filter = std::ptr::null_mut();
            assert_eq!(
                create_standard_filter(
                    CLSID_AVIDec,
                    "AVI Decompressor",
                    &[("XForm In", PINDIR_INPUT), ("XForm Out", PINDIR_OUTPUT)],
                    0,
                    &IID_IBaseFilter,
                    &mut filter
                ),
                S_OK
            );
            let input = pin(filter, "XForm In");
            let output = pin(filter, "XForm Out");
            let peer = create_pin(0, "source", PINDIR_OUTPUT, vec![]);
            let downstream = create_pin(0, "dest", PINDIR_INPUT, vec![]);
            assert!(enumerate(output).is_empty());
            assert_eq!(
                com_call_slot(output, 3, downstream as u64, 0, 0),
                VFW_E_NO_ACCEPTABLE_TYPES
            );
            let source = video(FCC_YUY2, FCC_YUY2, 16, false);
            let mut bytes = vec![0u8; 1 + source.format.len()];
            bytes[1..].copy_from_slice(&source.format);
            let mut wire = AmMediaType {
                majortype: source.majortype,
                subtype: source.subtype,
                formattype: source.formattype,
                cb_format: bytes.len() as u32 - 1,
                pb_format: bytes.as_mut_ptr().add(1),
                ..Default::default()
            };
            let mut unaligned = [0u8; 89];
            let guest = unaligned.as_mut_ptr().add(1).cast::<AmMediaType>();
            for (length, expected) in [
                (87, TYPE_NOT_ACCEPTED),
                (u32::MAX, VFW_E_INVALIDMEDIATYPE),
                (88, S_OK),
            ] {
                wire.cb_format = length;
                guest.write_unaligned(wire);
                assert_eq!(
                    com_call_slot(input, 4, peer as u64, guest as u64, 0),
                    expected
                );
            }
            bytes.fill(0);
            let formats = enumerate(output);
            assert_eq!(formats.len(), 9);
            assert_eq!(formats.last().unwrap().subtype, MEDIASUBTYPE_RGB24);
            for (index, expected) in [(0, S_FALSE), (3, S_OK), (6, S_FALSE), (8, S_OK)] {
                let mt = formats[index].alloc_co_task().unwrap();
                assert_eq!(com_call_slot(output, 11, mt as u64, 0, 0), expected);
                CoTaskMemFree(mt.read_unaligned().pb_format.cast());
                CoTaskMemFree(mt.cast());
            }
            assert_eq!(com_call_slot(output, 3, downstream as u64, 0, 0), S_OK);
            let mut actual = AmMediaType::default();
            assert_eq!(
                com_call_slot(output, 7, (&mut actual as *mut _) as u64, 0, 0),
                S_OK
            );
            assert_eq!(actual.subtype, MEDIASUBTYPE_RGB32);
            CoTaskMemFree(actual.pb_format.cast());
            for p in [downstream, output, input] {
                assert_eq!(com_call_slot(p, 5, 0, 0, 0), S_OK);
            }
            assert!(enumerate(output).is_empty());
            assert_eq!(com_call_slot(output, 11, guest as u64, 0, 0), S_FALSE);
            assert_eq!(com_call_release(peer), 0);
            assert_eq!(com_call_release(downstream), 0);
            com_call_release(input);
            com_call_release(output);
            assert_eq!(com_call_release(filter), 0);
        }
    }

    #[test]
    fn input_rejects_unknown_codecs_invalid_palette_and_bad_geometry() {
        unsafe {
            let unknown = u32::from_le_bytes(*b"NOPE");
            assert!(AviInput::open(&video(unknown, unknown, 16, false)).is_none());
            let mut mt = video(BI_RGB, FCC_DIB, 8, false);
            mt.format[80..84].copy_from_slice(&257u32.to_le_bytes());
            assert!(AviInput::open(&mt).is_none());
            let mut mt = video(BI_RGB, FCC_DIB, 24, false);
            mt.format[52..56].copy_from_slice(&i32::MAX.to_le_bytes());
            assert!(AviInput::open(&mt).is_none());
            let mut mt = video(BI_RGB, FCC_DIB, 24, true);
            mt.format.truncate(111);
            assert!(AviInput::open(&mt).is_none());
        }
    }
}
