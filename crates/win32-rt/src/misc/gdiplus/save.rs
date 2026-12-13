//! Deferred image saves and multi-frame TIFF and GIF encoding. The SaveFlag sequence and status
//! handling follow Wine 12.0-rc2 dlls/gdiplus/{image,tests/image}.c and
//! include/gdiplus{enums,imaging}.h. Copyright (C) 2007 Google (Evan Stade),
//! 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::guest_buffer;
use std::fs::File;
use std::io::Write;

mod direct;

type Handle = *mut c_void;
type ResultOf<T> = Result<T, GpStatus>;
const WIN32_ERROR: GpStatus = 7;
pub(super) const COMPRESSION: [u8; 16] = guid_le(
    0xe09d739d,
    0xccd4,
    0x44ee,
    [0x8e, 0xba, 0x3f, 0xbf, 0x8b, 0xe4, 0xfc, 0x58],
);
pub(super) const SAVE_FLAG: [u8; 16] = guid_le(
    0x292266fc,
    0xac40,
    0x47bf,
    [0x8c, 0xfc, 0xa8, 0x5b, 0x89, 0xa6, 0x55, 0xde],
);
pub(super) const MULTI_FRAME: u32 = 18;
const FLUSH: u32 = 20;
const DIMENSION_PAGE: u32 = 23;

#[repr(C)]
#[derive(Clone, Copy)]
struct Parameter {
    guid: [u8; 16],
    count: u32,
    kind: u32,
    data: *const u32,
}

// EncoderValue is distinct from the TIFF 6.0 Compression tag. GDI+
// exposes the former, while ImageIO expects the latter in its dictionary.
pub(super) const TIFF_VALUES: [u32; 5] = [2, 3, 4, 5, 6];
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Setting {
    Quality(f64),
    Tiff(u16),
}

fn validate_frame(frame: &EncodingFrame, setting: Option<Setting>) -> ResultOf<()> {
    if matches!(setting, Some(Setting::Tiff(3 | 4))) {
        // CCITT groups 3 and 4 are bilevel. Do not silently quantize a
        // color image or lose transparency when a caller selects fax.
        if frame.format != PIXEL_FORMAT_1BPP_INDEXED
            || !frame
                .rgba
                .chunks_exact(4)
                .all(|p| matches!(p, [0, 0, 0, 255] | [255, 255, 255, 255]))
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }
    Ok(())
}

#[derive(Default)]
struct Parameters {
    quality: Option<f64>,
    compression: Option<u32>,
    multi: bool,
    page: bool,
    flush: bool,
}

impl Parameters {
    fn setting(&self, codec: &CodecDesc) -> ResultOf<Option<Setting>> {
        Ok(match codec.clsid {
            CLSID_JPEG_CODEC => self.quality.map(Setting::Quality),
            CLSID_TIFF_CODEC => match self.compression {
                None => None,
                Some(2) => Some(Setting::Tiff(5)),     // LZW
                Some(3) => Some(Setting::Tiff(3)),     // CCITT Group 3
                Some(4) => Some(Setting::Tiff(4)),     // CCITT Group 4
                Some(5) => Some(Setting::Tiff(32773)), // PackBits
                Some(6) => Some(Setting::Tiff(1)),     // Uncompressed
                _ => return Err(STATUS_INVALID_PARAMETER),
            },
            _ => None,
        })
    }

