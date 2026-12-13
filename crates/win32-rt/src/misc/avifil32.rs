//! avifil32.dll: pure-Rust Video for Windows RIFF `AVI ` writer and reader
//! producing standard `RIFF`/`AVI ` (`hdrl`/`avih`/`strl`/`strh`/`strf`/`movi`/`idx1`)
//! files through `crate::path::to_host`.
//!
//! Stream and metadata contracts adapted from Wine 12.0-rc2,
//! dlls/avifil32/{api,avifile}.c and include/vfw.h.
//! Copyright 1999 Marcus Meissner, 2002-2003 Michael Günnewig.
//! LGPL-2.1-or-later. This implementation uses the existing native RIFF
//! reader and opaque stream handles. No external codec is used for raw reads.

mod frame;

use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

// The undecorated VfW entry points are the ANSI variants in avifil32.spec.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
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
const AVIERR_BADPARAM: i32 = 0x8004_406Au32 as i32;

const OF_WRITE: u32 = 0x0001;
const OF_READWRITE: u32 = 0x0002;
const OF_CREATE: u32 = 0x1000;

const AVIF_HASINDEX: u32 = 0x0000_0010;
const AVIF_ISINTERLEAVED: u32 = 0x0000_0100;
const AVIIF_KEYFRAME: u32 = 0x0000_0010;
const AVICOMPRESSF_VALID: u32 = 0x0000_0008;

const FCC_VIDS: u32 = u32::from_le_bytes(*b"vids");
const FCC_AUDS: u32 = u32::from_le_bytes(*b"auds");
const FCC_DIB: u32 = u32::from_le_bytes(*b"DIB ");
const FCC_RGB: u32 = u32::from_le_bytes(*b"RGB ");
const FCC_RAW: u32 = u32::from_le_bytes(*b"RAW ");

static AVI_INIT_REFS: AtomicU32 = AtomicU32::new(0);
static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x4156_0001);

fn alloc_handle() -> usize {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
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
    rc_frame: [i16; 4],
    name: String,
    // (file chunk index, byte offset in this stream). RIFF padding and other
    // interleaved streams are never included in the logical byte offset.
    index: Vec<(usize, u64)>,
    byte_length: u64,
    format: Vec<u8>,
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
            name: String::new(),
            index: Vec::new(),
            byte_length: 0,
            format: Vec::new(),
            width: 0,
            height: 0,
        }
    }
}

#[derive(Debug)]
struct AviChunk {
    stream_idx: usize,
    payload_offset: Option<u64>,
    flags: u32,
    data: Vec<u8>,
}

struct AviFileState {
    output: Option<std::fs::File>,
    writable: bool,
    dirty: bool,
    flags: u32,
    streams: Vec<AviStreamData>,
    chunks: Vec<AviChunk>,
}

impl AviFileState {
    fn flush_to_disk(&mut self) -> Result<(), i32> {
        if !self.writable || !self.dirty {
            return Ok(());
        }
        // Keep writing to the object that passed the guard at open, even if
        // its path is later exchanged for a symlink or another file.
        let file = self.output.as_mut().ok_or(AVIERR_FILEWRITE)?;
        if crate::path::is_protected_fd(file.as_raw_fd()) {
            return Err(AVIERR_FILEWRITE);
        }
        let bytes = serialize_riff_avi(&self.streams, &self.chunks);
        file.rewind()
            .and_then(|_| file.write_all(&bytes))
            .and_then(|_| file.set_len(bytes.len() as u64))
            .map_err(|_| AVIERR_FILEWRITE)?;
        self.dirty = false;
        Ok(())
    }
}

impl Drop for AviFileState {
    fn drop(&mut self) {
        let _ = self.flush_to_disk();
    }
}

struct AviFileEntry {
    refs: u32,
    state: Arc<Mutex<AviFileState>>,
}

