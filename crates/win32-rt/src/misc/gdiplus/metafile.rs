//! File, stream and recorded GDI+ metafiles. Adapted from Wine 12.0-rc2
//! include/gdiplusmetaheader.h, dlls/gdiplus/{metafile,image}.c and their tests.
//! Copyright (C) 2007 Google (Evan Stade), 2011 Vincent Povirk for CodeWeavers,
//! 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::guest_buffer;
use std::sync::atomic::{AtomicBool, AtomicU32};

mod wmf;
pub(crate) use wmf::{validated_wmf_len, win_metafile_to_emf};

type Parsed<T> = Result<T, GpStatus>;
const INVALID_DATA: GpStatus = STATUS_GENERIC_ERROR;
const PLACEABLE_KEY: u32 = 0x9ac6_cdd7;
pub(super) const EMR_HEADER: u32 = 1;
pub(super) const EMR_EOF: u32 = 14;
pub(super) const EMR_GDICOMMENT: u32 = 70;
const EMF_PLUS_HEADER: u16 = 0x4001;
const EMF_PLUS_EOF: u16 = 0x4002;

// GDI+ exposes the 88-byte ENHMETAHEADER3 even when the file contains
// the larger OpenGL/micrometer extensions. WMF uses an 18-byte METAHEADER
// in the same union. There are no pointer-sized fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Header {
    kind: u32,
    size: u32,
    version: u32,
    flags: u32,
    dpi_x: f32,
    dpi_y: f32,
    bounds: GpRect,
    raw: [u8; 88],
    plus_size: i32,
    logical_x: i32,
    logical_y: i32,
}

const _: () = assert!(std::mem::size_of::<Header>() == 140);
const _: () = assert!(std::mem::offset_of!(Header, raw) == 40);
const _: () = assert!(std::mem::offset_of!(Header, plus_size) == 128);

fn word(data: &[u8], start: usize) -> Parsed<u16> {
    let bytes = data
        .get(start..)
        .and_then(|s| s.first_chunk())
        .ok_or(INVALID_DATA)?;
    Ok(u16::from_le_bytes(*bytes))
}

pub(super) fn dword(data: &[u8], start: usize) -> Parsed<u32> {
    let bytes = data
        .get(start..)
        .and_then(|s| s.first_chunk())
        .ok_or(INVALID_DATA)?;
    Ok(u32::from_le_bytes(*bytes))
}

fn device_dpi(px: i32, mm: i32) -> Parsed<f32> {
    if px <= 0 || mm <= 0 {
        return Err(INVALID_DATA);
    }
    Ok((px as f64 * 25.4 / mm as f64) as f32)
}

// rclFrame uses hundredths of a millimeter, including for negative origins.
fn pixel_bounds(frame: [i64; 4], dx: f32, dy: f32) -> Parsed<(GpRect, GpRectF)> {
    let pixels = |v: i64, dpi: f32| {
        let rounded = (v as f64 / 2540.0 * dpi as f64 + 0.5).floor();
        if rounded < i32::MIN as f64 || rounded > i32::MAX as f64 {
            return Err(INVALID_DATA);
        }
        Ok((rounded as i32, (v as f64 / 2540.0 * dpi as f64) as f32))
    };
    let [left, top, right, bottom] = frame;
    let (x, fx) = pixels(left, dx)?;
    let (y, fy) = pixels(top, dy)?;
    let (width, fw) = pixels(right.checked_sub(left).ok_or(INVALID_DATA)?, dx)?;
    let (height, fh) = pixels(bottom.checked_sub(top).ok_or(INVALID_DATA)?, dy)?;
    Ok((
        GpRect {
            x,
            y,
            width,
            height,
        },
        GpRectF {
            x: fx,
            y: fy,
            width: fw,
            height: fh,
        },
    ))
}

pub(super) fn next_record(data: &[u8]) -> Parsed<(u32, &[u8], &[u8])> {
    let kind = dword(data, 0)?;
    let size = dword(data, 4)? as usize;
    if size < 8 || size & 3 != 0 {
        return Err(INVALID_DATA);
    }
    let (record, rest) = data.split_at_checked(size).ok_or(INVALID_DATA)?;
    Ok((kind, record, rest))
}

fn comment_payload(payload: &[u8]) -> Parsed<&[u8]> {
    let count = dword(payload, 0)? as usize;
    let (data, pad) = payload[4..].split_at_checked(count).ok_or(INVALID_DATA)?;
    if pad.len() > 3 {
        return Err(INVALID_DATA);
    }
    Ok(data)
}

pub(super) fn plus_comment(record: &[u8]) -> Parsed<Option<&[u8]>> {
    let data = comment_payload(record.get(8..).ok_or(INVALID_DATA)?)?;
    Ok(data.strip_prefix(b"EMF+"))
}

// EMR_GDICOMMENT callback payload starts with cbData. Private bytes and
// informational public records are annotations. A GDIC MULTIFORMATS record
// instead contributes an image to the destination.
#[derive(Debug, PartialEq)]
pub(super) enum Comment<'a> {
    Ignore,
    Metadata(&'a [u8]),
    Picture {
        data: &'a [u8],
        src: GpRectF,
        dst: GpRectF,
    },
}

pub(super) fn parse_comment(payload: &[u8]) -> Parsed<Comment<'_>> {
    let data = comment_payload(payload)?;
    if data.is_empty() {
        return Ok(Comment::Ignore);
    }
    if !data.starts_with(b"GDIC") {
        return Ok(Comment::Metadata(data));
    }
    match dword(data, 4)? {
        0x8000_0001 => {
            // WINDOWS_METAFILE embeds the alternate source, not a draw.
            let size = dword(data, 20)? as usize;
            if size != data.len() - 24 {
                return Err(INVALID_DATA);
            }
            Ok(Comment::Ignore)
        }
        2 => {
            // BEGINGROUP stores an output RECT and an optional UTF-16
            // description. Its character count can include the final NUL.
            let units = dword(data, 24)? as usize;
            let description = &data[28..];
            if units > description.len() / 2
                || units != 0
                    && word(description, 2 * (units - 1))? != 0
                    && word(description, 2 * units)? != 0
            {
                return Err(INVALID_DATA);
            }
            Ok(Comment::Metadata(data))
        }
        3 if data.len() != 8 => Err(INVALID_DATA), // ENDGROUP has no parameters.
        // Preserve reserved Unicode annotations as opaque bytes.
        3 | 0x40 | 0x80 => Ok(Comment::Metadata(data)),
        0x4000_0004 => multiformat(data),
        kind => {
            log::warn!(
                "gdiplus.dll!GdipConvertToEmfPlus*/GdipPlayMetafileRecord cannot render \
                 public GDICOMMENT {kind:#010x} ({} bytes)",
                data.len()
            );
            Err(STATUS_NOT_IMPLEMENTED)
        }
    }
}

// [MS-EMF] EMR_COMMENT_MULTIFORMATS, EmrFormat. The ordered directory's
// offsets are relative to the GDIC identifier, not the EMR header or
// cbData. Validate all ranges before selecting the first supported format.
// The nested EMF contents are played inside the player's bounded session
// stack. Header validation here does not recurse into nested pictures.
fn multiformat(data: &[u8]) -> Parsed<Comment<'_>> {
    let count = dword(data, 24)? as usize;
    if count == 0 || count > (data.len() - 28) / 16 {
        return Err(INVALID_DATA);
    }
    let first_data = 28 + 16 * count;
    let mut selected = None;
    for format in data[28..first_data].chunks_exact(16) {
        let signature = dword(format, 0)?;
        let size = dword(format, 8)? as usize;
        let offset = dword(format, 12)? as usize;
        if size == 0 || offset & 3 != 0 || offset < first_data {
            return Err(INVALID_DATA);
        }
        let picture = data
            .get(offset..)
            .and_then(|tail| tail.get(..size))
            .ok_or(INVALID_DATA)?;
        if signature == 0x464d_4520 && selected.is_none() {
            selected = Some(picture);
        }
    }
    let Some(picture) = selected else {
        // Never pass EPS code or unknown payloads to an external interpreter.
        log::warn!(
            "gdiplus.dll!GdipConvertToEmfPlus*/GdipPlayMetafileRecord GDICOMMENT_MULTIFORMATS \
             has no EMF rendition ({count} formats, first signature {:#010x})",
            dword(data, 28)?
        );
        return Err(STATUS_NOT_IMPLEMENTED);
    };
    let (header, src) = emf(picture)?;
    let coordinate = |off| dword(data, off).map(|v| i64::from(v as i32));
    let x = coordinate(8)?;
    let y = coordinate(12)?;
    let width = coordinate(16)? - x;
    let height = coordinate(20)? - y;
    if header.size as usize != picture.len()
        || src.width <= 0.
        || src.height <= 0.
        || width <= 0
        || height <= 0
    {
        return Err(INVALID_DATA);
    }
    let dst = GpRectF {
        x: x as f32,
        y: y as f32,
        width: width as f32,
        height: height as f32,
    };
    Ok(Comment::Picture {
        data: picture,
        src,
        dst,
    })
}