    unsafe fn read(ptr: *const c_void) -> ResultOf<Self> {
        let mut result = Self::default();
        if ptr.is_null() {
            return Ok(result);
        }
        if !guest_buffer(ptr.cast::<u32>(), 1, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let count = ptr.cast::<u32>().read_unaligned();
        if count == 0 {
            return Ok(result);
        }
        // Win64 pads Count to align the pointer-bearing entries at offset 8.
        let values = ptr.cast::<u8>().wrapping_add(8).cast::<Parameter>();
        if count > MAX_ENCODER_PARAMS || !guest_buffer(values, count as usize, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for i in 0..count as usize {
            let p = values.add(i).read_unaligned();
            if !matches!(p.guid, SAVE_FLAG | ENCODER_QUALITY_GUID | COMPRESSION)
                || p.kind != ENCODER_PARAM_VALUE_TYPE_LONG
                || p.count == 0
            {
                continue;
            }
            if p.count > 1024 || !guest_buffer(p.data, p.count as usize, false) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if p.guid == COMPRESSION {
                result.compression.get_or_insert(p.data.read_unaligned());
            } else if p.guid == ENCODER_QUALITY_GUID {
                result
                    .quality
                    .get_or_insert(f64::from(p.data.read_unaligned().min(100)) / 100.0);
            } else {
                for j in 0..p.count as usize {
                    match p.data.add(j).read_unaligned() {
                        MULTI_FRAME => result.multi = true,
                        FLUSH => result.flush = true,
                        DIMENSION_PAGE => result.page = true,
                        _ => (),
                    }
                }
            }
        }
        Ok(result)
    }
}

pub(super) enum Destination<'a> {
    File(&'a Path),
    Stream(Handle),
}

struct StreamRef(usize);

impl Drop for StreamRef {
    fn drop(&mut self) {
        // The guest may reenter GDI+. No stream is released inside a lock.
        unsafe {
            let _ = streams::invoke(self.0 as Handle, 2, 0, 0, 0);
        }
    }
}

enum Sink {
    File(File),
    Stream(StreamRef),
}

enum Pages {
    // Deferred single-image encoders keep their native encoded sample
    // depth and complete metadata until the stream is flushed.
    Single(Vec<u8>),
    Multiple {
        frames: Vec<EncodingFrame>,
        bytes: usize,
    },
}

struct Encoder {
    sink: Sink,
    codec: &'static CodecDesc,
    pages: Pages,
    setting: Option<Setting>,
}

impl Encoder {
    fn append(&mut self, frame: EncodingFrame) -> ResultOf<()> {
        // WIC accepts a deferred first frame even on single-image codecs.
        // A second CreateNewFrame fails with WINCODEC_ERR_UNSUPPORTEDOPERATION,
        // which GDI+ maps to GenericError. The first frame can still be flushed.
        let Pages::Multiple { frames, bytes } = &mut self.pages else {
            log::warn!(
                "GdipSaveAddImage: {} cannot encode a second frame",
                self.codec.format_desc
            );
            return Err(STATUS_GENERIC_ERROR);
        };
        validate_frame(&frame, self.setting)?;
        let total = bytes
            .checked_add(frame.rgba.len())
            .and_then(|n| n.checked_add(std::mem::size_of::<EncodingFrame>()))
            .filter(|&n| n <= MAX_OWNED_BYTES)
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        frames.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
        frames.push(frame);
        *bytes = total;
        Ok(())
    }

    fn finish(mut self) -> ResultOf<()> {
        let bytes = match self.pages {
            Pages::Single(data) => data,
            Pages::Multiple { frames, .. } => encode(&frames, self.codec, self.setting)?,
        };
        match &mut self.sink {
            Sink::File(f) => f.write_all(&bytes).map_err(|_| STATUS_GENERIC_ERROR),
            Sink::Stream(stream) => unsafe { streams::write_stream(stream.0 as Handle, &bytes) },
        }
    }
}

fn encoders() -> &'static Mutex<HashMap<usize, Encoder>> {
    static ACTIVE: OnceLock<Mutex<HashMap<usize, Encoder>>> = OnceLock::new();
    ACTIVE.get_or_init(Default::default)
}

fn remove(image: Handle) -> Option<Encoder> {
    encoders()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(image as usize))
}

pub(super) fn dispose(image: Handle) {
    if let Some(active) = remove(image) {
        // Like the WIC encoder, commit accumulated frames when an image is
        // disposed or a new save operation replaces an unfinished one.
        if let Err(status) = active.finish() {
            log::warn!("GDI+ implicit multi-frame save failed with status {status}");
        }
    }
}

pub(super) fn clear() {
    let active = std::mem::take(&mut *encoders().lock().unwrap_or_else(|e| e.into_inner()));
    drop(active);
}

