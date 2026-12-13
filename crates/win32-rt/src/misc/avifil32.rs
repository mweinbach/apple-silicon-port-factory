//! avifil32.dll: native Video for Windows RIFF `AVI ` and `WAVE` writer and reader
//! producing standard `RIFF`/`AVI ` (`hdrl`/`avih`/`strl`/`strh`/`strf`/`movi`/`idx1`)
//! files through `crate::path::to_host`.
//!
//! Stream and metadata contracts adapted from Wine 12.0-rc2,
//! dlls/avifil32/{api,avifile}.c, avifil32.idl and include/vfw.h.
//! Copyright 1999 Marcus Meissner, 2002-2003 Michael Günnewig.
//! LGPL-2.1-or-later. This implementation uses the existing native RIFF
//! reader and registered COM interfaces. Native IGetFrame reads RGB, packed
//! YUV and Microsoft RLE video, including inter-frame changes and palettes.

mod clipboard;
mod custom_file;
mod edit;
mod frame;
mod handler;
mod interfaces;
mod metadata;
mod palette;
mod persist;
mod reader;
mod rle;
mod save;
mod wave;

use crate::com::{guid, Guid};
use crate::types::*;
use crate::va::win64_varargs_thunk;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::{Read, Seek, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::{Arc, LazyLock, Mutex};

// Public data exports from include/vfw.h. These are directly addressable
// GUIDs, including when obtained via GetProcAddress.
static CLSID_AVI_SIMPLE_UNMARSHAL: Guid = guid("00020009-0000-0000-c000-000000000046");
static IID_AVI_FILE: Guid = guid("00020020-0000-0000-c000-000000000046");
static IID_AVI_STREAM: Guid = guid("00020021-0000-0000-c000-000000000046");
static IID_GET_FRAME: Guid = guid("00020023-0000-0000-c000-000000000046");
static IID_AVI_EDIT_STREAM: Guid = guid("00020024-0000-0000-c000-000000000046");

// The undecorated VfW entry points are the ANSI variants in avifil32.spec.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "CLSID_AVISimpleUnMarshal", ptr: crate::Ptr(&CLSID_AVI_SIMPLE_UNMARSHAL as *const Guid as *const ()) },
    crate::Export { name: "IID_IAVIFile", ptr: crate::Ptr(&IID_AVI_FILE as *const Guid as *const ()) },
    crate::Export { name: "IID_IAVIStream", ptr: crate::Ptr(&IID_AVI_STREAM as *const Guid as *const ()) },
    crate::Export { name: "IID_IGetFrame", ptr: crate::Ptr(&IID_GET_FRAME as *const Guid as *const ()) },
    crate::Export { name: "IID_IAVIEditStream", ptr: crate::Ptr(&IID_AVI_EDIT_STREAM as *const Guid as *const ()) },
    crate::Export { name: "EditStreamSetInfo", ptr: crate::Ptr(EditStreamSetInfoA as *const ()) },
    crate::Export { name: "EditStreamSetName", ptr: crate::Ptr(EditStreamSetNameA as *const ()) },
    crate::Export { name: "AVISave", ptr: crate::Ptr(AVISaveA as *const ()) },
    crate::Export { name: "AVISaveV", ptr: crate::Ptr(AVISaveVA as *const ()) },
    crate::Export { name: "AVIBuildFilter", ptr: crate::Ptr(AVIBuildFilterA as *const ()) },
    crate::Export { name: "AVIFileCreateStream", ptr: crate::Ptr(AVIFileCreateStreamA as *const ()) },
    crate::Export { name: "AVIFileInfo", ptr: crate::Ptr(AVIFileInfoA as *const ()) },
    crate::Export { name: "AVIFileOpen", ptr: crate::Ptr(AVIFileOpenA as *const ()) },
    crate::Export { name: "AVIStreamInfo", ptr: crate::Ptr(AVIStreamInfoA as *const ()) },
    crate::Export { name: "AVIStreamOpenFromFile", ptr: crate::Ptr(AVIStreamOpenFromFileA as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

const AVIERR_OK: i32 = 0;
const AVIERR_BADFORMAT: i32 = 0x8004_4066u32 as i32;
const AVIERR_MEMORY: i32 = 0x8004_4067u32 as i32;
const AVIERR_UNSUPPORTED: i32 = 0x8004_4065u32 as i32;
const AVIERR_BADSIZE: i32 = 0x8004_406Bu32 as i32;
const AVIERR_FILEOPEN: i32 = 0x8004_406Fu32 as i32;
const AVIERR_FILEREAD: i32 = 0x8004_406Du32 as i32;
const AVIERR_FILEWRITE: i32 = 0x8004_406Eu32 as i32;
const AVIERR_NOCOMPRESSOR: i32 = 0x8004_4071u32 as i32;
const AVIERR_READONLY: i32 = 0x8004_4072u32 as i32;
const AVIERR_NODATA: i32 = 0x8004_4073u32 as i32;
const AVIERR_BUFFERTOOSMALL: i32 = 0x8004_4074u32 as i32;
const AVIERR_BADHANDLE: i32 = 0x8004_406Cu32 as i32;
const AVIERR_BADFLAGS: i32 = 0x8004_4069u32 as i32;
const AVIERR_BADPARAM: i32 = 0x8004_406Au32 as i32;

const OF_WRITE: u32 = 0x0001;
const OF_READWRITE: u32 = 0x0002;
const OF_PARSE: u32 = 0x0100;
const OF_CREATE: u32 = 0x1000;

const AVIF_HASINDEX: u32 = 0x0000_0010;
const AVIF_MUSTUSEINDEX: u32 = 0x0000_0020;
const AVISTREAMINFO_FORMATCHANGES: u32 = 0x0001_0000;
const AVIF_ISINTERLEAVED: u32 = 0x0000_0100;
const AVIIF_KEYFRAME: u32 = 0x0000_0010;
const AVIIF_COMPUSE: u32 = 0x0fff_0000;
const AVICOMPRESSF_VALID: u32 = 0x0000_0008;

const FCC_VIDS: u32 = u32::from_le_bytes(*b"vids");
const FCC_AUDS: u32 = u32::from_le_bytes(*b"auds");
const FCC_DIB: u32 = u32::from_le_bytes(*b"DIB ");
const FCC_RGB: u32 = u32::from_le_bytes(*b"RGB ");
const FCC_RAW: u32 = u32::from_le_bytes(*b"RAW ");

thread_local! {
    // Each call to AVIFileInit has a matching exit on the same apartment.
    // Keep a failed attempt in the stack as well, so an MTA caller cannot
    // accidentally release a later, unrelated STA initialization.
    static AVI_INIT_REFS: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Clone, Debug)]
struct AviStreamData {
    fcc_type: u32,
    fcc_handler: u32,
    dw_flags: u32,
    w_priority: u16,
    w_language: u16,
    dw_scale: u32,
    dw_rate: u32,
    dw_start: u32,
    dw_length: u32,
    dw_initial_frames: u32,
    dw_suggested_buffer_size: u32,
    dw_quality: u32,
    dw_sample_size: u32,
    rc_frame: [i32; 4],
    dw_edit_count: u32,
    name: Vec<u8>, // strn payload, including any terminators
    // (file chunk index, byte offset in this stream). RIFF padding and other
    // interleaved streams are never included in the logical byte offset.
    index: Vec<(usize, u64)>,
    byte_length: u64,
    changes: Vec<palette::Change>,
    format: Vec<u8>,
    extra: Vec<metadata::Extra>,
    streaming: Option<metadata::Streaming>,
    width: u32,
    height: u32,
}

impl Default for AviStreamData {
    fn default() -> Self {
        Self {
            fcc_type: FCC_VIDS,
            fcc_handler: FCC_DIB,
            dw_flags: 0,
            w_priority: 0,
            w_language: 0,
            dw_scale: 1,
            dw_rate: 30,
            dw_start: 0,
            dw_length: 0,
            dw_initial_frames: 0,
            dw_suggested_buffer_size: 0,
            dw_quality: 0,
            dw_sample_size: 0,
            rc_frame: [0; 4],
            dw_edit_count: 0,
            name: Vec::new(),
            index: Vec::new(),
            byte_length: 0,
            changes: Vec::new(),
            format: Vec::new(),
            extra: Vec::new(),
            streaming: None,
            width: 0,
            height: 0,
        }
    }
}

#[derive(Debug)]
struct AviChunk<T = Arc<Vec<u8>>> {
    stream_idx: usize,
    // Existing files may use different two-character types per sample.
    suffix: Option<[u8; 2]>,
    payload_offset: Option<u64>,
    flags: u32,
    data: T,
}

struct AviFileState {
    storage: edit::Storage,
    backing: Option<OpenedFile>,
    writable: bool,
    dirty: bool,
    flags: u32,
    streams: Vec<AviStreamData>,
    chunks: Vec<AviChunk>,
    layout: metadata::Layout,
}

impl AviFileState {
    fn can_write(&self) -> bool {
        self.writable && !self.backing.as_ref().is_some_and(|f| f.saving)
    }

    fn encoded(&self) -> Result<Vec<u8>, HRESULT> {
        if self.layout.unsupported_edits {
            log::warn!("avifil32: refusing a lossy rewrite of extended media layout");
            return Err(AVIERR_UNSUPPORTED);
        }
        if self.wave() {
            if self.streams.is_empty() {
                Ok(Vec::new())
            } else {
                wave::serialize(&self.streams, &self.chunks, &self.layout.top)
            }
        } else {
            serialize_riff_avi(&self.streams, &self.chunks, &self.layout, self.flags)
        }
    }

    fn flush_to_disk(&mut self) -> Result<(), i32> {
        if !self.writable || !self.dirty {
            return Ok(());
        }
        if !self.can_write() {
            return Err(AVIERR_READONLY);
        }
        // Keep writing to the object that passed the guard at open, even if
        // its path is later exchanged for a symlink or another file.
        let bytes = self.encoded()?;
        let opened = self.backing.as_mut().ok_or(AVIERR_FILEWRITE)?;
        write_file(&mut opened.file, &bytes)?;
        metadata::refresh_offsets(&bytes, &mut self.chunks);
        self.dirty = false;
        Ok(())
    }
}

impl Drop for AviFileState {
    fn drop(&mut self) {
        if let Err(hr) = self.flush_to_disk() {
            log::warn!("avifil32: final write failed with HRESULT {hr:#x}");
        }
    }
}

enum FileTarget {
    Native(Arc<Mutex<AviFileState>>),
    Handler(Arc<crate::com::ComPtr>),
}

struct AviFileEntry {
    _interface: Box<[usize; 2]>,
    refs: u32,
    target: FileTarget,
}

enum StreamTarget {
    Native {
        file: Arc<Mutex<AviFileState>>,
        stream_idx: usize,
        adapter: Option<(edit::Retained, save::Encoding)>,
    },
    Handler(Arc<crate::com::ComPtr>),
}

struct AviStreamEntry {
    _interfaces: Box<[usize; 3]>,
    refs: u32,
    target: StreamTarget,
}

static AVI_FILES: LazyLock<Mutex<HashMap<usize, AviFileEntry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static AVI_STREAMS: LazyLock<Mutex<HashMap<usize, AviStreamEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn push_chunk(dst: &mut Vec<u8>, fourcc: [u8; 4], payload: &[u8]) {
    dst.extend_from_slice(&fourcc);
    dst.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    dst.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        dst.push(0);
    }
}

fn push_list(dst: &mut Vec<u8>, list_type: [u8; 4], body: &[u8]) {
    dst.extend_from_slice(b"LIST");
    dst.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
    dst.extend_from_slice(&list_type);
    dst.extend_from_slice(body);
    if body.len() % 2 == 1 {
        dst.push(0);
    }
}

fn stream_chunk_fourcc(stream_idx: usize, stream: &AviStreamData) -> [u8; 4] {
    let d0 = b'0' + ((stream_idx / 10) % 10) as u8;
    let d1 = b'0' + (stream_idx % 10) as u8;
    let suffix = if stream.fcc_type == FCC_AUDS {
        *b"wb"
    } else if stream.fcc_type == FCC_VIDS {
        if stream.fcc_handler == 0
            || stream.fcc_handler == FCC_DIB
            || stream.fcc_handler == FCC_RGB
            || stream.fcc_handler == FCC_RAW
        {
            *b"db"
        } else {
            *b"dc"
        }
    } else {
        *b"tx"
    };
    [d0, d1, suffix[0], suffix[1]]
}

// The AVI main header has a DWORD microsecond period. Keep the exact
// rational clock in strh, but reject values that would wrap on disk.
fn frame_period(stream: &AviStreamData) -> Result<u32, HRESULT> {
    if stream.dw_rate == 0 || stream.dw_scale == 0 {
        return Err(AVIERR_BADFORMAT);
    }
    let period = u64::from(stream.dw_scale) * 1_000_000 / u64::from(stream.dw_rate);
    u32::try_from(period.max(1)).map_err(|_| AVIERR_BADSIZE)
}

/// Serialize streams and sample chunks into a valid RIFF `AVI ` container
/// containing `LIST hdrl` (`avih` + `LIST strl` (`strh` + `strf`)), `LIST movi`,
/// and `idx1`.
fn serialize_riff_avi(
    streams: &[AviStreamData],
    chunks: &[AviChunk],
    layout: &metadata::Layout,
    flags: u32,
) -> Result<Vec<u8>, i32> {
    // Classic RIFF has 32-bit length fields. Bound the complete output
    // (including list headers, index entries and padding) before allocation.
    let footprint = |n: usize| 8 + n + (n & 1);
    let mut size = 12 + 12 + footprint(56) + 12 + 8; // RIFF, hdrl, avih, movi, idx1
    for stream in streams {
        size += 12 + footprint(56) + footprint(stream.format.len());
        if !stream.name.is_empty() {
            size += footprint(stream.name.len());
        }
        for extra in &stream.extra {
            size += footprint(extra.payload.len());
        }
    }
    for extra in layout.header.iter().chain(&layout.top) {
        size += footprint(extra.payload.len());
    }
    for chunk in chunks {
        size += footprint(chunk.data.len()) + 16;
    }
    let records = layout.ranges(chunks.len()).count();
    size += records * (12 + 16);
    if size > u32::MAX as usize {
        return Err(AVIERR_BADSIZE);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(size).map_err(|_| AVIERR_MEMORY)?;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((size - 8) as u32).to_le_bytes());
    out.extend_from_slice(b"AVI ");
    let primary_video = streams.iter().find(|s| s.fcc_type == FCC_VIDS).or_else(|| streams.first());

    let microsec_per_frame = primary_video.map(frame_period).transpose()?.unwrap_or(0);
    let total_frames = primary_video.map(|s| s.dw_length).unwrap_or(0);
    let max_chunk_size = chunks
        .iter()
        .map(|c| c.data.len() as u32)
        .chain(layout.ranges(chunks.len()).map(|r| metadata::record_size(&chunks[r])))
        .max()
        .or_else(|| streams.iter().map(|s| s.dw_suggested_buffer_size).max())
        .unwrap_or(0);

    let (width, height) = metadata::dimensions(streams);
    let max_bytes_per_sec = metadata::bytes_per_second(streams);
    let initial_frames = streams
        .iter()
        .map(|s| s.dw_initial_frames)
        .max()
        .unwrap_or(0)
        .max(layout.main.initial_frames);

    // MainAVIHeader (`avih`, 56 bytes)
    let mut avih = Vec::with_capacity(56);
    avih.extend_from_slice(&microsec_per_frame.to_le_bytes());
    avih.extend_from_slice(&max_bytes_per_sec.to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes()); // dwPaddingGranularity
    avih.extend_from_slice(&(flags | AVIF_HASINDEX).to_le_bytes());
    avih.extend_from_slice(&total_frames.to_le_bytes());
    avih.extend_from_slice(&initial_frames.to_le_bytes());
    avih.extend_from_slice(&(streams.len() as u32).to_le_bytes());
    avih.extend_from_slice(&max_chunk_size.to_le_bytes());
    avih.extend_from_slice(&width.to_le_bytes());
    avih.extend_from_slice(&height.to_le_bytes());
    avih.extend_from_slice(&layout.main.reserved);
    debug_assert_eq!(avih.len(), 56);

    // `hdrl` body
    let mut hdrl_body = Vec::new();
    push_chunk(&mut hdrl_body, *b"avih", &avih);

    for s in streams {
        let mut strl_body = Vec::new();
        // AVIStreamHeader (`strh`, 56 bytes)
        let mut strh = Vec::with_capacity(56);
        strh.extend_from_slice(&s.fcc_type.to_le_bytes());
        strh.extend_from_slice(&s.fcc_handler.to_le_bytes());
        strh.extend_from_slice(&s.dw_flags.to_le_bytes());
        strh.extend_from_slice(&s.w_priority.to_le_bytes());
        strh.extend_from_slice(&s.w_language.to_le_bytes());
        strh.extend_from_slice(&s.dw_initial_frames.to_le_bytes());
        strh.extend_from_slice(&s.dw_scale.to_le_bytes());
        strh.extend_from_slice(&s.dw_rate.to_le_bytes());
        strh.extend_from_slice(&s.dw_start.to_le_bytes());
        strh.extend_from_slice(&s.dw_length.to_le_bytes());
        strh.extend_from_slice(&s.dw_suggested_buffer_size.to_le_bytes());
        strh.extend_from_slice(&s.dw_quality.to_le_bytes());
        strh.extend_from_slice(&s.dw_sample_size.to_le_bytes());
        for coord in s.rc_frame {
            let coord = i16::try_from(coord).map_err(|_| AVIERR_BADSIZE)?;
            strh.extend_from_slice(&coord.to_le_bytes());
        }
        debug_assert_eq!(strh.len(), 56);
        push_chunk(&mut strl_body, *b"strh", &strh);
        push_chunk(&mut strl_body, *b"strf", &s.format);
        for extra in &s.extra {
            extra.emit(&mut strl_body);
        }
        if !s.name.is_empty() {
            push_chunk(&mut strl_body, *b"strn", &s.name);
        }
        push_list(&mut hdrl_body, *b"strl", &strl_body);
    }

    for extra in &layout.header {
        extra.emit(&mut hdrl_body);
    }
    push_list(&mut out, *b"hdrl", &hdrl_body);

    // Index offsets are relative to the movi FourCC. LIST rec wrappers
    // have their own index entry and shift all nested sample offsets.
    out.extend_from_slice(b"LIST");
    out.extend_from_slice(&[0; 4]);
    let movie = out.len();
    out.extend_from_slice(b"movi");
    let mut index = Vec::new();
    index.try_reserve_exact((chunks.len() + records) * 16).map_err(|_| AVIERR_MEMORY)?;
    let mut entry = |id: [u8; 4], flags: u32, offset: usize, len: u32| {
        index.extend_from_slice(&id);
        index.extend_from_slice(&flags.to_le_bytes());
        index.extend_from_slice(&(offset as u32).to_le_bytes());
        index.extend_from_slice(&len.to_le_bytes());
    };
    let mut ranges = layout.ranges(chunks.len()).peekable();
    for (slot, chunk) in chunks.iter().enumerate() {
        if let Some(range) = ranges.next_if(|range| range.start == slot) {
            let payload = metadata::record_size(&chunks[range]) - 8;
            entry(*b"rec ", 1, out.len() - movie, payload); // AVIIF_LIST
            out.extend_from_slice(b"LIST");
            out.extend_from_slice(&payload.to_le_bytes());
            out.extend_from_slice(b"rec ");
        }
        let stream = streams.get(chunk.stream_idx).ok_or(AVIERR_BADFORMAT)?;
        let mut id = stream_chunk_fourcc(chunk.stream_idx, stream);
        if let Some(suffix) = chunk.suffix {
            id[2..].copy_from_slice(&suffix);
        }
        entry(id, chunk.flags, out.len() - movie, chunk.data.len() as u32);
        push_chunk(&mut out, id, &chunk.data);
    }
    let movie_size = (out.len() - movie) as u32;
    out[movie - 4..movie].copy_from_slice(&movie_size.to_le_bytes());
    push_chunk(&mut out, *b"idx1", &index);
    for extra in &layout.top {
        extra.emit(&mut out);
    }
    debug_assert_eq!(out.len(), size);
    Ok(out)
}

#[derive(Debug)]
struct ParsedAvi<T = Arc<Vec<u8>>> {
    flags: u32,
    streams: Vec<AviStreamData>,
    chunks: Vec<AviChunk<T>>,
    layout: metadata::Layout,
    width: u32,
    height: u32,
    total_frames: u32,
    microsec_per_frame: u32,
    idx1_count: usize,
}

fn read_le_u32(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off + 4)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn read_le_u16(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off + 2)?;
    Some(u16::from_le_bytes(slice.try_into().ok()?))
}

