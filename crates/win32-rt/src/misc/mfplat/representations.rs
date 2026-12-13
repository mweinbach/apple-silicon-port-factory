//! Audio and video media-type conversions and DirectShow representations.
//! Adapted from Wine 12.0-rc2 dlls/mfplat/mediatype.c, include/mfobjects.idl,
//! include/amvideo.idl, include/dvdmedia.h and include/mfapi.h.
//! Copyright 2017 Alistair Leslie-Hughes, LGPL-2.1-or-later.

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

use crate::com::{
    com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid, read_guid, Guid,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

use super::format_helpers::*;
use super::{
    MFCreateMediaType, MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDMEDIATYPE,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_MT_USER_DATA,
};

pub(super) const IID_VIDEO_TYPE: Guid = guid("b99f381f-a8f9-47a2-a5af-ca3a225a3890");
pub(super) const IID_AUDIO_TYPE: Guid = guid("26a0adc3-ce26-4672-9304-69552edd3faf");
const MF_MT_AVG_BITRATE: Guid = guid("20332624-fb0d-4d9e-bd0d-cbf6786c102e");
const MF_MT_AVG_BIT_ERROR_RATE: Guid = guid("799cabd6-3508-4db4-a3c7-569cd533deb1");
const MF_MT_MAX_KEYFRAME_SPACING: Guid = guid("c16eb52b-73a1-476f-8d62-839d6a020652");
const MF_MT_PAD_CONTROL_FLAGS: Guid = guid("4d0e73e5-80ea-4354-a9d0-1176ceb028ea");
const MF_MT_SOURCE_CONTENT_HINT: Guid = guid("68aca3cc-22d0-44e6-85f8-28167197fa38");
const MF_MT_DRM_FLAGS: Guid = guid("8772f323-355a-4cc7-bb78-6d61a048ae82");
const MF_MT_PALETTE: Guid = guid("6d283f42-9846-4410-afd9-654d503b1a54");
const MF_MT_MPEG_START_TIME_CODE: Guid = guid("91f67885-4333-4280-97cd-bd5a6c03a06e");
const MF_MT_MPEG2_PROFILE: Guid = guid("ad76a80b-2d5c-4e0b-b375-64e520137036");
const MF_MT_MPEG2_LEVEL: Guid = guid("96f66574-11c5-4015-8666-bff516436da7");
const MF_MT_MPEG2_FLAGS: Guid = guid("31e3991d-f701-4b2f-b426-8ae3bda9e04b");
const MF_MT_MPEG_SEQUENCE_HEADER: Guid = guid("3c036de7-3ad0-4c9e-9216-ee6d6ac21cb3");
const MF_MT_AM_FORMAT_TYPE: Guid = guid("73d1072d-1870-4174-a063-29ff4ff6c11e");

const PAN_SCAN: u64 = 0x0002_0000;
const BOTTOM_UP: u64 = 0x0008_0000;

// MFVIDEOFORMAT embeds 8-byte-aligned MFVideoInfo and MFVideoCompressedInfo.
// Name every padding field so the ABI write also initializes the padding.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VideoFormat {
    pub(crate) size: u32,
    pub(crate) size_padding: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) aspect: [u32; 2],
    pub(crate) chroma: u32,
    pub(crate) interlace: u32,
    pub(crate) transfer: u32,
    pub(crate) primaries: u32,
    pub(crate) matrix: u32,
    pub(crate) lighting: u32,
    pub(crate) fps: [u32; 2],
    pub(crate) nominal_range: u32,
    pub(crate) geometric: [u32; 4],
    pub(crate) minimum: [u32; 4],
    pub(crate) pan_scan: [u32; 4],
    pub(crate) flag_padding: u32,
    pub(crate) flags: u64,
    pub(crate) subtype: Guid,
    pub(crate) bitrate: i64,
    pub(crate) error_rate: i64,
    pub(crate) key_spacing: u32,
    pub(crate) compressed_padding: u32,
    pub(crate) surface: u32,
    pub(crate) palette_entries: u32,
    pub(crate) first_palette_entry: u32,
    pub(crate) tail_padding: u32,
}

const _: () = {
    assert!(std::mem::size_of::<VideoFormat>() == 176);
    assert!(std::mem::offset_of!(VideoFormat, flags) == 112);
    assert!(std::mem::offset_of!(VideoFormat, subtype) == 120);
    assert!(std::mem::offset_of!(VideoFormat, surface) == 160);
};

// A Media Foundation format block with no palette includes one inline
// MFPaletteEntry and tail padding. With a palette, the ABI uses one extra
// entry after the declared palette, then any private codec bytes.
pub(super) fn video_fixed_size(entries: u32) -> Option<u32> {
    match entries {
        0 => Some(size_of::<VideoFormat>() as u32),
        1..=256 => Some(offset_of!(VideoFormat, first_palette_entry) as u32 + 4 * (entries + 1)),
        _ => None,
    }
}

unsafe fn read_guid_attr(mt: *mut c_void, key: &Guid) -> Result<Guid, HRESULT> {
    let mut value = Guid::ZERO;
    let hr = com_call_slot(
        mt,
        10,
        key as *const _ as u64,
        (&mut value as *mut Guid) as u64,
        0,
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok(value)
    }
}

unsafe fn read_pair(mt: *mut c_void, key: &Guid) -> [u32; 2] {
    let mut value = 0u64;
    if com_call_slot(
        mt,
        8,
        key as *const _ as u64,
        (&mut value as *mut u64) as u64,
        0,
    ) < 0
    {
        return [0; 2];
    }
    [(value >> 32) as u32, value as u32]
}

unsafe fn blob_size(mt: *mut c_void, key: &Guid) -> Result<u32, HRESULT> {
    let mut len = 0u32;
    let hr = com_call_slot(
        mt,
        14,
        key as *const _ as u64,
        (&mut len as *mut u32) as u64,
        0,
    );
    if hr == MF_E_ATTRIBUTENOTFOUND {
        Ok(0)
    } else if hr < 0 {
        Err(hr)
    } else {
        Ok(len)
    }
}

unsafe fn copy_blob(mt: *mut c_void, key: &Guid, out: *mut u8, size: u32) -> Result<(), HRESULT> {
    if size == 0 {
        return Ok(());
    }
    let mut actual = 0u32;
    let hr = com_call_slot_raw(
        mt,
        15,
        &[
            key as *const _ as u64,
            out as u64,
            u64::from(size),
            (&mut actual as *mut u32) as u64,
        ],
    )
    .ok_or(E_POINTER)? as HRESULT;
    if hr < 0 {
        Err(hr)
    } else if actual != size {
        Err(MF_E_INVALIDMEDIATYPE)
    } else {
        Ok(())
    }
}

unsafe fn read_area(mt: *mut c_void, key: &Guid) -> [u32; 4] {
    let mut area = [0u32; 4];
    if copy_blob(mt, key, area.as_mut_ptr().cast(), 16).is_err() {
        return [0; 4];
    }
    area
}