// EMF+ records are aligned independently, inside the comment's cbData.
// The callback receives DataSize bytes, never the header or alignment padding.
fn visit_plus(mut data: &[u8], mut visit: impl FnMut(u32, u32, &[u8]) -> bool) -> Parsed<bool> {
    while !data.is_empty() {
        let kind = word(data, 0)?;
        let flags = word(data, 2)?;
        let size = dword(data, 4)? as usize;
        let payload = dword(data, 8)? as usize;
        // DataSize can omit alignment bytes in EmfPlusComment. No
        // encoding can require more than three bytes of trailing padding.
        if size < 12 || size & 3 != 0 || payload > size - 12 || size - 12 - payload > 3 {
            return Err(INVALID_DATA);
        }
        let (record, rest) = data.split_at_checked(size).ok_or(INVALID_DATA)?;
        if !visit(kind as u32, flags as u32, &record[12..12 + payload]) {
            return Ok(false);
        }
        data = rest;
    }
    Ok(true)
}

fn visit_emf(mut data: &[u8], visit: &mut impl FnMut(u32, u32, &[u8]) -> bool) -> Parsed<()> {
    while !data.is_empty() {
        let (kind, record, rest) = next_record(data)?;
        data = rest;
        if kind == EMR_GDICOMMENT {
            if let Some(plus) = plus_comment(record)? {
                if !visit_plus(plus, &mut *visit)? {
                    break;
                }
                continue;
            }
        }
        if !visit(kind, 0, &record[8..]) {
            break;
        }
    }
    Ok(())
}

fn plus_header(plus: &[u8], header: &mut Header) -> Parsed<()> {
    if word(plus, 0)? != EMF_PLUS_HEADER {
        return Err(INVALID_DATA);
    }
    let size = dword(plus, 4)?;
    if size != 28 || dword(plus, 8)? != 16 || plus.len() < size as usize {
        return Err(INVALID_DATA);
    }
    header.kind = if word(plus, 2)? & 1 != 0 { 5 } else { 4 };
    header.plus_size = size as i32;
    header.version = dword(plus, 12)?;
    header.flags = dword(plus, 16)?;
    header.logical_x = dword(plus, 20)? as i32;
    header.logical_y = dword(plus, 24)? as i32;
    Ok(())
}

fn emf(data: &[u8]) -> Parsed<(Header, GpRectF)> {
    let head_size = dword(data, 4)? as usize;
    let bytes = dword(data, 48)? as usize;
    if dword(data, 0)? != EMR_HEADER
        || head_size < 88
        || head_size & 3 != 0
        || bytes & 3 != 0
        || dword(data, 40)? != 0x464d_4520
    {
        return Err(INVALID_DATA);
    }
    let file = data.get(..bytes).ok_or(INVALID_DATA)?;
    let (head, mut body) = file.split_at_checked(head_size).ok_or(INVALID_DATA)?;
    let desc_len = dword(head, 60)? as usize;
    if desc_len != 0 {
        let off = dword(head, 64)? as usize;
        if off < 88 || off & 1 != 0 || off > head_size || desc_len > (head_size - off) / 2 {
            return Err(INVALID_DATA);
        }
    }
    let dpi_x = device_dpi(dword(head, 72)? as i32, dword(head, 80)? as i32)?;
    let dpi_y = device_dpi(dword(head, 76)? as i32, dword(head, 84)? as i32)?;
    let frame = [
        dword(head, 24)? as i32 as i64,
        dword(head, 28)? as i32 as i64,
        dword(head, 32)? as i32 as i64,
        dword(head, 36)? as i32 as i64,
    ];
    let (bounds, image_bounds) = pixel_bounds(frame, dpi_x, dpi_y)?;
    let mut header = Header {
        kind: 3,
        size: bytes as u32,
        version: dword(head, 44)?,
        flags: 0,
        dpi_x,
        dpi_y,
        bounds,
        raw: *head.first_chunk().ok_or(INVALID_DATA)?,
        plus_size: 0,
        logical_x: 0,
        logical_y: 0,
    };

    // [MS-EMFPLUS] 2.1.1.1 and 2.3.3.1. Commands in separate EMF+
    // comments belong to one stream, interspersed with ordinary EMF records.
    enum Plus {
        Absent,
        Active,
        Finished,
    }
    let mut state = Plus::Absent;
    let mut records = 1;
    while !body.is_empty() {
        let (kind, record, rest) = next_record(body)?;
        let size = record.len();
        body = rest;
        records += 1;
        match kind {
            EMR_HEADER => return Err(INVALID_DATA),
            EMR_GDICOMMENT => {
                if let Some(plus) = plus_comment(record)? {
                    if records == 2 {
                        plus_header(plus, &mut header)?;
                    }
                    // A nested EMR code must not be mistaken for an EMF+
                    // command, and a second stream must not reset playback.
                    let valid = visit_plus(plus, |kind, _, payload| {
                        match (&state, kind as u16) {
                            (Plus::Absent, EMF_PLUS_HEADER) if records == 2 => state = Plus::Active,
                            (Plus::Active, EMF_PLUS_EOF) if payload.is_empty() => {
                                state = Plus::Finished
                            }
                            (Plus::Active, 0x4003..) => {}
                            _ => return false,
                        }
                        true
                    })?;
                    if !valid || plus.is_empty() {
                        return Err(INVALID_DATA);
                    }
                }
            }
            EMR_EOF => {
                if size < 20
                    || !body.is_empty()
                    || records != dword(head, 52)?
                    || matches!(state, Plus::Active)
                {
                    return Err(INVALID_DATA);
                }
                let palette = dword(record, 8)? as usize;
                if palette != 0 {
                    let off = dword(record, 12)? as usize;
                    if off < 16 || off & 3 != 0 || off > size - 4 || palette > (size - 4 - off) / 4
                    {
                        return Err(INVALID_DATA);
                    }
                }
                return Ok((header, image_bounds));
            }
            _ => {}
        }
    }
    Err(INVALID_DATA)
}

pub(super) fn enhanced_bounds(data: &[u8]) -> Parsed<GpRectF> {
    emf(data).map(|(_, bounds)| bounds)
}