fn read_le_i16(data: &[u8], off: usize) -> Option<i16> {
    let slice = data.get(off..off + 2)?;
    Some(i16::from_le_bytes(slice.try_into().ok()?))
}

fn read_le_i32(data: &[u8], off: usize) -> Option<i32> {
    let slice = data.get(off..off + 4)?;
    Some(i32::from_le_bytes(slice.try_into().ok()?))
}

fn parse_strl_list(body: &[u8], unsupported_edits: &mut bool) -> Option<AviStreamData> {
    let mut stream = AviStreamData::default();
    let (mut got_strh, mut got_strf, mut got_strn) = (false, false, false);
    for child in metadata::children(body) {
        let metadata::Child { id, payload, .. } = child.ok()?;
        if id == b"strh" {
            if got_strh || payload.len() < 56 {
                return None;
            }
            stream.fcc_type = read_le_u32(payload, 0)?;
            stream.fcc_handler = read_le_u32(payload, 4)?;
            stream.dw_flags = read_le_u32(payload, 8)?;
            stream.w_priority = read_le_u16(payload, 12)?;
            stream.w_language = read_le_u16(payload, 14)?;
            stream.dw_initial_frames = read_le_u32(payload, 16)?;
            stream.dw_scale = read_le_u32(payload, 20)?;
            stream.dw_rate = read_le_u32(payload, 24)?;
            stream.dw_start = read_le_u32(payload, 28)?;
            stream.dw_length = read_le_u32(payload, 32)?;
            stream.dw_suggested_buffer_size = read_le_u32(payload, 36)?;
            stream.dw_quality = read_le_u32(payload, 40)?;
            stream.dw_sample_size = read_le_u32(payload, 44)?;
            stream.rc_frame = [
                i32::from(read_le_i16(payload, 48)?),
                i32::from(read_le_i16(payload, 50)?),
                i32::from(read_le_i16(payload, 52)?),
                i32::from(read_le_i16(payload, 54)?),
            ];
            *unsupported_edits |= payload.len() != 56 || frame_period(&stream).is_err();
            got_strh = true;
        } else if id == b"strn" {
            if got_strn {
                return None;
            }
            got_strn = true;
            stream.name = payload.to_vec();
        } else if id == b"strf" {
            if got_strf {
                return None;
            }
            got_strf = true;
            stream.format = payload.to_vec();
        } else {
            *unsupported_edits |= metadata::has_offsets(id, payload);
            metadata::Extra::collect(&mut stream.extra, id, payload);
        }
    }
    if stream.fcc_type == FCC_VIDS && stream.format.len() >= 12 {
        stream.width = read_le_i32(&stream.format, 4)?.unsigned_abs();
        stream.height = read_le_i32(&stream.format, 8)?.unsigned_abs();
    }
    got_strh.then_some(stream)
}

// Only one level of rec records is defined. Unknown movie data may include
// palette changes or OpenDML indexes. Expose the ordinary samples for reads,
// but report that we cannot faithfully reconstruct this movie on a rewrite.
fn parse_movi<'a>(
    body: &'a [u8],
    base: usize,
    chunks: &mut Vec<AviChunk<&'a [u8]>>,
    mut records: Option<&mut Vec<std::ops::Range<usize>>>,
) -> Result<bool, i32> {
    let mut unsupported_edits = false;
    for child in metadata::children(body) {
        let metadata::Child { id, start, payload } = child?;
        if id == b"LIST" && payload.starts_with(b"rec ") {
            let records = records.as_deref_mut().ok_or(AVIERR_BADFORMAT)?;
            let first = chunks.len();
            unsupported_edits |= parse_movi(&payload[4..], base + start + 4, chunks, None)?;
            if first < chunks.len() {
                records.push(first..chunks.len());
            }
        } else if id[0].is_ascii_digit() && id[1].is_ascii_digit()
            && (&id[2..] != b"pc" || palette::span(payload).is_some())
        {
            let stream_idx = usize::from(id[0] - b'0') * 10 + usize::from(id[1] - b'0');
            chunks.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
            chunks.push(AviChunk {
                stream_idx,
                suffix: Some([id[2], id[3]]),
                payload_offset: Some((base + start) as u64),
                flags: match &id[2..] {
                    b"db" | b"wb" => AVIIF_KEYFRAME,
                    b"pc" => palette::NO_TIME,
                    _ => 0,
                },
                data: payload,
            });
        } else if !matches!(id, b"JUNK" | b"padd") {
            unsupported_edits = true;
        }
    }
    Ok(unsupported_edits)
}

// First borrow the physical samples from the input while validating the
// layout. Only file handles and editable streams need their own sample copy.
fn scan_riff_avi(bytes: &[u8]) -> Result<ParsedAvi<&[u8]>, i32> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"AVI " {
        return Err(AVIERR_BADFORMAT);
    }
    let riff_size = read_le_u32(bytes, 4).ok_or(AVIERR_BADFORMAT)? as usize;
    let end = 8usize.checked_add(riff_size).ok_or(AVIERR_BADFORMAT)?;
    let body = bytes.get(12..end).ok_or(AVIERR_BADFORMAT)?;

    let mut flags = 0u32;
    let mut streams = Vec::new();
    let mut chunks = Vec::new();
    let mut width = 0u32;
    let mut height = 0u32;
    let mut total_frames = 0u32;
    let mut microsec_per_frame = 0u32;
    let mut idx1_count = 0usize;
    let mut movi_base = None;
    let mut index = None;
    let mut got_avih = false;
    let mut layout = metadata::Layout {
        unsupported_edits: bytes.len() != end, // e.g. trailing RIFF AVIX segments
        ..Default::default()
    };

    for child in metadata::children(body) {
        let metadata::Child { id, start, payload } = child?;
        if id == b"LIST" && payload.starts_with(b"hdrl") {
            if got_avih {
                return Err(AVIERR_BADFORMAT);
            }
            for header in metadata::children(&payload[4..]) {
                let metadata::Child { id, payload, .. } = header?;
                if id == b"avih" {
                    if got_avih || payload.len() < 56 {
                        return Err(AVIERR_BADFORMAT);
                    }
                    microsec_per_frame = read_le_u32(payload, 0).unwrap();
                    layout.main.max_bytes_per_sec = read_le_u32(payload, 4).unwrap();
                    layout.main.initial_frames = read_le_u32(payload, 20).unwrap();
                    layout.main.suggested_buffer = read_le_u32(payload, 28).unwrap();
                    layout.main.reserved.copy_from_slice(&payload[40..56]);
                    flags = read_le_u32(payload, 12).unwrap();
                    total_frames = read_le_u32(payload, 16).unwrap();
                    width = read_le_u32(payload, 32).unwrap();
                    height = read_le_u32(payload, 36).unwrap();
                    layout.unsupported_edits |= payload.len() != 56
                        || flags & AVIF_MUSTUSEINDEX != 0;
                    got_avih = true;
                } else if id == b"LIST" && payload.starts_with(b"strl") {
                    let stream = parse_strl_list(&payload[4..], &mut layout.unsupported_edits)
                        .ok_or(AVIERR_BADFORMAT)?;
                    streams.push(stream);
                } else {
                    layout.unsupported_edits |= metadata::has_offsets(id, payload);
                    metadata::Extra::collect(&mut layout.header, id, payload);
                }
            }
            if !got_avih {
                return Err(AVIERR_BADFORMAT);
            }
        } else if id == b"LIST" && payload.starts_with(b"movi") {
            if movi_base.replace(12 + start).is_some() {
                return Err(AVIERR_BADFORMAT);
            }
            layout.unsupported_edits |= parse_movi(
                &payload[4..], 12 + start + 4, &mut chunks, Some(&mut layout.records),
            )?;
        } else if id == b"idx1" {
            if index.replace(payload).is_some() || payload.len() % 16 != 0 {
                return Err(AVIERR_BADFORMAT);
            }
        } else {
            layout.unsupported_edits |= metadata::has_offsets(id, payload);
            metadata::Extra::collect(&mut layout.top, id, payload);
        }
    }
    if !got_avih {
        return Err(AVIERR_BADFORMAT);
    }
    // idx1 can also point at a LIST rec record or a palette change. Match
    // physical chunk positions, IDs and lengths instead of assigning flags
    // by ordinal. Some writers use absolute offsets instead of movi-relative.
    if let (Some(base), Some(index)) = (movi_base, index) {
        for entry in index.chunks_exact(16) {
            let offset = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let size = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            for header in [base + offset, offset] {
                let payload = Some((header + 8) as u64);
                let Ok(i) = chunks.binary_search_by_key(&payload, |c| c.payload_offset) else {
                    continue;
                };
                if bytes.get(header..header + 4) == Some(&entry[..4]) && chunks[i].data.len() == size {
                    chunks[i].flags = u32::from_le_bytes(entry[4..8].try_into().unwrap());
                    // Split frames and untimed samples require an index-aware editor.
                    if !chunks[i].palette() {
                        layout.unsupported_edits |= chunks[i].flags & !(AVIIF_KEYFRAME | AVIIF_COMPUSE) != 0;
                    }
                    idx1_count += 1;
                    break;
                }
            }
        }
    }
    if idx1_count == 0 {
        flags &= !AVIF_HASINDEX;
    } else {
        flags |= AVIF_HASINDEX;
    }
    for (i, chunk) in chunks.iter().enumerate() {
        let stream = streams.get_mut(chunk.stream_idx).ok_or(AVIERR_BADFORMAT)?;
        if chunk.palette() {
            match palette::index(stream, i, chunk.data) {
                Ok(()) => {}
                Err(AVIERR_UNSUPPORTED) => {
                    stream.dw_flags |= AVISTREAMINFO_FORMATCHANGES;
                    layout.unsupported_edits = true;
                }
                Err(hr) => return Err(hr),
            }
            continue;
        }
        stream.index.try_reserve(1).map_err(|_| AVIERR_MEMORY)?;
        stream.index.push((i, stream.byte_length));
        stream.byte_length += chunk.data.len() as u64;
        stream.dw_suggested_buffer_size = stream.dw_suggested_buffer_size.max(chunk.data.len() as u32);
    }
    for stream in &mut streams {
        layout.unsupported_edits |= stream.dw_flags & AVISTREAMINFO_FORMATCHANGES != 0
            && stream.changes.is_empty();
        if stream.fcc_type == FCC_VIDS && stream.rc_frame == [0; 4] {
            let w = if stream.width == 0 { width } else { stream.width };
            let h = if stream.height == 0 { height } else { stream.height };
            stream.rc_frame = [0, 0, w.min(i16::MAX as u32) as i32, h.min(i16::MAX as u32) as i32];
        }
    }
    layout.next_record = chunks.len();
    Ok(ParsedAvi {
        layout,
        flags,
        streams,
        chunks,
        width,
        height,
        total_frames,
        microsec_per_frame,
        idx1_count,
    })
}

fn parse_riff_avi(bytes: &[u8]) -> Result<ParsedAvi, HRESULT> {
    let parsed = scan_riff_avi(bytes)?;
    let mut chunks = Vec::new();
    chunks
        .try_reserve_exact(parsed.chunks.len())
        .map_err(|_| AVIERR_MEMORY)?;
    for chunk in parsed.chunks {
        let mut data = Vec::new();
        data.try_reserve_exact(chunk.data.len())
            .map_err(|_| AVIERR_MEMORY)?;
        data.extend_from_slice(chunk.data);
        chunks.push(AviChunk {
            stream_idx: chunk.stream_idx,
            suffix: chunk.suffix,
            payload_offset: chunk.payload_offset,
            flags: chunk.flags,
            data: Arc::new(data),
        });
    }
    Ok(ParsedAvi {
        flags: parsed.flags,
        streams: parsed.streams,
        chunks,
        layout: parsed.layout,
        width: parsed.width,
        height: parsed.height,
        total_frames: parsed.total_frames,
        microsec_per_frame: parsed.microsec_per_frame,
        idx1_count: parsed.idx1_count,
    })
}