unsafe fn set_flags(mt: *mut c_void, flags: u64, hr: &mut HRESULT) {
    for (key, value) in [
        (MF_MT_PAN_SCAN_ENABLED, u32::from(flags & PAN_SCAN != 0)),
        (MF_MT_PAD_CONTROL_FLAGS, (flags & 3) as u32),
        (MF_MT_SOURCE_CONTENT_HINT, ((flags >> 2) & 7) as u32),
        (MF_MT_DRM_FLAGS, ((flags >> 5) & 3) as u32),
    ] {
        if value != 0 {
            mt_set_u32(mt, &key, value, hr);
        }
    }
}

pub(super) unsafe fn init_from_video_format(
    mt: *mut c_void,
    input: *const u8,
    size: u32,
) -> HRESULT {
    if mt.is_null() || input.is_null() || size < size_of::<VideoFormat>() as u32 {
        return E_INVALIDARG;
    }
    let f = input.cast::<VideoFormat>().read_unaligned();
    let Some(fixed_size) = video_fixed_size(f.palette_entries) else {
        return E_INVALIDARG;
    };
    if f.size != size || fixed_size > size {
        return E_INVALIDARG;
    }
    let known = lookup_video_format(&f.subtype);
    let mut hr = S_OK;
    mt_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO, &mut hr);
    if f.subtype != Guid::ZERO {
        mt_set_guid(mt, &MF_MT_SUBTYPE, &f.subtype, &mut hr);
    }
    if known.is_some() {
        mt_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1, &mut hr);
        mt_set_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES, 1, &mut hr);
    }
    if f.width != 0 && f.height != 0 {
        mt_set_u64_pair(mt, &MF_MT_FRAME_SIZE, f.width, f.height, &mut hr);
        if let Some(known) = known {
            let Some(stride) =
                checked_stride_for_format(known, f.width).filter(|&n| n <= i32::MAX as u32)
            else {
                return E_INVALIDARG;
            };
            if stride > 0 {
                let stride = if !known.yuv && f.flags & BOTTOM_UP != 0 {
                    stride.wrapping_neg()
                } else {
                    stride
                };
                mt_set_u32(mt, &MF_MT_DEFAULT_STRIDE, stride, &mut hr);
            }
            let mut sample_size = 0;
            if calculate_image_size(&f.subtype, f.width, f.height, &mut sample_size) >= 0 {
                mt_set_u32(mt, &MF_MT_SAMPLE_SIZE, sample_size, &mut hr);
            }
        }
    }
    for (key, [num, den]) in [
        (MF_MT_PIXEL_ASPECT_RATIO, f.aspect),
        (MF_MT_FRAME_RATE, f.fps),
    ] {
        if den != 0 {
            mt_set_u64_pair(mt, &key, num, den, &mut hr);
        }
    }
    for (key, value) in [
        (MF_MT_VIDEO_CHROMA_SITING, f.chroma),
        (MF_MT_INTERLACE_MODE, f.interlace),
        (MF_MT_TRANSFER_FUNCTION, f.transfer),
        (MF_MT_VIDEO_PRIMARIES, f.primaries),
        (MF_MT_YUV_MATRIX, f.matrix),
        (MF_MT_VIDEO_LIGHTING, f.lighting),
        (MF_MT_VIDEO_NOMINAL_RANGE, f.nominal_range),
        (MF_MT_AVG_BITRATE, f.bitrate as u32),
        (MF_MT_AVG_BIT_ERROR_RATE, f.error_rate as u32),
        (MF_MT_MAX_KEYFRAME_SPACING, f.key_spacing),
    ] {
        if value != 0 {
            mt_set_u32(mt, &key, value, &mut hr);
        }
    }
    for (key, area) in [
        (MF_MT_GEOMETRIC_APERTURE, f.geometric),
        (MF_MT_MINIMUM_DISPLAY_APERTURE, f.minimum),
        (MF_MT_PAN_SCAN_APERTURE, f.pan_scan),
    ] {
        if area[2] != 0 && area[3] != 0 {
            mt_set_blob(mt, &key, area.as_ptr().cast(), 16, &mut hr);
        }
    }
    set_flags(mt, f.flags, &mut hr);
    if f.palette_entries > 0 {
        mt_set_blob(
            mt,
            &MF_MT_PALETTE,
            input.add(offset_of!(VideoFormat, first_palette_entry)),
            f.palette_entries * 4,
            &mut hr,
        );
    }
    if size > fixed_size {
        mt_set_blob(
            mt,
            &MF_MT_USER_DATA,
            input.add(fixed_size as usize),
            size - fixed_size,
            &mut hr,
        );
    }
    hr
}

unsafe fn build_video_format(
    mt: *mut c_void,
    stride: Option<i32>,
) -> Result<(*mut u8, u32), HRESULT> {
    let palette = blob_size(mt, &MF_MT_PALETTE)?;
    if palette % 4 != 0 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let fixed = video_fixed_size(palette / 4).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let user = blob_size(mt, &MF_MT_USER_DATA)?;
    let size = fixed.checked_add(user).ok_or(E_OUTOFMEMORY)?;
    let get = |key| mt_get_u32(mt, &key).unwrap_or(0);
    let subtype = read_guid_attr(mt, &MF_MT_SUBTYPE).unwrap_or_default();
    let [width, height] = read_pair(mt, &MF_MT_FRAME_SIZE);
    let mut flags = u64::from(get(MF_MT_PAD_CONTROL_FLAGS) & 3)
        | (u64::from(get(MF_MT_SOURCE_CONTENT_HINT) & 7) << 2)
        | (u64::from(get(MF_MT_DRM_FLAGS) & 3) << 5);
    if get(MF_MT_PAN_SCAN_ENABLED) != 0 {
        flags |= PAN_SCAN;
    }
    if stride.unwrap_or_else(|| get(MF_MT_DEFAULT_STRIDE) as i32) < 0 {
        flags |= BOTTOM_UP;
    }
    let format = VideoFormat {
        size,
        width,
        height,
        aspect: read_pair(mt, &MF_MT_PIXEL_ASPECT_RATIO),
        fps: read_pair(mt, &MF_MT_FRAME_RATE),
        chroma: get(MF_MT_VIDEO_CHROMA_SITING),
        interlace: get(MF_MT_INTERLACE_MODE),
        transfer: get(MF_MT_TRANSFER_FUNCTION),
        primaries: get(MF_MT_VIDEO_PRIMARIES),
        matrix: get(MF_MT_YUV_MATRIX),
        lighting: get(MF_MT_VIDEO_LIGHTING),
        nominal_range: get(MF_MT_VIDEO_NOMINAL_RANGE),
        geometric: read_area(mt, &MF_MT_GEOMETRIC_APERTURE),
        minimum: read_area(mt, &MF_MT_MINIMUM_DISPLAY_APERTURE),
        pan_scan: if flags & PAN_SCAN != 0 {
            read_area(mt, &MF_MT_PAN_SCAN_APERTURE)
        } else {
            [0; 4]
        },
        flags,
        subtype,
        bitrate: i64::from(get(MF_MT_AVG_BITRATE)),
        error_rate: i64::from(get(MF_MT_AVG_BIT_ERROR_RATE)),
        key_spacing: get(MF_MT_MAX_KEYFRAME_SPACING),
        surface: subtype.d1,
        palette_entries: palette / 4,
        ..VideoFormat::default()
    };
    let mem = CoTaskMemAlloc(size as usize).cast::<u8>();
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    // This covers any extension past the fixed structure, including the
    // reserved palette entry when a custom palette is present.
    if fixed > size_of::<VideoFormat>() as u32 {
        mem.add(size_of::<VideoFormat>())
            .write_bytes(0, fixed as usize - size_of::<VideoFormat>());
    }
    mem.cast::<VideoFormat>().write_unaligned(format);
    let copied = copy_blob(
        mt,
        &MF_MT_PALETTE,
        mem.add(offset_of!(VideoFormat, first_palette_entry)),
        palette,
    )
    .and_then(|()| copy_blob(mt, &MF_MT_USER_DATA, mem.add(fixed as usize), user));
    if let Err(hr) = copied {
        CoTaskMemFree(mem.cast());
        return Err(hr);
    }
    Ok((mem, size))
}