// Preserve a verified WMFC stream recovered while decoding a WMF header.
// The outer classic header still supplies the image kind, size and format.
struct Decoded {
    header: Header,
    bounds: GpRectF,
    embedded: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
enum Origin {
    Image,
    File,
    Stream,
    WmfFile(Option<[u8; 22]>),
}

fn decode(data: &[u8], operation: &str) -> Parsed<Decoded> {
    if data.len() < 8 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    match dword(data, 0)? {
        EMR_HEADER => {
            let (header, bounds) = emf(data)?;
            Ok(Decoded {
                header,
                bounds,
                embedded: None,
            })
        }
        PLACEABLE_KEY => wmf::placeable(data.get(22..).ok_or(INVALID_DATA)?, data),
        0x0009_0001 | 0x0009_0002 => wmf::raw(data, operation),
        _ => Err(INVALID_DATA),
    }
}

pub(super) const FORMAT_EMF: [u8; 16] = guid_le(
    0xB96B_3CAC,
    0x0728,
    0x11D3,
    [0x9D, 0x7B, 0, 0, 0xF8, 0x1E, 0xF3, 0x2E],
);
pub(super) const FORMAT_WMF: [u8; 16] = guid_le(
    0xB96B_3CAD,
    0x0728,
    0x11D3,
    [0x9D, 0x7B, 0, 0, 0xF8, 0x1E, 0xF3, 0x2E],
);

// Keep a single immutable normalized stream for the image and its clones.
// The conversion lock is per source and never held during guest callbacks.
// A failed conversion leaves the original intact for retries. On success the
// EMF wrapper already retains the WMF bytes, so release the input buffer.
enum Classic {
    Loaded(Vec<u8>, usize),
    Native(Arc<[u8]>),
    Ready(Arc<Vec<u8>>),
}

#[derive(Clone)]
enum Records {
    Enhanced(Arc<Vec<u8>>),
    Wmf(Arc<Mutex<Classic>>),
}

impl Records {
    fn enhanced(&self, operation: &str) -> Parsed<Arc<Vec<u8>>> {
        match self {
            Self::Enhanced(bytes) => Ok(Arc::clone(bytes)),
            Self::Wmf(source) => {
                let mut slot = source.lock().unwrap_or_else(|e| e.into_inner());
                let raw = match &*slot {
                    Classic::Loaded(data, offset) => data.get(*offset..).ok_or(INVALID_DATA)?,
                    Classic::Native(bytes) => bytes.as_ref(),
                    Classic::Ready(bytes) => return Ok(Arc::clone(bytes)),
                };
                let bytes = wmf::convert(raw, operation)?;
                *slot = Classic::Ready(Arc::clone(&bytes));
                Ok(bytes)
            }
        }
    }
}

pub(super) struct Metafile {
    pub(super) bounds: GpRectF,
    pub(super) xres: f32,
    pub(super) yres: f32,
    pub(super) raw_format: [u8; 16],
    pub(super) kind: u32,
    pub(super) logical_dpi: [i32; 2],
    pub(super) plus_flags: u32,
    pub(super) recorder: Option<Arc<Mutex<recording::Recorder>>>,
    pub(super) busy: AtomicBool,
    pub(super) palette: Arc<Mutex<palette::Palette>>,
    header: Header,
    // Clones share only immutable bytes. The busy and recording states are
    // per image, so a callback can safely enumerate a different clone.
    bytes: Records,
    owned_wmf: Option<usize>,
    // A wrapper preserves the input HENHMETAFILE exactly, including
    // ownership. Loaded files, completed recordings and clones create
    // their own GDI handle lazily on transfer.
    native_emf: Option<(usize, bool)>,
    detached: AtomicBool,
    limit_dpi: AtomicU32,
}

fn table() -> &'static Mutex<HashMap<usize, Arc<Metafile>>> {
    static OBJECTS: OnceLock<Mutex<HashMap<usize, Arc<Metafile>>>> = OnceLock::new();
    OBJECTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn insert(image: Metafile) -> Parsed<usize> {
    let mut images = table().lock().unwrap_or_else(|e| e.into_inner());
    images.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let key = NEXT_IMAGE.fetch_add(8, Ordering::Relaxed);
    images.insert(key, Arc::new(image));
    Ok(key)
}

pub(super) fn get(handle: *mut c_void) -> Option<Arc<Metafile>> {
    table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .filter(|m| !m.detached.load(Ordering::Acquire))
        .cloned()
}

// Acquisition and disposal use the same lock. No lock crosses a guest callback.
// The enumeration guard clears busy when the callback sequence ends.
pub(super) fn acquire(handle: *mut c_void) -> Parsed<Arc<Metafile>> {
    let images = table().lock().unwrap_or_else(|e| e.into_inner());
    let m = images
        .get(&(handle as usize))
        .ok_or(STATUS_INVALID_PARAMETER)?;
    if m.recorder.is_some() || m.detached.load(Ordering::Acquire) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if m.busy.swap(true, Ordering::AcqRel) {
        return Err(STATUS_OBJECT_BUSY);
    }
    Ok(Arc::clone(m))
}

pub(super) fn dispose(handle: *mut c_void) -> Option<GpStatus> {
    let m = {
        let mut images = table().lock().unwrap_or_else(|e| e.into_inner());
        if images.get(&(handle as usize))?.busy.load(Ordering::Acquire) {
            return Some(STATUS_OBJECT_BUSY);
        }
        images.remove(&(handle as usize))?
    };
    m.release_backing();
    Some(STATUS_OK)
}

pub(super) fn clear() {
    let old = std::mem::take(&mut *table().lock().unwrap_or_else(|e| e.into_inner()));
    for m in old.values() {
        m.release_backing();
    }
}

impl Metafile {
    fn release_backing(&self) {
        if let Some(recorder) = &self.recorder {
            recording::abandon(recorder);
        }
        if let Some((hemf, true)) = self.native_emf {
            if !self.detached.swap(true, Ordering::AcqRel) {
                unsafe {
                    crate::misc::gdi32::DeleteEnhMetaFile(hemf);
                }
            }
        }
        if let Some(hmf) = self.owned_wmf {
            unsafe {
                crate::misc::gdi32::DeleteMetaFile(hmf);
            }
        }
    }

    fn ready(header: Header, bounds: GpRectF, raw_format: [u8; 16], bytes: Records) -> Self {
        Self {
            xres: header.dpi_x,
            yres: header.dpi_y,
            kind: header.kind,
            logical_dpi: [header.logical_x, header.logical_y],
            plus_flags: header.flags,
            bounds,
            raw_format,
            recorder: None,
            header,
            bytes,
            owned_wmf: None,
            native_emf: None,
            detached: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            palette: Arc::new(Mutex::new(palette::Palette::for_format(
                PIXEL_FORMAT_24BPP_RGB,
            ))),
            limit_dpi: AtomicU32::new(96),
        }
    }

    fn decode(mut bytes: Vec<u8>, origin: Origin) -> Parsed<Self> {
        if bytes.len() > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let operation = match origin {
            Origin::Image => "GdipLoadImageFromFile/Stream or nested metafile",
            Origin::File => "GdipCreateMetafileFromFile",
            Origin::Stream => "GdipCreateMetafileFromStream",
            Origin::WmfFile(_) => "GdipCreateMetafileFromWmfFile",
        };
        let signature = dword(&bytes, 0).ok();
        let offset = if signature == Some(PLACEABLE_KEY) {
            22
        } else {
            0
        };
        let Decoded {
            header,
            bounds,
            embedded,
        } = match origin {
            Origin::WmfFile(Some(header)) if signature != Some(EMR_HEADER) => {
                // An explicit WmfPlaceableFileHeader supplies metadata. The
                // on-disk stream can be raw or have its own 22-byte prefix.
                wmf::placeable(bytes.get(offset..).ok_or(INVALID_DATA)?, &header)?
            }
            _ => decode(&bytes, operation)?,
        };
        // The raw WMF stream decoder reports an EMF container. Placeable
        // streams and the explicit WMF file constructor report ImageFormatWMF.
        let format = match header.kind {
            2 => FORMAT_WMF,
            1 if matches!(origin, Origin::WmfFile(_)) => FORMAT_WMF,
            _ => FORMAT_EMF,
        };
        bytes.truncate(offset + header.size as usize);
        let source = if let Some(emf) = embedded {
            Records::Enhanced(Arc::new(emf))
        } else if header.kind <= 2 {
            Records::Wmf(Arc::new(Mutex::new(Classic::Loaded(bytes, offset))))
        } else {
            Records::Enhanced(Arc::new(bytes))
        };
        Ok(Self::ready(header, bounds, format, source))
    }

    pub(super) fn enhanced(&self) -> Parsed<Arc<Vec<u8>>> {
        self.enhanced_for("GdipEnumerateMetafile*")
    }

    pub(super) fn enhanced_for(&self, operation: &str) -> Parsed<Arc<Vec<u8>>> {
        if self.recorder.is_some() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.bytes.enhanced(operation)
    }