struct AviStreamEntry {
    refs: u32,
    file: Arc<Mutex<AviFileState>>,
    stream_idx: usize,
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

/// Serialize streams and sample chunks into a valid RIFF `AVI ` container
/// containing `LIST hdrl` (`avih` + `LIST strl` (`strh` + `strf`)), `LIST movi`,
/// and `idx1`.
fn serialize_riff_avi(streams: &[AviStreamData], chunks: &[AviChunk]) -> Vec<u8> {
    let primary_video = streams.iter().find(|s| s.fcc_type == FCC_VIDS).or_else(|| streams.first());

    let microsec_per_frame = primary_video
        .map(|s| {
            if s.dw_rate > 0 && s.dw_scale > 0 {
                ((s.dw_scale as u64).saturating_mul(1_000_000) / (s.dw_rate as u64)).max(1) as u32
            } else {
                33_333
            }
        })
        .unwrap_or(33_333);

    let total_frames = primary_video.map(|s| s.dw_length).unwrap_or(0);
    let max_chunk_size = chunks
        .iter()
        .map(|c| c.data.len() as u32)
        .max()
        .or_else(|| streams.iter().map(|s| s.dw_suggested_buffer_size).max())
        .unwrap_or(0);

    let (width, height) = primary_video
        .map(|s| {
            let w = if s.width > 0 {
                s.width
            } else {
                (s.rc_frame[2] as i32 - s.rc_frame[0] as i32).max(0) as u32
            };
            let h = if s.height > 0 {
                s.height
            } else {
                (s.rc_frame[3] as i32 - s.rc_frame[1] as i32).max(0) as u32
            };
            (w, h)
        })
        .unwrap_or((0, 0));

    let max_bytes_per_sec = if microsec_per_frame > 0 {
        ((max_chunk_size as u64).saturating_mul(1_000_000) / (microsec_per_frame as u64))
            .min(u32::MAX as u64) as u32
    } else {
        0
    };

    // MainAVIHeader (`avih`, 56 bytes)
    let mut avih = Vec::with_capacity(56);
    avih.extend_from_slice(&microsec_per_frame.to_le_bytes());
    avih.extend_from_slice(&max_bytes_per_sec.to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes()); // dwPaddingGranularity
    avih.extend_from_slice(&(AVIF_HASINDEX | AVIF_ISINTERLEAVED).to_le_bytes());
    avih.extend_from_slice(&total_frames.to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes()); // dwInitialFrames
    avih.extend_from_slice(&(streams.len() as u32).to_le_bytes());
    avih.extend_from_slice(&max_chunk_size.to_le_bytes());
    avih.extend_from_slice(&width.to_le_bytes());
    avih.extend_from_slice(&height.to_le_bytes());
    avih.extend_from_slice(&[0u8; 16]); // dwReserved[4]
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
            strh.extend_from_slice(&coord.to_le_bytes());
        }
        debug_assert_eq!(strh.len(), 56);
        push_chunk(&mut strl_body, *b"strh", &strh);
        push_chunk(&mut strl_body, *b"strf", &s.format);
        if !s.name.is_empty() {
            let mut bytes = s.name.as_bytes().to_vec();
            bytes.push(0);
            push_chunk(&mut strl_body, *b"strn", &bytes);
        }
        push_list(&mut hdrl_body, *b"strl", &strl_body);
    }

    // `movi` body + `idx1` index
    let mut movi_body = Vec::new();
    let mut idx1_body = Vec::with_capacity(chunks.len() * 16);
    for c in chunks {
        let Some(stream) = streams.get(c.stream_idx) else {
            continue;
        };
        let ckid = stream_chunk_fourcc(c.stream_idx, stream);
        // Offset relative to the start of the "movi" FourCC (4 bytes before movi_body).
        let chunk_offset = (4 + movi_body.len()) as u32;
        push_chunk(&mut movi_body, ckid, &c.data);

        let idx_flags = if (c.flags & AVIIF_KEYFRAME) != 0 {
            AVIIF_KEYFRAME
        } else {
            0
        };
        idx1_body.extend_from_slice(&ckid);
        idx1_body.extend_from_slice(&idx_flags.to_le_bytes());
        idx1_body.extend_from_slice(&chunk_offset.to_le_bytes());
        idx1_body.extend_from_slice(&(c.data.len() as u32).to_le_bytes());
    }

    let mut avi_body = Vec::new();
    push_list(&mut avi_body, *b"hdrl", &hdrl_body);
    push_list(&mut avi_body, *b"movi", &movi_body);
    push_chunk(&mut avi_body, *b"idx1", &idx1_body);

    let mut out = Vec::with_capacity(12 + avi_body.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((4 + avi_body.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"AVI ");
    out.extend_from_slice(&avi_body);
    out
}

#[derive(Debug)]
struct ParsedAvi {
    flags: u32,
    streams: Vec<AviStreamData>,
    chunks: Vec<AviChunk>,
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

fn parse_strl_list(body: &[u8]) -> Option<AviStreamData> {
    let mut stream = AviStreamData::default();
    let mut got_strh = false;
    let mut pos = 0usize;
    while pos + 8 <= body.len() {
        let id = &body[pos..pos + 4];
        let sz = read_le_u32(body, pos + 4)? as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.checked_add(sz)?;
        if payload_end > body.len() {
            return None;
        }
        let payload = &body[payload_start..payload_end];
        if id == b"strh" && payload.len() >= 56 {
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
                read_le_i16(payload, 48)?,
                read_le_i16(payload, 50)?,
                read_le_i16(payload, 52)?,
                read_le_i16(payload, 54)?,
            ];
            got_strh = true;
        } else if id == b"strn" {
            let end = payload.iter().position(|&byte| byte == 0).unwrap_or(payload.len());
            stream.name = String::from_utf8_lossy(&payload[..end]).into_owned();
        } else if id == b"strf" {
            stream.format = payload.to_vec();
            if stream.fcc_type == FCC_VIDS && payload.len() >= 12 {
                stream.width = read_le_i32(payload, 4).unwrap_or(0).unsigned_abs();
                stream.height = read_le_i32(payload, 8).unwrap_or(0).unsigned_abs();
            }
        }
        pos = payload_end + (sz & 1);
    }
    got_strh.then_some(stream)
}

// An AVI movie can interleave streams either directly in movi or in
// record lists. Only one level of rec records is defined by the format.
fn parse_movi(body: &[u8], base: usize, chunks: &mut Vec<AviChunk>, records: bool) -> Result<(), i32> {
    let mut pos = 0;
    while pos + 8 <= body.len() {
        let id = &body[pos..pos + 4];
        let size = read_le_u32(body, pos + 4).ok_or(AVIERR_BADFORMAT)? as usize;
        let start = pos + 8;
        let end = start.checked_add(size).ok_or(AVIERR_BADFORMAT)?;
        let data = body.get(start..end).ok_or(AVIERR_BADFORMAT)?;
        if id == b"LIST" && data.starts_with(b"rec ") {
            if !records {
                return Err(AVIERR_BADFORMAT);
            }
            parse_movi(&data[4..], base + start + 4, chunks, false)?;
        } else if id[0].is_ascii_digit() && id[1].is_ascii_digit() && &id[2..] != b"pc" {
            let stream_idx = usize::from(id[0] - b'0') * 10 + usize::from(id[1] - b'0');
            chunks.push(AviChunk {
                stream_idx,
                payload_offset: Some((base + start) as u64),
                flags: if &id[2..] == b"db" || &id[2..] == b"wb" { AVIIF_KEYFRAME } else { 0 },
                data: data.to_vec(),
            });
        }
        pos = end + (size & 1);
    }
    Ok(())
}

fn parse_riff_avi(bytes: &[u8]) -> Result<ParsedAvi, i32> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"AVI " {
        return Err(AVIERR_BADFORMAT);
    }
    let riff_size = read_le_u32(bytes, 4).ok_or(AVIERR_BADFORMAT)? as usize;
    let end = 8usize.checked_add(riff_size).ok_or(AVIERR_BADFORMAT)?;
    if end < 12 || end > bytes.len() {
        return Err(AVIERR_BADFORMAT);
    }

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

    let mut pos = 12usize;
    while pos + 8 <= end {
        let id = &bytes[pos..pos + 4];
        let sz = read_le_u32(bytes, pos + 4).ok_or(AVIERR_BADFORMAT)? as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.checked_add(sz).ok_or(AVIERR_BADFORMAT)?;
        if payload_end > end {
            return Err(AVIERR_BADFORMAT);
        }
        let payload = &bytes[payload_start..payload_end];

        if id == b"LIST" && payload.len() >= 4 {
            let list_type = &payload[0..4];
            let list_body = &payload[4..];
            if list_type == b"hdrl" {
                let mut hpos = 0usize;
                while hpos + 8 <= list_body.len() {
                    let hid = &list_body[hpos..hpos + 4];
                    let hsz = read_le_u32(list_body, hpos + 4).ok_or(AVIERR_BADFORMAT)? as usize;
                    let hs = hpos + 8;
                    let he = hs.checked_add(hsz).ok_or(AVIERR_BADFORMAT)?;
                    if he > list_body.len() {
                        return Err(AVIERR_BADFORMAT);
                    }
                    let hp = &list_body[hs..he];
                    if hid == b"avih" && hp.len() >= 56 {
                        microsec_per_frame = read_le_u32(hp, 0).unwrap_or(0);
                        flags = read_le_u32(hp, 12).unwrap_or(0);
                        total_frames = read_le_u32(hp, 16).unwrap_or(0);
                        width = read_le_u32(hp, 32).unwrap_or(0);
                        height = read_le_u32(hp, 36).unwrap_or(0);
                        got_avih = true;
                    } else if hid == b"LIST" && hp.len() >= 4 && &hp[0..4] == b"strl" {
                        streams.push(parse_strl_list(&hp[4..]).ok_or(AVIERR_BADFORMAT)?);
                    }
                    hpos = he + (hsz & 1);
                }
            } else if list_type == b"movi" {
                movi_base = Some(payload_start);
                parse_movi(list_body, payload_start + 4, &mut chunks, true)?;
            }
        } else if id == b"idx1" {
            index = Some(payload);
        }

        pos = payload_end + (sz & 1);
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
                    idx1_count += 1;
                    break;
                }
            }
        }
    }
    if idx1_count == 0 {
        flags &= !AVIF_HASINDEX;
    }
    for (i, chunk) in chunks.iter().enumerate() {
        let stream = streams.get_mut(chunk.stream_idx).ok_or(AVIERR_BADFORMAT)?;
        stream.index.push((i, stream.byte_length));
        stream.byte_length += chunk.data.len() as u64;
    }
    for stream in &mut streams {
        if stream.fcc_type == FCC_VIDS && stream.rc_frame == [0; 4] {
            let w = if stream.width == 0 { width } else { stream.width };
            let h = if stream.height == 0 { height } else { stream.height };
            stream.rc_frame = [0, 0, w.min(i16::MAX as u32) as i16, h.min(i16::MAX as u32) as i16];
        }
    }
    Ok(ParsedAvi {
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

fn open_avi_file(win_path: &str, mode: u32) -> Result<usize, i32> {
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
    let mut file = std::fs::OpenOptions::new()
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
    let mut flags = AVIF_HASINDEX | AVIF_ISINTERLEAVED;
    let (streams, chunks, dirty) = if create {
        file.set_len(0).map_err(|_| AVIERR_FILEOPEN)?;
        (Vec::new(), Vec::new(), true)
    } else {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|_| AVIERR_FILEREAD)?;
        let parsed = parse_riff_avi(&bytes)?;
        log::debug!(
            "avifil32: parsed {:?} ({}x{}, {} frames, {} us/frame, {} idx1 entries)",
            host_path,
            parsed.width,
            parsed.height,
            parsed.total_frames,
            parsed.microsec_per_frame,
            parsed.idx1_count,
        );
        flags = parsed.flags;
        (parsed.streams, parsed.chunks, false)
    };

    let state = Arc::new(Mutex::new(AviFileState {
        output: writable.then_some(file),
        writable,
        dirty,
        flags,
        streams,
        chunks,
    }));
    let handle = alloc_handle();
    AVI_FILES
        .lock()
        .unwrap()
        .insert(handle, AviFileEntry { refs: 1, state });
    Ok(handle)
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

    let name = if wide {
        let text = (0..64)
            .map(|i| psi.add(76 + 2 * i).cast::<u16>().read_unaligned())
            .take_while(|&unit| unit != 0)
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&text)
    } else {
        let text = (0..64)
            .map(|i| psi.add(76 + i).read())
            .take_while(|&byte| byte != 0)
            .collect::<Vec<_>>();
        String::from_utf8_lossy(&text).into_owned()
    };
    AviStreamData {
        fcc_type: if fcc_type == 0 { FCC_VIDS } else { fcc_type },
        fcc_handler,
        dw_flags,
        w_priority,
        w_language,
        dw_scale: if dw_scale == 0 { 1 } else { dw_scale },
        dw_rate: if dw_rate == 0 { 30 } else { dw_rate },
        dw_start,
        // Creation bounds are reservation hints. Only written samples count.
        dw_length: 0,
        dw_initial_frames,
        dw_suggested_buffer_size: 0,
        dw_quality,
        dw_sample_size,
        rc_frame: [
            left.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            top.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            right.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            bottom.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        ],
        name,
        index: Vec::new(),
        byte_length: 0,
        format: Vec::new(),
        width: right.saturating_sub(left).max(0) as u32,
        height: bottom.saturating_sub(top).max(0) as u32,
    }
}