pub(super) unsafe fn make_video_format(
    mt: *mut c_void,
    out: *mut *mut u8,
    size: *mut u32,
    stride: Option<i32>,
) -> HRESULT {
    if out.is_null() || size.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    size.write_unaligned(0);
    if mt.is_null() {
        return E_INVALIDARG;
    }
    match build_video_format(mt, stride) {
        Ok((data, length)) => {
            out.write_unaligned(data);
            size.write_unaligned(length);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn create_type(
    iid: &Guid,
    out: *mut *mut c_void,
    init: impl FnOnce(*mut c_void) -> HRESULT,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let mut mt = null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 {
        return hr;
    }
    let mut hr = init(mt);
    if hr >= 0 {
        hr = com_call_qi(mt, iid, out);
    }
    com_call_release(mt);
    hr
}

pub(super) unsafe fn create_audio_type(input: *const u8, out: *mut *mut c_void) -> HRESULT {
    create_type(&IID_AUDIO_TYPE, out, |mt| {
        if input.is_null() {
            return E_INVALIDARG;
        }
        let size = 18 + u32::from(input.add(16).cast::<u16>().read_unaligned());
        init_media_type_from_wave_format_ex(mt, input, size)
    })
}

pub(super) unsafe fn create_video_type(input: *const u8, out: *mut *mut c_void) -> HRESULT {
    create_type(&IID_VIDEO_TYPE, out, |mt| {
        if input.is_null() {
            return E_INVALIDARG;
        }
        init_from_video_format(mt, input, input.cast::<u32>().read_unaligned())
    })
}

pub(super) unsafe fn create_video_type_from_subtype(
    subtype: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    create_type(&IID_VIDEO_TYPE, out, |mt| {
        let Some(subtype) = read_guid(subtype) else {
            return E_INVALIDARG;
        };
        let mut hr = S_OK;
        mt_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO, &mut hr);
        mt_set_guid(mt, &MF_MT_SUBTYPE, &subtype, &mut hr);
        hr
    })
}

pub(super) unsafe fn create_video_type_from_header(
    header: *const u8,
    size: u32,
    aspect: [u32; 2],
    interlace: u32,
    flags: u64,
    subtype: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    create_type(&IID_VIDEO_TYPE, out, |mt| {
        if header.is_null() || size < size_of::<VideoInfoHeaderRaw>() as u32 {
            return E_INVALIDARG;
        }
        let info = header.cast::<VideoInfoHeaderRaw>().read_unaligned();
        let compression = info.bmi_header.bi_compression;
        let inferred = mediatype_guid(compression);
        let subtype = if subtype.is_null() && compression > 3 {
            &inferred
        } else {
            subtype
        };
        let mut hr = init_media_type_from_video_info_header(mt, header, size, subtype);
        if aspect[1] != 0 {
            mt_set_u64_pair(mt, &MF_MT_PIXEL_ASPECT_RATIO, aspect[0], aspect[1], &mut hr);
        }
        if interlace != 0 {
            mt_set_u32(mt, &MF_MT_INTERLACE_MODE, interlace, &mut hr);
        }
        set_flags(mt, flags, &mut hr);
        if flags & BOTTOM_UP != 0 {
            if let Some(stride) = mt_get_u32(mt, &MF_MT_DEFAULT_STRIDE) {
                mt_set_u32(
                    mt,
                    &MF_MT_DEFAULT_STRIDE,
                    (stride as i32).unsigned_abs().wrapping_neg(),
                    &mut hr,
                );
            }
        }
        hr
    })
}

pub(super) unsafe fn init_from_mpeg(
    mt: *mut c_void,
    input: *const u8,
    size: u32,
    subtype: *const Guid,
    mpeg2: bool,
) -> HRESULT {
    // Sequence data starts at offsetof(..., SequenceHeader), before any
    // compiler padding in sizeof(MPEG1VIDEOINFO) or sizeof(MPEG2VIDEOINFO).
    let (header, sequence) = if mpeg2 { (112, 132) } else { (88, 96) };
    if mt.is_null() || input.is_null() || size < sequence {
        return E_INVALIDARG;
    }
    let word = |offset: usize| input.add(offset).cast::<u32>().read_unaligned();
    let start = word(header);
    let length = word(header + 4);
    if length > size - sequence {
        return E_INVALIDARG;
    }
    let mut hr = if mpeg2 {
        init_media_type_from_video_info_header2(mt, input, header as u32, subtype)
    } else {
        init_media_type_from_video_info_header(mt, input, header as u32, subtype)
    };
    if start != 0 {
        mt_set_u32(mt, &MF_MT_MPEG_START_TIME_CODE, start, &mut hr);
    }
    if length != 0 {
        mt_set_blob(
            mt,
            &MF_MT_MPEG_SEQUENCE_HEADER,
            input.add(sequence as usize),
            length,
            &mut hr,
        );
    }
    if mpeg2 {
        for (i, key) in [MF_MT_MPEG2_PROFILE, MF_MT_MPEG2_LEVEL, MF_MT_MPEG2_FLAGS]
            .iter()
            .enumerate()
        {
            let value = word(header + 8 + i * 4);
            if value != 0 {
                mt_set_u32(mt, key, value, &mut hr);
            }
        }
    }
    hr
}

// DirectShow AM_MEDIA_TYPE is a 64-bit structure with two natural alignment
// holes around cbFormat. Initialize both before passing the object to guests.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AmType {
    major: Guid,
    subtype: Guid,
    fixed: i32,
    temporal: i32,
    sample_size: u32,
    format: Guid,
    align_unknown: u32,
    unknown: *mut c_void,
    bytes: u32,
    align_data: u32,
    data: *mut u8,
}

const _: () = {
    assert!(size_of::<AmType>() == 88);
    assert!(offset_of!(AmType, format) == 44);
    assert!(offset_of!(AmType, unknown) == 64);
    assert!(offset_of!(AmType, data) == 80);
};

const AM_REPRESENTATION: Guid = guid("e2e42ad2-132c-491e-a268-3c7c2dca181f");
const FORMAT_MF_VIDEO: Guid = guid("aed4ab2d-7326-43cb-9464-c879cab9c43d");
const FORMAT_VIDEO: Guid = guid("05589f80-c356-11ce-bf01-00aa0055595a");
const FORMAT_VIDEO2: Guid = guid("f72a76a0-eb0a-11d0-ac4e-0000c0cc16ba");
const FORMAT_WAVE: Guid = guid("05589f81-c356-11ce-bf01-00aa0055595a");
const FORMAT_MPEG1: Guid = guid("05589f82-c356-11ce-bf01-00aa0055595a");
const FORMAT_MPEG2: Guid = guid("e06d80e3-db46-11cf-b4d1-00805f6cbbea");
const MPEG1_PACKET: Guid = guid("e436eb80-524f-11ce-9f53-0020af0ba770");
const MPEG1_PAYLOAD: Guid = guid("e436eb81-524f-11ce-9f53-0020af0ba770");
const MPEG2_VIDEO: Guid = guid("e06d8026-db46-11cf-b4d1-00805f6cbbea");
const UNSUPPORTED_REPRESENTATION: HRESULT = 0xc00d_36b7u32 as HRESULT;

const SUBTYPE_PAIRS: &[(Guid, Guid)] = &[
    (
        MF_VIDEO_FORMAT_RGB1,
        guid("e436eb78-524f-11ce-9f53-0020af0ba770"),
    ),
    (
        MF_VIDEO_FORMAT_RGB4,
        guid("e436eb79-524f-11ce-9f53-0020af0ba770"),
    ),
    (MF_VIDEO_FORMAT_RGB8, MEDIASUBTYPE_RGB8),
    (MF_VIDEO_FORMAT_RGB555, MEDIASUBTYPE_RGB555),
    (MF_VIDEO_FORMAT_RGB565, MEDIASUBTYPE_RGB565),
    (MF_VIDEO_FORMAT_RGB24, MEDIASUBTYPE_RGB24),
    (MF_VIDEO_FORMAT_RGB32, MEDIASUBTYPE_RGB32),
    (MF_VIDEO_FORMAT_ARGB32, MEDIASUBTYPE_ARGB32),
    (
        mediatype_guid(25),
        guid("297c55af-e209-4cb3-b757-c76d6b9c88a8"),
    ),
    (
        mediatype_guid(26),
        guid("6e6415e6-5c24-425f-93cd-80102b3d1cca"),
    ),
    (
        MF_VIDEO_FORMAT_A2B10G10R10,
        guid("2f8bb76d-b644-4550-acf3-d30caa65d5c5"),
    ),
    (
        MF_VIDEO_FORMAT_A2R10G10B10,
        guid("576f7893-bdf6-48c4-875f-ae7b81834567"),
    ),
];

fn to_am(subtype: Guid) -> Guid {
    SUBTYPE_PAIRS
        .iter()
        .find_map(|&(mf, am)| (subtype == mf).then_some(am))
        .unwrap_or(subtype)
}

fn to_mf(subtype: Guid) -> Guid {
    SUBTYPE_PAIRS
        .iter()
        .find_map(|&(mf, am)| (subtype == am).then_some(mf))
        .unwrap_or(subtype)
}

unsafe fn video_info(
    mt: *mut c_void,
    subtype: Guid,
    stride_override: Option<i32>,
) -> Result<VideoInfoHeader2Raw, HRESULT> {
    let get = |key| mt_get_u32(mt, &key).unwrap_or(0);
    let known = lookup_video_format(&subtype);
    let mut v = VideoInfoHeader2Raw::default();
    let b = &mut v.bmi_header;
    b.bi_size = size_of::<BitmapInfoHeaderRaw>() as u32;
    b.bi_planes = 1;
    b.bi_bit_count = known.map_or(0, |f| f.bpp as u16);
    b.bi_compression = match subtype {
        MF_VIDEO_FORMAT_RGB565 => 3,
        MF_VIDEO_FORMAT_RGB1
        | MF_VIDEO_FORMAT_RGB4
        | MF_VIDEO_FORMAT_RGB8
        | MF_VIDEO_FORMAT_RGB555
        | MF_VIDEO_FORMAT_RGB24
        | MF_VIDEO_FORMAT_RGB32
        | MF_VIDEO_FORMAT_ARGB32
        | MF_VIDEO_FORMAT_ABGR32 => 0,
        _ => subtype.d1,
    };
    b.bi_size_image = get(MF_MT_SAMPLE_SIZE);
    v.dw_bit_rate = get(MF_MT_AVG_BITRATE);
    v.dw_bit_error_rate = get(MF_MT_AVG_BIT_ERROR_RATE);
    let [num, den] = read_pair(mt, &MF_MT_FRAME_RATE);
    if num != 0 {
        v.avg_time_per_frame =
            ((10_000_000u64 * u64::from(den) + u64::from(num / 2)) / u64::from(num)) as i64;
    }
    let [width, height] = read_pair(mt, &MF_MT_FRAME_SIZE);
    if width != 0 || height != 0 {
        let stride = stride_override.unwrap_or_else(|| get(MF_MT_DEFAULT_STRIDE) as i32);
        let bottom_up = matches!(b.bi_compression, 0 | 3);
        let pixels = if stride != 0 {
            match known {
                Some(f) if f.bpp < 8 => stride
                    .unsigned_abs()
                    .checked_mul(8 / u32::from(f.bpp))
                    .ok_or(E_INVALIDARG)?,
                Some(_) if subtype == MF_VIDEO_FORMAT_P010 => stride.unsigned_abs() / 2,
                Some(f) => stride.unsigned_abs() / (u32::from(f.bpp) / 8),
                None => stride.unsigned_abs(),
            }
        } else {
            width
        };
        b.bi_width = i32::try_from(pixels).map_err(|_| E_INVALIDARG)?;
        b.bi_height = i32::try_from(height).map_err(|_| E_INVALIDARG)?;
        if bottom_up && stride > 0 {
            b.bi_height = -b.bi_height;
        }
        let mut image = 0;
        if calculate_image_size(&subtype, pixels, height, &mut image) >= 0 {
            b.bi_size_image = image;
        }
        if pixels > width {
            v.rc_source.right = width as i32;
            v.rc_source.bottom = height as i32;
            v.rc_target = v.rc_source;
        }
    }
    let color = ((get(MF_MT_VIDEO_CHROMA_SITING) & 15) << 8)
        | ((get(MF_MT_VIDEO_NOMINAL_RANGE) & 7) << 12)
        | ((get(MF_MT_YUV_MATRIX) & 7) << 15)
        | ((get(MF_MT_VIDEO_LIGHTING) & 15) << 18)
        | ((get(MF_MT_VIDEO_PRIMARIES) & 31) << 22)
        | ((get(MF_MT_TRANSFER_FUNCTION) & 31) << 27);
    if color != 0 {
        v.dw_control_flags = color | 0x80;
    }
    v.dw_interlace_flags = match get(MF_MT_INTERLACE_MODE) {
        0 | 2 => 0,
        7 => 0x81,
        _ => 1,
    };
    Ok(v)
}

unsafe fn write_video_info(
    mt: *mut c_void,
    am: &mut AmType,
    stride: Option<i32>,
) -> Result<(), HRESULT> {
    if am.format == Guid::ZERO {
        am.format = match am.subtype {
            MPEG1_PACKET | MPEG1_PAYLOAD => FORMAT_MPEG1,
            MPEG2_VIDEO => FORMAT_MPEG2,
            _ => FORMAT_VIDEO,
        };
    }
    // MPEG1 and MPEG2 carry a sequence header inside a variable-length
    // array. cbFormat uses sizeof(struct) + data, the bytes begin at offsetof.
    let (base, tail, key): (u32, usize, Guid) = match am.format {
        FORMAT_VIDEO => (88, 88, MF_MT_USER_DATA),
        FORMAT_VIDEO2 => (112, 112, MF_MT_USER_DATA),
        FORMAT_MPEG1 => (104, 96, MF_MT_MPEG_SEQUENCE_HEADER),
        FORMAT_MPEG2 => (136, 132, MF_MT_MPEG_SEQUENCE_HEADER),
        FORMAT_WAVE => return Err(E_INVALIDARG),
        _ => return Err(UNSUPPORTED_REPRESENTATION),
    };
    let extra = blob_size(mt, &key)?;
    let size = base.checked_add(extra).ok_or(E_OUTOFMEMORY)?;
    let mut v = video_info(mt, am.subtype, stride)?;
    let mem = CoTaskMemAlloc(size as usize).cast::<u8>();
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    // Initialize only bytes not supplied by the caller's attribute blob.
    mem.write_bytes(0, base as usize);
    if base as usize > tail {
        mem.add(tail + extra as usize)
            .write_bytes(0, base as usize - tail);
    }
    if let Err(hr) = copy_blob(mt, &key, mem.add(tail), extra) {
        CoTaskMemFree(mem.cast());
        return Err(hr);
    }
    match am.format {
        FORMAT_VIDEO | FORMAT_VIDEO2 => v.bmi_header.bi_size += extra,
        FORMAT_MPEG1 => v.bmi_header.bi_size = 0,
        _ => (),
    }
    if matches!(am.format, FORMAT_VIDEO | FORMAT_MPEG1) {
        mem.cast::<VideoInfoHeaderRaw>()
            .write_unaligned(VideoInfoHeaderRaw {
                rc_source: v.rc_source,
                rc_target: v.rc_target,
                dw_bit_rate: v.dw_bit_rate,
                dw_bit_error_rate: v.dw_bit_error_rate,
                avg_time_per_frame: v.avg_time_per_frame,
                bmi_header: v.bmi_header,
            });
    } else {
        mem.cast::<VideoInfoHeader2Raw>().write_unaligned(v);
    }
    if matches!(am.format, FORMAT_MPEG1 | FORMAT_MPEG2) {
        let header = if am.format == FORMAT_MPEG1 { 88 } else { 112 };
        let word = |offset, value| mem.add(offset).cast::<u32>().write_unaligned(value);
        word(
            header,
            mt_get_u32(mt, &MF_MT_MPEG_START_TIME_CODE).unwrap_or(0),
        );
        word(header + 4, extra);
        if am.format == FORMAT_MPEG2 {
            for (i, key) in [MF_MT_MPEG2_PROFILE, MF_MT_MPEG2_LEVEL, MF_MT_MPEG2_FLAGS]
                .iter()
                .enumerate()
            {
                word(header + 8 + i * 4, mt_get_u32(mt, key).unwrap_or(0));
            }
        }
    }
    am.data = mem;
    am.bytes = size;
    am.fixed = i32::from(lookup_video_format(&am.subtype).is_some());
    am.temporal = 1 - am.fixed;
    am.subtype = to_am(am.subtype);
    Ok(())
}

unsafe fn fill_am_type(
    mt: *mut c_void,
    am: &mut AmType,
    stride: Option<i32>,
) -> Result<(), HRESULT> {
    let hr = com_call_slot(mt, 33, (&mut am.major as *mut Guid) as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    am.subtype = read_guid_attr(mt, &MF_MT_SUBTYPE)?;
    am.fixed = mt_get_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES).unwrap_or(0) as i32;
    am.temporal = i32::from(mt_get_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT).unwrap_or(0) == 0);
    am.sample_size = mt_get_u32(mt, &MF_MT_SAMPLE_SIZE).unwrap_or(0);
    match am.major {
        MF_MEDIA_TYPE_AUDIO => {
            if !matches!(am.format, FORMAT_WAVE | Guid::ZERO) {
                return Err(E_INVALIDARG);
            }
            let extensible = mt_get_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0) > 2
                || [
                    MF_MT_AUDIO_CHANNEL_MASK,
                    MF_MT_AUDIO_VALID_BITS_PER_SAMPLE,
                    MF_MT_AUDIO_SAMPLES_PER_BLOCK,
                ]
                .iter()
                .any(|key| mt_has_item(mt, key));
            let hr = create_wave_format_ex_from_media_type(
                mt,
                &mut am.data,
                &mut am.bytes,
                u32::from(extensible),
            );
            if hr < 0 {
                return Err(hr);
            }
            am.format = FORMAT_WAVE;
            Ok(())
        }
        MF_MEDIA_TYPE_VIDEO if am.format == FORMAT_MF_VIDEO => {
            (am.data, am.bytes) = build_video_format(mt, stride)?;
            Ok(())
        }
        MF_MEDIA_TYPE_VIDEO => write_video_info(mt, am, stride),
        _ => Err(UNSUPPORTED_REPRESENTATION),
    }
}