pub(super) fn encode(
    frames: &[EncodingFrame],
    codec: &CodecDesc,
    setting: Option<Setting>,
) -> ResultOf<Vec<u8>> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut bytes = Vec::new();
        for frame in frames {
            validate_frame(frame, setting)?;
        }
        if !apple_imageio::encode_frames(&mut bytes, frames, codec, setting) {
            return Err(STATUS_GENERIC_ERROR);
        }
        properties::postencode(&mut bytes, frames, codec)?;
        // Some ImageIO versions silently substitute a default codec for
        // unsupported combinations. Verify every directory before output.
        if let Some(Setting::Tiff(value)) = setting {
            properties::check_tiff_compression(&bytes, frames.len(), value)?;
        }
        if bytes.len() > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        Ok(bytes)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (frames, codec, setting);
        Err(STATUS_GENERIC_ERROR)
    }
}

fn single(image: Handle, codec: &CodecDesc, setting: Option<Setting>) -> ResultOf<Vec<u8>> {
    let indexed = match setting {
        Some(Setting::Tiff(3 | 4)) => None, // Bilevel gray, not a color map.
        Some(Setting::Tiff(tag)) => palette::encode_with_compression(image, codec, tag)?,
        _ => palette::encode_indexed(image, codec)?,
    };
    if let Some(bytes) = indexed {
        return Ok(bytes);
    }
    if let Some(bytes) = direct::encode(image, codec)? {
        return Ok(bytes);
    }
    encode(&[encoding_frame(image)?], codec, setting)
}

fn file(path: &Path) -> ResultOf<File> {
    if crate::path::is_protected_host_write(path)
        || crate::path::is_host_private_keystore_path(path)
    {
        return Err(STATUS_ACCESS_DENIED);
    }
    File::create(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => STATUS_ACCESS_DENIED,
        _ => STATUS_GENERIC_ERROR,
    })
}

pub(super) unsafe fn begin(
    image: Handle,
    destination: Destination<'_>,
    codec: &'static CodecDesc,
    params: *const c_void,
) -> ResultOf<()> {
    let params = Parameters::read(params)?;
    dispose(image);
    if !is_initialized() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let info = image_info(image).ok_or(STATUS_INVALID_PARAMETER)?;
    // GDI+ does not expose a Gray16 PNG encoder. Narrowing to RGBA8
    // here would both lose precision and report the wrong status.
    if codec.clsid == CLSID_PNG_CODEC && info.format == PIXEL_FORMAT_16BPP_GRAYSCALE {
        return Err(STATUS_GENERIC_ERROR);
    }
    let setting = params.setting(codec)?;
    if !params.multi {
        let bytes = single(image, codec, setting)?;
        return match destination {
            Destination::File(path) => file(path)?
                .write_all(&bytes)
                .map_err(|_| STATUS_GENERIC_ERROR),
            Destination::Stream(h) => streams::write_stream(h, &bytes),
        };
    }
    if get_image(image).is_none() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let pages = if matches!(codec.clsid, CLSID_TIFF_CODEC | CLSID_GIF_CODEC) {
        let frame = encoding_frame(image)?;
        validate_frame(&frame, setting)?;
        let bytes = frame
            .rgba
            .len()
            .checked_add(std::mem::size_of::<EncodingFrame>())
            .filter(|&n| n <= MAX_OWNED_BYTES)
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        Pages::Multiple {
            frames: vec![frame],
            bytes,
        }
    } else {
        Pages::Single(single(image, codec, setting)?)
    };
    let sink = match destination {
        Destination::File(path) => Sink::File(file(path)?),
        Destination::Stream(h) => {
            // IStream::AddRef is needed only when the encoder outlives this call.
            // Validate the matching Release and Write slots before retaining.
            streams::method(h, 2)?;
            streams::method(h, 4)?;
            streams::invoke(h, 1, 0, 0, 0)?;
            Sink::Stream(StreamRef(h as usize))
        }
    };
    let encoder = Encoder {
        sink,
        codec,
        pages,
        setting,
    };
    // AddRef or a previous implicit commit could have disposed the image or
    // started a new encoder. Drop any newly acquired reference outside locks.
    let mut active = encoders().lock().unwrap_or_else(|e| e.into_inner());
    if !is_initialized() || get_image(image).is_none() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if active.contains_key(&(image as usize)) {
        return Err(STATUS_OBJECT_BUSY);
    }
    active.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
    active.insert(image as usize, encoder);
    Ok(())
}

pub unsafe extern "win64" fn GdipSaveAdd(image: Handle, params: *const c_void) -> GpStatus {
    GdipSaveAddImage(image, image, params)
}