/// A physical RIFF sample payload. Audio payloads can contain many complete
/// sample blocks. Offsets exclude the chunk header and lengths exclude padding.
#[derive(Debug)]
pub(crate) struct AviFrame {
    pub(crate) offset: usize,
    pub(crate) length: usize,
    pub(crate) key: bool,
}

/// Owned format metadata and sample coordinates, without any caller buffers.
#[derive(Debug)]
pub(crate) struct AviTrack {
    pub(crate) fcc_type: u32,
    pub(crate) fcc_handler: u32,
    pub(crate) rate: u32,
    pub(crate) scale: u32,
    pub(crate) start: u32,
    pub(crate) length: u32,
    pub(crate) sample_size: u32,
    pub(crate) format: Vec<u8>,
    pub(crate) frames: Vec<AviFrame>,
}

/// Inspect a single classic AVI for media readers. No sample bytes are
/// copied or retained and no file handles or guest objects are created.
pub(crate) fn inspect_avi(bytes: &[u8]) -> Result<Vec<AviTrack>, HRESULT> {
    let parsed = scan_riff_avi(bytes)?;
    if parsed.layout.unsupported_edits {
        log::warn!("avifil32: extended, fragmented or non-linear AVI requires a different reader");
        return Err(AVIERR_UNSUPPORTED);
    }
    let mut tracks = Vec::new();
    tracks
        .try_reserve_exact(parsed.streams.len())
        .map_err(|_| AVIERR_MEMORY)?;
    for s in parsed.streams {
        if !s.changes.is_empty() || s.dw_flags & AVISTREAMINFO_FORMATCHANGES != 0 {
            log::warn!("avifil32: fixed-format track inspection cannot represent palette changes");
            return Err(AVIERR_UNSUPPORTED);
        }
        if s.dw_rate == 0 || s.dw_scale == 0 {
            return Err(AVIERR_BADFORMAT);
        }
        match s.fcc_type {
            FCC_AUDS => {
                let (rate, block) = wave::clock(&s.format)?;
                if block != s.dw_sample_size
                    || u64::from(rate) * u64::from(s.dw_scale)
                        != u64::from(block) * u64::from(s.dw_rate)
                    || s.byte_length != u64::from(s.dw_length) * u64::from(block)
                {
                    return Err(AVIERR_BADFORMAT);
                }
            }
            FCC_VIDS => {
                frame::dimensions(&s.format)?;
                if s.dw_length as usize != s.index.len() {
                    return Err(AVIERR_BADFORMAT);
                }
            }
            other => {
                log::warn!("avifil32: track inspection does not handle stream type {other:#x}");
                return Err(AVIERR_UNSUPPORTED);
            }
        }
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(s.index.len())
            .map_err(|_| AVIERR_MEMORY)?;
        for (slot, _) in s.index {
            let c = parsed.chunks.get(slot).ok_or(AVIERR_BADFORMAT)?;
            let length = c.data.len();
            let suffix = c.suffix.ok_or(AVIERR_BADFORMAT)?;
            let valid = if s.fcc_type == FCC_AUDS {
                &suffix == b"wb" && length % s.dw_sample_size as usize == 0
            } else {
                matches!(&suffix, b"db" | b"dc")
                    && (s.dw_sample_size == 0 || length == s.dw_sample_size as usize)
            };
            if !valid {
                return Err(AVIERR_BADFORMAT);
            }
            frames.push(AviFrame {
                offset: c.payload_offset.ok_or(AVIERR_BADFORMAT)? as usize,
                length,
                key: c.flags & AVIIF_KEYFRAME != 0,
            });
        }
        tracks.push(AviTrack {
            fcc_type: s.fcc_type,
            fcc_handler: s.fcc_handler,
            rate: s.dw_rate,
            scale: s.dw_scale,
            start: s.dw_start,
            length: s.dw_length,
            sample_size: s.dw_sample_size,
            format: s.format,
            frames,
        });
    }
    Ok(tracks)
}

// Sharing belongs to the descriptor, not a pathname or the caller's first
// IAVIFile. A surviving stream keeps this lease through the final flush.
struct OpenedFile {
    file: std::fs::File,
    _share: Arc<crate::kernel32::file::FileShareLease>,
    deferred: Option<reader::Stamp>,
    name: String,
    saving: bool,
}

fn guarded_open(win_path: &str, mode: u32) -> Result<OpenedFile, i32> {
    // OF_* conversion adapted from Wine 12.0-rc2 dlls/winmm/mmio.c.
    // Copyright 1998 Andrew Taylor, 1998 Ove Kåven, 2000,2002 Eric Pouech.
    // LGPL-2.1-or-later.
    if mode & !(OF_CREATE | OF_PARSE | 0x70 | 3) != 0 || mode & 3 == 3 {
        return Err(AVIERR_BADFLAGS);
    }
    let access = match mode & 3 {
        _ if mode & OF_CREATE != 0 => 0xc000_0000, // GENERIC_READ | GENERIC_WRITE
        0 => 0x8000_0000,
        OF_WRITE => 0x4000_0000,
        _ => 0xc000_0000,
    };
    let share = match mode & 0x70 {
        0x10 => 0, // OF_SHARE_EXCLUSIVE
        0x20 => 1, // OF_SHARE_DENY_WRITE
        0x30 => 2, // OF_SHARE_DENY_READ
        0 | 0x40 => 3, // OF_SHARE_COMPAT or OF_SHARE_DENY_NONE
        _ => return Err(AVIERR_BADFLAGS),
    };
    if win_path.is_empty() {
        return Err(AVIERR_FILEOPEN);
    }
    let host_path = crate::path::to_host(win_path).ok_or(AVIERR_FILEOPEN)?;
    let writable = (mode & (OF_CREATE | OF_WRITE | OF_READWRITE)) != 0;
    if writable && crate::path::is_protected_host_open_for_write(&host_path) {
        return Err(AVIERR_FILEOPEN);
    }
    let create = (mode & OF_CREATE) != 0;

    // Wine's AVIFile opens through mmioOpen. OF_CREATE applies to the
    // file only and must not create missing parent directories.
    // No implicit create or truncate for an existing-file lookup. Defer
    // OF_CREATE truncation until the opened descriptor passes the native guard.
    // A dangling symlink is an existing directory entry. Never open that
    // entry with O_CREAT, which could create an unchecked destination.
    let new_leaf = create && host_path.symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let file = std::fs::OpenOptions::new()
        .read(!create)
        .write(writable)
        .create_new(new_leaf)
        .open(&host_path)
        .map_err(|_| AVIERR_FILEOPEN)?;
    if !file.metadata().is_ok_and(|m| m.is_file())
        || (writable && crate::path::is_protected_fd(file.as_raw_fd()))
    {
        return Err(AVIERR_FILEOPEN);
    }
    let lease = crate::kernel32::file::reserve_file_share(file.as_fd(), access, share)
        .map_err(|_| AVIERR_FILEOPEN)?;
    Ok(OpenedFile {
        file,
        _share: lease,
        deferred: None,
        name: win_path.to_owned(),
        saving: false,
    })
}

fn write_file(file: &mut std::fs::File, bytes: &[u8]) -> Result<(), i32> {
    if crate::path::is_protected_fd(file.as_raw_fd()) {
        return Err(AVIERR_FILEWRITE);
    }
    file.rewind()
        .and_then(|_| file.write_all(bytes))
        .and_then(|_| file.set_len(bytes.len() as u64))
        .map_err(|_| AVIERR_FILEWRITE)
}

fn open_avi_file(win_path: &str, mode: u32, handler: *const u8) -> Result<usize, i32> {
    let class = Container::requested_class(win_path, handler)?;
    let Some(kind) = Container::from_class(class) else {
        return unsafe { custom_file::open(win_path, mode, &class) };
    };
    let mut opened = guarded_open(win_path, mode)?;
    let create = mode & OF_CREATE != 0;
    let writable = mode & (OF_CREATE | OF_WRITE | OF_READWRITE) != 0;
    let reader::Contents { flags, streams, chunks, layout } = if create {
        opened.file.set_len(0).map_err(|_| AVIERR_FILEOPEN)?;
        reader::Contents {
            flags: if kind == Container::Wave { 0 } else { AVIF_HASINDEX },
            streams: Vec::new(),
            chunks: Vec::new(),
            layout: metadata::Layout::default(),
        }
    } else {
        // Writable opens validate the entire layout before the first edit.
        opened.read_contents(kind, writable, !writable && mode & OF_PARSE != 0)?
    };

    let state = Arc::new(Mutex::new(AviFileState {
        storage: edit::Storage::File(kind),
        backing: Some(opened),
        writable,
        dirty: create,
        flags,
        streams,
        chunks,
        layout,
    }));
    Ok(insert_file(state))
}

fn insert_file(state: Arc<Mutex<AviFileState>>) -> usize {
    register_file(FileTarget::Native(state))
}

fn register_file(target: FileTarget) -> usize {
    let interface = interfaces::file();
    let mut files = AVI_FILES.lock().unwrap_or_else(|e| e.into_inner());
    if let FileTarget::Handler(obj) = &target {
        if let Some((&handle, entry)) = files.iter_mut().find(|(_, entry)| {
            matches!(&entry.target, FileTarget::Handler(other) if other.as_ptr() == obj.as_ptr())
        }) {
            entry.refs = entry.refs.saturating_add(1);
            drop(files); // Release the duplicate guest reference outside the lock.
            return handle;
        }
    }
    let handle = interface.as_ptr() as usize;
    files.insert(handle, AviFileEntry { _interface: interface, refs: 1, target });
    handle
}

fn insert_stream(file: Arc<Mutex<AviFileState>>, stream_idx: usize) -> usize {
    register_target(StreamTarget::Native { file, stream_idx, adapter: None })
}

fn register_target(target: StreamTarget) -> usize {
    let interfaces = interfaces::stream();
    let mut streams = AVI_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    if let StreamTarget::Native { file, stream_idx, adapter: None } = &target {
        // Repeated lookups return the live stream itself. Its compression
        // adapter is a distinct interface and must never win this lookup.
        if let Some((&handle, entry)) = streams.iter_mut().find(|(_, entry)| {
            matches!(&entry.target, StreamTarget::Native { file: other, stream_idx: i, adapter: None }
                if i == stream_idx && Arc::ptr_eq(other, file))
        }) {
            entry.refs = entry.refs.saturating_add(1);
            return handle;
        }
    }
    if let StreamTarget::Handler(obj) = &target {
        if let Some((&handle, entry)) = streams.iter_mut().find(|(_, entry)| {
            matches!(&entry.target, StreamTarget::Handler(other) if other.as_ptr() == obj.as_ptr())
        }) {
            entry.refs = entry.refs.saturating_add(1);
            drop(streams);
            return handle;
        }
    }
    let handle = interfaces.as_ptr() as usize;
    streams.insert(handle, AviStreamEntry {
        _interfaces: interfaces,
        refs: 1,
        target,
    });
    handle
}

unsafe fn parse_stream_info_header(psi: *const u8, wide: bool) -> AviStreamData {
    let fcc_type = std::ptr::read_unaligned(psi.add(0) as *const u32);
    let fcc_handler = std::ptr::read_unaligned(psi.add(4) as *const u32);
    let dw_flags = std::ptr::read_unaligned(psi.add(8) as *const u32);
    let w_priority = std::ptr::read_unaligned(psi.add(16) as *const u16);
    let w_language = std::ptr::read_unaligned(psi.add(18) as *const u16);
    let dw_scale = std::ptr::read_unaligned(psi.add(20) as *const u32);
    let dw_rate = std::ptr::read_unaligned(psi.add(24) as *const u32);
    let dw_start = std::ptr::read_unaligned(psi.add(28) as *const u32);
    let dw_initial_frames = std::ptr::read_unaligned(psi.add(36) as *const u32);
    let dw_quality = std::ptr::read_unaligned(psi.add(44) as *const u32);
    let dw_sample_size = std::ptr::read_unaligned(psi.add(48) as *const u32);
    let left = std::ptr::read_unaligned(psi.add(52) as *const i32);
    let top = std::ptr::read_unaligned(psi.add(56) as *const i32);
    let right = std::ptr::read_unaligned(psi.add(60) as *const i32);
    let bottom = std::ptr::read_unaligned(psi.add(64) as *const i32);

    let name = edit::read_name(psi.add(76), wide);
    AviStreamData {
        fcc_type,
        fcc_handler,
        dw_flags,
        w_priority,
        w_language,
        dw_scale,
        dw_rate,
        dw_start,
        // Creation bounds are reservation hints. Only written samples count.
        dw_length: 0,
        dw_initial_frames,
        dw_suggested_buffer_size: 0,
        dw_quality,
        dw_sample_size,
        dw_edit_count: 0,
        rc_frame: [left, top, right, bottom],
        name,
        index: Vec::new(),
        byte_length: 0,
        changes: Vec::new(),
        format: Vec::new(),
        extra: Vec::new(),
        streaming: None,
        width: right.saturating_sub(left).max(0) as u32,
        height: bottom.saturating_sub(top).max(0) as u32,
    }
}

unsafe fn create_stream_common(pfile: usize, ppavi: *mut usize, psi: *const u8, wide: bool) -> i32 {
    if ppavi.is_null() || psi.is_null() {
        return AVIERR_BADPARAM;
    }
    std::ptr::write_unaligned(ppavi, 0);
    let Some(file_state) = file_for(pfile) else {
        return custom_file::create_stream(pfile, ppavi, psi, wide);
    };
    let mut header = [0u8; 204];
    let size = if wide { 204 } else { 140 };
    if !crate::crash::safe_read(psi as u64, &mut header[..size]) {
        return AVIERR_BADPARAM;
    }
    let mut info = parse_stream_info_header(header.as_ptr(), wide);
    let stream_idx = {
        let mut st = file_state.lock().unwrap();
        if st.collection() {
            return AVIERR_UNSUPPORTED;
        }
        if !st.can_write() {
            return AVIERR_READONLY;
        }
        let idx = st.streams.len();
        if st.wave() {
            if info.fcc_type != FCC_AUDS || idx != 0 {
                log::warn!("avifil32!AVIFileCreateStream: WAVE requires one audio stream");
                return AVIERR_UNSUPPORTED;
            }
            info.fcc_handler = 0;
            info.dw_flags = 0;
            info.dw_start = 0;
            info.dw_initial_frames = 0;
            info.rc_frame = [0; 4];
        } else if info.fcc_type == 0 {
            return AVIERR_BADFORMAT;
        } else if info.rc_frame.iter().any(|&value| i16::try_from(value).is_err()) {
            return AVIERR_BADSIZE;
        } else if let Err(hr) = frame_period(&info) {
            return hr;
        } else if info.dw_flags & AVISTREAMINFO_FORMATCHANGES != 0 {
            log::warn!("avifil32!AVIFileCreateStream: use SetFormat to append DIB palette changes");
            return AVIERR_UNSUPPORTED;
        }
        if idx >= 100 {
            log::warn!("avifil32!AVIFileCreateStream: stream index {idx} exceeds two decimal digits");
            return AVIERR_UNSUPPORTED;
        }
        st.streams.push(info);
        st.dirty = true;
        idx
    };

    ppavi.write_unaligned(insert_stream(file_state, stream_idx));
    AVIERR_OK
}

pub unsafe extern "win64" fn AVIFileInit() {
    let hr = crate::misc::ole32::OleInitialize(std::ptr::null_mut());
    AVI_INIT_REFS.with_borrow_mut(|calls| calls.push(hr >= 0));
}

pub unsafe extern "win64" fn AVIFileExit() {
    // Release the borrow before invoking any COM uninitialization spies.
    if AVI_INIT_REFS.with_borrow_mut(Vec::pop) == Some(true) {
        crate::misc::ole32::OleUninitialize();
    }
}