unsafe fn create_stream_common(pfile: usize, ppavi: *mut usize, psi: *const u8, wide: bool) -> i32 {
    if ppavi.is_null() || psi.is_null() {
        return AVIERR_BADPARAM;
    }
    std::ptr::write_unaligned(ppavi, 0);
    let file_state = {
        let files = AVI_FILES.lock().unwrap();
        let Some(entry) = files.get(&pfile) else {
            return AVIERR_BADHANDLE;
        };
        Arc::clone(&entry.state)
    };

    let info = parse_stream_info_header(psi, wide);
    let stream_idx = {
        let mut st = file_state.lock().unwrap();
        if !st.writable {
            return AVIERR_READONLY;
        }
        let idx = st.streams.len();
        if idx >= 100 {
            return AVIERR_UNSUPPORTED; // Classic AVI chunk identifiers use two decimal digits.
        }
        st.streams.push(info);
        st.dirty = true;
        idx
    };

    let shandle = alloc_handle();
    AVI_STREAMS.lock().unwrap().insert(
        shandle,
        AviStreamEntry {
            refs: 1,
            file: file_state,
            stream_idx,
        },
    );
    std::ptr::write_unaligned(ppavi, shandle);
    AVIERR_OK
}

pub unsafe extern "win64" fn AVIFileInit() {
    AVI_INIT_REFS.fetch_add(1, Ordering::Relaxed);
}