pub(super) unsafe fn init_am_type(
    mt: *mut c_void,
    format: *const Guid,
    out: *mut u8,
    stride: Option<i32>,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut am = AmType::default();
    let hr = if let Some(format) = read_guid(format) {
        am.format = format;
        match fill_am_type(mt, &mut am, stride) {
            Ok(()) => S_OK,
            Err(hr) => hr,
        }
    } else {
        E_POINTER
    };
    if hr < 0 {
        CoTaskMemFree(am.data.cast());
        am.data = null_mut();
        am.bytes = 0;
    }
    out.cast::<AmType>().write_unaligned(am);
    hr
}

pub(super) unsafe fn make_am_type(
    mt: *mut c_void,
    format: *const Guid,
    out: *mut *mut u8,
    stride: Option<i32>,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let mem = CoTaskMemAlloc(size_of::<AmType>()).cast::<u8>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = init_am_type(mt, format, mem, stride);
    if hr < 0 {
        CoTaskMemFree(mem.cast());
    } else {
        out.write_unaligned(mem);
    }
    hr
}

pub(super) unsafe fn get_representation(
    mt: *mut c_void,
    repr: *const Guid,
    out: *mut *mut c_void,
    stride: Option<i32>,
    video_view: bool,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let format = match read_guid(repr) {
        Some(AM_REPRESENTATION) => Guid::ZERO,
        Some(FORMAT_WAVE) if !video_view => FORMAT_WAVE,
        Some(g @ (FORMAT_VIDEO | FORMAT_VIDEO2 | FORMAT_MF_VIDEO)) => g,
        _ => return UNSUPPORTED_REPRESENTATION,
    };
    make_am_type(mt, &format, out.cast(), stride)
}