const CLSID_AVI_FILE: crate::com::Guid = crate::com::guid("00020000-0000-0000-c000-000000000046");

const CLSID_WAV_FILE: Guid = guid("00020003-0000-0000-c000-000000000046");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Avi,
    Wave,
}

impl Container {
    fn requested_class(name: &str, handler: *const u8) -> Result<Guid, HRESULT> {
        if handler.is_null() {
            return Ok(if name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("wav")) {
                CLSID_WAV_FILE
            } else {
                CLSID_AVI_FILE
            });
        }
        let mut bytes = [0; 16];
        if !crate::crash::safe_read(handler as u64, &mut bytes) {
            return Err(AVIERR_BADPARAM);
        }
        if bytes == [0; 16] {
            log::warn!("avifil32!AVIFileOpen/AVISave: GUID_NULL is not a file handler");
            return Err(AVIERR_UNSUPPORTED);
        }
        Ok(Guid::from_bytes(bytes))
    }

    fn from_class(class: Guid) -> Option<Self> {
        match class {
            CLSID_AVI_FILE => Some(Self::Avi),
            CLSID_WAV_FILE => Some(Self::Wave),
            _ => None,
        }
    }
}

// Snapshot the guest name before opening the resolved descriptor. A path
// without a terminator must never be truncated into a different filename.
// The NT path length is measured in WCHARs. The runtime ACP is UTF-8.
fn guest_path(address: usize, wide: bool) -> Result<String, HRESULT> {
    let capacity = if wide { 32768 } else { 3 * 32767 + 1 };
    let name = crate::kernel32::memory::read_terminated_text(address, wide, capacity)
        .map_err(|code| match code {
            err::ERROR_NOT_ENOUGH_MEMORY => AVIERR_MEMORY,
            err::ERROR_INSUFFICIENT_BUFFER => AVIERR_BADSIZE,
            _ => AVIERR_BADPARAM,
        })?;
    if !wide && name.encode_utf16().count() > 32767 {
        return Err(AVIERR_BADSIZE);
    }
    Ok(name)
}