pub unsafe extern "win64" fn AVIFileExit() {
    let _ = AVI_INIT_REFS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
        Some(v.saturating_sub(1))
    });
}

const CLSID_AVI_FILE: crate::com::Guid = crate::com::guid("00020000-0000-0000-c000-000000000046");

unsafe fn native_handler(handler: *const u8) -> bool {
    crate::com::read_guid_from_bytes(handler).is_none_or(|clsid| clsid == CLSID_AVI_FILE)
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
    if !native_handler(pclsid_handler) {
        return AVIERR_UNSUPPORTED;
    }
    let win_path = crate::strings::from_ansi(sz_file);
    match open_avi_file(&win_path, mode) {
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
    if !native_handler(pclsid_handler) {
        return AVIERR_UNSUPPORTED;
    }
    let win_path = crate::strings::from_wide(sz_file);
    match open_avi_file(&win_path, mode) {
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
    Some(Arc::clone(&files.get(&handle)?.state))
}

fn with_stream<T>(
    handle: usize,
    read: impl FnOnce(&AviFileState, &AviStreamData) -> T,
) -> Option<T> {
    let (file, index) = {
        let streams = AVI_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
        let entry = streams.get(&handle)?;
        (Arc::clone(&entry.file), entry.stream_idx)
    };
    let state = file.lock().unwrap_or_else(|e| e.into_inner());
    Some(read(&state, state.streams.get(index)?))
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
        return AVIERR_BADHANDLE;
    };
    if out.is_null() || ordinal < 0 {
        return AVIERR_BADPARAM;
    }
    out.write_unaligned(0);
    let index = {
        let state = file.lock().unwrap_or_else(|e| e.into_inner());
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
    let mut streams = AVI_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    // Repeated lookups of a live IAVIStream return the same retained identity.
    if let Some((&handle, entry)) = streams
        .iter_mut()
        .filter(|(_, e)| e.stream_idx == stream_idx && Arc::ptr_eq(&e.file, &file))
        .min_by_key(|(&handle, _)| handle)
    {
        entry.refs = entry.refs.saturating_add(1);
        out.write_unaligned(handle);
    } else {
        let handle = alloc_handle();
        streams.insert(
            handle,
            AviStreamEntry {
                refs: 1,
                file,
                stream_idx,
            },
        );
        out.write_unaligned(handle);
    }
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
    // There is no dispatch to a custom COM file handler in this native reader.
    if !native_handler(handler) {
        return AVIERR_UNSUPPORTED;
    }
    let file = match open_avi_file(name, mode) {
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
    open_stream(
        out,
        &crate::strings::from_ansi(name),
        kind,
        ordinal,
        mode,
        handler,
    )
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
    open_stream(
        out,
        &crate::strings::from_wide(name),
        kind,
        ordinal,
        mode,
        handler,
    )
}

// AVIFILEINFO and AVISTREAMINFO both consist of a fixed header followed by
// a 64-character name. Win64 embeds RECT using four LONG fields, unlike
// the four signed 16-bit coordinates in an on-disk AVI stream header.
unsafe fn write_info(out: *mut u8, capacity: i32, wide: bool, header: &[u32], name: &str) -> i32 {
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
    if wide {
        for (slot, unit) in bytes[text_at..]
            .chunks_exact_mut(2)
            .zip(name.encode_utf16().take(63))
        {
            slot.copy_from_slice(&unit.to_le_bytes());
        }
    } else {
        let n = name.len().min(63);
        bytes[text_at..text_at + n].copy_from_slice(&name.as_bytes()[..n]);
    }
    let count = size.min(capacity as usize);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, count);
    if count < size {
        AVIERR_BUFFERTOOSMALL
    } else {
        AVIERR_OK
    }
}

unsafe fn file_info(file: usize, out: *mut u8, capacity: i32, wide: bool) -> i32 {
    let Some(file) = file_for(file) else {
        return AVIERR_BADHANDLE;
    };
    let state = file.lock().unwrap_or_else(|e| e.into_inner());
    let mut info = [0u32; 11];
    info[1] = state.flags;
    info[2] = 1 | if state.writable { 2 } else { 0 };
    info[3] = state.streams.len() as u32;
    if let Some(first) = state.streams.first() {
        info[7] = first.dw_scale;
        info[8] = first.dw_rate;
        info[9] = first.dw_length;
    }
    for s in &state.streams {
        info[4] = info[4].max(s.dw_suggested_buffer_size);
        if s.fcc_type == FCC_VIDS {
            let [left, top, right, bottom] = s.rc_frame.map(i32::from);
            info[5] = info[5].max(s.width).max((right - left).max(0) as u32);
            info[6] = info[6].max(s.height).max((bottom - top).max(0) as u32);
        }
        if s.dw_scale == 0 || s.dw_rate == 0 || info[7] == 0 {
            continue;
        }
        let size = if s.dw_sample_size == 0 {
            s.dw_suggested_buffer_size
        } else {
            s.dw_sample_size
        };
        let rate = (u64::from(size) * u64::from(s.dw_rate) + u64::from(s.dw_scale / 2))
            / u64::from(s.dw_scale);
        info[0] = info[0].saturating_add(rate.min(u64::from(u32::MAX)) as u32);
        let length = u128::from(s.dw_length) * u128::from(s.dw_scale) * u128::from(info[8])
            / (u128::from(s.dw_rate) * u128::from(info[7]));
        info[9] = info[9].max(length.min(u128::from(u32::MAX)) as u32);
    }
    write_info(out, capacity, wide, &info, "AVI")
}

pub unsafe extern "win64" fn AVIFileInfoA(file: usize, out: *mut u8, capacity: i32) -> i32 {
    file_info(file, out, capacity, false)
}

pub unsafe extern "win64" fn AVIFileInfoW(file: usize, out: *mut u8, capacity: i32) -> i32 {
    file_info(file, out, capacity, true)
}

unsafe fn stream_info(stream: usize, out: *mut u8, capacity: i32, wide: bool) -> i32 {
    with_stream(stream, |file, s| {
        let info = [
            s.fcc_type,
            s.fcc_handler,
            s.dw_flags,
            1 | if file.writable { 2 } else { 0 },
            u32::from(s.w_priority) | (u32::from(s.w_language) << 16),
            s.dw_scale,
            s.dw_rate,
            s.dw_start,
            s.dw_length,
            s.dw_initial_frames,
            s.dw_suggested_buffer_size,
            s.dw_quality,
            s.dw_sample_size,
            s.rc_frame[0] as u32,
            s.rc_frame[1] as u32,
            s.rc_frame[2] as u32,
            s.rc_frame[3] as u32,
            0,
            0,
        ];
        write_info(out, capacity, wide, &info, &s.name)
    })
    .unwrap_or(AVIERR_BADHANDLE)
}

pub unsafe extern "win64" fn AVIStreamInfoA(stream: usize, out: *mut u8, capacity: i32) -> i32 {
    stream_info(stream, out, capacity, false)
}

pub unsafe extern "win64" fn AVIStreamInfoW(stream: usize, out: *mut u8, capacity: i32) -> i32 {
    stream_info(stream, out, capacity, true)
}

pub unsafe extern "win64" fn AVIStreamStart(stream: usize) -> i32 {
    with_stream(stream, |_, s| s.dw_start as i32).unwrap_or(0)
}

pub unsafe extern "win64" fn AVIStreamLength(stream: usize) -> i32 {
    with_stream(stream, |_, s| s.dw_length as i32).unwrap_or(0)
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
    with_stream(stream, |_, s| convert_time(s, sample, true)).unwrap_or(-1)
}

pub unsafe extern "win64" fn AVIStreamTimeToSample(stream: usize, time_ms: i32) -> i32 {
    with_stream(stream, |_, s| convert_time(s, time_ms, false)).unwrap_or(-1)
}

pub unsafe extern "win64" fn AVIStreamReadFormat(
    stream: usize,
    position: i32,
    out: *mut u8,
    size: *mut i32,
) -> i32 {
    with_stream(stream, |_, s| {
        if size.is_null() {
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
        size.write_unaligned(required);
        if capacity <= 0 {
            return AVIERR_OK;
        }
        if s.dw_flags & 0x0001_0000 != 0 && i64::from(position) > i64::from(s.dw_start) {
            return AVIERR_UNSUPPORTED; // Per-sample palette changes are not decoded.
        }
        std::ptr::copy_nonoverlapping(s.format.as_ptr(), out, capacity.min(required) as usize);
        if capacity < required {
            AVIERR_BUFFERTOOSMALL
        } else {
            AVIERR_OK
        }
    })
    .unwrap_or(AVIERR_BADHANDLE)
}

pub unsafe extern "win64" fn AVIStreamGetFrameOpen(
    stream: usize,
    wanted: *const crate::misc::msvfw32::BitmapInfoHeader,
) -> *mut c_void {
    frame::open(stream, wanted)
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
    with_stream(stream, |file, s| {
        let report = |bytes: i32, samples: i32| {
            if !bytes_read.is_null() {
                bytes_read.write_unaligned(bytes);
            }
            if !samples_read.is_null() {
                samples_read.write_unaligned(samples);
            }
        };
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
        let count = match (samples, unit) {
            (-1, 0) => 1,
            (-1, size) => capacity as usize / size,
            (n, _) => n as usize,
        }
        .min(s.dw_length as usize - position);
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
        if buffer.is_null() {
            report(bytes as i32, count as i32);
            return AVIERR_OK;
        }
        let target = bytes.min(capacity as usize);
        let first = s
            .index
            .partition_point(|&(_, start)| start <= offset)
            .saturating_sub(1);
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
    .unwrap_or(AVIERR_BADHANDLE)
}

pub unsafe extern "win64" fn AVIStreamFindSample(stream: usize, position: i32, flags: u32) -> i32 {
    const FIND_NEXT: u32 = 1;
    const FIND_PREV: u32 = 4;
    const FIND_FROM_START: u32 = 8;
    const FIND_KEY: u32 = 0x10;
    const FIND_ANY: u32 = 0x20;
    let found = with_stream(stream, |file, s| -> Option<i32> {
        let forward = flags & (FIND_NEXT | FIND_FROM_START) != 0;
        if flags & (FIND_NEXT | FIND_PREV) == (FIND_NEXT | FIND_PREV) || flags & !0xf07d != 0 {
            return None;
        }
        let relative = if flags & FIND_FROM_START != 0 {
            0
        } else {
            u64::try_from(i64::from(position) - i64::from(s.dw_start)).ok()?
        };
        if relative >= u64::from(s.dw_length) {
            return None;
        }
        let unit = u64::from(s.dw_sample_size);
        let byte_pos = relative * unit;
        let mut slot = if unit == 0 {
            relative as usize
        } else {
            s.index
                .partition_point(|&(_, base)| base <= byte_pos)
                .checked_sub(1)?
        };
        let initial = slot;
        loop {
            let &(index, base) = s.index.get(slot)?;
            let chunk = &file.chunks[index];
            let matches = match flags & 0xf0 {
                0 => true,
                FIND_KEY => chunk.flags & AVIIF_KEYFRAME != 0,
                FIND_ANY => !chunk.data.is_empty(),
                _ => return None, // Palette change and unknown index kinds.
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
    found.flatten().unwrap_or(-1)
}

pub unsafe extern "win64" fn AVIMakeCompressedStream(
    pps_compressed: *mut usize,
    ps_source: usize,
    lp_options: *const u8,
    _pclsid_handler: *const u8,
) -> i32 {
    if pps_compressed.is_null() {
        return AVIERR_BADPARAM;
    }
    std::ptr::write_unaligned(pps_compressed, 0);

    let (file, stream_idx) = {
        let streams = AVI_STREAMS.lock().unwrap();
        let Some(entry) = streams.get(&ps_source) else {
            return AVIERR_BADHANDLE;
        };
        (Arc::clone(&entry.file), entry.stream_idx)
    };

    let handler = if lp_options.is_null() {
        FCC_DIB
    } else {
        std::ptr::read_unaligned(lp_options.add(4) as *const u32)
    };

    // Uncompressed RGB/DIB passthrough is supported directly; external binary codecs are unavailable.
    let uncompressed = handler == 0 || handler == FCC_DIB || handler == FCC_RGB || handler == FCC_RAW;
    if !uncompressed {
        return AVIERR_NOCOMPRESSOR;
    }

    {
        let mut st = file.lock().unwrap();
        if let Some(s) = st.streams.get_mut(stream_idx) {
            if s.fcc_type == FCC_VIDS {
                s.fcc_handler = if handler == 0 { FCC_DIB } else { handler };
            }
        }
    }

    let out_handle = alloc_handle();
    AVI_STREAMS.lock().unwrap().insert(
        out_handle,
        AviStreamEntry {
            refs: 1,
            file,
            stream_idx,
        },
    );
    std::ptr::write_unaligned(pps_compressed, out_handle);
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
    if lp_format.is_null() || cb_format <= 0 {
        return AVIERR_BADPARAM;
    }
    let (file, stream_idx) = {
        let streams = AVI_STREAMS.lock().unwrap();
        let Some(entry) = streams.get(&pavi) else {
            return AVIERR_BADHANDLE;
        };
        (Arc::clone(&entry.file), entry.stream_idx)
    };

    let mut st = file.lock().unwrap();
    if !st.writable {
        return AVIERR_READONLY;
    }
    let Some(stream) = st.streams.get_mut(stream_idx) else {
        return AVIERR_BADHANDLE;
    };
    if position < 0 {
        return AVIERR_BADPARAM;
    }
    let fmt = match copy_avi_input(lp_format, cb_format as usize) {
        Ok(fmt) => fmt,
        Err(hr) => return hr,
    };
    if !stream.format.is_empty() || !stream.index.is_empty() {
        // We only emit a single initial strf. Never retroactively change
        // the size or encoding of previously indexed samples.
        return if stream.format == fmt { AVIERR_OK } else { AVIERR_UNSUPPORTED };
    }
    if stream.fcc_type == FCC_AUDS {
        let Some(block_align) = read_le_u16(&fmt, 12) else {
            return AVIERR_BADFORMAT;
        };
        stream.dw_sample_size = u32::from(block_align);
    }
    if stream.fcc_type == FCC_VIDS && fmt.len() >= 12 {
        let w = read_le_i32(&fmt, 4).unwrap_or(0).unsigned_abs();
        let h = read_le_i32(&fmt, 8).unwrap_or(0).unsigned_abs();
        if w > 0 {
            stream.width = w;
            stream.rc_frame[2] = w.min(i16::MAX as u32) as i16;
        }
        if h > 0 {
            stream.height = h;
            stream.rc_frame[3] = h.min(i16::MAX as u32) as i16;
        }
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
    let (file, stream_idx) = {
        let streams = AVI_STREAMS.lock().unwrap();
        let Some(entry) = streams.get(&pavi) else {
            return AVIERR_BADHANDLE;
        };
        (Arc::clone(&entry.file), entry.stream_idx)
    };

    let mut st = file.lock().unwrap();
    if !st.writable {
        return AVIERR_READONLY;
    }
    let chunk_index = st.chunks.len();
    let Some(stream) = st.streams.get_mut(stream_idx) else {
        return AVIERR_BADHANDLE;
    };
    let n_samples = lsamples as u32;
    if stream.dw_sample_size == 0 {
        if n_samples > 1 {
            return AVIERR_UNSUPPORTED;
        }
    } else if u64::from(n_samples) * u64::from(stream.dw_sample_size) != cb_buffer as u64 {
        return AVIERR_BADPARAM;
    }
    if n_samples == 0 {
        return if cb_buffer == 0 { AVIERR_OK } else { AVIERR_BADPARAM };
    }
    let first = if stream.dw_length == 0 && start >= 0 { start as u32 } else { stream.dw_start };
    if start >= 0 && Some(start as u32) != first.checked_add(stream.dw_length) {
        return AVIERR_UNSUPPORTED; // Sequential appends only.
    }
    let Some(length) = stream.dw_length.checked_add(n_samples) else {
        return AVIERR_BADSIZE;
    };
    let data = match copy_avi_input(lp_buffer, cb_buffer as usize) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    stream.dw_start = first;
    stream.dw_length = length;
    stream.index.push((chunk_index, stream.byte_length));
    stream.byte_length += data.len() as u64;
    if (cb_buffer as u32) > stream.dw_suggested_buffer_size {
        stream.dw_suggested_buffer_size = cb_buffer as u32;
    }
    st.chunks.push(AviChunk {
        stream_idx,
        payload_offset: None,
        flags: dw_flags,
        data,
    });
    st.dirty = true;

    if !pl_samp_written.is_null() {
        std::ptr::write_unaligned(pl_samp_written, n_samples as i32);
    }
    if !pl_bytes_written.is_null() {
        std::ptr::write_unaligned(pl_bytes_written, cb_buffer);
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
    if let Some(entry) = removed {
        let _ = entry.state.lock().unwrap().flush_to_disk();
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
    if let Some(entry) = removed {
        let _ = entry.file.lock().unwrap().flush_to_disk();
    }
    0
}

pub unsafe extern "win64" fn AVISaveOptions(
    _hwnd: HWND,
    _ui_flags: u32,
    n_streams: i32,
    ppavi: *const usize,
    plp_options: *const *mut u8,
) -> BOOL {
    if n_streams <= 0 || plp_options.is_null() {
        return FALSE;
    }
    for i in 0..n_streams as usize {
        let opts = std::ptr::read_unaligned(plp_options.add(i));
        if opts.is_null() {
            continue;
        }
        let mut fcc_type = FCC_VIDS;
        if !ppavi.is_null() {
            let s = std::ptr::read_unaligned(ppavi.add(i));
            let streams = AVI_STREAMS.lock().unwrap();
            if let Some(entry) = streams.get(&s) {
                let st = entry.file.lock().unwrap();
                if let Some(sd) = st.streams.get(entry.stream_idx) {
                    fcc_type = sd.fcc_type;
                }
            }
        }
        std::ptr::write_unaligned(opts.add(0) as *mut u32, fcc_type);
        std::ptr::write_unaligned(
            opts.add(4) as *mut u32,
            if fcc_type == FCC_VIDS { FCC_DIB } else { 0 },
        );
        let flags = std::ptr::read_unaligned(opts.add(20) as *const u32);
        std::ptr::write_unaligned(opts.add(20) as *mut u32, flags | AVICOMPRESSF_VALID);
    }
    TRUE
}

pub unsafe extern "win64" fn AVISaveOptionsFree(n_streams: i32, plp_options: *const *mut u8) -> i32 {
    if n_streams <= 0 || plp_options.is_null() {
        return AVIERR_OK;
    }
    for i in 0..n_streams as usize {
        let opts = std::ptr::read_unaligned(plp_options.add(i));
        if opts.is_null() {
            continue;
        }
        let lp_format = std::ptr::read_unaligned(opts.add(24) as *const *mut c_void);
        if !lp_format.is_null() && crate::heap::is_ours(lp_format) {
            crate::heap::free(lp_format);
            std::ptr::write_unaligned(opts.add(24) as *mut usize, 0);
            std::ptr::write_unaligned(opts.add(32) as *mut u32, 0);
        }
        let lp_parms = std::ptr::read_unaligned(opts.add(40) as *const *mut c_void);
        if !lp_parms.is_null() && crate::heap::is_ours(lp_parms) {
            crate::heap::free(lp_parms);
            std::ptr::write_unaligned(opts.add(40) as *mut usize, 0);
            std::ptr::write_unaligned(opts.add(48) as *mut u32, 0);
        }
    }
    AVIERR_OK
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
            assert_eq!(parsed.chunks[0].data, frame0);
            assert_eq!(parsed.chunks[1].data, frame1);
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
            data,
            flags: AVIIF_KEYFRAME,
            payload_offset: None,
        };
        let raw = serialize_riff_avi(
            &[audio, video],
            &[
                chunk(0, vec![0, 1, 2, 3]),
                chunk(1, vec![0xa5, 0xa5, 0xa5]),
                chunk(0, vec![4, 5, 6, 7, 8, 9]),
            ],
        );
        let parsed = parse_riff_avi(&raw).unwrap();
        let file = alloc_handle();
        let state = Arc::new(Mutex::new(AviFileState {
            output: None,
            writable: false,
            dirty: false,
            flags: parsed.flags,
            streams: parsed.streams,
            chunks: parsed.chunks,
        }));
        AVI_FILES
            .lock()
            .unwrap()
            .insert(file, AviFileEntry { refs: 1, state });
        unsafe {
            use std::ptr::null_mut;
            let mut stream = 0;
            assert_eq!(AVIFileGetStream(file, &mut stream, 0, 1), AVIERR_OK);
            assert_eq!(AVIStreamLength(stream), 1);
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(
                AVIFileGetStream(file, &mut stream, FCC_AUDS, 1),
                AVIERR_NODATA
            );
            assert_eq!(stream, 0);
            assert_eq!(AVIFileGetStream(file, &mut stream, FCC_AUDS, 0), AVIERR_OK);
            assert_eq!(AVIFileRelease(file), 0);
            assert_eq!((AVIStreamStart(stream), AVIStreamLength(stream)), (3, 5));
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
            output: None, writable: false, dirty: false, flags: 0,
            streams: vec![stream],
            chunks: vec![AviChunk { stream_idx: 0, payload_offset: None,
                flags: AVIIF_KEYFRAME, data: vec![16,128,235,128] }],
        }));
        let handle = alloc_handle();
        AVI_STREAMS.lock().unwrap().insert(handle,
            AviStreamEntry { refs: 1, file: state.clone(), stream_idx: 0 });
        unsafe {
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
            state.lock().unwrap().chunks[0].data.truncate(3);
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
        parse_movi(&records, 100, &mut chunks, true).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            (chunks[0].stream_idx, chunks[0].payload_offset),
            (1, Some(130))
        );
        assert_eq!(chunks[0].data, [1, 2]);
        assert_eq!(
            parse_movi(&records, 0, &mut Vec::new(), false),
            Err(AVIERR_BADFORMAT)
        );
        assert_eq!(
            parse_movi(&records[..records.len() - 1], 0, &mut Vec::new(), true),
            Err(AVIERR_BADFORMAT)
        );

        let stream = AviStreamData {
            fcc_handler: u32::from_le_bytes(*b"TEST"),
            dw_length: 2,
            ..AviStreamData::default()
        };
        let frame = |flags| AviChunk {
            stream_idx: 0,
            payload_offset: None,
            flags,
            data: vec![1],
        };
        let mut raw = serialize_riff_avi(&[stream], &[frame(AVIIF_KEYFRAME), frame(0)]);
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