pub(super) unsafe fn free_representation(repr: *const c_void) -> HRESULT {
    if repr.is_null() {
        return E_INVALIDARG;
    }
    let am = repr.cast::<AmType>().read_unaligned();
    CoTaskMemFree(am.data.cast());
    CoTaskMemFree(repr.cast_mut());
    S_OK
}

pub(super) unsafe fn init_from_am_type(mt: *mut c_void, input: *const u8) -> HRESULT {
    if mt.is_null() || input.is_null() {
        return E_INVALIDARG;
    }
    let am = input.cast::<AmType>().read_unaligned();
    if am.bytes > 0 && am.data.is_null() {
        return E_INVALIDARG;
    }
    let mut hr = com_call_slot(mt, 20, 0, 0, 0);
    if hr < 0 {
        return hr;
    }
    let subtype = to_mf(am.subtype);
    hr = match (am.major, am.format) {
        (MF_MEDIA_TYPE_VIDEO, FORMAT_VIDEO) => {
            init_media_type_from_video_info_header(mt, am.data, am.bytes, &subtype)
        }
        (MF_MEDIA_TYPE_VIDEO, FORMAT_VIDEO2) => {
            init_media_type_from_video_info_header2(mt, am.data, am.bytes, &subtype)
        }
        (MF_MEDIA_TYPE_VIDEO, FORMAT_MPEG1) => {
            init_from_mpeg(mt, am.data, am.bytes, &subtype, false)
        }
        (MF_MEDIA_TYPE_VIDEO, FORMAT_MPEG2) => {
            init_from_mpeg(mt, am.data, am.bytes, &subtype, true)
        }
        (MF_MEDIA_TYPE_VIDEO, FORMAT_MF_VIDEO) => init_from_video_format(mt, am.data, am.bytes),
        (MF_MEDIA_TYPE_AUDIO, FORMAT_WAVE) => {
            init_media_type_from_wave_format_ex(mt, am.data, am.bytes)
        }
        (MF_MEDIA_TYPE_AUDIO, Guid::ZERO) => {
            mt_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO, &mut hr);
            mt_set_guid(mt, &MF_MT_SUBTYPE, &am.subtype, &mut hr);
            mt_set_guid(mt, &MF_MT_AM_FORMAT_TYPE, &Guid::ZERO, &mut hr);
            mt_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1, &mut hr);
            hr
        }
        _ => UNSUPPORTED_REPRESENTATION,
    };
    if hr < 0 {
        return hr;
    }
    for (key, value) in [
        (MF_MT_ALL_SAMPLES_INDEPENDENT, u32::from(am.temporal == 0)),
        (MF_MT_FIXED_SIZE_SAMPLES, u32::from(am.fixed != 0)),
        (MF_MT_SAMPLE_SIZE, am.sample_size),
    ] {
        if value != 0 && !mt_has_item(mt, &key) {
            mt_set_u32(mt, &key, value, &mut hr);
        }
    }
    hr
}