pub unsafe extern "win64" fn GdipSaveAddImage(
    image: Handle,
    additional_image: Handle,
    params: *const c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if params.is_null() || get_image(image).is_none() || get_image(additional_image).is_none() {
        return STATUS_INVALID_PARAMETER;
    }
    if !encoders()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(image as usize))
    {
        return WIN32_ERROR;
    }
    let flags = match Parameters::read(params) {
        Ok(p) => p,
        Err(status) => return status,
    };
    if flags.flush {
        return remove(image)
            .ok_or(WIN32_ERROR)
            .and_then(Encoder::finish)
            .map_or_else(|s| s, |_| STATUS_OK);
    }
    if !flags.page {
        return STATUS_INVALID_PARAMETER;
    }
    // Capture the selected frame now so further calls may select another
    // frame, edit pixels or dispose the source without changing this page.
    let frame = match encoding_frame(additional_image) {
        Ok(frame) => frame,
        Err(status) => return status,
    };
    let mut active = encoders().lock().unwrap_or_else(|e| e.into_inner());
    let Some(encoder) = active.get_mut(&(image as usize)) else {
        return WIN32_ERROR;
    };
    if flags.compression.is_some()
        && encoder.codec.clsid == CLSID_TIFF_CODEC
        && flags.setting(encoder.codec) != Ok(encoder.setting)
    {
        return STATUS_INVALID_PARAMETER;
    }
    encoder.append(frame).map_or_else(|s| s, |_| STATUS_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn tiff_compression_tags_and_decoded_samples_match_for_every_page() {
        let codec = BUILTIN_CODECS
            .iter()
            .find(|c| c.clsid == CLSID_TIFF_CODEC)
            .unwrap();
        let frame = |mono: bool, phase: usize| EncodingFrame {
            width: 9,
            height: 5,
            format: if mono {
                PIXEL_FORMAT_1BPP_INDEXED
            } else {
                PIXEL_FORMAT_32BPP_ARGB
            },
            rgba: (0..45)
                .flat_map(|i| {
                    if (i + phase) % 2 == 0 {
                        [255, 255, 255, 255]
                    } else if mono {
                        [0, 0, 0, 255]
                    } else {
                        [255, 0, 0, 255]
                    }
                })
                .collect(),
            xres: 144.,
            yres: 120.,
            properties: Default::default(),
        };
        for (flag, tag) in [(2, 5), (3, 3), (4, 4), (5, 32773), (6, 1)] {
            let mono = matches!(tag, 3 | 4);
            let setting = Parameters {
                compression: Some(flag),
                ..Default::default()
            }
            .setting(codec)
            .unwrap();
            assert_eq!(setting, Some(Setting::Tiff(tag)));
            let frames = [frame(mono, 0), frame(mono, 1)];
            let bytes = encode(&frames, codec, setting).unwrap();
            assert!(properties::check_tiff_compression(&bytes, 2, tag).is_ok());
            assert!(properties::check_tiff_compression(&bytes, 1, tag).is_err());
            assert!(properties::check_tiff_compression(&bytes, 2, 99).is_err());
            assert!(properties::check_tiff_compression(&bytes[..8], 2, tag).is_err());
            for (index, input) in frames.iter().enumerate() {
                let page = apple_imageio::decode_frame(&bytes, index as u32).unwrap();
                assert_eq!((page.width, page.height, page.count), (9, 5, 2));
                for (pixel, original) in page.pixels.chunks_exact(4).zip(input.rgba.chunks_exact(4))
                {
                    assert_eq!(
                        pixel,
                        &[original[2], original[1], original[0], 255],
                        "compression {tag} page {index}"
                    );
                }
            }
            if mono {
                assert_eq!(
                    encode(&[frame(false, 0)], codec, setting).err(),
                    Some(STATUS_INVALID_PARAMETER)
                );
                let mut invalid = frame(true, 0);
                invalid.rgba[3] = 0;
                assert_eq!(
                    encode(&[invalid], codec, setting).err(),
                    Some(STATUS_INVALID_PARAMETER)
                );
            }
        }
        assert_eq!(
            Parameters {
                compression: Some(7),
                ..Default::default()
            }
            .setting(codec),
            Err(STATUS_INVALID_PARAMETER)
        );
    }

    #[test]
    fn tiff_discovery_exposes_real_options_in_unaligned_self_contained_records() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut image = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    1,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    std::ptr::null_mut(),
                    &mut image
                ),
                STATUS_OK
            );
            let mut size = 0;
            assert_eq!(
                GdipGetEncoderParameterListSize(image, &CLSID_TIFF_CODEC, &mut size),
                STATUS_OK
            );
            assert_eq!(size, 96);
            let mut dst = [0x5au8; 98];
            let p = dst.as_mut_ptr().add(1);
            assert_eq!(
                GdipGetEncoderParameterList(image, &CLSID_TIFF_CODEC, size - 1, p.cast()),
                STATUS_INSUFFICIENT_BUFFER
            );
            assert_eq!(dst, [0x5au8; 98]);
            assert_eq!(
                GdipGetEncoderParameterList(image, &CLSID_TIFF_CODEC, size, p.cast()),
                STATUS_OK
            );
            assert_eq!(p.cast::<u64>().read_unaligned(), 2);
            let compression = p.add(8).cast::<Parameter>().read_unaligned();
            assert_eq!(
                (compression.guid, compression.count, compression.kind),
                (COMPRESSION, 5, 4)
            );
            assert_eq!(compression.data, p.add(72).cast::<u32>());
            assert_eq!(
                compression.data.cast::<[u32; 5]>().read_unaligned(),
                [2, 3, 4, 5, 6]
            );
            let multi = p.add(40).cast::<Parameter>().read_unaligned();
            assert_eq!((multi.guid, multi.count, multi.kind), (SAVE_FLAG, 1, 4));
            assert_eq!(multi.data, p.add(92).cast::<u32>());
            assert_eq!(multi.data.read_unaligned(), MULTI_FRAME);
            assert_eq!((dst[0], dst[97]), (0x5a, 0x5a));
            let values = Parameters::read(p.cast()).unwrap();
            assert_eq!(values.compression, Some(2));
            assert!(values.multi);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn encoder_parameters_obey_win64_offsets_and_reject_unreadable_values() {
        unsafe {
            assert_eq!(std::mem::size_of::<Parameter>(), 32);
            assert_eq!(std::mem::offset_of!(Parameter, data), 24);
            let mut bytes = [0xabu8; 74];
            let p = bytes.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(2);
            let entries = p.add(8).cast::<Parameter>();
            let flags = [MULTI_FRAME, DIMENSION_PAGE, FLUSH];
            let q = [60u32];
            let flag = Parameter {
                guid: SAVE_FLAG,
                count: flags.len() as u32,
                kind: ENCODER_PARAM_VALUE_TYPE_LONG,
                data: flags.as_ptr(),
            };
            entries.write_unaligned(flag);
            entries.add(1).write_unaligned(Parameter {
                guid: ENCODER_QUALITY_GUID,
                count: 1,
                data: q.as_ptr(),
                ..flag
            });
            let args = Parameters::read(p.cast()).unwrap();
            assert!(args.multi && args.flush && args.page);
            assert_eq!(args.quality, Some(0.6));
            entries.write_unaligned(Parameter {
                data: std::ptr::null(),
                ..flag
            });
            assert!(matches!(
                Parameters::read(p.cast()),
                Err(STATUS_INVALID_PARAMETER)
            ));
            p.cast::<u32>().write_unaligned(MAX_ENCODER_PARAMS + 1);
            assert!(matches!(
                Parameters::read(p.cast()),
                Err(STATUS_INVALID_PARAMETER)
            ));
            assert_eq!((bytes[0], bytes[73]), (0xab, 0xab));
            for (id, name, symbol) in [
                (474, "GdipSaveAdd", GdipSaveAdd as *const ()),
                (475, "GdipSaveAddImage", GdipSaveAddImage as *const ()),
            ] {
                assert_eq!(crate::lookup("gdiplus.dll", name), Some(symbol));
                assert_eq!(crate::lookup_ordinal("gdiplus.dll", id), Some(symbol));
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn rotation_commits_an_active_encoder_after_success_only() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let null: Handle = std::ptr::null_mut();
            let (mut stream, mut image, mut saved) = (null, null, null);
            assert_eq!(
                crate::misc::ole32::CreateStreamOnHGlobal(null, 1, &mut stream),
                0
            );
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    2,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null.cast(),
                    &mut image,
                ),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(image, 0, 0, 0xffff0000), STATUS_OK);
            let mut flag = MULTI_FRAME;
            let mut bytes = [0u8; 40];
            let args = bytes.as_mut_ptr().cast::<c_void>();
            args.cast::<u32>().write_unaligned(1);
            bytes
                .as_mut_ptr()
                .add(8)
                .cast::<Parameter>()
                .write_unaligned(Parameter {
                    guid: SAVE_FLAG,
                    count: 1,
                    kind: ENCODER_PARAM_VALUE_TYPE_LONG,
                    data: std::ptr::addr_of!(flag),
                });
            assert_eq!(
                GdipSaveImageToStream(image, stream, &CLSID_TIFF_CODEC, args),
                STATUS_OK
            );
            assert_eq!(GdipImageRotateFlip(image, 8), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipBitmapSetPixel(image, 0, 0, 0xff00ff00), STATUS_OK);
            std::ptr::addr_of_mut!(flag).write(DIMENSION_PAGE);
            assert_eq!(GdipSaveAdd(image, args), STATUS_OK);
            assert_eq!(GdipImageRotateFlip(image, 1), STATUS_OK);
            let mut width = 0;
            assert_eq!(GdipGetImageWidth(image, &mut width), STATUS_OK);
            assert_eq!(width, 1);
            std::ptr::addr_of_mut!(flag).write(FLUSH);
            assert_eq!(GdipSaveAdd(image, args), WIN32_ERROR);
            assert_eq!(GdipLoadImageFromStream(stream, &mut saved), STATUS_OK);
            assert_eq!(crate::com::com_call_release(stream), 0);
            assert_eq!(GdipGetImageWidth(saved, &mut width), STATUS_OK);
            assert_eq!(width, 2);
            let mut id = [0u8; 16];
            assert_eq!(
                GdipImageGetFrameDimensionsList(saved, &mut id, 1),
                STATUS_OK
            );
            for (i, expected) in [0xffff0000, 0xff00ff00].into_iter().enumerate() {
                assert_eq!(GdipImageSelectActiveFrame(saved, &id, i as u32), STATUS_OK);
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(saved, 0, 0, &mut pixel), STATUS_OK);
                assert_eq!(pixel, expected);
            }
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(GdipDisposeImage(saved), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn deferred_single_frame_encoder_keeps_first_frame_after_append_fails() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let null: Handle = std::ptr::null_mut();
            let mut image = null;
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    1,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null.cast(),
                    &mut image
                ),
                STATUS_OK
            );
            let mut bytes = [0x5au8; 46];
            let ptr = bytes.as_mut_ptr().add(1);
            let flag = ptr.add(40).cast::<u32>();
            let args = ptr.cast::<c_void>();
            ptr.cast::<u32>().write_unaligned(1);
            ptr.add(8).cast::<Parameter>().write_unaligned(Parameter {
                guid: SAVE_FLAG,
                count: 1,
                kind: ENCODER_PARAM_VALUE_TYPE_LONG,
                data: flag,
            });
            for clsid in [CLSID_BMP_CODEC, CLSID_JPEG_CODEC, CLSID_PNG_CODEC] {
                let mut stream = null;
                assert_eq!(
                    crate::misc::ole32::CreateStreamOnHGlobal(null, 1, &mut stream),
                    0
                );
                assert_eq!(GdipBitmapSetPixel(image, 0, 0, 0xffff_ffff), STATUS_OK);
                flag.write_unaligned(MULTI_FRAME);
                assert_eq!(
                    GdipSaveImageToStream(image, stream, &clsid, args),
                    STATUS_OK
                );
                assert_eq!(GdipBitmapSetPixel(image, 0, 0, 0xff00_0000), STATUS_OK);
                flag.write_unaligned(DIMENSION_PAGE);
                assert_eq!(GdipSaveAdd(image, args), STATUS_GENERIC_ERROR);
                flag.write_unaligned(FLUSH);
                assert_eq!(GdipSaveAdd(image, args), STATUS_OK);
                assert_eq!(GdipSaveAdd(image, args), WIN32_ERROR);
                let mut saved = null;
                assert_eq!(GdipLoadImageFromStream(stream, &mut saved), STATUS_OK);
                assert_eq!(crate::com::com_call_release(stream), 0);
                let mut n = 0;
                assert_eq!(
                    GdipImageGetFrameCount(saved, std::ptr::null(), &mut n),
                    STATUS_OK
                );
                assert_eq!(n, 1);
                let mut color = 0;
                assert_eq!(GdipBitmapGetPixel(saved, 0, 0, &mut color), STATUS_OK);
                assert!(
                    (color & 0xff) >= 0xfc,
                    "white first page changed: {color:#x}"
                );
                assert_eq!(GdipDisposeImage(saved), STATUS_OK);
            }
            assert_eq!((bytes[0], bytes[45]), (0x5a, 0x5a));
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn tiff_multi_frame_captures_distinct_pages_until_explicit_flush() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let null: Handle = std::ptr::null_mut();
            let (mut dst, mut a, mut b, mut stream) = (null, null, null, null);
            assert_eq!(
                crate::misc::ole32::CreateStreamOnHGlobal(null, 1, &mut stream),
                0
            );
            for (out, color) in [(&mut a, 0xffff0000), (&mut b, 0xff00ff00)] {
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        1,
                        1,
                        0,
                        PIXEL_FORMAT_32BPP_ARGB,
                        std::ptr::null_mut(),
                        out,
                    ),
                    STATUS_OK
                );
                assert_eq!(GdipBitmapSetPixel(*out, 0, 0, color), STATUS_OK);
            }
            let mut bytes = [0x5au8; 46];
            let ptr = bytes.as_mut_ptr().add(1);
            let flag = ptr.add(40).cast::<u32>();
            let args = ptr.cast::<c_void>();
            ptr.cast::<u32>().write_unaligned(1);
            ptr.add(8).cast::<Parameter>().write_unaligned(Parameter {
                guid: SAVE_FLAG,
                count: 1,
                kind: ENCODER_PARAM_VALUE_TYPE_LONG,
                data: flag,
            });
            flag.write_unaligned(MULTI_FRAME);
            assert_eq!(GdipSaveAdd(null, args), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipSaveAdd(a, null), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipSaveAddImage(a, null, args), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipSaveAdd(a, args), WIN32_ERROR);
            assert_eq!(
                GdipSaveImageToStream(a, stream, &CLSID_TIFF_CODEC, args),
                STATUS_OK
            );
            assert_eq!(GdipSaveAdd(a, args), STATUS_INVALID_PARAMETER);
            flag.write_unaligned(DIMENSION_PAGE);
            assert_eq!(GdipSaveAddImage(a, b, args), STATUS_OK);
            assert_eq!(GdipDisposeImage(b), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(a, 0, 0, 0xff0000ff), STATUS_OK);
            assert_eq!(GdipSaveAdd(a, args), STATUS_OK);
            flag.write_unaligned(FLUSH);
            assert_eq!(GdipSaveAdd(a, args), STATUS_OK);
            assert_eq!(GdipSaveAdd(a, args), WIN32_ERROR);
            let mut n = 0;
            assert_eq!(
                GdipImageGetFrameCount(a, std::ptr::null(), &mut n),
                STATUS_OK
            );
            assert_eq!(n, 1);
            assert_eq!(GdipDisposeImage(a), STATUS_OK);
            assert_eq!((bytes[0], bytes[45]), (0x5a, 0x5a));
            assert_eq!(GdipLoadImageFromStream(stream, &mut dst), STATUS_OK);
            assert_eq!(crate::com::com_call_release(stream), 0);
            let mut page = [0u8; 16];
            assert_eq!(
                GdipImageGetFrameDimensionsList(dst, &mut page, 1),
                STATUS_OK
            );
            assert_eq!(GdipImageGetFrameCount(dst, &page, &mut n), STATUS_OK);
            assert_eq!(n, 3);
            for (i, expected) in [0xffff0000, 0xff00ff00, 0xff0000ff].into_iter().enumerate() {
                assert_eq!(GdipImageSelectActiveFrame(dst, &page, i as u32), STATUS_OK);
                let mut color = 0;
                assert_eq!(GdipBitmapGetPixel(dst, 0, 0, &mut color), STATUS_OK);
                assert_eq!(color, expected);
            }
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