pub unsafe extern "win64" fn AVIFileOpenA(
    ppfile: *mut usize,
    sz_file: LPCSTR,
    mode: u32,
    pclsid_handler: *const u8,
) -> i32 {
    if ppfile.is_null() || sz_file.is_null() {
        return AVIERR_BADPARAM;
    }
    std::ptr::write_unaligned(ppfile, 0);
    let win_path = match guest_path(sz_file as usize, false) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    match open_avi_file(&win_path, mode, pclsid_handler) {
        Ok(h) => {
            std::ptr::write_unaligned(ppfile, h);
            AVIERR_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn AVIFileOpenW(
    ppfile: *mut usize,
    sz_file: LPCWSTR,
    mode: u32,
    pclsid_handler: *const u8,
) -> i32 {
    if ppfile.is_null() || sz_file.is_null() {
        return AVIERR_BADPARAM;
    }
    std::ptr::write_unaligned(ppfile, 0);
    let win_path = match guest_path(sz_file as usize, true) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    match open_avi_file(&win_path, mode, pclsid_handler) {
        Ok(h) => {
            std::ptr::write_unaligned(ppfile, h);
            AVIERR_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn AVIFileCreateStreamA(
    pfile: usize,
    ppavi: *mut usize,
    psi: *const u8,
) -> i32 {
    create_stream_common(pfile, ppavi, psi, false)
}

pub unsafe extern "win64" fn AVIFileCreateStreamW(
    pfile: usize,
    ppavi: *mut usize,
    psi: *const u8,
) -> i32 {
    create_stream_common(pfile, ppavi, psi, true)
}

fn file_for(handle: usize) -> Option<Arc<Mutex<AviFileState>>> {
    let files = AVI_FILES.lock().unwrap_or_else(|e| e.into_inner());
    match &files.get(&handle)?.target {
        FileTarget::Native(file) => Some(Arc::clone(file)),
        FileTarget::Handler(_) => None,
    }
}

fn native_stream(
    handle: usize,
) -> Option<(Arc<Mutex<AviFileState>>, usize, Option<save::Encoding>)> {
    let streams = AVI_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    match &streams.get(&handle)?.target {
        StreamTarget::Native { file, stream_idx, adapter } => {
            Some((Arc::clone(file), *stream_idx, adapter.as_ref().map(|a| a.1)))
        }
        StreamTarget::Handler(_) => None,
    }
}

fn stream_for(handle: usize) -> Option<(Arc<Mutex<AviFileState>>, usize)> {
    native_stream(handle).map(|(file, index, _)| (file, index))
}

fn with_stream<T>(
    handle: usize,
    read: impl FnOnce(&AviFileState, &AviStreamData) -> T,
) -> Option<T> {
    let (file, index) = stream_for(handle)?;
    let state = file.lock().unwrap_or_else(|e| e.into_inner());
    Some(read(&state, state.streams.get(index)?))
}

// Validate the actual byte span to be written, including unaligned fields
// that straddle a guest page. Callers may omit optional LONG outputs.
fn writable_output(out: *mut u8, count: usize) -> bool {
    !out.is_null() && crate::kernel32::memory::inaccessible(out as usize, count, true).is_none()
}

fn counter_valid(out: *mut i32) -> bool {
    out.is_null() || writable_output(out.cast(), 4)
}

pub unsafe extern "win64" fn AVIBuildFilterA(out: *mut u8, count: i32, _saving: BOOL) -> i32 {
    metadata::filter(out, count, false)
}

pub unsafe extern "win64" fn AVIBuildFilterW(out: *mut u16, count: i32, _saving: BOOL) -> i32 {
    metadata::filter(out.cast(), count, true)
}

pub unsafe extern "win64" fn AVIFileReadData(
    file: usize,
    kind: u32,
    out: *mut u8,
    size: *mut i32,
) -> i32 {
    let Some(file) = file_for(file) else {
        return custom_file::invoke(file, 7, &[kind as u64, out as u64, size as u64]);
    };
    let state = file.lock().unwrap_or_else(|e| e.into_inner());
    if state.collection() {
        return AVIERR_UNSUPPORTED;
    }
    let layout = &state.layout;
    metadata::read(layout.header.iter().chain(&layout.top), kind, out, size, false)
}

pub unsafe extern "win64" fn AVIFileWriteData(
    file: usize,
    kind: u32,
    data: *const u8,
    size: i32,
) -> i32 {
    let Some(file) = file_for(file) else {
        return custom_file::invoke(file, 6, &[kind as u64, data as u64, size as u64]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    metadata::write(&mut state, None, kind, data, size)
}

pub unsafe extern "win64" fn AVIFileEndRecord(file: usize) -> i32 {
    let Some(file) = file_for(file) else {
        return custom_file::invoke(file, 8, &[]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    if !state.can_write() {
        return AVIERR_READONLY;
    }
    if state.wave() {
        // A WAVE file has only a single data chunk. Commit it without
        // introducing AVI record markers or interleaving flags.
        return state.flush_to_disk().err().unwrap_or(AVIERR_OK);
    }
    let end = state.chunks.len();
    if let Err(hr) = state.layout.end_record(end) {
        return hr;
    }
    state.flags |= AVIF_ISINTERLEAVED;
    state.dirty = true;
    AVIERR_OK
}

pub unsafe extern "win64" fn AVIStreamCreate(
    out: *mut usize,
    first: i32,
    second: i32,
    clsid: *const Guid,
) -> i32 {
    // The public LONG arguments are sign-extended into LPARAM slots.
    handler::create(out, first as isize, second as isize, clsid)
}

pub unsafe extern "win64" fn AVIStreamReadData(
    stream: usize,
    kind: u32,
    out: *mut u8,
    size: *mut i32,
) -> i32 {
    with_stream(stream, |file, s| {
        if file.wave() {
            metadata::read(file.layout.top.iter(), kind, out, size, false)
        } else {
            metadata::read(s.extra.iter(), kind, out, size, true)
        }
    })
    .unwrap_or_else(|| handler::invoke(stream, 11, &[kind as u64, out as u64, size as u64]))
}

pub unsafe extern "win64" fn AVIStreamWriteData(
    stream: usize,
    kind: u32,
    data: *const u8,
    size: i32,
) -> i32 {
    let Some((file, index)) = stream_for(stream) else {
        return handler::invoke(stream, 12, &[kind as u64, data as u64, size as u64]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    metadata::write(&mut state, Some(index), kind, data, size)
}

pub unsafe extern "win64" fn AVIStreamBeginStreaming(
    stream: usize,
    start: i32,
    end: i32,
    rate: i32,
) -> i32 {
    let Some((file, index)) = stream_for(stream) else {
        return handler::streaming(stream, 3, &[start as u64, end as u64, rate as u64]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(hr) = state.ensure_samples() {
        return hr;
    }
    let Some(s) = state.streams.get_mut(index) else {
        return AVIERR_BADHANDLE;
    };
    s.begin_streaming(start, end);
    AVIERR_OK
}

pub unsafe extern "win64" fn AVIStreamEndStreaming(stream: usize) -> i32 {
    let Some((file, index)) = stream_for(stream) else {
        return handler::streaming(stream, 4, &[]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = state.streams.get_mut(index) else {
        return AVIERR_BADHANDLE;
    };
    s.streaming = None;
    AVIERR_OK
}

pub unsafe extern "win64" fn AVIClearClipboard() -> HRESULT {
    clipboard::clear().err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn AVIGetFromClipboard(out: *mut usize) -> HRESULT {
    if !writable_output(out.cast(), std::mem::size_of::<usize>()) {
        return AVIERR_BADHANDLE;
    }
    out.write_unaligned(0);
    match clipboard::get() {
        Ok(file) => {
            out.write_unaligned(file);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn AVIPutFileOnClipboard(file: usize) -> HRESULT {
    clipboard::put(file).err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn AVIMakeStreamFromClipboard(
    format: u32,
    memory: HANDLE,
    out: *mut usize,
) -> HRESULT {
    edit::from_global(format, memory, out)
}

pub unsafe extern "win64" fn AVIMakeFileFromStreams(
    out: *mut usize,
    count: i32,
    handles: *const usize,
) -> i32 {
    if out.is_null() || handles.is_null() || count < 0 {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(0);
    let state = match edit::collection(handles, count as usize) {
        Ok(state) => state,
        Err(hr) => return hr,
    };
    out.write_unaligned(insert_file(state));
    AVIERR_OK
}

pub unsafe extern "win64" fn CreateEditableStream(out: *mut usize, source: usize) -> i32 {
    edit::create(out, source, false)
}

pub unsafe extern "win64" fn EditStreamClone(source: usize, out: *mut usize) -> i32 {
    edit::create(out, source, true)
}

pub unsafe extern "win64" fn EditStreamCopy(
    stream: usize,
    start: *mut i32,
    count: *mut i32,
    out: *mut usize,
) -> i32 {
    edit::copy_or_cut(stream, start, count, out, false)
}

pub unsafe extern "win64" fn EditStreamCut(
    stream: usize,
    start: *mut i32,
    count: *mut i32,
    out: *mut usize,
) -> i32 {
    edit::copy_or_cut(stream, start, count, out, true)
}

pub unsafe extern "win64" fn EditStreamPaste(
    dest: usize,
    start: *mut i32,
    count: *mut i32,
    source: usize,
    from: i32,
    length: i32,
) -> i32 {
    edit::paste(dest, start, count, source, from, length)
}

pub unsafe extern "win64" fn EditStreamSetInfoA(
    stream: usize,
    info: *const u8,
    size: i32,
) -> i32 {
    edit::set_info(stream, info, size, false)
}

pub unsafe extern "win64" fn EditStreamSetInfoW(
    stream: usize,
    info: *const u8,
    size: i32,
) -> i32 {
    edit::set_info(stream, info, size, true)
}

pub unsafe extern "win64" fn EditStreamSetNameA(stream: usize, name: LPCSTR) -> i32 {
    edit::set_name(stream, name as usize, false)
}

pub unsafe extern "win64" fn EditStreamSetNameW(stream: usize, name: LPCWSTR) -> i32 {
    edit::set_name(stream, name as usize, true)
}

pub unsafe extern "win64" fn AVIFileAddRef(file: usize) -> u32 {
    let mut files = AVI_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = files.get_mut(&file) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

pub unsafe extern "win64" fn AVIStreamAddRef(stream: usize) -> u32 {
    let mut streams = AVI_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = streams.get_mut(&stream) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

pub unsafe extern "win64" fn AVIFileGetStream(
    file: usize,
    out: *mut usize,
    kind: u32,
    ordinal: i32,
) -> i32 {
    let Some(file) = file_for(file) else {
        return custom_file::stream(file, out, kind, ordinal);
    };
    if out.is_null() || ordinal < 0 {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(0);
    let index = {
        let state = file.lock().unwrap_or_else(|e| e.into_inner());
        if let edit::Storage::Collection(handles) = &state.storage {
            // Info may reenter this file through a custom COM stream.
            // Keep the collection alive while releasing its lock.
            let handles: Vec<_> = handles.iter().map(edit::Retained::handle).collect();
            drop(state);
            let found = handles.into_iter()
                .filter(|&h| kind == 0 || handler::with_header(h, |s| s.fcc_type == kind) == Some(true))
                .nth(ordinal as usize);
            let Some(handle) = found else {
                return AVIERR_NODATA;
            };
            if AVIStreamAddRef(handle) == 0 {
                return AVIERR_BADHANDLE;
            }
            out.write_unaligned(handle);
            return AVIERR_OK;
        }
        state
            .streams
            .iter()
            .enumerate()
            .filter(|(_, stream)| kind == 0 || stream.fcc_type == kind)
            .nth(ordinal as usize)
            .map(|(index, _)| index)
    };
    let Some(stream_idx) = index else {
        return AVIERR_NODATA;
    };
    out.write_unaligned(insert_stream(file, stream_idx));
    AVIERR_OK
}

unsafe fn open_stream(
    out: *mut usize,
    name: &str,
    kind: u32,
    ordinal: i32,
    mode: u32,
    handler: *const u8,
) -> i32 {
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(0);
    // A stream lookup can never succeed on a just-created empty AVI.
    // In particular this operation must not truncate an existing file.
    if ordinal < 0 || mode & OF_CREATE != 0 {
        return AVIERR_BADPARAM;
    }
    let file = match open_avi_file(name, mode, handler) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    let hr = AVIFileGetStream(file, out, kind, ordinal);
    AVIFileRelease(file);
    hr
}

pub unsafe extern "win64" fn AVIStreamOpenFromFileA(
    out: *mut usize,
    name: LPCSTR,
    kind: u32,
    ordinal: i32,
    mode: u32,
    handler: *const u8,
) -> i32 {
    if out.is_null() || name.is_null() {
        return AVIERR_BADPARAM;
    }
    match guest_path(name as usize, false) {
        Ok(name) => open_stream(out, &name, kind, ordinal, mode, handler),
        Err(hr) => {
            out.write_unaligned(0);
            hr
        }
    }
}

pub unsafe extern "win64" fn AVIStreamOpenFromFileW(
    out: *mut usize,
    name: LPCWSTR,
    kind: u32,
    ordinal: i32,
    mode: u32,
    handler: *const u8,
) -> i32 {
    if out.is_null() || name.is_null() {
        return AVIERR_BADPARAM;
    }
    match guest_path(name as usize, true) {
        Ok(name) => open_stream(out, &name, kind, ordinal, mode, handler),
        Err(hr) => {
            out.write_unaligned(0);
            hr
        }
    }
}

// AVIFILEINFO and AVISTREAMINFO both consist of a fixed header followed by
// a 64-character name. Win64 embeds RECT using four LONG fields, unlike
// the four signed 16-bit coordinates in an on-disk AVI stream header.
unsafe fn write_info(out: *mut u8, capacity: i32, wide: bool, header: &[u32], name: &[u8]) -> i32 {
    if out.is_null() {
        return AVIERR_BADPARAM;
    }
    let text_at = header.len() * 4;
    let size = text_at + if wide { 128 } else { 64 };
    if capacity < 0 || (!wide && (capacity as usize) < size) {
        return AVIERR_BADSIZE;
    }
    let mut bytes = [0u8; 204];
    for (slot, word) in bytes.chunks_exact_mut(4).zip(header) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    let name = &name[..name.len().min(256)];
    let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
    if wide {
        // Older AVI writers often use Windows-1252 for the ANSI strn.
        let name = crate::strings::decode_cp(0, name)
            .or_else(|_| crate::strings::decode_cp(1252, name))
            .unwrap_or_default();
        let mut cursor = text_at;
        for ch in name.chars() {
            if cursor + ch.len_utf16() * 2 > size - 2 {
                break;
            }
            for unit in ch.encode_utf16(&mut [0; 2]) {
                bytes[cursor..cursor + 2].copy_from_slice(&unit.to_le_bytes());
                cursor += 2;
            }
        }
    } else {
        let mut n = name.len().min(63);
        if let Ok(text) = std::str::from_utf8(name) {
            while !text.is_char_boundary(n) {
                n -= 1;
            }
        }
        bytes[text_at..text_at + n].copy_from_slice(&name[..n]);
    }
    let count = size.min(capacity as usize);
    if !writable_output(out, count) {
        return AVIERR_BADPARAM;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, count);
    if count < size {
        AVIERR_BUFFERTOOSMALL
    } else {
        AVIERR_OK
    }
}

unsafe fn file_info(file: usize, out: *mut u8, capacity: i32, wide: bool) -> i32 {
    let Some(file) = file_for(file) else {
        return custom_file::info(file, out, capacity, wide);
    };
    let state = file.lock().unwrap_or_else(|e| e.into_inner());
    let mut info = [0u32; 11];
    info[0] = metadata::bytes_per_second(&state.streams);
    info[1] = state.flags;
    info[2] = 1 | if state.writable { 2 } else { 0 };
    info[3] = state.streams.len() as u32;
    if !state.writable {
        // A properties-only open has not enumerated physical records.
        if state.layout.main.max_bytes_per_sec != 0 {
            info[0] = state.layout.main.max_bytes_per_sec;
        }
        info[4] = state.layout.main.suggested_buffer;
    }
    (info[5], info[6]) = metadata::dimensions(&state.streams);
    for range in state.layout.ranges(state.chunks.len()) {
        info[4] = info[4].max(metadata::record_size(&state.chunks[range]));
    }
    if let Some(first) = state.streams.first() {
        info[7] = first.dw_scale;
        info[8] = first.dw_rate;
        info[9] = first.dw_length;
    }
    for s in &state.streams {
        info[4] = info[4].max(s.dw_suggested_buffer_size);
        if s.dw_scale == 0 || s.dw_rate == 0 || info[7] == 0 {
            continue;
        }
        let length = u128::from(s.dw_length) * u128::from(s.dw_scale) * u128::from(info[8])
            / (u128::from(s.dw_rate) * u128::from(info[7]));
        info[9] = info[9].max(length.min(u128::from(u32::MAX)) as u32);
    }
    if state.wave() {
        info[4] = state.streams.first().map_or(0, |s| s.byte_length as u32);
        write_info(out, capacity, wide, &info, b"Waveform")
    } else {
        write_info(out, capacity, wide, &info, b"AVI")
    }
}

pub unsafe extern "win64" fn AVIFileInfoA(file: usize, out: *mut u8, capacity: i32) -> i32 {
    file_info(file, out, capacity, false)
}

pub unsafe extern "win64" fn AVIFileInfoW(file: usize, out: *mut u8, capacity: i32) -> i32 {
    file_info(file, out, capacity, true)
}

impl AviStreamData {
    fn info_words(&self, writable: bool) -> [u32; 19] {
        [
            self.fcc_type,
            self.fcc_handler,
            self.dw_flags,
            1 | if writable { 2 } else { 0 },
            u32::from(self.w_priority) | (u32::from(self.w_language) << 16),
            self.dw_scale,
            self.dw_rate,
            self.dw_start,
            self.dw_length,
            self.dw_initial_frames,
            self.dw_suggested_buffer_size,
            self.dw_quality,
            self.dw_sample_size,
            self.rc_frame[0] as u32,
            self.rc_frame[1] as u32,
            self.rc_frame[2] as u32,
            self.rc_frame[3] as u32,
            self.dw_edit_count,
            self.changes.len() as u32,
        ]
    }
}

unsafe fn stream_info(stream: usize, out: *mut u8, capacity: i32, wide: bool) -> i32 {
    let adapter = native_stream(stream).and_then(|(_, _, adapter)| adapter);
    reader::with_format(stream, |file, s| {
        let mut info = s.info_words(file.writable);
        if let Some(save::Encoding::Mrle { handler, quality }) = adapter {
            info[1] = handler;
            info[11] = quality;
        }
        write_info(out, capacity, wide, &info, &s.name)
    })
    .unwrap_or_else(|| handler::info(stream, out, capacity, wide))
}

pub unsafe extern "win64" fn AVIStreamInfoA(stream: usize, out: *mut u8, capacity: i32) -> i32 {
    stream_info(stream, out, capacity, false)
}

pub unsafe extern "win64" fn AVIStreamInfoW(stream: usize, out: *mut u8, capacity: i32) -> i32 {
    stream_info(stream, out, capacity, true)
}

pub unsafe extern "win64" fn AVIStreamStart(stream: usize) -> i32 {
    handler::with_header(stream, |s| s.dw_start as i32).unwrap_or(0)
}

pub unsafe extern "win64" fn AVIStreamLength(stream: usize) -> i32 {
    handler::with_header(stream, |s| s.dw_length as i32).unwrap_or(0)
}

fn convert_time(s: &AviStreamData, value: i32, to_time: bool) -> i32 {
    if s.dw_scale == 0 || s.dw_rate == 0 || (!to_time && value < 0) {
        return -1;
    }
    let first = u128::from(s.dw_start);
    let end = first + u128::from(s.dw_length);
    let rate = u128::from(s.dw_rate);
    let scale_ms = u128::from(s.dw_scale) * 1000;
    let input = value.max(0) as u128;
    let (num, den) = if to_time {
        (input.clamp(first, end) * scale_ms, rate)
    } else {
        (input * rate, scale_ms)
    };
    // Wine rounds high-frequency sample clocks up to a whole tick.
    let result = if rate >= scale_ms {
        num.div_ceil(den)
    } else {
        num / den
    };
    i32::try_from(if to_time {
        result
    } else {
        result.clamp(first, end)
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn AVIStreamSampleToTime(stream: usize, sample: i32) -> i32 {
    handler::with_header(stream, |s| convert_time(s, sample, true)).unwrap_or(-1)
}

pub unsafe extern "win64" fn AVIStreamTimeToSample(stream: usize, time_ms: i32) -> i32 {
    handler::with_header(stream, |s| convert_time(s, time_ms, false)).unwrap_or(-1)
}

pub unsafe extern "win64" fn AVIStreamReadFormat(
    stream: usize,
    position: i32,
    out: *mut u8,
    size: *mut i32,
) -> i32 {
    reader::with_format(stream, |file, s| {
        if !writable_output(size.cast(), 4) {
            return AVIERR_BADPARAM;
        }
        let Ok(required) = i32::try_from(s.format.len()) else {
            return AVIERR_BADSIZE;
        };
        let capacity = if out.is_null() {
            0
        } else {
            size.read_unaligned()
        };
        if capacity > 0 && !writable_output(out, capacity.min(required) as usize) {
            return AVIERR_BADPARAM;
        }
        size.write_unaligned(required);
        if capacity <= 0 {
            return AVIERR_OK;
        }
        let relative = (position.max(0) as u32).saturating_sub(s.dw_start);
        let format = match palette::at(s, &file.chunks, relative) {
            Ok(format) => format,
            Err(hr) => return hr,
        };
        std::ptr::copy_nonoverlapping(format.as_ptr(), out, capacity.min(required) as usize);
        if capacity < required {
            AVIERR_BUFFERTOOSMALL
        } else {
            AVIERR_OK
        }
    })
    .unwrap_or_else(|| handler::invoke(stream, 6, &[position as u64, out as u64, size as u64]))
}

pub unsafe extern "win64" fn AVIStreamGetFrameOpen(
    stream: usize,
    wanted: *const crate::misc::msvfw32::BitmapInfoHeader,
) -> *mut c_void {
    if stream_for(stream).is_some() {
        frame::open(stream, wanted)
    } else {
        handler::frame_reader(stream, wanted)
    }
}

pub unsafe extern "win64" fn AVIStreamGetFrame(reader: *mut c_void, position: i32) -> *mut c_void {
    crate::com::com_call_slot_raw(reader, 3, &[position as u64]).unwrap_or(0) as *mut c_void
}

pub unsafe extern "win64" fn AVIStreamGetFrameClose(reader: *mut c_void) -> i32 {
    crate::com::com_call_release(reader) as i32
}

pub unsafe extern "win64" fn AVIStreamRead(
    stream: usize,
    start: i32,
    samples: i32,
    buffer: *mut u8,
    capacity: i32,
    bytes_read: *mut i32,
    samples_read: *mut i32,
) -> i32 {
    if !counter_valid(bytes_read) || !counter_valid(samples_read) {
        return AVIERR_BADPARAM;
    }
    let report = |bytes: i32, samples: i32| {
        if !bytes_read.is_null() {
            bytes_read.write_unaligned(bytes);
        }
        if !samples_read.is_null() {
            samples_read.write_unaligned(samples);
        }
    };
    let failed = |hr| {
        report(0, 0);
        hr
    };
    reader::with_samples(stream, failed, |file, s| {
        report(0, 0);
        let relative = i64::from(start) - i64::from(s.dw_start);
        if relative < 0 || relative > i64::from(s.dw_length) {
            return AVIERR_NODATA;
        }
        if samples < -1
            || capacity < 0
            || (samples == -1 && bytes_read.is_null() && samples_read.is_null())
        {
            return AVIERR_BADPARAM;
        }
        let position = relative as usize;
        let unit = s.dw_sample_size as usize;
        let mut count = match (samples, unit) {
            (-1, 0) => 1,
            (-1, size) => capacity as usize / size,
            (n, _) => n as usize,
        }
        .min(s.dw_length as usize - position);
        if file.wave() {
            if unit == 0 {
                return AVIERR_BADFORMAT;
            }
            if (buffer.is_null() || capacity == 0) && bytes_read.is_null() && samples_read.is_null() {
                return AVIERR_BADPARAM;
            }
            if capacity > 0 {
                // Never split a multichannel sample at the caller's last byte.
                let fit = capacity as usize / unit;
                if fit == 0 && count > 0 && !buffer.is_null() {
                    return AVIERR_BUFFERTOOSMALL;
                }
                count = if samples == 0 {
                    fit.min(s.dw_length as usize - position)
                } else {
                    count.min(fit)
                };
            }
        }
        if count == 0 {
            return AVIERR_OK;
        }
        if unit == 0 {
            // A variable-sized read never spans more than one encoded frame.
            let Some(&(index, _)) = s.index.get(position) else {
                return AVIERR_FILEREAD;
            };
            let frame = &file.chunks[index].data;
            let Ok(len) = i32::try_from(frame.len()) else {
                return AVIERR_BADSIZE;
            };
            if !buffer.is_null() {
                if capacity < len {
                    return AVIERR_BUFFERTOOSMALL;
                }
                if !writable_output(buffer, frame.len()) {
                    return AVIERR_BADPARAM;
                }
                std::ptr::copy_nonoverlapping(frame.as_ptr(), buffer, frame.len());
            }
            report(len, 1);
            return AVIERR_OK;
        }

        // The ABI exposes signed LONG byte counts. Never wrap a large header
        // into a small size or claim bytes which aren't present in movi.
        let Some(bytes) = count.checked_mul(unit).filter(|&n| n <= i32::MAX as usize) else {
            return AVIERR_BADSIZE;
        };
        let offset = position as u64 * unit as u64;
        if offset + bytes as u64 > s.byte_length {
            return AVIERR_FILEREAD;
        }
        if buffer.is_null() || (file.wave() && capacity == 0) {
            report(bytes as i32, count as i32);
            return AVIERR_OK;
        }
        let target = bytes.min(capacity as usize);
        if !writable_output(buffer, target) {
            return AVIERR_BADPARAM;
        }
        let Some(first) = s.chunk_slot(position as u64) else {
            return AVIERR_FILEREAD;
        };
        let mut copied = 0;
        for &(index, base) in &s.index[first..] {
            let data = &file.chunks[index].data;
            let skip = offset.saturating_sub(base) as usize;
            let n = (target - copied).min(data.len().saturating_sub(skip));
            if n > 0 {
                std::ptr::copy_nonoverlapping(data.as_ptr().add(skip), buffer.add(copied), n);
                copied += n;
            }
            if copied == target {
                break;
            }
        }
        report(copied as i32, (copied / unit) as i32);
        if copied != target {
            AVIERR_FILEREAD
        } else if copied < bytes {
            AVIERR_BUFFERTOOSMALL
        } else {
            AVIERR_OK
        }
    })
    .unwrap_or_else(|| handler::invoke(stream, 8, &[
        start as u64, samples as u64, buffer as u64, capacity as u64,
        bytes_read as u64, samples_read as u64,
    ]))
}

pub unsafe extern "win64" fn AVIStreamFindSample(stream: usize, position: i32, flags: u32) -> i32 {
    const FIND_NEXT: u32 = 1;
    const FIND_PREV: u32 = 4;
    const FIND_FROM_START: u32 = 8;
    const FIND_KEY: u32 = 0x10;
    const FIND_ANY: u32 = 0x20;
    const FIND_FORMAT: u32 = 0x40;
    let found = reader::with_samples(stream, |_| None, |file, s| -> Option<i32> {
        if file.wave() {
            return wave::find(file, s, position, flags);
        }
        let forward = flags & (FIND_NEXT | FIND_FROM_START) != 0;
        if flags & (FIND_NEXT | FIND_PREV) == (FIND_NEXT | FIND_PREV) || flags & !0xf07d != 0 {
            return None;
        }
        let relative = if flags & FIND_FROM_START != 0 {
            0
        } else {
            u64::try_from(i64::from(position) - i64::from(s.dw_start)).ok()?
        };
        if flags & 0xf0 == FIND_FORMAT {
            return palette::find(s, &file.chunks, relative, forward, flags);
        }
        if relative >= u64::from(s.dw_length) {
            return None;
        }
        let unit = u64::from(s.dw_sample_size);
        let byte_pos = relative * unit;
        let mut slot = s.chunk_slot(relative)?;
        let initial = slot;
        loop {
            let &(index, base) = s.index.get(slot)?;
            let chunk = &file.chunks[index];
            let matches = match flags & 0xf0 {
                0 => true,
                FIND_KEY => chunk.flags & AVIIF_KEYFRAME != 0,
                FIND_ANY => !chunk.data.is_empty(),
                _ => return None, // Unknown or mutually exclusive index kinds.
            };
            if matches {
                let offset = if unit != 0 && slot == initial {
                    byte_pos.checked_sub(base)?
                } else {
                    0
                };
                if unit != 0 && offset >= chunk.data.len() as u64 {
                    return None;
                }
                let result = match flags & 0xf000 {
                    0 => {
                        let sample = if unit == 0 {
                            slot as u64
                        } else {
                            (base + offset) / unit
                        };
                        u64::from(s.dw_start) + sample
                    }
                    0x1000 => chunk.data.len() as u64,
                    0x2000 => chunk.payload_offset?.checked_add(offset)?,
                    0x3000 => unit.max(1),
                    _ => return None,
                };
                return i32::try_from(result).ok();
            }
            slot = if forward {
                slot.checked_add(1)?
            } else {
                slot.checked_sub(1)?
            };
        }
    });
    match found {
        Some(position) => position.unwrap_or(-1),
        None => handler::find(stream, position, flags),
    }
}

const CLSID_ICM_STREAM: Guid = guid("00020001-0000-0000-c000-000000000046");
const CLSID_ACM_STREAM: Guid = guid("0002000f-0000-0000-c000-000000000046");

// A built-in adapter takes independently described raw data. Check
// again at SetFormat and Write because the caller may still own the source
// interface and can set its initial format after the adapter was created.
fn accepts_raw(kind: u32, format: &[u8]) -> bool {
    match kind {
        FCC_VIDS => frame::dimensions(format).is_ok() && read_le_u32(format, 16) == Some(0),
        FCC_AUDS => wave::clock(format).is_ok(),
        _ => false,
    }
}

pub unsafe extern "win64" fn AVIMakeCompressedStream(
    pps_compressed: *mut usize,
    ps_source: usize,
    lp_options: *const u8,
    pclsid_handler: *const u8,
) -> i32 {
    if pps_compressed.is_null() {
        return AVIERR_BADPARAM;
    }
    pps_compressed.write_unaligned(0);
    let retained = match edit::Retained::new(ps_source) {
        Ok(source) => source,
        Err(hr) => return hr,
    };
    let expected = if pclsid_handler.is_null() {
        None
    } else {
        let mut bytes = [0; 16];
        if !crate::crash::safe_read(pclsid_handler as u64, &mut bytes) {
            return AVIERR_BADPARAM;
        }
        match Guid::from_bytes(bytes) {
            CLSID_ICM_STREAM => Some(FCC_VIDS),
            CLSID_ACM_STREAM => Some(FCC_AUDS),
            class => {
                // Private compressor Create takes the source and options as
                // full pointer-sized LPARAMs, unlike AVIStreamCreate.
                return handler::create(
                    pps_compressed,
                    ps_source as isize,
                    lp_options as isize,
                    &class,
                );
            }
        }
    };
    let Some((file, stream_idx)) = stream_for(ps_source) else {
        return handler::unsupported(ps_source);
    };
    let encoding = {
        let st = file.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = st.streams.get(stream_idx) else {
            return AVIERR_BADHANDLE;
        };
        let encoding = match save::options(lp_options as usize, s) {
            Ok((_, encoding)) => encoding,
            Err(hr) => return hr,
        };
        let supported = match encoding {
            // An MRLE writer wraps an empty variable-size video stream.
            // Existing RGB recordings can be transcoded with AVISave.
            save::Encoding::Mrle { .. } => {
                s.fcc_type == FCC_VIDS
                    && st.can_write()
                    && !st.editable()
                    && s.format.is_empty()
                    && s.index.is_empty()
            }
            // Decompression is available through GetFrame and AVISave.
            // This write adapter cannot stand in for a live decoded stream.
            save::Encoding::Unpack { .. } => false,
            save::Encoding::Raw => {
                matches!(s.fcc_type, FCC_VIDS | FCC_AUDS)
                    && (s.fcc_type != FCC_VIDS
                        || matches!(s.fcc_handler, 0 | FCC_DIB | FCC_RGB | FCC_RAW))
                    && (s.format.is_empty() || accepts_raw(s.fcc_type, &s.format))
            }
        };
        if !supported || expected.is_some_and(|kind| kind != s.fcc_type) {
            log::warn!(
                "avifil32!AVIMakeCompressedStream: no native adapter for type={:#x}, handler={:#x}",
                s.fcc_type, s.fcc_handler
            );
            return AVIERR_NOCOMPRESSOR;
        }
        encoding
    };
    pps_compressed.write_unaligned(register_target(StreamTarget::Native {
        file,
        stream_idx,
        adapter: Some((retained, encoding)),
    }));
    AVIERR_OK
}

// A caller may supply a partial mapping or an untrusted LONG byte count.
// Copy in small blocks so a bad range fails without constructing an invalid
// Rust slice or touching a multi-gigabyte allocation on the error path.
fn copy_avi_input(ptr: *const u8, len: usize) -> Result<Vec<u8>, i32> {
    let mut data = Vec::new();
    while data.len() < len {
        let offset = data.len();
        let count = (len - offset).min(64 * 1024);
        data.try_reserve(count).map_err(|_| AVIERR_MEMORY)?;
        data.resize(offset + count, 0);
        let addr = (ptr as u64).checked_add(offset as u64).ok_or(AVIERR_BADPARAM)?;
        if !crate::crash::safe_read(addr, &mut data[offset..]) {
            return Err(AVIERR_BADPARAM);
        }
    }
    Ok(data)
}

pub unsafe extern "win64" fn AVIStreamSetFormat(
    pavi: usize,
    position: i32,
    lp_format: *const u8,
    cb_format: i32,
) -> i32 {
    let Some((file, stream_idx, adapter)) = native_stream(pavi) else {
        return handler::invoke(pavi, 7, &[position as u64, lp_format as u64, cb_format as u64]);
    };
    if lp_format.is_null() || cb_format <= 0 {
        return AVIERR_BADPARAM;
    }

    let mut state = file.lock().unwrap();
    let st = &mut *state;
    if st.editable() {
        return AVIERR_UNSUPPORTED;
    }
    if !st.can_write() {
        return AVIERR_READONLY;
    }
    let wave = st.wave();
    let Some(stream) = st.streams.get_mut(stream_idx) else {
        return AVIERR_BADHANDLE;
    };
    if position < 0 {
        return AVIERR_BADPARAM;
    }
    let mut fmt = match copy_avi_input(lp_format, cb_format as usize) {
        Ok(fmt) => fmt,
        Err(hr) => return hr,
    };
    match adapter {
        Some(save::Encoding::Raw) if !accepts_raw(stream.fcc_type, &fmt) => {
            log::warn!("avifil32!AVIStreamSetFormat: encoded input is unsupported by this adapter");
            return AVIERR_NOCOMPRESSOR;
        }
        Some(save::Encoding::Mrle { handler, .. }) => {
            if (!stream.format.is_empty() && stream.fcc_handler != handler)
                || stream.dw_sample_size != 0
                || stream.extra.iter().any(|e| e.id == *b"strd")
            {
                log::warn!("avifil32!AVIStreamSetFormat: incompatible MRLE destination");
                return AVIERR_NOCOMPRESSOR;
            }
            if let Err(hr) = rle::configure(&mut fmt) {
                return hr;
            }
        }
        _ => {}
    }
    if !stream.format.is_empty() || !stream.index.is_empty() {
        return match palette::set(stream, &mut st.chunks, stream_idx, position as u32, &fmt) {
            Ok(changed) => {
                st.dirty |= changed;
                AVIERR_OK
            }
            Err(AVIERR_UNSUPPORTED) => {
                log::warn!("avifil32!AVIStreamSetFormat: unsupported format change at sample {position}");
                AVIERR_UNSUPPORTED
            }
            Err(hr) => hr,
        };
    }
    if wave {
        if position != 0 {
            log::warn!("avifil32!AVIStreamSetFormat: WAVE initial format must be at sample zero");
            return AVIERR_UNSUPPORTED;
        }
        let (rate, block) = match wave::clock(&fmt) {
            Ok(clock) => clock,
            Err(hr) => return hr,
        };
        stream.dw_sample_size = block;
        stream.dw_scale = block;
        stream.dw_rate = rate;
    } else if stream.fcc_type == FCC_AUDS {
        let Some(block) = read_le_u16(&fmt, 12).filter(|&n| n != 0) else {
            return AVIERR_BADFORMAT;
        };
        if matches!(read_le_u16(&fmt, 0), Some(1 | 3)) {
            if let Err(hr) = wave::clock(&fmt) {
                return hr;
            }
        }
        stream.dw_sample_size = u32::from(block);
    } else if stream.fcc_type == FCC_VIDS {
        let (width, height) = match frame::dimensions(&fmt) {
            Ok(size) => size,
            Err(hr) => return hr,
        };
        // rcFrame is in movie coordinates. Extend its bounds relative to
        // the supplied origin without silently narrowing the on-disk RECT.
        let [left, top, right, bottom] = stream.rc_frame;
        let right = i64::from(right).max(i64::from(left) + i64::from(width));
        let bottom = i64::from(bottom).max(i64::from(top) + i64::from(height));
        if right > i64::from(i16::MAX) || bottom > i64::from(i16::MAX) {
            return AVIERR_BADSIZE;
        }
        stream.width = width;
        stream.height = height;
        stream.rc_frame = [left, top, right as i32, bottom as i32];
    }
    if let Some(save::Encoding::Mrle { handler, quality }) = adapter {
        stream.fcc_handler = handler;
        stream.dw_quality = quality;
    }
    stream.format = fmt;
    st.dirty = true;
    AVIERR_OK
}

pub unsafe extern "win64" fn AVIStreamWrite(
    pavi: usize,
    start: i32,
    lsamples: i32,
    lp_buffer: *const u8,
    cb_buffer: i32,
    dw_flags: u32,
    pl_samp_written: *mut i32,
    pl_bytes_written: *mut i32,
) -> i32 {
    let Some((file, stream_idx, adapter)) = native_stream(pavi) else {
        return handler::invoke(pavi, 9, &[
            start as u64, lsamples as u64, lp_buffer as u64, cb_buffer as u64,
            dw_flags as u64, pl_samp_written as u64, pl_bytes_written as u64,
        ]);
    };
    if !counter_valid(pl_samp_written) || !counter_valid(pl_bytes_written) {
        return AVIERR_BADPARAM;
    }
    if !pl_samp_written.is_null() {
        std::ptr::write_unaligned(pl_samp_written, 0);
    }
    if !pl_bytes_written.is_null() {
        std::ptr::write_unaligned(pl_bytes_written, 0);
    }
    if start < -1 || lsamples < 0 || cb_buffer < 0
        || ((cb_buffer > 0 || lsamples > 0) && lp_buffer.is_null())
    {
        return AVIERR_BADPARAM;
    }

    let mut state = file.lock().unwrap();
    let st = &mut *state;
    if st.editable() {
        return AVIERR_UNSUPPORTED;
    }
    if !st.can_write() {
        return AVIERR_READONLY;
    }
    let chunk_index = st.chunks.len();
    let wave = st.wave();
    let Some(stream) = st.streams.get_mut(stream_idx) else {
        return AVIERR_BADHANDLE;
    };
    if matches!(stream.fcc_type, FCC_AUDS | FCC_VIDS) && stream.format.is_empty() {
        return AVIERR_BADFORMAT;
    }
    match adapter {
        Some(save::Encoding::Raw) if !accepts_raw(stream.fcc_type, &stream.format) => {
            log::warn!("avifil32!AVIStreamWrite: original stream changed to a non-raw format");
            return AVIERR_NOCOMPRESSOR;
        }
        Some(save::Encoding::Mrle { handler, .. })
            if stream.fcc_handler != handler
                || stream.dw_sample_size != 0
                || stream.extra.iter().any(|e| e.id == *b"strd") =>
        {
            log::warn!("avifil32!AVIStreamWrite: destination no longer accepts MRLE");
            return AVIERR_NOCOMPRESSOR;
        }
        _ => {}
    }
    if wave && start >= 0 && start as u32 > stream.dw_length {
        log::warn!("avifil32!AVIStreamWrite: WAVE write beyond end, sample={start}");
        return AVIERR_UNSUPPORTED;
    }
    if !wave && dw_flags & !(AVIIF_KEYFRAME | AVIIF_COMPUSE) != 0 {
        log::warn!("avifil32!AVIStreamWrite: unsupported AVI sample flags={dw_flags:#x}");
        return AVIERR_UNSUPPORTED;
    }
    let n_samples = lsamples as u32;
    if stream.dw_sample_size == 0 {
        if n_samples > 1 {
            log::warn!("avifil32!AVIStreamWrite: variable-size writes require single frames, count={n_samples}");
            return AVIERR_UNSUPPORTED;
        }
    } else if u64::from(n_samples) * u64::from(stream.dw_sample_size) != cb_buffer as u64 {
        return AVIERR_BADPARAM;
    }
    if n_samples == 0 {
        return if cb_buffer == 0 { AVIERR_OK } else { AVIERR_BADPARAM };
    }
    let mut bytes_written = cb_buffer;
    if wave && start >= 0 && (start as u32) < stream.dw_length {
        let range = start as u32..(start as u32 + n_samples).min(stream.dw_length);
        let data = match copy_avi_input(lp_buffer, cb_buffer as usize) {
            Ok(data) => data,
            Err(hr) => return hr,
        };
        if let Err(hr) = edit::replace_wave(st, range, data) {
            return hr;
        }
    } else {
        let first = if stream.dw_length == 0 && start >= 0 { start as u32 } else { stream.dw_start };
        if start >= 0 && Some(start as u32) != first.checked_add(stream.dw_length) {
            log::warn!("avifil32!AVIStreamWrite: non-sequential AVI write, sample={start}");
            return AVIERR_UNSUPPORTED;
        }
        let Some(length) = stream.dw_length.checked_add(n_samples) else {
            return AVIERR_BADSIZE;
        };
        let encode = matches!(adapter, Some(save::Encoding::Mrle { .. }));
        if encode {
            if let Err(hr) = rle::check_size(&stream.format, cb_buffer as usize) {
                return hr;
            }
        } else if stream.byte_length + cb_buffer as u64 > u64::from(u32::MAX) {
            return AVIERR_BADSIZE;
        }
        let mut data = match copy_avi_input(lp_buffer, cb_buffer as usize) {
            Ok(data) => data,
            Err(hr) => return hr,
        };
        if encode {
            data = match rle::encode(&stream.format, &data) {
                Ok(encoded) => encoded,
                Err(hr) => return hr,
            };
            if stream.byte_length + data.len() as u64 > u64::from(u32::MAX) {
                return AVIERR_BADSIZE;
            }
            bytes_written = data.len() as i32;
        }
        if stream.index.try_reserve(1).is_err() || st.chunks.try_reserve(1).is_err() {
            return AVIERR_MEMORY;
        }
        stream.dw_start = first;
        stream.dw_length = length;
        stream.index.push((chunk_index, stream.byte_length));
        stream.byte_length += data.len() as u64;
        if wave {
            stream.dw_suggested_buffer_size = stream.byte_length as u32;
        } else {
            stream.dw_suggested_buffer_size = stream.dw_suggested_buffer_size.max(bytes_written as u32);
        }
        st.chunks.push(AviChunk {
            stream_idx,
            suffix: None,
            payload_offset: None,
            flags: if wave {
                AVIIF_KEYFRAME
            } else if adapter.is_some() && stream.fcc_type == FCC_VIDS {
                dw_flags | AVIIF_KEYFRAME
            } else {
                dw_flags
            },
            data: Arc::new(data),
        });
        st.dirty = true;
        if wave {
            wave::update_fact(st);
        }
    }

    if !pl_samp_written.is_null() {
        std::ptr::write_unaligned(pl_samp_written, n_samples as i32);
    }
    if !pl_bytes_written.is_null() {
        std::ptr::write_unaligned(pl_bytes_written, bytes_written);
    }
    AVIERR_OK
}

pub unsafe extern "win64" fn AVIFileRelease(pfile: usize) -> u32 {
    let removed = {
        let mut files = AVI_FILES.lock().unwrap();
        let Some(entry) = files.get_mut(&pfile) else {
            return 0;
        };
        entry.refs = entry.refs.saturating_sub(1);
        if entry.refs == 0 {
            files.remove(&pfile)
        } else {
            return entry.refs;
        }
    };
    if let Some(AviFileEntry { target: FileTarget::Native(state), .. }) = removed {
        if let Err(hr) = state.lock().unwrap_or_else(|e| e.into_inner()).flush_to_disk() {
            log::warn!("avifil32!AVIFileRelease: write failed with HRESULT {hr:#x}");
        }
    }
    0
}

pub unsafe extern "win64" fn AVIStreamRelease(pavi: usize) -> u32 {
    let removed = {
        let mut streams = AVI_STREAMS.lock().unwrap();
        let Some(entry) = streams.get_mut(&pavi) else {
            return 0;
        };
        entry.refs = entry.refs.saturating_sub(1);
        if entry.refs == 0 {
            streams.remove(&pavi)
        } else {
            return entry.refs;
        }
    };
    // Dropping a custom handler can run guest Release, so it happens
    // only after the registry lock above has been dropped.
    if let Some(AviStreamEntry { target: StreamTarget::Native { file, .. }, .. }) = removed {
        if let Err(hr) = file.lock().unwrap_or_else(|e| e.into_inner()).flush_to_disk() {
            log::warn!("avifil32!AVIStreamRelease: write failed with HRESULT {hr:#x}");
        }
    }
    0
}

pub unsafe extern "win64" fn AVISaveVA(
    name: LPCSTR,
    handler: *const u8,
    callback: usize,
    count: i32,
    streams: *const usize,
    options: *const *const u8,
) -> i32 {
    save::vector(name, false, handler, callback, count, streams, options, 1)
}

pub unsafe extern "win64" fn AVISaveVW(
    name: LPCWSTR,
    handler: *const u8,
    callback: usize,
    count: i32,
    streams: *const usize,
    options: *const *const u8,
) -> i32 {
    save::vector(name.cast(), true, handler, callback, count, streams, options, 1)
}

win64_varargs_thunk!(AVISaveA => save_ansi);
unsafe extern "win64" fn save_ansi(slots: *const u64) -> i32 {
    save::variadic(slots, false)
}

win64_varargs_thunk!(AVISaveW => save_wide);
unsafe extern "win64" fn save_wide(slots: *const u64) -> i32 {
    save::variadic(slots, true)
}

pub unsafe extern "win64" fn AVISaveOptions(
    _hwnd: HWND,
    ui_flags: u32,
    n_streams: i32,
    ppavi: *const usize,
    plp_options: *const *mut u8,
) -> isize {
    // The Windows SDK declares INT_PTR. Only a positive confirmation in
    // the modal compressor dialog may commit new caller options.
    if n_streams <= 0 || ppavi.is_null() || plp_options.is_null() {
        return AVIERR_BADPARAM as isize;
    }
    for i in 0..n_streams as usize {
        let Some(handle) = crate::crash::read_u64(ppavi.wrapping_add(i) as u64) else {
            return AVIERR_BADPARAM as isize;
        };
        if !AVI_STREAMS.lock().unwrap_or_else(|e| e.into_inner())
            .contains_key(&(handle as usize))
        {
            return AVIERR_BADHANDLE as isize;
        }
    }
    log::warn!(
        "avifil32!AVISaveOptions: compression dialog unavailable, cancelling {n_streams} stream(s), flags={ui_flags:#x}"
    );
    FALSE as isize
}

pub unsafe extern "win64" fn AVISaveOptionsFree(n_streams: i32, plp_options: *const *mut u8) -> i32 {
    match save::free_options(n_streams, plp_options) {
        Ok(()) => AVIERR_OK,
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bitmap_info_header(width: i32, height: i32, bpp: u16) -> [u8; 40] {
        let mut hdr = [0u8; 40];
        let img_size = ((width.unsigned_abs() * (bpp as u32 / 8) + 3) & !3) * height.unsigned_abs();
        hdr[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
        hdr[4..8].copy_from_slice(&width.to_le_bytes()); // biWidth
        hdr[8..12].copy_from_slice(&height.to_le_bytes()); // biHeight
        hdr[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
        hdr[14..16].copy_from_slice(&bpp.to_le_bytes()); // biBitCount
        hdr[16..20].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
        hdr[20..24].copy_from_slice(&img_size.to_le_bytes());
        hdr
    }

    #[test]
    fn init_and_exit_balance_only_the_current_threads_successful_ole_calls() {
        use crate::misc::ole32::{
            ole_initialized, CoInitializeEx, CoUninitialize, OleInitialize, OleUninitialize,
        };
        use std::ptr::null_mut;
        const CHANGED_MODE: HRESULT = 0x8001_0106u32 as i32;
        // A fresh thread also isolates the test from any caller-owned COM state.
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            AVIFileInit();
            assert!(!ole_initialized());
            assert_eq!(CoInitializeEx(null_mut(), 2), CHANGED_MODE);
            AVIFileExit();
            assert_eq!(CoInitializeEx(null_mut(), 2), CHANGED_MODE);
            AVIFileInit();
            CoUninitialize();

            // A rejected OLE call must not later remove an unrelated STA.
            assert_eq!(OleInitialize(null_mut()), S_OK);
            AVIFileExit();
            AVIFileExit();
            assert!(ole_initialized());
            OleUninitialize();
            assert!(!ole_initialized());

            AVIFileInit();
            AVIFileInit();
            assert!(ole_initialized());
            assert_eq!(CoInitializeEx(null_mut(), 0), CHANGED_MODE);
            AVIFileExit();
            assert!(ole_initialized());
            std::thread::spawn(|| {
                AVIFileExit();
                assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
                CoUninitialize();
            })
            .join()
            .unwrap();
            AVIFileExit();
            assert!(!ole_initialized());
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn riff_avi_write_and_read_validation() {
        let root = std::env::temp_dir().join(format!("win32_avifil32_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        crate::path::add_mount("V:\\AviTest", &root);

        unsafe {
            AVIFileInit();

            let mut pfile: usize = 0;
            let path_w = crate::strings::to_wide_z("V:\\AviTest\\capture.avi");
            assert_eq!(
                AVIFileOpenW(&mut pfile, path_w.as_ptr(), OF_CREATE | OF_WRITE, std::ptr::null()),
                AVIERR_OK
            );
            assert_ne!(pfile, 0);

            // Create a 4x4 24-bit RGB video stream at 60 fps
            let mut stream_info = [0u8; 204];
            stream_info[0..4].copy_from_slice(b"vids");
            stream_info[4..8].copy_from_slice(b"DIB ");
            stream_info[20..24].copy_from_slice(&1u32.to_le_bytes()); // dwScale
            stream_info[24..28].copy_from_slice(&60u32.to_le_bytes()); // dwRate
            stream_info[60..64].copy_from_slice(&4i32.to_le_bytes()); // rcFrame.right
            stream_info[64..68].copy_from_slice(&4i32.to_le_bytes()); // rcFrame.bottom

            stream_info[76..84].copy_from_slice(b"m\0a\0i\0n\0");

            let mut pstream: usize = 0;
            assert_eq!(AVIFileCreateStreamW(pfile, &mut pstream, stream_info.as_ptr()), AVIERR_OK);
            assert_ne!(pstream, 0);

            // Wrap with AVIMakeCompressedStream for uncompressed DIB
            let mut opts = [0u8; 56];
            opts[0..4].copy_from_slice(b"vids");
            opts[4..8].copy_from_slice(b"DIB ");
            let mut pcomp: usize = 0;
            assert_eq!(
                AVIMakeCompressedStream(&mut pcomp, pstream, opts.as_ptr(), std::ptr::null()),
                AVIERR_OK
            );

            // Unsupported codec returns AVIERR_NOCOMPRESSOR
            let mut bad_opts = [0u8; 56];
            bad_opts[4..8].copy_from_slice(b"XVID");
            let mut bad_comp: usize = 0;
            assert_eq!(
                AVIMakeCompressedStream(&mut bad_comp, pstream, bad_opts.as_ptr(), std::ptr::null()),
                AVIERR_NOCOMPRESSOR
            );

            // Set BITMAPINFOHEADER format
            let bih = make_bitmap_info_header(4, 4, 24);
            assert_eq!(AVIStreamSetFormat(pcomp, 0, bih.as_ptr(), bih.len() as i32), AVIERR_OK);

            // Write 2 RGB frames (4x4x3 = 48 bytes) plus an odd-length 47-byte chunk to test RIFF word padding
            let frame0 = [0x11u8; 48];
            let frame1 = [0x22u8; 47];
            let (mut sw, mut bw) = (0i32, 0i32);
            assert_eq!(
                AVIStreamWrite(
                    pcomp,
                    0,
                    1,
                    frame0.as_ptr(),
                    frame0.len() as i32,
                    AVIIF_KEYFRAME,
                    &mut sw,
                    &mut bw
                ),
                AVIERR_OK
            );
            assert_eq!((sw, bw), (1, 48));
            assert_eq!(
                AVIStreamWrite(
                    pcomp,
                    1,
                    1,
                    frame1.as_ptr(),
                    frame1.len() as i32,
                    AVIIF_KEYFRAME,
                    &mut sw,
                    &mut bw
                ),
                AVIERR_OK
            );

            assert_eq!(AVIStreamRelease(pcomp), 0);
            assert_eq!(AVIStreamRelease(pstream), 0);
            assert_eq!(AVIFileRelease(pfile), 0);

            // Validate raw RIFF AVI binary structure on disk
            let raw = std::fs::read(root.join("capture.avi")).unwrap();
            assert_eq!(&raw[0..4], b"RIFF");
            assert_eq!(&raw[8..12], b"AVI ");
            assert_eq!(read_le_u32(&raw, 4).unwrap() as usize + 8, raw.len());
            assert!(raw.windows(4).any(|w| w == b"hdrl"));
            assert!(raw.windows(4).any(|w| w == b"avih"));
            assert!(raw.windows(4).any(|w| w == b"strl"));
            assert!(raw.windows(4).any(|w| w == b"strh"));
            assert!(raw.windows(4).any(|w| w == b"strf"));
            assert!(raw.windows(4).any(|w| w == b"movi"));
            assert!(raw.windows(4).any(|w| w == b"idx1"));

            // Parse back through our RIFF reader and verify every header & frame
            let parsed = parse_riff_avi(&raw).unwrap();
            assert_eq!(parsed.width, 4);
            assert_eq!(parsed.height, 4);
            assert_eq!(parsed.total_frames, 2);
            assert_eq!(parsed.microsec_per_frame, 16_666);
            assert_eq!(parsed.streams.len(), 1);
            assert_eq!(parsed.streams[0].format, bih);
            assert_eq!(parsed.chunks.len(), 2);
            assert_eq!(parsed.idx1_count, 2);
            assert_eq!(parsed.chunks[0].data.as_slice(), frame0);
            assert_eq!(parsed.chunks[1].data.as_slice(), frame1);
            assert_eq!(parsed.chunks[0].flags, AVIIF_KEYFRAME);

            // Re-open in read-only mode via AVIFileOpenA
            let mut rfile: usize = 0;
            assert_eq!(
                AVIFileOpenA(&mut rfile, b"V:\\AviTest\\capture.avi\0".as_ptr(), 0, std::ptr::null()),
                AVIERR_OK
            );
            assert_ne!(rfile, 0);
            let mut info = [0x5au8; 206];
            let dst = info.as_mut_ptr().add(1);
            assert_eq!(AVIFileInfoW(rfile, dst, 172), AVIERR_OK);
            assert_eq!((info[0], info[173]), (0x5a, 0x5a));
            assert_eq!(read_le_u32(&info, 13), Some(1));
            assert_eq!(
                (read_le_u32(&info, 21), read_le_u32(&info, 25)),
                (Some(4), Some(4))
            );
            assert_eq!(
                (read_le_u32(&info, 33), read_le_u32(&info, 37)),
                (Some(60), Some(2))
            );
            assert_eq!(AVIFileInfoA(rfile, dst, 107), AVIERR_BADSIZE);
            assert_eq!(AVIFileInfoA(rfile, dst, 108), AVIERR_OK);
            assert_eq!(&info[45..49], b"AVI\0");
            assert_eq!(AVIFileAddRef(rfile), 2);
            assert_eq!(AVIFileRelease(rfile), 1);
            let mut stream = 0;
            assert_eq!(AVIFileGetStream(rfile, &mut stream, FCC_VIDS, 0), AVIERR_OK);
            let mut duplicate = 0;
            assert_eq!(AVIFileGetStream(rfile, &mut duplicate, 0, 0), AVIERR_OK);
            assert_eq!(duplicate, stream);
            assert_eq!(AVIStreamAddRef(stream), 3);
            assert_eq!(AVIStreamRelease(duplicate), 2);
            assert_eq!(AVIStreamRelease(stream), 1);
            assert_eq!(AVIFileRelease(rfile), 0);
            assert_eq!(AVIFileAddRef(rfile), 0);

            // A retained stream must remain usable after its file has closed.
            info.fill(0x5a);
            assert_eq!(AVIStreamInfoW(stream, dst, 4), AVIERR_BUFFERTOOSMALL);
            assert_eq!(&info[1..6], b"vidsZ");
            assert_eq!(AVIStreamInfoW(stream, dst, 204), AVIERR_OK);
            assert_eq!((info[0], info[205]), (0x5a, 0x5a));
            assert_eq!(&info[77..87], b"m\0a\0i\0n\0\0\0");
            assert_eq!(AVIStreamInfoA(stream, dst, 140), AVIERR_OK);
            assert_eq!(&info[77..82], b"main\0");
            assert_eq!((AVIStreamStart(stream), AVIStreamLength(stream)), (0, 2));
            assert_eq!(AVIStreamSampleToTime(stream, 1), 16);
            assert_eq!(AVIStreamTimeToSample(stream, 17), 1);
            assert_eq!(AVIStreamTimeToSample(stream, -1), -1);
            assert_eq!(AVIStreamTimeToSample(stream, i32::MAX), 2);

            info.fill(0x5a);
            let mut length = 0;
            assert_eq!(
                AVIStreamReadFormat(stream, 0, std::ptr::null_mut(), &mut length),
                AVIERR_OK
            );
            assert_eq!(length, 40);
            length = 5;
            assert_eq!(
                AVIStreamReadFormat(stream, 0, dst, &mut length),
                AVIERR_BUFFERTOOSMALL
            );
            assert_eq!(length, 40);
            assert_eq!(&info[1..6], &bih[..5]);
            assert_eq!(info[6], 0x5a);
            assert_eq!(AVIStreamReadFormat(stream, 1, dst, &mut length), AVIERR_OK);
            assert_eq!(&info[1..41], &bih);
            assert_eq!(info[41], 0x5a);

            let mut frame = [0x5au8; 50];
            let pixels = frame.as_mut_ptr().add(1);
            assert_eq!(
                AVIStreamRead(stream, 0, 2, std::ptr::null_mut(), 0, &mut bw, &mut sw),
                AVIERR_OK
            );
            assert_eq!((bw, sw), (48, 1));
            assert_eq!(
                AVIStreamRead(stream, 0, 1, pixels, 47, &mut bw, &mut sw),
                AVIERR_BUFFERTOOSMALL
            );
            assert_eq!((bw, sw), (0, 0));
            assert_eq!(frame, [0x5a; 50]);
            assert_eq!(
                AVIStreamRead(stream, 0, 2, pixels, 48, &mut bw, &mut sw),
                AVIERR_OK
            );
            assert_eq!((bw, sw), (48, 1));
            assert_eq!(&frame[1..49], &frame0);
            assert_eq!(
                AVIStreamRead(stream, 1, 1, pixels, 48, &mut bw, &mut sw),
                AVIERR_OK
            );
            assert_eq!((bw, sw), (47, 1));
            assert_eq!(&frame[1..48], &frame1);
            assert_eq!((frame[0], frame[48], frame[49]), (0x5a, 0x11, 0x5a));
            assert_eq!(AVIStreamFindSample(stream, 1, 0x14), 1);
            assert_eq!(AVIStreamFindSample(stream, 1, 0x18), 0);
            assert_eq!(AVIStreamFindSample(stream, 1, 0x1021), 47);
            let offset = AVIStreamFindSample(stream, 1, 0x2021) as usize;
            assert_eq!(&raw[offset..offset + 47], &frame1);
            assert_eq!(AVIStreamFindSample(stream, 2, 0x11), -1);
            // A frame reader is a real IGetFrame and retains the stream.
            let reader = AVIStreamGetFrameOpen(stream, std::ptr::null());
            assert!(!reader.is_null());
            let mut identity = std::ptr::null_mut();
            let iid = crate::com::guid("00020023-0000-0000-c000-000000000046");
            assert_eq!(crate::com::com_call_qi(reader, &iid, &mut identity), S_OK);
            assert_eq!(identity, reader);
            assert_eq!(crate::com::com_call_release(identity), 1);
            assert!(AVIStreamGetFrame(reader, -1).is_null());
            let dib = AVIStreamGetFrame(reader, 0).cast::<u8>();
            assert!(!dib.is_null());
            assert_eq!(dib.cast::<u32>().read_unaligned(), 40);
            assert_eq!(std::slice::from_raw_parts(dib.add(40), 48), frame0);
            assert!(AVIStreamGetFrame(reader, 1).is_null()); // short payload
            assert!(AVIStreamGetFrame(reader, 2).is_null());
            let mut request = [0u8; 41];
            request[1..].copy_from_slice(&make_bitmap_info_header(4, -4, 32));
            let wanted = request.as_ptr().add(1).cast();
            let converted = AVIStreamGetFrameOpen(stream, wanted);
            assert!(!converted.is_null());
            assert_eq!(crate::com::com_call_slot(converted, 4, 0, 1, 1), AVIERR_OK);
            let pixels = AVIStreamGetFrame(converted, 0).cast::<u8>();
            assert_eq!(pixels.add(20).cast::<u32>().read_unaligned(), 64);
            assert_eq!(std::slice::from_raw_parts(pixels.add(40), 4), [0x11,0x11,0x11,255]);
            assert_eq!(crate::com::com_call_slot(converted, 5, 0, 0, 0), AVIERR_OK);
            assert_eq!(AVIStreamGetFrameClose(converted), 0);
            assert_eq!(AVIStreamGetFrameClose(reader), 0);
            assert_eq!(AVIStreamGetFrameClose(std::ptr::null_mut()), 0);
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(AVIStreamAddRef(stream), 0);

            let handler = (&CLSID_AVI_FILE as *const crate::com::Guid).cast();
            assert_eq!(
                AVIStreamOpenFromFileW(&mut stream, path_w.as_ptr(), FCC_VIDS, 0, 0, handler),
                AVIERR_OK
            );
            assert_eq!(AVIStreamLength(stream), 2);
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(
                AVIStreamOpenFromFileA(
                    &mut stream,
                    b"V:\\AviTest\\capture.avi\0".as_ptr(),
                    FCC_AUDS,
                    0,
                    0,
                    std::ptr::null()
                ),
                AVIERR_NODATA
            );
            assert_eq!(stream, 0);
            let unsupported = [0u8; 16];
            assert_eq!(
                AVIFileOpenW(&mut rfile, path_w.as_ptr(), OF_CREATE, unsupported.as_ptr()),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(rfile, 0);
            assert_eq!(std::fs::read(root.join("capture.avi")).unwrap(), raw);

            AVIFileExit();
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn guest_names_cross_pages_without_truncating_or_dereferencing_invalid_paths() {
        let mut bytes = vec![0u8; 8200];
        let offset = 4095 - (bytes.as_ptr() as usize & 4095);
        bytes[offset..offset + 4].copy_from_slice(&[0xa9, 3, 0, 0]);
        assert_eq!(guest_path(bytes.as_ptr() as usize + offset, true).unwrap(), "Ω");
        let too_long = vec![b'x' as u16; 32768];
        assert_eq!(guest_path(too_long.as_ptr() as usize, true), Err(AVIERR_BADSIZE));
        unsafe {
            let mut out = 9;
            assert_eq!(
                AVIFileOpenW(&mut out, 1usize as LPCWSTR, OF_CREATE, std::ptr::null()),
                AVIERR_BADPARAM
            );
            assert_eq!(out, 0);
            out = 9;
            assert_eq!(
                AVIStreamOpenFromFileA(&mut out, 1usize as LPCSTR, FCC_VIDS, 0, 0, std::ptr::null()),
                AVIERR_BADPARAM
            );
            assert_eq!(out, 0);
            let option = std::ptr::null();
            assert_eq!(
                AVISaveVA(1usize as LPCSTR, std::ptr::null(), 0, 1, &out, &option),
                AVIERR_BADPARAM
            );
        }
    }

    #[test]
    fn stream_lookup_never_creates_or_truncates_and_flush_keeps_the_open_file() {
        let root = std::env::temp_dir().join(format!("win32_avi_lookup_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviLookup", &root);
        let target = root.join("target.avi");
        let name = crate::strings::to_wide_z(r"V:\AviLookup\target.avi");
        let sentinel = b"do not truncate";
        std::fs::write(&target, sentinel).unwrap();
        unsafe {
            let mut stream = usize::MAX;
            assert_eq!(
                AVIStreamOpenFromFileW(&mut stream, name.as_ptr(), FCC_VIDS, 0, OF_CREATE, std::ptr::null()),
                AVIERR_BADPARAM
            );
            assert_eq!(stream, 0);
            assert_eq!(std::fs::read(&target).unwrap(), sentinel);
            for mode in [OF_WRITE, OF_READWRITE] {
                assert_eq!(
                    AVIStreamOpenFromFileA(&mut stream, b"V:\\AviLookup\\missing.avi\0".as_ptr(),
                        FCC_VIDS, 0, mode, std::ptr::null()),
                    AVIERR_FILEOPEN
                );
                assert!(!root.join("missing.avi").exists());
            }
            let mut file = 0;
            let nested = crate::strings::to_wide_z(r"V:\AviLookup\missing-dir\new.avi");
            assert_eq!(
                AVIFileOpenW(&mut file, nested.as_ptr(), OF_CREATE, std::ptr::null()),
                AVIERR_FILEOPEN
            );
            assert!(!root.join("missing-dir").exists());
            let _ = std::fs::remove_file(root.join("dangling.avi"));
            std::os::unix::fs::symlink(root.join("absent.avi"), root.join("dangling.avi")).unwrap();
            let link = crate::strings::to_wide_z(r"V:\AviLookup\dangling.avi");
            assert_eq!(AVIFileOpenW(&mut file, link.as_ptr(), OF_CREATE, std::ptr::null()), AVIERR_FILEOPEN);
            assert!(!root.join("absent.avi").exists());
            assert_eq!(AVIFileOpenW(&mut file, name.as_ptr(), OF_CREATE, std::ptr::null()), AVIERR_OK);
            let original = root.join("opened.avi");
            std::fs::rename(&target, &original).unwrap();
            std::fs::write(&target, sentinel).unwrap();
            assert_eq!(AVIFileRelease(file), 0);
            assert_eq!(std::fs::read(&target).unwrap(), sentinel);
            assert!(std::fs::read(original).unwrap().starts_with(b"RIFF"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn indexed_audio_reads_cross_interleaved_chunks_and_validate_bounds() {
        let audio = AviStreamData {
            fcc_type: FCC_AUDS,
            fcc_handler: 1,
            dw_start: 3,
            dw_rate: 48_000,
            dw_length: 5,
            dw_sample_size: 2,
            ..AviStreamData::default()
        };
        let video = AviStreamData {
            dw_length: 1,
            ..AviStreamData::default()
        };
        let chunk = |stream_idx, data| AviChunk {
            stream_idx,
            data: Arc::new(data),
            flags: AVIIF_KEYFRAME,
            suffix: None,
            payload_offset: None,
        };
        let raw = serialize_riff_avi(
            &[audio, video],
            &[
                chunk(0, vec![0, 1, 2, 3]),
                chunk(1, vec![0xa5, 0xa5, 0xa5]),
                chunk(0, vec![4, 5, 6, 7, 8, 9]),
            ],
            &metadata::Layout::default(),
            AVIF_ISINTERLEAVED,
        ).unwrap();
        let parsed = parse_riff_avi(&raw).unwrap();
        let state = Arc::new(Mutex::new(AviFileState {
            storage: edit::Storage::File(Container::Avi),
            backing: None,
            writable: false,
            dirty: false,
            flags: parsed.flags,
            streams: parsed.streams,
            chunks: parsed.chunks,
            layout: parsed.layout,
        }));
        let file = insert_file(state);
        unsafe {
            use std::ptr::null_mut;
            let mut stream = 0;
            assert_eq!(AVIFileGetStream(file, &mut stream, 0, 1), AVIERR_OK);
            assert_eq!(AVIStreamLength(stream), 1);
            let mut copied = 9;
            assert_eq!(
                AVIStreamRead(stream, 0, 1, 1usize as *mut u8, 3, &mut copied, null_mut()),
                AVIERR_BADPARAM
            );
            assert_eq!(copied, 0);
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(
                AVIFileGetStream(file, &mut stream, FCC_AUDS, 1),
                AVIERR_NODATA
            );
            assert_eq!(stream, 0);
            assert_eq!(AVIFileGetStream(file, &mut stream, FCC_AUDS, 0), AVIERR_OK);
            assert_eq!(AVIFileRelease(file), 0);
            assert_eq!((AVIStreamStart(stream), AVIStreamLength(stream)), (3, 5));
            assert_eq!(
                AVIStreamRead(stream, 3, 1, 1usize as *mut u8, 2, &mut copied, null_mut()),
                AVIERR_BADPARAM
            );
            assert_eq!(
                AVIStreamRead(stream, 3, 1, null_mut(), 0, 1usize as *mut i32, null_mut()),
                AVIERR_BADPARAM
            );
            assert_eq!(AVIStreamSampleToTime(stream, 4), 1);
            assert_eq!(AVIStreamTimeToSample(stream, 0), 3);
            assert_eq!(AVIStreamTimeToSample(stream, 1), 8);

            let mut actual = [0x5au8; 10];
            let bytes = actual.as_mut_ptr().add(1).cast::<i32>();
            let samples = actual.as_mut_ptr().add(5).cast::<i32>();
            assert_eq!(
                AVIStreamRead(stream, 4, 3, null_mut(), 0, bytes, samples),
                AVIERR_OK
            );
            assert_eq!((bytes.read_unaligned(), samples.read_unaligned()), (6, 3));
            let mut buf = [0xeeu8; 8];
            let dst = buf.as_mut_ptr().add(1);
            assert_eq!(
                AVIStreamRead(stream, 4, 3, dst, 6, bytes, samples),
                AVIERR_OK
            );
            assert_eq!(buf, [0xee, 2, 3, 4, 5, 6, 7, 0xee]);
            assert_eq!(
                AVIStreamRead(stream, 4, 3, dst, 3, bytes, samples),
                AVIERR_BUFFERTOOSMALL
            );
            assert_eq!((bytes.read_unaligned(), samples.read_unaligned()), (3, 1));
            assert_eq!(
                AVIStreamRead(stream, 6, -1, dst, 6, bytes, samples),
                AVIERR_OK
            );
            assert_eq!((bytes.read_unaligned(), samples.read_unaligned()), (4, 2));
            assert_eq!(&buf[1..5], &[6, 7, 8, 9]);
            assert_eq!(
                AVIStreamRead(stream, 2, 1, dst, 6, bytes, samples),
                AVIERR_NODATA
            );
            assert_eq!(
                AVIStreamRead(stream, 9, 1, dst, 6, bytes, samples),
                AVIERR_NODATA
            );
            assert_eq!(
                AVIStreamRead(stream, 8, 1, dst, 6, bytes, samples),
                AVIERR_OK
            );
            assert_eq!((bytes.read_unaligned(), samples.read_unaligned()), (0, 0));
            assert_eq!((actual[0], actual[9]), (0x5a, 0x5a));
            assert_eq!(
                AVIStreamRead(stream, 4, -1, dst, 6, null_mut(), null_mut()),
                AVIERR_BADPARAM
            );
            assert_eq!(AVIStreamFindSample(stream, 6, 0x3000), 2);
            let offset = AVIStreamFindSample(stream, 6, 0x2000) as usize;
            assert_eq!(&raw[offset..offset + 2], &[6, 7]);
            assert_eq!(
                AVIStreamWrite(stream, -1, 1, dst, 2, 0, null_mut(), null_mut()),
                AVIERR_READONLY
            );
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(
                AVIStreamRead(stream, 4, 1, dst, 6, bytes, samples),
                AVIERR_BADHANDLE
            );
        }
    }

    #[test]
    fn yuv_frame_reader_keeps_stream_alive_and_checks_sample_extent() {
        use crate::misc::msvfw32::{BitmapInfoHeader, FCC_YUY2};
        let mut format = make_bitmap_info_header(2, 1, 16);
        format[16..20].copy_from_slice(&FCC_YUY2.to_le_bytes());
        let stream = AviStreamData {
            fcc_type: FCC_VIDS, fcc_handler: FCC_YUY2, dw_start: 3, dw_length: 1,
            format: format.to_vec(), index: vec![(0, 0)], byte_length: 4,
            ..Default::default()
        };
        let state = Arc::new(Mutex::new(AviFileState {
            storage: edit::Storage::File(Container::Avi),
            backing: None, writable: false, dirty: false, flags: 0,
            streams: vec![stream],
            layout: metadata::Layout::default(),
            chunks: vec![AviChunk { stream_idx: 0, suffix: None, payload_offset: None,
                flags: AVIIF_KEYFRAME, data: Arc::new(vec![16,128,235,128]) }],
        }));
        let handle = insert_stream(Arc::clone(&state), 0);
        unsafe {
            assert!(AVIStreamGetFrameOpen(handle, 2usize as *const BitmapInfoHeader).is_null());
            let wrong = make_bitmap_info_header(4, 1, 24);
            assert!(AVIStreamGetFrameOpen(handle, wrong.as_ptr().cast()).is_null());
            let reader = AVIStreamGetFrameOpen(handle, 1usize as *const BitmapInfoHeader);
            assert!(!reader.is_null());
            assert_eq!(AVIStreamRelease(handle), 1);
            assert!(AVIStreamGetFrame(reader, 2).is_null());
            let dib = AVIStreamGetFrame(reader, 3).cast::<u8>();
            assert!(!dib.is_null());
            assert_eq!(dib.add(14).cast::<u16>().read_unaligned(), 24);
            assert_eq!(std::slice::from_raw_parts(dib.add(40), 8), [0,0,0,255,255,255,0,0]);
            Arc::make_mut(&mut state.lock().unwrap().chunks[0].data).truncate(3);
            assert!(AVIStreamGetFrame(reader, 3).is_null());
            assert_eq!(AVIStreamGetFrameClose(reader), 0);
            assert_eq!(AVIStreamAddRef(handle), 0);
        }
    }

    #[test]
    fn movie_record_and_index_parsing_rejects_bad_bounds_and_wrong_ids() {
        assert_eq!(copy_avi_input(1usize as *const u8, i32::MAX as usize), Err(AVIERR_BADPARAM));
        assert_eq!(copy_avi_input(std::ptr::null(), 0), Ok(Vec::new()));
        let mut data = Vec::new();
        push_chunk(&mut data, *b"00pc", &[7]);
        push_chunk(&mut data, *b"01wb", &[1, 2]);
        let mut records = Vec::new();
        push_list(&mut records, *b"rec ", &data);
        let mut chunks = Vec::new();
        let mut ranges = Vec::new();
        parse_movi(&records, 100, &mut chunks, Some(&mut ranges)).unwrap();
        assert_eq!(ranges, [0..1]);
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            (chunks[0].stream_idx, chunks[0].payload_offset),
            (1, Some(130))
        );
        assert_eq!(chunks[0].data, [1, 2]);
        assert_eq!(
            parse_movi(&records, 0, &mut Vec::new(), None),
            Err(AVIERR_BADFORMAT)
        );
        assert_eq!(
            parse_movi(&records[..records.len() - 1], 0, &mut Vec::new(), Some(&mut ranges)),
            Err(AVIERR_BADFORMAT)
        );

        let stream = AviStreamData {
            fcc_handler: u32::from_le_bytes(*b"TEST"),
            dw_length: 2,
            ..AviStreamData::default()
        };
        let frame = |flags| AviChunk {
            stream_idx: 0,
            suffix: None,
            payload_offset: None,
            flags,
            data: Arc::new(vec![1]),
        };
        let mut raw = serialize_riff_avi(
            &[stream], &[frame(AVIIF_KEYFRAME), frame(0)], &metadata::Layout::default(), 0,
        ).unwrap();
        let index = raw.windows(4).position(|id| id == b"idx1").unwrap() + 8;
        raw[index..index + 32].rotate_left(16);
        let parsed = parse_riff_avi(&raw).unwrap();
        assert_eq!(parsed.idx1_count, 2);
        assert_eq!(
            (parsed.chunks[0].flags, parsed.chunks[1].flags),
            (AVIIF_KEYFRAME, 0)
        );
        raw[index + 16..index + 20].copy_from_slice(b"00pc");
        let parsed = parse_riff_avi(&raw).unwrap();
        assert_eq!(parsed.idx1_count, 1);
        assert_eq!(parsed.chunks[0].flags, 0);
        assert!(matches!(
            parse_riff_avi(&raw[..raw.len() - 1]),
            Err(AVIERR_BADFORMAT)
        ));
    }
}