pub(super) unsafe fn create_from_representation(
    repr: *const Guid,
    data: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if read_guid(repr) != Some(AM_REPRESENTATION) {
        return UNSUPPORTED_REPRESENTATION;
    }
    create_type(&super::IID_IMFMediaType, out, |mt| {
        init_from_am_type(mt, data)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{register_vtable, IID_IUnknown};
    use crate::misc::evr::MFInitVideoFormat_RGB;
    use crate::misc::mfplat::{
        IID_IMFAttributes, IID_IMFMediaType, MFCreateAMMediaTypeFromMFMediaType,
        MFCreateAudioMediaType, MFCreateMFVideoFormatFromMFMediaType,
        MFCreateMediaTypeFromRepresentation, MFCreateVideoMediaType,
        MFCreateVideoMediaTypeFromSubtype, MFCreateVideoMediaTypeFromVideoInfoHeader,
        MFInitAMMediaTypeFromMFMediaType, MFInitMediaTypeFromAMMediaType,
        MFInitMediaTypeFromMFVideoFormat, MFInitMediaTypeFromMPEG1VideoInfo,
        MFInitMediaTypeFromMPEG2VideoInfo,
    };
    use crate::types::{E_FAIL, E_NOINTERFACE};
    use std::ptr::null;

    unsafe fn borrowed_format(mt: *mut c_void) -> *const u8 {
        com_call_slot_raw(mt, 38, &[]).unwrap() as *const u8
    }

    unsafe fn representation(mt: *mut c_void, guid: &Guid) -> Result<*mut AmType, HRESULT> {
        let mut am: *mut AmType = null_mut();
        let hr = com_call_slot(
            mt,
            36,
            guid as *const _ as u64,
            (&mut am as *mut *mut AmType) as u64,
            0,
        );
        if hr < 0 {
            assert!(am.is_null());
            Err(hr)
        } else {
            assert!(!am.is_null());
            Ok(am)
        }
    }

    unsafe fn release_representation(mt: *mut c_void, am: *mut AmType) {
        assert_eq!(
            com_call_slot(
                mt,
                37,
                (&AM_REPRESENTATION as *const Guid) as u64,
                am as u64,
                0
            ),
            S_OK
        );
    }

    #[test]
    fn media_type_views_share_identity_and_track_current_major_type() {
        unsafe {
            let mut view = null_mut();
            assert_eq!(
                MFCreateVideoMediaTypeFromSubtype(&MF_VIDEO_FORMAT_RGB555, &mut view),
                S_OK
            );
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(view, 30, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);
            let mut base = null_mut();
            assert_eq!(com_call_qi(view, &IID_IUnknown, &mut base), S_OK);
            assert_ne!(base, view);
            let mut other = null_mut();
            for iid in [IID_IMFAttributes, IID_IMFMediaType, IID_IUnknown] {
                assert_eq!(com_call_qi(view, &iid, &mut other), S_OK);
                assert_eq!(other, base);
                com_call_release(other);
            }
            assert_eq!(com_call_qi(base, &IID_VIDEO_TYPE, &mut other), S_OK);
            assert_eq!(other, view);
            com_call_release(other);
            assert_eq!(
                com_call_qi(base, &IID_AUDIO_TYPE, &mut other),
                E_NOINTERFACE
            );
            assert!(other.is_null());
            assert_eq!(
                read_guid_attr(base, &MF_MT_SUBTYPE).unwrap(),
                MF_VIDEO_FORMAT_RGB555
            );
            let fv = borrowed_format(view).cast::<VideoFormat>().read_unaligned();
            assert_eq!(fv.surface, D3DFMT_X1R5G5B5);
            assert_eq!(com_call_slot(view, 20, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_qi(view, &IID_VIDEO_TYPE, &mut other),
                E_NOINTERFACE
            );
            let mut hr = S_OK;
            mt_set_guid(base, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO, &mut hr);
            assert_eq!(hr, S_OK);
            assert_eq!(com_call_qi(view, &IID_AUDIO_TYPE, &mut other), S_OK);
            assert_ne!(other, view);
            assert_eq!(com_call_release(view), 2);
            assert_eq!(com_call_release(base), 1);
            assert_eq!(com_call_release(other), 0);
        }
    }

    #[test]
    fn mf_video_roundtrip_retains_palette_apertures_flags_and_user_data() {
        unsafe {
            let mut raw = [0xa5u8; 185];
            let p = raw.as_mut_ptr().add(1);
            assert_eq!(MFInitVideoFormat_RGB(p, 64, 32, 0), S_OK);
            let mut f = p.cast::<VideoFormat>().read_unaligned();
            f.size = 183;
            f.flags = BOTTOM_UP | PAN_SCAN | 0x6d;
            f.pan_scan = [0, 0, 32, 16];
            f.palette_entries = 2;
            f.bitrate = 12345;
            f.error_rate = 2;
            f.key_spacing = 9;
            p.cast::<VideoFormat>().write_unaligned(f);
            let palette = [8u8, 7, 6, 5, 4, 3, 2, 1];
            p.add(168).copy_from_nonoverlapping(palette.as_ptr(), 8);
            p.add(180)
                .copy_from_nonoverlapping([99u8, 98, 97].as_ptr(), 3);
            let mut mt = null_mut();
            assert_eq!(MFCreateVideoMediaType(p, &mut mt), S_OK);
            assert_eq!(
                mt_get_u32(mt, &MF_MT_DEFAULT_STRIDE),
                Some((-256i32) as u32)
            );
            assert_eq!(mt_get_u32(mt, &MF_MT_SAMPLE_SIZE), Some(8192));
            assert_eq!(read_pair(mt, &MF_MT_FRAME_SIZE), [64, 32]);
            let mut storage = [0xa5u8; 14];
            let out = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            let size = storage.as_mut_ptr().add(9).cast::<u32>();
            assert_eq!(MFCreateMFVideoFormatFromMFMediaType(mt, out, size), S_OK);
            assert_eq!(
                (storage[0], storage[13], size.read_unaligned()),
                (0xa5, 0xa5, 183)
            );
            let data = out.read_unaligned();
            let got = data.cast::<VideoFormat>().read_unaligned();
            assert_eq!(
                (got.size, got.palette_entries, got.flags),
                (183, 2, f.flags)
            );
            assert_eq!(
                (got.bitrate, got.error_rate, got.key_spacing),
                (12345, 2, 9)
            );
            assert_eq!(
                (got.geometric, got.minimum, got.pan_scan),
                (f.geometric, f.minimum, f.pan_scan)
            );
            assert_eq!(std::slice::from_raw_parts(data.add(168), 8), &palette);
            assert_eq!(
                std::slice::from_raw_parts(data.add(176), 7),
                &[0, 0, 0, 0, 99, 98, 97]
            );
            CoTaskMemFree(data.cast());
            let am = representation(mt, &FORMAT_MF_VIDEO).unwrap();
            assert_eq!(
                ((*am).major, (*am).subtype, (*am).bytes),
                (MF_MEDIA_TYPE_VIDEO, MF_VIDEO_FORMAT_RGB32, 183)
            );
            let mut clone = null_mut();
            assert_eq!(
                MFCreateMediaTypeFromRepresentation(&AM_REPRESENTATION, am.cast(), &mut clone),
                S_OK
            );
            release_representation(mt, am);
            assert_eq!(read_pair(clone, &MF_MT_FRAME_SIZE), [64, 32]);
            assert_eq!(blob_size(clone, &MF_MT_USER_DATA).unwrap(), 3);
            assert_eq!(com_call_release(clone), 0);
            assert_eq!(com_call_release(mt), 0);
            assert_eq!((raw[0], raw[184]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn mf_video_format_checks_sizes_before_reading_extra_bytes() {
        unsafe {
            let mut mt = null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            let mut f = VideoFormat {
                size: 176,
                palette_entries: u32::MAX,
                ..VideoFormat::default()
            };
            let p = std::ptr::addr_of_mut!(f).cast::<u8>();
            assert_eq!(MFInitMediaTypeFromMFVideoFormat(mt, p, 176), E_INVALIDARG);
            p.add(164).cast::<u32>().write_unaligned(2);
            assert_eq!(MFInitMediaTypeFromMFVideoFormat(mt, p, 176), E_INVALIDARG);
            p.add(164).cast::<u32>().write_unaligned(0);
            assert_eq!(MFInitMediaTypeFromMFVideoFormat(mt, p, 175), E_INVALIDARG);
            assert_eq!(
                MFInitMediaTypeFromMFVideoFormat(mt, null(), 176),
                E_INVALIDARG
            );
            assert_eq!(
                read_guid_attr(mt, &MF_MT_MAJOR_TYPE),
                Err(MF_E_ATTRIBUTENOTFOUND)
            );
            let mut output = 1usize as *mut u8;
            let mut length = 99;
            let mut hr = S_OK;
            mt_set_blob(mt, &MF_MT_PALETTE, [1u8, 2, 3].as_ptr(), 3, &mut hr);
            assert_eq!(hr, S_OK);
            assert_eq!(
                MFCreateMFVideoFormatFromMFMediaType(mt, &mut output, &mut length),
                MF_E_INVALIDMEDIATYPE
            );
            assert!(output.is_null());
            assert_eq!(length, 0);
            assert_eq!(com_call_release(mt), 0);
        }
    }

    #[test]
    fn media_type_wave_view_and_directshow_roundtrip() {
        unsafe {
            let wave = [
                1u8, 0, 2, 0, 0x80, 0xbb, 0, 0, 0, 0xee, 2, 0, 4, 0, 16, 0, 0, 0,
            ];
            let mut mt = null_mut();
            assert_eq!(MFCreateAudioMediaType(wave.as_ptr(), &mut mt), S_OK);
            assert_eq!(
                read_guid_attr(mt, &MF_MT_MAJOR_TYPE),
                Ok(MF_MEDIA_TYPE_AUDIO)
            );
            let borrowed = borrowed_format(mt);
            assert!(!borrowed.is_null());
            assert_eq!(std::slice::from_raw_parts(borrowed, wave.len()), &wave);
            assert_eq!(
                representation(mt, &Guid::ZERO),
                Err(UNSUPPORTED_REPRESENTATION)
            );
            assert_eq!(representation(mt, &FORMAT_VIDEO), Err(E_INVALIDARG));
            let am = representation(mt, &AM_REPRESENTATION).unwrap();
            assert_eq!(
                ((*am).format, (*am).bytes, (*am).subtype),
                (FORMAT_WAVE, 18, MF_AUDIO_FORMAT_PCM)
            );
            let mut clone = null_mut();
            assert_eq!(MFCreateMediaType(&mut clone), S_OK);
            assert_eq!(MFInitMediaTypeFromAMMediaType(clone, am.cast()), S_OK);
            release_representation(mt, am);
            assert_eq!(com_call_release(mt), 0);
            assert_eq!(
                mt_get_u32(clone, &MF_MT_AUDIO_SAMPLES_PER_SECOND),
                Some(48000)
            );
            assert_eq!(mt_get_u32(clone, &MF_MT_AUDIO_NUM_CHANNELS), Some(2));
            assert_eq!(com_call_release(clone), 0);
            let bad = [
                0xfe, 0xff, 2, 0, 0x80, 0xbb, 0, 0, 0, 0xee, 2, 0, 4, 0, 16, 0, 0, 0,
            ];
            assert_eq!(MFCreateAudioMediaType(bad.as_ptr(), &mut mt), E_INVALIDARG);
            assert!(mt.is_null());
        }
    }

    #[test]
    fn video_header_representation_obeys_explicit_stride_and_preserves_subtype() {
        unsafe {
            let mut v = VideoInfoHeaderRaw::default();
            v.bmi_header.bi_size = 40;
            v.bmi_header.bi_width = 64;
            v.bmi_header.bi_height = 32;
            v.bmi_header.bi_bit_count = 32;
            v.bmi_header.bi_planes = 1;
            let mut mt = null_mut();
            let input = (&v as *const VideoInfoHeaderRaw).cast();
            assert_eq!(
                MFCreateVideoMediaTypeFromVideoInfoHeader(input, 88, 4, 3, 7, 5, null(), &mut mt),
                S_OK
            );
            assert_eq!(read_pair(mt, &MF_MT_PIXEL_ASPECT_RATIO), [4, 3]);
            assert_eq!(mt_get_u32(mt, &MF_MT_INTERLACE_MODE), Some(7));
            assert_eq!(
                read_guid_attr(mt, &MF_MT_SUBTYPE),
                Ok(MF_VIDEO_FORMAT_RGB32)
            );
            assert_eq!(
                representation(mt, &FORMAT_WAVE),
                Err(UNSUPPORTED_REPRESENTATION)
            );
            let mut raw = [0xccu8; 90];
            let dst = raw.as_mut_ptr().add(1);
            assert_eq!(MFInitAMMediaTypeFromMFMediaType(mt, &Guid::ZERO, dst), S_OK);
            assert_eq!((raw[0], raw[89]), (0xcc, 0xcc));
            let am = dst.cast::<AmType>().read_unaligned();
            assert_eq!(
                (am.subtype, am.format, am.bytes),
                (MEDIASUBTYPE_RGB32, FORMAT_VIDEO, 88)
            );
            assert_eq!(
                am.data
                    .cast::<VideoInfoHeaderRaw>()
                    .read_unaligned()
                    .bmi_header
                    .bi_height,
                32
            );
            CoTaskMemFree(am.data.cast());

            let mut custom: *mut AmType = null_mut();
            assert_eq!(
                com_call_slot(
                    mt,
                    39,
                    (&FORMAT_VIDEO2 as *const Guid) as u64,
                    (&mut custom as *mut *mut AmType) as u64,
                    288
                ),
                S_OK
            );
            let info = (*custom)
                .data
                .cast::<VideoInfoHeader2Raw>()
                .read_unaligned();
            assert_eq!(
                (info.bmi_header.bi_width, info.bmi_header.bi_height),
                (72, -32)
            );
            assert_eq!(
                (
                    info.rc_source.right,
                    info.rc_source.bottom,
                    info.dw_interlace_flags
                ),
                (64, 32, 0x81)
            );
            assert_eq!(
                mt_get_u32(mt, &MF_MT_DEFAULT_STRIDE),
                Some((-256i32) as u32)
            );
            release_representation(mt, custom);
            let mut allocated = null_mut();
            assert_eq!(
                MFCreateAMMediaTypeFromMFMediaType(mt, &FORMAT_VIDEO2, &mut allocated),
                S_OK
            );
            let mut clone = null_mut();
            assert_eq!(
                MFCreateMediaTypeFromRepresentation(&AM_REPRESENTATION, allocated, &mut clone),
                S_OK
            );
            assert_eq!(
                read_guid_attr(clone, &MF_MT_SUBTYPE),
                Ok(MF_VIDEO_FORMAT_RGB32)
            );
            release_representation(mt, allocated.cast());
            assert_eq!(com_call_release(clone), 0);
            assert_eq!(com_call_release(mt), 0);
        }
    }

    #[test]
    fn mpeg_headers_keep_private_sequence_bytes_and_reject_truncation() {
        unsafe {
            for (mpeg2, head, sequence, subtype, format) in [
                (false, 88, 96, MPEG1_PAYLOAD, FORMAT_MPEG1),
                (true, 112, 132, MPEG2_VIDEO, FORMAT_MPEG2),
            ] {
                let mut input = [0u8; 145];
                let h = input.as_mut_ptr().add(1);
                let set = |offset, value| h.add(offset).cast::<u32>().write_unaligned(value);
                set(head, 72);
                set(head + 4, 4);
                if mpeg2 {
                    set(head + 8, 5);
                    set(head + 12, 6);
                    set(head + 16, 7);
                }
                set(sequence, 0xb301_0000);
                let mut mt = null_mut();
                assert_eq!(MFCreateMediaType(&mut mt), S_OK);
                let init = if mpeg2 {
                    MFInitMediaTypeFromMPEG2VideoInfo
                } else {
                    MFInitMediaTypeFromMPEG1VideoInfo
                };
                assert_eq!(init(mt, h, sequence as u32 + 3, &subtype), E_INVALIDARG);
                assert_eq!(
                    read_guid_attr(mt, &MF_MT_MAJOR_TYPE),
                    Err(MF_E_ATTRIBUTENOTFOUND)
                );
                assert_eq!(init(mt, h, sequence as u32 + 4, &subtype), S_OK);
                assert_eq!(mt_get_u32(mt, &MF_MT_MPEG_START_TIME_CODE), Some(72));
                if mpeg2 {
                    assert_eq!(mt_get_u32(mt, &MF_MT_MPEG2_PROFILE), Some(5));
                }
                let am = representation(mt, &AM_REPRESENTATION).unwrap();
                assert_eq!((*am).format, format);
                assert_eq!(
                    (*am).data.add(sequence).cast::<u32>().read_unaligned(),
                    0xb301_0000
                );
                assert_eq!((*am).data.add(head + 4).cast::<u32>().read_unaligned(), 4);
                release_representation(mt, am);
                assert_eq!(com_call_release(mt), 0);
            }
        }
    }

    #[test]
    fn foreign_attribute_errors_propagate_through_the_callback_bridge() {
        unsafe extern "win64" fn count(_: usize, out: *mut u32) -> HRESULT {
            out.write_unaligned(u32::MAX);
            S_OK
        }
        unsafe extern "win64" fn item(_: usize, _: u32, _: *mut Guid, _: *mut u8) -> HRESULT {
            E_FAIL
        }
        unsafe extern "win64" fn clear(_: usize) -> HRESULT {
            E_FAIL
        }
        unsafe {
            let mut table = [0usize; 33];
            table[20] = clear as *const () as usize;
            table[30] = count as *const () as usize;
            table[31] = item as *const () as usize;
            let vt = register_vtable(table);
            let mut foreign = vt.as_ptr();
            let object = (&mut foreign as *mut *const usize).cast::<c_void>();
            let mut mt = null_mut();
            assert_eq!(
                MFCreateVideoMediaTypeFromSubtype(&MF_VIDEO_FORMAT_RGB24, &mut mt),
                S_OK
            );
            let mut equal = 1i32;
            assert_eq!(
                com_call_slot(mt, 6, object as u64, 0, (&mut equal as *mut i32) as u64),
                E_FAIL
            );
            assert_eq!(equal, 0);
            assert_eq!(com_call_slot(mt, 32, object as u64, 0, 0), E_FAIL);
            assert_eq!(com_call_release(mt), 0);
        }
    }
}