    pub(super) fn visit(&self, mut visit: impl FnMut(u32, u32, &[u8]) -> bool) -> GpStatus {
        let records = match self.enhanced() {
            Ok(bytes) => bytes,
            Err(e) => return e,
        };
        match visit_emf(&records, &mut visit) {
            Ok(()) => STATUS_OK,
            Err(e) => e,
        }
    }
}

pub(super) unsafe fn clone_image(handle: *mut c_void, out: *mut *mut c_void) -> GpStatus {
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = get(handle) else {
        return STATUS_INVALID_PARAMETER;
    };
    if m.recorder.is_some() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut clone = Metafile::ready(m.header, m.bounds, m.raw_format, m.bytes.clone());
    let palette = m.palette.lock().unwrap_or_else(|e| e.into_inner()).clone();
    clone.palette = Arc::new(Mutex::new(palette));
    match insert(clone) {
        Ok(h) => {
            out.write_unaligned(h as *mut c_void);
            STATUS_OK
        }
        Err(e) => e,
    }
}

pub(super) fn begin_recording(
    recorder: Arc<Mutex<recording::Recorder>>,
    kind: u32,
    bounds: GpRectF,
    xres: f32,
    yres: f32,
    logical_dpi: [i32; 2],
    plus_flags: u32,
) -> Parsed<usize> {
    if !(3..=5).contains(&kind)
        || ![bounds.x, bounds.y, bounds.width, bounds.height, xres, yres]
            .into_iter()
            .all(f32::is_finite)
        || xres <= 0.0
        || yres <= 0.0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // GDI+ reports no EMF header, flags, or logical DPI until CloseEnhMetaFile.
    let header = Header {
        kind,
        size: 0,
        version: 0xdbc0_1002,
        flags: 0,
        dpi_x: xres,
        dpi_y: yres,
        bounds: GpRect {
            x: 0,
            y: 0,
            width: (bounds.width + 0.5).floor() as i32,
            height: (bounds.height + 0.5).floor() as i32,
        },
        raw: [0; 88],
        plus_size: 0,
        logical_x: 0,
        logical_y: 0,
    };
    let mut image = Metafile::ready(
        header,
        bounds,
        FORMAT_EMF,
        Records::Enhanced(Arc::new(Vec::new())),
    );
    image.recorder = Some(recorder);
    image.logical_dpi = logical_dpi;
    image.plus_flags = plus_flags;
    insert(image)
}

pub(super) fn finish_recording(handle: usize, bytes: Vec<u8>) -> GpStatus {
    let mut image = match Metafile::decode(bytes, Origin::Image) {
        Ok(m) if m.kind >= 3 => m,
        Ok(_) => return INVALID_DATA,
        Err(e) => return e,
    };
    let mut images = table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = images.get_mut(&handle) else {
        return STATUS_INVALID_PARAMETER;
    };
    if slot.recorder.is_none() || slot.kind != image.kind {
        return STATUS_WRONG_STATE;
    }
    image.palette = Arc::clone(&slot.palette);
    let old = std::mem::replace(slot, Arc::new(image));
    drop(images);
    drop(old);
    STATUS_OK
}

pub(super) fn is_metafile(bytes: &[u8]) -> bool {
    matches!(
        dword(bytes, 0),
        Ok(EMR_HEADER | PLACEABLE_KEY | 0x0009_0001 | 0x0009_0002)
    )
}

unsafe fn load_image(bytes: Vec<u8>, out: *mut *mut c_void, origin: Origin) -> GpStatus {
    // Revalidate both after invoking a guest stream.
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    match Metafile::decode(bytes, origin).and_then(insert) {
        Ok(h) => {
            out.write_unaligned(h as *mut c_void);
            STATUS_OK
        }
        Err(e) => e,
    }
}

pub(super) unsafe fn load(bytes: Vec<u8>, out: *mut *mut c_void) -> GpStatus {
    load_image(bytes, out, Origin::Image)
}

pub unsafe extern "win64" fn GdipCreateMetafileFromStream(
    stream: *mut c_void,
    out: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if stream.is_null() || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    match streams::read_stream(stream) {
        Ok(bytes) => load_image(bytes, out, Origin::Stream),
        Err(e) => e,
    }
}

unsafe fn read_file(filename: LPCWSTR) -> Parsed<Vec<u8>> {
    let mut stream = std::ptr::null_mut();
    let status = GdipCreateStreamOnFile(filename, 0x8000_0000, &mut stream);
    if status != STATUS_OK {
        return Err(status);
    }
    let result = streams::read_stream(stream);
    crate::com::com_call_release(stream);
    result
}

pub unsafe extern "win64" fn GdipCreateMetafileFromFile(
    filename: LPCWSTR,
    out: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if filename.is_null() || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    match read_file(filename) {
        Ok(bytes) => load_image(bytes, out, Origin::File),
        Err(e) => e,
    }
}

// The source bytes are immutable even if the caller subsequently releases a
// borrowed HMETAFILE. The delete flag transfers the original handle only on
// successful construction. Cloning never transfers it a second time.
unsafe fn native_wmf(hmf: usize, placeable: *const c_void, operation: &str) -> Parsed<Metafile> {
    if hmf == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let data = crate::misc::gdi32::metafile_bits(hmf).ok_or(STATUS_GENERIC_ERROR)?;
    let Decoded {
        header,
        bounds,
        embedded,
    } = if placeable.is_null() {
        wmf::raw(&data, operation)?
    } else {
        let packed = placeable.cast::<[u8; 22]>();
        if !guest_buffer(packed, 1, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let placeable = packed.read_unaligned();
        wmf::placeable(&data, &placeable)?
    };
    Ok(Metafile::ready(
        header,
        bounds,
        FORMAT_WMF,
        match embedded {
            Some(emf) => Records::Enhanced(Arc::new(emf)),
            None => Records::Wmf(Arc::new(Mutex::new(Classic::Native(data)))),
        },
    ))
}

fn native_emf(hemf: usize) -> Parsed<Metafile> {
    if hemf == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let bytes = crate::misc::gdi32::enhanced_metafile_bits(hemf).ok_or(STATUS_GENERIC_ERROR)?;
    let (header, bounds) = emf(&bytes)?;
    Ok(Metafile::ready(
        header,
        bounds,
        FORMAT_EMF,
        Records::Enhanced(bytes),
    ))
}

// The SDK's Metafile::EmfToWmfBits has a UINT byte-count return, despite
// gdiplusflat.h in Wine declaring the same 32-bit slot as GpStatus.
// EMF+ Only has no ordinary GDI rendition to convert.
pub unsafe extern "win64" fn GdipEmfToWmfBits(
    hemf: usize,
    size: u32,
    dst: *mut u8,
    mode: i32,
    flags: i32,
) -> u32 {
    if !is_initialized() || hemf == 0 {
        return 0;
    }
    let Some(bytes) = crate::misc::gdi32::enhanced_metafile_bits(hemf) else {
        return 0;
    };
    let Ok((header, _)) = emf(&bytes) else {
        return 0;
    };
    if header.kind == 4 {
        return 0;
    }
    crate::misc::gdi32::emf_to_wmf_bits(&bytes, size, dst, mode, flags)
}

pub unsafe extern "win64" fn GdipGetMetafileHeaderFromEmf(
    hemf: usize,
    out: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let dst = out.cast::<Header>();
    if !guest_buffer(dst, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    match native_emf(hemf) {
        Ok(image) => {
            dst.write_unaligned(image.header);
            STATUS_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn GdipCreateMetafileFromEmf(
    hemf: usize,
    delete: BOOL,
    out: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut image = match native_emf(hemf) {
        Ok(source) => source,
        Err(e) => return e,
    };
    image.native_emf = Some((hemf, delete != 0));
    match insert(image) {
        Ok(key) => {
            out.write_unaligned(key as *mut c_void);
            STATUS_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn GdipGetHemfFromMetafile(
    handle: *mut c_void,
    out: *mut usize,
) -> GpStatus {
    use crate::misc::gdi32::{create_enhanced_metafile, enhanced_metafile_bits};
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let image = match acquire(handle) {
        Ok(source) => source,
        Err(e) => return e,
    };
    let result = (|| {
        let bits = image.enhanced_for("GdipGetHemfFromMetafile")?;
        let h = if let Some((h, _)) = image.native_emf {
            if !enhanced_metafile_bits(h).is_some_and(|original| Arc::ptr_eq(&original, &bits)) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            h
        } else {
            let h = create_enhanced_metafile(bits);
            if h == 0 {
                return Err(STATUS_GENERIC_ERROR);
            }
            h
        };
        // GetHENHMETAFILE invalidates the image, leaving disposal legal.
        // The swap also prevents a shutdown from releasing the same handle.
        if image.detached.swap(true, Ordering::AcqRel) {
            if image.native_emf.is_none() {
                crate::misc::gdi32::DeleteEnhMetaFile(h);
            }
            return Err(STATUS_INVALID_PARAMETER);
        }
        out.write_unaligned(h);
        Ok(())
    })();
    image.busy.store(false, Ordering::Release);
    match result {
        Ok(()) => STATUS_OK,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn GdipCreateMetafileFromWmf(
    hmf: usize,
    delete: BOOL,
    placeable: *const c_void,
    out: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if hmf == 0 || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let source = native_wmf(hmf, placeable, "GdipCreateMetafileFromWmf").and_then(|mut image| {
        image.owned_wmf = (delete != 0).then_some(hmf);
        insert(image)
    });
    match source {
        Ok(handle) => {
            out.write_unaligned(handle as *mut c_void);
            STATUS_OK
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn GdipGetMetafileHeaderFromWmf(
    hmf: usize,
    placeable: *const c_void,
    out: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let dst = out.cast::<Header>();
    if !guest_buffer(dst, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    match native_wmf(hmf, placeable, "GdipGetMetafileHeaderFromWmf") {
        Ok(image) => {
            dst.write_unaligned(image.header);
            STATUS_OK
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn GdipCreateMetafileFromWmfFile(
    filename: LPCWSTR,
    placeable: *const c_void,
    out: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if filename.is_null() || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let bytes = match read_file(filename) {
        Ok(bytes) => bytes,
        Err(STATUS_OUT_OF_MEMORY) => return STATUS_OUT_OF_MEMORY,
        Err(_) => return STATUS_GENERIC_ERROR,
    };
    // GetMetaFileW falls back to GetEnhMetaFileW. Only WMFs use the
    // optional caller-supplied packed WmfPlaceableFileHeader.
    let header = if !placeable.is_null() && dword(&bytes, 0) != Ok(EMR_HEADER) {
        let src = placeable.cast::<[u8; 22]>();
        if !guest_buffer(src, 1, false) {
            return STATUS_INVALID_PARAMETER;
        }
        Some(src.read_unaligned())
    } else {
        None
    };
    load_image(bytes, out, Origin::WmfFile(header))
}

pub unsafe extern "win64" fn GdipGetMetafileHeaderFromMetafile(
    handle: *mut c_void,
    out: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let dst = out.cast::<Header>();
    if !guest_buffer(dst, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = get(handle) else {
        return STATUS_INVALID_PARAMETER;
    };
    dst.write_unaligned(m.header);
    STATUS_OK
}

pub unsafe extern "win64" fn GdipGetMetafileDownLevelRasterizationLimit(
    handle: *mut c_void,
    out: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = get(handle) else {
        return STATUS_INVALID_PARAMETER;
    };
    if m.recorder.is_none() {
        return STATUS_WRONG_STATE;
    }
    out.write_unaligned(m.limit_dpi.load(Ordering::Relaxed));
    STATUS_OK
}

pub unsafe extern "win64" fn GdipSetMetafileDownLevelRasterizationLimit(
    handle: *mut c_void,
    dpi: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(m) = get(handle) else {
        return STATUS_INVALID_PARAMETER;
    };
    if (1..10).contains(&dpi) {
        return STATUS_INVALID_PARAMETER;
    }
    if m.recorder.is_none() {
        return STATUS_WRONG_STATE;
    }
    m.limit_dpi
        .store(if dpi == 0 { 96 } else { dpi }, Ordering::Relaxed);
    STATUS_OK
}

unsafe fn read_header(
    out: *mut c_void,
    operation: &str,
    read: impl FnOnce() -> Parsed<Vec<u8>>,
) -> GpStatus {
    let dst = out.cast::<Header>();
    if !guest_buffer(dst, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let data = match read() {
        Ok(bytes) => bytes,
        Err(e) => return e,
    };
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    match decode(&data, operation) {
        Ok(decoded) => {
            // Guest IStream callbacks can change the destination mapping.
            if !guest_buffer(dst, 1, true) {
                return STATUS_INVALID_PARAMETER;
            }
            dst.write_unaligned(decoded.header);
            STATUS_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn GdipGetMetafileHeaderFromStream(
    stream: *mut c_void,
    out: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if stream.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    read_header(out, "GdipGetMetafileHeaderFromStream", || {
        streams::read_stream(stream)
    })
}

pub unsafe extern "win64" fn GdipGetMetafileHeaderFromFile(
    filename: LPCWSTR,
    out: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if filename.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    read_header(out, "GdipGetMetafileHeaderFromFile", || read_file(filename))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn parse(data: &[u8]) -> Parsed<Header> {
        decode(data, "test").map(|d| d.header)
    }

    fn put(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn enhanced(plus: Option<u16>) -> Vec<u8> {
        let mut file = vec![0; 108];
        for (offset, value) in [
            (0, EMR_HEADER),
            (4, 108),
            (24, (-1270i32) as u32),
            (28, 635),
            (32, 1270),
            (36, 5715),
            (40, 0x464d4520),
            (44, 0x10000),
            (52, if plus.is_some() { 3 } else { 2 }),
            (56, 1),
            (72, 960),
            (76, 1200),
            (80, 254),
            (84, 254),
        ] {
            put(&mut file, offset, value);
        }
        if let Some(flags) = plus {
            for value in [
                EMR_GDICOMMENT,
                56,
                44,
                u32::from_le_bytes(*b"EMF+"),
                (u32::from(flags) << 16) | u32::from(EMF_PLUS_HEADER),
                28,
                16,
                0xdbc01002,
                1,
                72,
                144,
                0x4002,
                12,
                0,
            ] {
                file.extend_from_slice(&value.to_le_bytes());
            }
        }
        for value in [EMR_EOF, 20, 0, 16, 20] {
            file.extend_from_slice(&value.to_le_bytes());
        }
        let size = file.len() as u32;
        put(&mut file, 48, size);
        file
    }

    fn legacy() -> Vec<u8> {
        let mut words: Vec<u16> = vec![0xcdd7, 0x9ac6, 0, 1, 2, 101, 52, 1440, 0, 0];
        words.push(words.iter().fold(0, |a, b| a ^ b));
        words.extend_from_slice(&[
            1, 9, 0x300, 19, 0, 0, 7, 0, 0, // METAHEADER
            7, 0, 0x041b, 52, 101, 2, 1, // META_RECTANGLE
            3, 0, 0, // META_EOF
        ]);
        words.into_iter().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn emf_version_frame_and_plus_comment() {
        for (flags, kind) in [(None, 3), (Some(0), 4), (Some(1), 5)] {
            let file = enhanced(flags);
            let header = parse(&file).unwrap();
            assert_eq!(header.kind, kind);
            assert_eq!(header.size as usize, file.len());
            assert_eq!(header.raw, file[..88]);
            assert_eq!((header.dpi_x, header.dpi_y), (96.0, 120.0));
            assert_eq!(
                header.bounds,
                GpRect {
                    x: -48,
                    y: 30,
                    width: 96,
                    height: 240
                }
            );
            let fields = (
                header.version,
                header.flags,
                header.plus_size,
                header.logical_x,
                header.logical_y,
            );
            if flags.is_some() {
                assert_eq!(fields, (0xdbc01002, 1, 28, 72, 144));
            } else {
                assert_eq!(fields, (0x10000, 0, 0, 0, 0));
            }
            for end in 0..file.len() {
                assert!(parse(&file[..end]).is_err(), "accepted {end} bytes");
            }
        }
    }

    #[test]
    fn malformed_lengths_and_missing_records_are_rejected() {
        for (offset, value) in [
            (4, 87),
            (4, 200),
            (40, 0),
            (48, 185),
            (52, 4),
            (60, u32::MAX),
            (80, 0),
            (112, 0),
            (116, u32::MAX),
            (128, 12),
            (132, 0),
            (164, 2),
            (172, u32::MAX),
        ] {
            let mut file = enhanced(Some(1));
            put(&mut file, offset, value);
            assert_eq!(
                parse(&file),
                Err(INVALID_DATA),
                "accepted bad field {offset}"
            );
        }
        let mut file = legacy();
        file[40..44].fill(0);
        assert_eq!(parse(&file), Err(INVALID_DATA));
        assert_eq!(parse(b"not a metafile"), Err(INVALID_DATA));
    }

    #[test]
    fn emfplus_sequence_crosses_comments_and_rejects_duplicate_or_late_records() {
        let tagged = u32::from_le_bytes(*b"EMF+");
        let make = |body: &[&[u32]]| {
            let mut bytes = enhanced(None);
            let at = bytes.len() - 20;
            bytes.splice(
                at..at,
                body.iter()
                    .flat_map(|record| record.iter().copied())
                    .flat_map(u32::to_le_bytes),
            );
            let size = bytes.len() as u32;
            put(&mut bytes, 48, size);
            put(&mut bytes, 52, body.len() as u32 + 2);
            bytes
        };
        let header: &[u32] = &[70, 44, 32, tagged, 0x14001, 28, 16, 0xdbc01002, 1, 96, 96];
        let end: &[u32] = &[70, 28, 16, tagged, 0x4002, 12, 0];
        let comment: &[u32] = &[70, 32, 20, tagged, 0x4003, 16, 1, 0x41];
        let emr: &[u32] = &[15, 20, 1, 2, 0xff00];
        let bytes = make(&[header, comment, emr, end]);
        assert_eq!(parse(&bytes).unwrap().kind, 5);
        let mut events = Vec::new();
        visit_emf(&bytes, &mut |kind, _, _| {
            events.push(kind);
            true
        })
        .unwrap();
        assert_eq!(events, [1, 0x4001, 0x4003, 15, 0x4002, 14]);
        for invalid in [
            &[header][..],
            &[header, comment][..],
            &[comment, end][..],
            &[emr, header, end][..],
            &[header, header, end][..],
            &[header, end, end][..],
            &[header, end, comment][..],
            &[header, &[70, 16, 4, tagged], end][..],
            &[header, &[70, 32, 20, tagged, 0x4002, 16, 4, 1]][..],
            &[header, &[70, 28, 16, tagged, 14, 12, 0], end][..],
        ] {
            assert_eq!(parse(&make(invalid)), Err(INVALID_DATA));
        }
        let mut wrong = bytes;
        put(&mut wrong, 0, 2);
        assert_eq!(enhanced_bounds(&wrong), Err(INVALID_DATA));
    }

    #[test]
    fn wmf_header_union_and_device_bounds() {
        let file = legacy();
        let header = parse(&file).unwrap();
        assert_eq!((header.kind, header.size, header.version), (2, 38, 0x300));
        assert_eq!((header.dpi_x, header.dpi_y), (1440.0, 1440.0));
        assert_eq!(
            header.bounds,
            GpRect {
                x: 1,
                y: 2,
                width: 100,
                height: 50
            }
        );
        assert_eq!(&header.raw[..18], &file[22..40]);
        assert_eq!(&header.raw[18..], &[0; 70]);
        for end in 0..file.len() {
            assert!(parse(&file[..end]).is_err());
        }
    }

    fn unknown_escape() -> Vec<u8> {
        let mut file = legacy();
        // Only informational MFCOMMENT escapes are accepted. No WMF can
        // invoke an arbitrary printer escape or external driver.
        file[44..54].copy_from_slice(&[0x26, 0x06, 0xff, 0x7f, 4, 0, 1, 2, 3, 4]);
        file
    }

    #[test]
    fn unsupported_wmf_frame_fails_before_enumerating_or_publishing() {
        let file = unknown_escape();
        assert_eq!(parse(&file[22..]), Err(STATUS_NOT_IMPLEMENTED));
        assert_eq!(
            Metafile::decode(file[22..].to_vec(), Origin::WmfFile(None)).err(),
            Some(STATUS_NOT_IMPLEMENTED)
        );
        // A placeable WMF has a declared frame. It can be inspected but its
        // unsupported drawing must not yield even a partial callback sequence.
        let m = Metafile::decode(file, Origin::Image).unwrap();
        assert_eq!(m.kind, 2);
        assert_eq!(
            m.visit(|_, _, _| panic!("unsupported WMF was enumerated")),
            STATUS_NOT_IMPLEMENTED
        );
    }

    #[test]
    fn external_placeable_headers_preserve_data_and_share_normalized_records() {
        let file = legacy();
        let mut header = [0u8; 22];
        header.copy_from_slice(&file[..22]);
        header[..4].fill(0); // Metadata argument, not a stream discriminator.
        header[14..16].copy_from_slice(&720i16.to_le_bytes());
        for input in [&file[..], &file[22..]] {
            let m = Metafile::decode(input.to_vec(), Origin::WmfFile(Some(header))).unwrap();
            assert_eq!((m.kind, m.xres, m.yres), (2, 720., 720.));
            let other = m.bytes.clone();
            let a = m.enhanced().unwrap();
            let b = other.enhanced("test").unwrap();
            assert!(Arc::ptr_eq(&a, &b));
            assert_eq!(&a[108 + 36..108 + 36 + file.len() - 22], &file[22..]);
        }
        for end in 0..file.len() {
            assert!(Metafile::decode(file[..end].to_vec(), Origin::WmfFile(Some(header))).is_err());
        }
        let normal = Metafile::decode(enhanced(None), Origin::WmfFile(Some(header))).unwrap();
        assert_eq!(normal.kind, 3);
    }

    #[test]
    fn callbacks_observe_payload_lengths_padding_and_early_exit() {
        let mut bytes = enhanced(Some(1));
        // Append an odd-length EMF+ comment inside the same container.
        let record = [0x1234_4003u32, 16, 3, 0xdead_beef];
        bytes.splice(152..152, record.into_iter().flat_map(u32::to_le_bytes));
        let size = bytes.len() as u32;
        put(&mut bytes, 48, size);
        put(&mut bytes, 112, 72);
        put(&mut bytes, 116, 60);
        let m = Metafile::decode(bytes.clone(), Origin::Image).unwrap();
        let mut records = Vec::new();
        assert_eq!(
            m.visit(|k, flags, payload| {
                records.push((k, flags, payload.to_vec()));
                true
            }),
            STATUS_OK
        );
        assert_eq!(records.len(), 5);
        assert_eq!(records[0], (EMR_HEADER, 0, bytes[8..108].to_vec()));
        assert_eq!(records[1], (0x4001, 1, bytes[136..152].to_vec()));
        assert_eq!(records[2], (0x4003, 0x1234, vec![0xef, 0xbe, 0xad]));
        assert_eq!(records[3], (0x4002, 0, Vec::new()));
        assert_eq!(records[4], (EMR_EOF, 0, bytes[188..].to_vec()));
        let mut calls = 0;
        assert_eq!(
            m.visit(|_, _, _| {
                calls += 1;
                calls < 2
            }),
            STATUS_OK
        );
        assert_eq!(calls, 2);
        for (offset, value) in [
            (156, 0),
            (156, 15),
            (156, u32::MAX),
            (160, 5),
            (160, 0), // Four unaccounted bytes cannot be alignment padding.
            (172, 8),
            (176, 1),
        ] {
            let mut malformed = bytes.clone();
            put(&mut malformed, offset, value);
            assert_eq!(parse(&malformed), Err(INVALID_DATA));
        }
    }

    #[test]
    fn immutable_metafile_registry_validates_busy_and_unaligned_handles() {
        unsafe {
            let startup = [1usize, 0, 0];
            let mut token = 0;
            assert_eq!(
                GdiplusStartup(&mut token, startup.as_ptr().cast(), null_mut()),
                STATUS_OK
            );
            let mut buf = [0xacu8; 10];
            let dst = buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            let source = enhanced(Some(1));
            assert!(is_metafile(&source));
            assert!(!is_metafile(b"plain text"));
            assert_eq!(load(source.clone(), dst), STATUS_OK);
            let h = dst.read_unaligned();
            assert!(!h.is_null());
            assert_eq!((buf[0], buf[9]), (0xac, 0xac));
            let mut bytes = [0xacu8; 142];
            let out = bytes.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(GdipGetMetafileHeaderFromMetafile(h, out), STATUS_OK);
            assert_eq!(
                out.cast::<Header>().read_unaligned(),
                parse(&source).unwrap()
            );
            assert_eq!((bytes[0], bytes[141]), (0xac, 0xac));
            let mut limit = 0xcafe;
            assert_eq!(
                GdipGetMetafileDownLevelRasterizationLimit(h, &mut limit),
                STATUS_WRONG_STATE
            );
            assert_eq!(limit, 0xcafe);
            assert_eq!(
                GdipSetMetafileDownLevelRasterizationLimit(h, 9),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipSetMetafileDownLevelRasterizationLimit(h, 10),
                STATUS_WRONG_STATE
            );
            let active = acquire(h).unwrap();
            assert_eq!(active.kind, 5);
            assert_eq!(active.logical_dpi, [72, 144]);
            assert_eq!(active.plus_flags, 1);
            assert_eq!(active.raw_format, FORMAT_EMF);
            assert_eq!(acquire(h).err(), Some(STATUS_OBJECT_BUSY));
            assert_eq!(dispose(h), Some(STATUS_OBJECT_BUSY));
            assert_eq!(clone_image(h, dst), STATUS_OK);
            let clone = dst.read_unaligned();
            assert_ne!(clone, h);
            let twin = acquire(clone).unwrap();
            assert!(Arc::ptr_eq(
                &active.enhanced().unwrap(),
                &twin.enhanced().unwrap()
            ));
            active.busy.store(false, Ordering::Release);
            assert_eq!(dispose(h), Some(STATUS_OK));
            assert!(get(h).is_none());
            assert_eq!(
                GdipGetMetafileHeaderFromMetafile(h, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(dispose(h), None);
            assert_eq!(get(clone).unwrap().header, active.header);
            twin.busy.store(false, Ordering::Release);
            assert_eq!(dispose(clone), Some(STATUS_OK));
            assert_eq!(load(b"plain text".to_vec(), dst), STATUS_GENERIC_ERROR);
            assert!(dst.read_unaligned().is_null());
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn enhanced_import_transfer_busy_cloning_and_detach() {
        use crate::misc::gdi32::{DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits};
        unsafe {
            let input = [1usize, 0, 0];
            let mut token = 0;
            assert_eq!(
                GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
                STATUS_OK
            );
            for plus in [None, Some(0), Some(1)] {
                let source = enhanced(plus);
                let gdi = SetEnhMetaFileBits(source.len() as u32, source.as_ptr());
                assert_ne!(gdi, 0);
                let mut bytes = [0xaau8; 142];
                let header = bytes.as_mut_ptr().add(1).cast::<c_void>();
                assert_eq!(
                    GdipGetMetafileHeaderFromEmf(0, header),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(bytes, [0xaa; 142]);
                assert_eq!(GdipGetMetafileHeaderFromEmf(gdi, header), STATUS_OK);
                assert_eq!(
                    header.cast::<Header>().read_unaligned(),
                    parse(&source).unwrap()
                );
                assert_eq!((bytes[0], bytes[141]), (0xaa, 0xaa));
                let mut result = [0xccu8; 10];
                let out = result.as_mut_ptr().add(1).cast::<*mut c_void>();
                assert_eq!(
                    GdipCreateMetafileFromEmf(0, 1, out),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(result, [0xcc; 10]);
                assert_eq!(GdipCreateMetafileFromEmf(gdi, 0, out), STATUS_OK);
                assert_eq!(GdipDisposeImage(out.read_unaligned()), STATUS_OK);
                assert_eq!(GetEnhMetaFileBits(gdi, 0, null_mut()), source.len() as u32);
                assert_eq!(GdipCreateMetafileFromEmf(gdi, 1, out), STATUS_OK);
                let image = out.read_unaligned();
                let mut cloned = null_mut();
                assert_eq!(GdipCloneImage(image, &mut cloned), STATUS_OK);
                let lock = acquire(image).unwrap();
                assert_eq!(
                    GdipGetHemfFromMetafile(image, out.cast()),
                    STATUS_OBJECT_BUSY
                );
                assert_eq!(out.read_unaligned(), image);
                lock.busy.store(false, Ordering::Release);
                assert_eq!(
                    GdipGetHemfFromMetafile(image, null_mut()),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(GdipGetHemfFromMetafile(image, out.cast()), STATUS_OK);
                assert_eq!(out.read_unaligned() as usize, gdi);
                result[1..9].fill(0x55);
                assert_eq!(
                    GdipGetHemfFromMetafile(image, out.cast()),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(&result[1..9], &[0x55; 8]);
                assert_eq!((result[0], result[9]), (0xcc, 0xcc));
                assert_eq!(
                    GdipGetMetafileHeaderFromMetafile(image, header),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
                assert_eq!(DeleteEnhMetaFile(gdi), 1);
                let mut second = 0;
                assert_eq!(GdipGetHemfFromMetafile(cloned, &mut second), STATUS_OK);
                assert_ne!(second, gdi);
                assert_eq!(GdipDisposeImage(cloned), STATUS_OK);
                let mut copy = vec![0; source.len()];
                assert_eq!(
                    GetEnhMetaFileBits(second, copy.len() as u32, copy.as_mut_ptr()),
                    source.len() as u32
                );
                assert_eq!(copy, source);
                assert_eq!(GdipCreateMetafileFromEmf(second, 1, out), STATUS_OK);
                assert_eq!(GdipDisposeImage(out.read_unaligned()), STATUS_OK);
                assert_eq!(DeleteEnhMetaFile(second), 0);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wmf_handle_transfer_borrow_clone_and_unaligned_header() {
        use crate::misc::gdi32::{DeleteMetaFile, GetMetaFileBitsEx, SetMetaFileBitsEx};
        unsafe {
            let create: unsafe extern "win64" fn(
                usize,
                BOOL,
                *const c_void,
                *mut *mut c_void,
            ) -> GpStatus = GdipCreateMetafileFromWmf;
            let header: unsafe extern "win64" fn(usize, *const c_void, *mut c_void) -> GpStatus =
                GdipGetMetafileHeaderFromWmf;
            for (ordinal, name, entry) in [
                (105, "GdipCreateMetafileFromWmf", create as *const ()),
                (306, "GdipGetMetafileHeaderFromWmf", header as *const ()),
            ] {
                assert_eq!(crate::lookup("gdiplus.dll", name), Some(entry));
                assert_eq!(crate::lookup_ordinal("gdiplus.dll", ordinal), Some(entry));
            }
            let token = super::super::tests::start_gdiplus();
            let bytes = legacy();
            let mut data = [0u8; 23];
            data[1..].copy_from_slice(&bytes[..22]);
            let placeable = data.as_mut_ptr().add(1).cast::<c_void>();
            let mut buf = [0xabu8; 142];
            let out = buf.as_mut_ptr().add(1).cast::<c_void>();
            let size = (bytes.len() - 22) as u32;
            let mut image = null_mut();
            assert_eq!(create(0, 1, null(), &mut image), STATUS_INVALID_PARAMETER);
            assert_eq!(header(0, null(), out), STATUS_INVALID_PARAMETER);
            assert_eq!(buf, [0xab; 142]);
            for delete in [0, 1] {
                let hmf = SetMetaFileBitsEx(size, bytes.as_ptr().add(22));
                assert_ne!(hmf, 0);
                assert_eq!(header(hmf, null(), out), STATUS_OK);
                let h = out.cast::<Header>().read_unaligned();
                assert_eq!((h.kind, h.version, h.size), (1, 0x300, size));
                assert_eq!(header(hmf, placeable, out), STATUS_OK);
                assert_eq!(
                    out.cast::<Header>().read_unaligned(),
                    parse(&bytes).unwrap()
                );
                assert_eq!((buf[0], buf[141]), (0xab, 0xab));
                assert_eq!(create(hmf, delete, placeable, &mut image), STATUS_OK);
                assert_eq!(get(image).unwrap().raw_format, FORMAT_WMF);
                assert_eq!(GetMetaFileBitsEx(hmf, 0, null_mut()), size);
                let mut clone = null_mut();
                assert_eq!(GdipCloneImage(image, &mut clone), STATUS_OK);
                let original = get(image).unwrap().enhanced().unwrap();
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
                assert!(Arc::ptr_eq(
                    &original,
                    &get(clone).unwrap().enhanced().unwrap()
                ));
                if delete == 0 {
                    assert_eq!(GetMetaFileBitsEx(hmf, 0, null_mut()), size);
                    assert_ne!(DeleteMetaFile(hmf), 0);
                }
                assert_eq!(GetMetaFileBitsEx(hmf, 0, null_mut()), 0);
                assert_eq!(header(hmf, null(), out), STATUS_GENERIC_ERROR);
                assert_eq!(get(clone).unwrap().header, parse(&bytes).unwrap());
                let mut rectangle = false;
                assert_eq!(
                    get(clone).unwrap().visit(|ty, _, _| {
                        rectangle |= ty == 43;
                        true
                    }),
                    STATUS_OK
                );
                assert!(rectangle);
                assert_eq!(GdipDisposeImage(clone), STATUS_OK);
            }
            let escaped = unknown_escape();
            let hmf = SetMetaFileBitsEx(size, escaped.as_ptr().add(22));
            assert_ne!(hmf, 0);
            let untouched = buf;
            assert_eq!(header(hmf, null(), out), STATUS_NOT_IMPLEMENTED);
            assert_eq!(buf, untouched);
            assert_eq!(create(hmf, 1, null(), &mut image), STATUS_NOT_IMPLEMENTED);
            assert!(image.is_null());
            assert_ne!(DeleteMetaFile(hmf), 0);
            let hmf = SetMetaFileBitsEx(size, bytes.as_ptr().add(22));
            assert_ne!(hmf, 0);
            data[15..17].fill(0); // Invalid Inch. Failed construction never owns hmf.
            assert_eq!(create(hmf, 1, placeable, &mut image), STATUS_GENERIC_ERROR);
            assert!(image.is_null());
            assert_ne!(DeleteMetaFile(hmf), 0);
            let hmf = SetMetaFileBitsEx(size, bytes.as_ptr().add(22));
            assert_ne!(hmf, 0);
            assert_eq!(create(hmf, 1, null(), &mut image), STATUS_OK);
            assert_eq!(get(image).unwrap().raw_format, FORMAT_WMF);
            GdiplusShutdown(token);
            assert_eq!(GetMetaFileBitsEx(hmf, 0, null_mut()), 0);
        }
    }

    #[test]
    fn rasterization_limit_applies_only_to_an_open_recording() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let hdc = crate::misc::gdi32::CreateCompatibleDC(0);
            assert_ne!(hdc, 0);
            let frame = GpRectF {
                x: 0.,
                y: 0.,
                width: 64.,
                height: 24.,
            };
            let mut h = null_mut();
            let status = recording::GdipRecordMetafile(hdc, 4, &frame, UNIT_PIXEL, null(), &mut h);
            assert_ne!(crate::misc::gdi32::DeleteDC(hdc), 0);
            assert_eq!(status, STATUS_OK);
            let active = get(h).unwrap();
            assert_eq!((active.header.version, active.header.size), (0xdbc01002, 0));
            assert_eq!(acquire(h).err(), Some(STATUS_INVALID_PARAMETER));
            let mut copy = null_mut();
            assert_eq!(GdipCloneImage(h, &mut copy), STATUS_INVALID_PARAMETER);
            assert!(copy.is_null());
            let mut limits = [0xacu8; 6];
            let dpi = limits.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                GdipGetMetafileDownLevelRasterizationLimit(h, dpi),
                STATUS_OK
            );
            assert_eq!(dpi.read_unaligned(), 96);
            for (request, status, expected) in [
                (255, STATUS_OK, 255),
                (9, STATUS_INVALID_PARAMETER, 255),
                (0, STATUS_OK, 96),
                (10, STATUS_OK, 10),
            ] {
                assert_eq!(
                    GdipSetMetafileDownLevelRasterizationLimit(h, request),
                    status
                );
                assert_eq!(
                    GdipGetMetafileDownLevelRasterizationLimit(h, dpi),
                    STATUS_OK
                );
                assert_eq!(dpi.read_unaligned(), expected);
                assert_eq!((limits[0], limits[5]), (0xac, 0xac));
            }
            let mut graphics = null_mut();
            assert_eq!(GdipGetImageGraphicsContext(h, &mut graphics), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            let ready = get(h).unwrap();
            assert!(ready.recorder.is_none());
            assert_eq!(ready.kind, 4);
            assert!(ready.header.size > 88);
            assert!(Arc::ptr_eq(&active.palette, &ready.palette));
            assert_eq!(
                GdipGetMetafileDownLevelRasterizationLimit(h, dpi),
                STATUS_WRONG_STATE
            );
            assert_eq!(dpi.read_unaligned(), 10);
            assert_eq!(
                GdipSetMetafileDownLevelRasterizationLimit(h, 144),
                STATUS_WRONG_STATE
            );
            assert_eq!(GdipDisposeImage(h), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn stream_and_file_readback_keep_unaligned_output_atomic() {
        unsafe {
            let from_file: unsafe extern "win64" fn(LPCWSTR, *mut c_void) -> GpStatus =
                GdipGetMetafileHeaderFromFile;
            let from_stream: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> GpStatus =
                GdipGetMetafileHeaderFromStream;
            let create_file: unsafe extern "win64" fn(LPCWSTR, *mut *mut c_void) -> GpStatus =
                GdipCreateMetafileFromFile;
            let create_stream: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> GpStatus =
                GdipCreateMetafileFromStream;
            let create_wmf: unsafe extern "win64" fn(
                LPCWSTR,
                *const c_void,
                *mut *mut c_void,
            ) -> GpStatus = GdipCreateMetafileFromWmfFile;
            let from_image: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> GpStatus =
                GdipGetMetafileHeaderFromMetafile;
            let get_limit: unsafe extern "win64" fn(*mut c_void, *mut u32) -> GpStatus =
                GdipGetMetafileDownLevelRasterizationLimit;
            let set_limit: unsafe extern "win64" fn(*mut c_void, u32) -> GpStatus =
                GdipSetMetafileDownLevelRasterizationLimit;
            for (ordinal, name, addr) in [
                (103, "GdipCreateMetafileFromFile", create_file as *const ()),
                (
                    104,
                    "GdipCreateMetafileFromStream",
                    create_stream as *const (),
                ),
                (
                    106,
                    "GdipCreateMetafileFromWmfFile",
                    create_wmf as *const (),
                ),
                (
                    301,
                    "GdipGetMetafileDownLevelRasterizationLimit",
                    get_limit as *const (),
                ),
                (
                    304,
                    "GdipGetMetafileHeaderFromMetafile",
                    from_image as *const (),
                ),
                (
                    526,
                    "GdipSetMetafileDownLevelRasterizationLimit",
                    set_limit as *const (),
                ),
                (303, "GdipGetMetafileHeaderFromFile", from_file as *const ()),
                (
                    305,
                    "GdipGetMetafileHeaderFromStream",
                    from_stream as *const (),
                ),
            ] {
                assert_eq!(crate::lookup("gdiplus.dll", name), Some(addr));
                assert_eq!(crate::lookup_ordinal("gdiplus.dll", ordinal), Some(addr));
            }
            let startup = [1usize, 0, 0];
            let mut token = 0;
            assert_eq!(
                GdiplusStartup(&mut token, startup.as_ptr().cast(), null_mut()),
                STATUS_OK
            );
            let mut output = [0xacu8; 142];
            let out = output.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(from_file(null(), out), STATUS_INVALID_PARAMETER);
            assert_eq!(from_stream(null_mut(), out), STATUS_INVALID_PARAMETER);
            let escaped = unknown_escape();
            let escaped = &escaped[22..];
            let unsupported =
                crate::misc::shlwapi::SHCreateMemStream(escaped.as_ptr(), escaped.len() as u32);
            assert!(!unsupported.is_null());
            let mut rejected = std::ptr::dangling_mut::<c_void>();
            assert_eq!(from_stream(unsupported, out), STATUS_NOT_IMPLEMENTED);
            assert_eq!(output, [0xac; 142]);
            assert_eq!(
                create_stream(unsupported, &mut rejected),
                STATUS_NOT_IMPLEMENTED
            );
            assert!(rejected.is_null());
            assert_eq!(crate::com::com_call_release(unsupported), 0);
            let bytes = enhanced(Some(1));
            for size in [bytes.len() - 1, bytes.len()] {
                let stream = crate::misc::shlwapi::SHCreateMemStream(bytes.as_ptr(), size as u32);
                assert!(!stream.is_null());
                let mut byte = 0u8;
                assert_eq!(
                    crate::misc::shcore::IStream_Read(stream, (&mut byte as *mut u8).cast(), 1),
                    0
                );
                assert_eq!(byte, 1);
                assert_eq!(from_stream(stream, null_mut()), STATUS_INVALID_PARAMETER);
                let status = from_stream(stream, out);
                let mut image = std::ptr::dangling_mut::<c_void>();
                assert_eq!(create_stream(stream, &mut image), status);
                assert_eq!(crate::com::com_call_release(stream), 0);
                if size < bytes.len() {
                    assert!(image.is_null());
                    assert_eq!(status, STATUS_GENERIC_ERROR);
                    assert_eq!(output, [0xac; 142]);
                } else {
                    assert_eq!(status, STATUS_OK);
                    assert_eq!(from_image(image, out), STATUS_OK);
                    let (mut kind, mut format, mut unit) = (0, 0, 0);
                    let mut bounds = GpRectF::default();
                    let mut raw = [0u8; 16];
                    assert_eq!(GdipGetImageType(image, &mut kind), STATUS_OK);
                    assert_eq!(GdipGetImagePixelFormat(image, &mut format), STATUS_OK);
                    assert_eq!(GdipGetImageBounds(image, &mut bounds, &mut unit), STATUS_OK);
                    assert_eq!(GdipGetImageRawFormat(image, &mut raw), STATUS_OK);
                    assert_eq!(
                        (kind, format, unit, raw),
                        (2, PIXEL_FORMAT_24BPP_RGB, UNIT_PIXEL, FORMAT_EMF)
                    );
                    assert_eq!(
                        bounds,
                        GpRectF {
                            x: -48.,
                            y: 30.,
                            width: 96.,
                            height: 240.
                        }
                    );
                    let mut clone = null_mut();
                    assert_eq!(GdipCloneImage(image, &mut clone), STATUS_OK);
                    assert_eq!(GdipDisposeImage(image), STATUS_OK);
                    assert_eq!(from_image(clone, out), STATUS_OK);
                    assert_eq!(GdipDisposeImage(clone), STATUS_OK);
                    assert_eq!(
                        out.cast::<Header>().read_unaligned(),
                        parse(&bytes).unwrap()
                    );
                    assert_eq!((output[0], output[141]), (0xac, 0xac));
                }
            }

            let tag = format!("gdip-meta-{}-{}", std::process::id(), token);
            let dir = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&dir).unwrap();
            let guest = format!("M:\\{tag}");
            crate::path::add_mount(&guest, &dir);
            let name = crate::strings::to_wide_z(&format!("{guest}\\header.wmf"));
            let file = dir.join("header.wmf");
            let data = legacy();
            std::fs::write(&file, &data).unwrap();
            let status = from_file(name.as_ptr(), out);
            let mut image = null_mut();
            assert_eq!(create_file(name.as_ptr(), &mut image), STATUS_OK);
            assert_eq!(get(image).unwrap().raw_format, FORMAT_WMF);
            assert_eq!(dispose(image), Some(STATUS_OK));

            // The separate packed placeable header can start on an odd byte.
            let mut placeable = [0u8; 23];
            placeable[1..].copy_from_slice(&data[..22]);
            std::fs::write(&file, &data[22..]).unwrap();
            assert_eq!(
                create_wmf(name.as_ptr(), placeable.as_ptr().add(1).cast(), &mut image),
                STATUS_OK
            );
            assert_eq!(get(image).unwrap().header, parse(&data).unwrap());
            assert_eq!(dispose(image), Some(STATUS_OK));

            std::fs::write(&file, &data[..8]).unwrap();
            assert_eq!(
                create_wmf(name.as_ptr(), placeable.as_ptr().add(1).cast(), &mut image),
                STATUS_GENERIC_ERROR
            );
            assert!(image.is_null());
            std::fs::write(&file, &bytes).unwrap();
            assert_eq!(create_wmf(name.as_ptr(), null(), &mut image), STATUS_OK);
            assert_eq!(get(image).unwrap().header, parse(&bytes).unwrap());
            assert_eq!(dispose(image), Some(STATUS_OK));
            std::fs::remove_file(file).unwrap();
            assert_eq!(
                create_wmf(name.as_ptr(), null(), &mut image),
                STATUS_GENERIC_ERROR
            );
            std::fs::remove_dir(dir).unwrap();
            GdiplusShutdown(token);
            assert_eq!(status, STATUS_OK);
            assert_eq!(out.cast::<Header>().read_unaligned(), parse(&data).unwrap());
            assert_eq!((output[0], output[141]), (0xac, 0xac));
        }
    }
}
