//! Seekable local WAVE, MPEG Layer III, ADTS and ISO media file sources.
//! AVI and ASF share this source implementation through the indexed stream API.
//! Source event transitions adapted
//! from Wine 12.0-rc2 dlls/winegstreamer/media_source.c, Copyright 2020 Derek
//! Lesho and 2020 Zebediah Figura for CodeWeavers, LGPL-2.1-or-later.
//! Parsing and sample reads use IMFByteStream directly. No audio device is opened.

mod elementary;
mod indexed;
mod isobmff;
mod movie;

pub(crate) use indexed::{open_indexed_stream, IndexedSample, IndexedStream};
use indexed::{Input, Timeline, Transform};

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_slot, com_call_slot_raw, guid, read_guid, register_vtable_once, write_null_out,
    ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_BYTESTREAM_NOT_SEEKABLE, MF_E_END_OF_STREAM, MF_E_INVALIDSTREAMNUMBER,
    MF_E_INVALID_FILE_FORMAT, MF_E_INVALID_POSITION, MF_E_INVALID_STATE_TRANSITION,
    MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, MF_E_MEDIA_SOURCE_WRONGSTATE, MF_E_NOTACCEPTING,
    MF_E_SHUTDOWN, MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_E_UNSUPPORTED_TIME_FORMAT,
};
use crate::misc::mfplat::format_helpers::{MF_AUDIO_FORMAT_FLOAT, MF_AUDIO_FORMAT_PCM};
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, MFCreateEventQueue, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreatePresentationDescriptor, MFCreateSample, MFCreateStreamDescriptor,
    MFInitMediaTypeFromWaveFormatEx, E_UNEXPECTED,
};
use crate::misc::mfreadwrite::MFSampleExtension_CleanPoint;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::source_reader::{
    ME_SOURCE_SEEKED, ME_SOURCE_STARTED, ME_STREAM_SEEKED, ME_STREAM_STARTED,
};
use super::{
    check_hr, receive_com, IID_IMFMediaSource, IID_IMFMediaStream, ME_END_OF_PRESENTATION,
    ME_END_OF_STREAM, ME_MEDIA_SAMPLE, ME_NEW_STREAM, ME_SOURCE_PAUSED, ME_SOURCE_STOPPED,
    ME_STREAM_PAUSED, ME_STREAM_STOPPED, ME_UPDATED_STREAM,
};

const DURATION: Guid = guid("6c990d33-bb8e-477a-8598-0d5d96fcd88a");
const FILE_SIZE: Guid = guid("6c990d34-bb8e-477a-8598-0d5d96fcd88a");
const MIME_TYPE: Guid = guid("6c990d37-bb8e-477a-8598-0d5d96fcd88a");
const TOKEN: Guid = guid("8294da66-f328-4805-b551-00deb4c57a61");
const DISCONTINUITY: Guid = guid("9cdf01d9-a0f0-43ba-b077-eaa06cbd728a");
const DECODE_TIMESTAMP: Guid = guid("73a954d4-09e2-4861-befc-94bd97c08e6e");
const TICKS: u64 = 10_000_000;

struct AudioFile {
    format: Vec<u8>,
    file_length: u64,
    frame_count: u64,
    sample_rate: u64,
    mime: &'static str,
    layout: Layout,
}

enum Layout {
    Linear { data_start: u64, block_align: u64 },
    Packets(elementary::Index),
}

struct Packet {
    offset: u64,
    length: u32,
    frames: u64,
    clean: bool,
}

impl AudioFile {
    fn time(&self, frame: u64) -> u64 {
        (u128::from(frame) * u128::from(TICKS) / u128::from(self.sample_rate)).min(i64::MAX as u128)
            as u64
    }

    fn seek(&self, timestamp: i64) -> Result<u64, HRESULT> {
        if timestamp < 0 || timestamp as u64 > self.time(self.frame_count) {
            return Err(MF_E_INVALID_POSITION);
        }
        let ticks = timestamp as u128;
        let rate = u128::from(self.sample_rate);
        let units = u128::from(TICKS);
        match &self.layout {
            // First PCM frame at or after the requested time, inverting
            // the floor in time(), including non-integral frame periods.
            Layout::Linear { .. } => Ok((ticks * rate)
                .div_ceil(units)
                .min(u128::from(self.frame_count)) as u64),
            Layout::Packets(index) => {
                // Last compressed packet at or before the requested time.
                let frame = ((ticks + 1) * rate - 1) / units;
                Ok(if frame >= u128::from(self.frame_count) {
                    self.frame_count
                } else {
                    index.seek(frame as u64)
                })
            }
        }
    }

    fn packet(&self, frame: u64) -> Packet {
        match &self.layout {
            Layout::Packets(index) => index.packet(frame),
            Layout::Linear {
                data_start,
                block_align,
            } => {
                // About 50 ms per sample. Bound memory for unusual block sizes.
                let chunk = (self.sample_rate / 20).clamp(1, 1_048_576 / block_align);
                let frames = (self.frame_count - frame).min(chunk);
                Packet {
                    offset: data_start + frame * block_align,
                    length: (frames * block_align) as u32,
                    frames,
                    clean: true,
                }
            }
        }
    }
}

unsafe fn read_at(stream: *mut c_void, offset: u64, dst: &mut [u8]) -> Result<(), HRESULT> {
    check_hr(com_call_slot(stream, 7, offset, 0, 0))?;
    let mut remaining = dst;
    while !remaining.is_empty() {
        let mut count = 0u32;
        check_hr(com_call_slot(
            stream,
            9,
            remaining.as_mut_ptr() as u64,
            remaining.len() as u64,
            (&mut count as *mut u32) as u64,
        ))?;
        if count == 0 || count as usize > remaining.len() {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        remaining = &mut remaining[count as usize..];
    }
    Ok(())
}

fn word(bytes: &[u8], start: usize) -> u16 {
    u16::from_le_bytes([bytes[start], bytes[start + 1]])
}

fn dword(bytes: &[u8], start: usize) -> u32 {
    u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
}

fn parse_format(
    mut format: Vec<u8>,
    file_length: u64,
    data_start: u64,
    data_size: u64,
) -> Result<AudioFile, HRESULT> {
    if format.len() == 16 {
        // PCMWAVEFORMAT lacks WAVEFORMATEX.cbSize.
        format.extend_from_slice(&[0, 0]);
    }
    if format.len() < 18 || usize::from(word(&format, 16)) + 18 > format.len() {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let subtype = match word(&format, 0) {
        1 => MF_AUDIO_FORMAT_PCM,
        3 => MF_AUDIO_FORMAT_FLOAT,
        0xfffe if word(&format, 16) >= 22 => {
            let valid_bits = word(&format, 18);
            if valid_bits > word(&format, 14) {
                return Err(MF_E_INVALID_FILE_FORMAT);
            }
            unsafe { format.as_ptr().add(24).cast::<Guid>().read_unaligned() }
        }
        0xfffe => return Err(MF_E_INVALID_FILE_FORMAT),
        _ => return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE),
    };
    let channels = u64::from(word(&format, 2));
    let sample_rate = u64::from(dword(&format, 4));
    let bytes_per_sec = u64::from(dword(&format, 8));
    let block_align = u64::from(word(&format, 12));
    let bits = word(&format, 14);
    if !(subtype == MF_AUDIO_FORMAT_PCM && matches!(bits, 8 | 16 | 24 | 32)
        || subtype == MF_AUDIO_FORMAT_FLOAT && matches!(bits, 32 | 64))
    {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    if sample_rate == 0
        || channels == 0
        || block_align != channels * u64::from(bits / 8)
        || bytes_per_sec != sample_rate * block_align
        || data_size % block_align != 0
    {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    Ok(AudioFile {
        format,
        file_length,
        frame_count: data_size / block_align,
        sample_rate,
        mime: "audio/wav",
        layout: Layout::Linear {
            data_start,
            block_align,
        },
    })
}

enum File {
    Audio(AudioFile),
    Movie(u64, isobmff::Movie),
    Avi,
    Asf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Handler {
    Auto,
    Wave,
    Mp3,
    Mpeg4,
}

unsafe fn parse(stream: *mut c_void, handler: Handler) -> Result<File, HRESULT> {
    let mut length = 0u64;
    check_hr(com_call_slot(
        stream,
        4,
        (&mut length as *mut u64) as u64,
        0,
        0,
    ))?;
    if length < 2 {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    let mut header = [0u8; 16];
    read_at(stream, 0, &mut header[..length.min(16) as usize])?;
    if handler == Handler::Auto && header == crate::misc::wmasf::ASF_HEADER_OBJECT.to_bytes() {
        return Ok(File::Asf);
    }
    if handler == Handler::Auto && &header[0..4] == b"RIFF" && &header[8..12] == b"AVI " {
        return Ok(File::Avi);
    }
    if matches!(handler, Handler::Auto | Handler::Mpeg4) && isobmff::recognizes(&header) {
        let movie = isobmff::parse(length, |offset, buf| read_at(stream, offset, buf))
            .inspect_err(|hr| {
                if *hr == MF_E_UNSUPPORTED_BYTESTREAM_TYPE {
                    log::warn!(target: "mf", "Unsupported MPEG-4 track, edit list or codec configuration");
                }
            })?;
        return Ok(File::Movie(length, movie));
    }
    if matches!(handler, Handler::Auto | Handler::Mp3)
        && (header[0] == 0xff || header.starts_with(b"ID3"))
    {
        let audio = elementary::parse(stream, length)?;
        if handler == Handler::Mp3 && audio.mime != "audio/mpeg" {
            return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
        }
        return Ok(File::Audio(audio));
    }
    if !matches!(handler, Handler::Auto | Handler::Wave)
        || &header[0..4] != b"RIFF"
        || &header[8..12] != b"WAVE"
    {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    let end = u64::from(dword(&header, 4)) + 8;
    if end > length {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let mut offset = 12u64;
    let mut format = None;
    let mut data = None;
    // RIFF offsets are evaluated as u64. Unknown chunks are skipped without
    // allocating their payload, including JUNK and LIST with odd-byte padding.
    while offset + 8 <= end {
        let mut chunk = [0u8; 8];
        read_at(stream, offset, &mut chunk)?;
        offset += 8;
        let size = u64::from(dword(&chunk, 4));
        if offset + size > end {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        match &chunk[..4] {
            b"fmt " if format.is_none() => {
                if !(16..=65553).contains(&size) {
                    return Err(MF_E_INVALID_FILE_FORMAT);
                }
                let mut bytes = vec![0; size as usize];
                read_at(stream, offset, &mut bytes)?;
                format = Some(bytes);
            }
            b"data" if data.is_none() => data = Some((offset, size)),
            _ => {}
        }
        if let (Some((start, size)), Some(_)) = (data, format.as_ref()) {
            return parse_format(format.take().unwrap(), length, start, size).map(File::Audio);
        }
        offset += size + (size & 1);
    }
    Err(MF_E_INVALID_FILE_FORMAT)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Stopped,
    Started,
    Paused,
    Shutdown,
}

#[derive(Default)]
struct StreamState {
    frame: u64,
    selected: bool,
    announced: bool,
    discontinuity: bool,
    eos: bool,
}

struct State {
    phase: Phase,
    streams: Vec<StreamState>,
    reading: bool,
}

// IMFMediaSource and IMFMediaStream each expose their own canonical IUnknown.
// They share one lifetime so GetMediaSource and repeated Start calls return
// stable identities without a source <-> stream reference cycle.
#[repr(C)]
struct Endpoint {
    vtable: *const usize,
    parent: *mut Source,
    events: ComPtr,
    index: Option<usize>,
}

struct Stream {
    endpoint: Endpoint,
    id: u32,
    descriptor: ComPtr,
    timeline: Timeline,
    transform: Option<Transform>,
}

#[repr(C)]
struct Source {
    source: Endpoint,
    streams: Box<[Stream]>,
    refs: AtomicU32,
    byte_stream: ComPtr,
    descriptor: ComPtr,
    duration: i64,
    state: Mutex<State>,
}

impl Endpoint {
    unsafe fn queue(
        &self,
        slot: usize,
        event: u32,
        ext: *const Guid,
        status: HRESULT,
        value: u64,
    ) -> HRESULT {
        com_call_slot_raw(
            self.events.as_ptr(),
            slot,
            &[event as u64, ext as u64, status as u32 as u64, value],
        )
        .map_or(E_UNEXPECTED, |hr| hr as HRESULT)
    }

    unsafe fn event(&self, event: u32, value: *const u8) -> HRESULT {
        self.queue(7, event, &Guid::ZERO, S_OK, value as u64)
    }

    unsafe fn object_event(&self, event: u32, object: *mut c_void) -> HRESULT {
        self.queue(8, event, &Guid::ZERO, S_OK, object as u64)
    }
}

impl Source {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn sample(
        &self,
        stream: &Stream,
        frame: u64,
        packet: &Packet,
        token: *mut c_void,
        discontinuity: bool,
    ) -> Result<ComPtr, HRESULT> {
        let Packet {
            length,
            offset,
            frames,
            clean,
        } = *packet;
        let converted = if let Some(transform) = &stream.transform {
            let mut raw = vec![0u8; length as usize];
            read_at(self.byte_stream.as_ptr(), offset, &mut raw)?;
            Some(transform(&raw, clean)?)
        } else {
            None
        };
        let length = match &converted {
            Some(bytes) => u32::try_from(bytes.len()).map_err(|_| MF_E_INVALID_FILE_FORMAT)?,
            None => length,
        };
        let buffer = receive_com(|p| MFCreateMemoryBuffer(length, p))?;
        let mut data = null_mut::<u8>();
        check_hr(com_call_slot(
            buffer.as_ptr(),
            3,
            (&mut data as *mut *mut u8) as u64,
            0,
            0,
        ))?;
        let read = if data.is_null() {
            Err(E_UNEXPECTED)
        } else if let Some(bytes) = &converted {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            Ok(())
        } else {
            read_at(
                self.byte_stream.as_ptr(),
                offset,
                std::slice::from_raw_parts_mut(data, length as usize),
            )
        };
        let unlock = com_call_slot(buffer.as_ptr(), 4, 0, 0, 0);
        read?;
        check_hr(unlock)?;
        check_hr(com_call_slot(buffer.as_ptr(), 6, length as u64, 0, 0))?;
        let sample = receive_com(|out| MFCreateSample(out))?;
        let ptr = sample.as_ptr();
        let (time, duration, decode_time) = stream.timeline.timing(frame, frames);
        check_hr(com_call_slot(ptr, 42, buffer.as_usize() as u64, 0, 0))?;
        check_hr(com_call_slot(ptr, 36, time as u64, 0, 0))?;
        check_hr(com_call_slot(ptr, 38, duration as u64, 0, 0))?;
        if let Some(dts) = decode_time {
            check_hr(com_call_slot(
                ptr,
                22,
                &DECODE_TIMESTAMP as *const Guid as u64,
                dts as u64,
                0,
            ))?;
        }
        check_hr(com_call_slot(
            ptr,
            21,
            &MFSampleExtension_CleanPoint as *const Guid as u64,
            u64::from(clean),
            0,
        ))?;
        if discontinuity {
            check_hr(com_call_slot(
                ptr,
                21,
                &DISCONTINUITY as *const Guid as u64,
                1,
                0,
            ))?;
        }
        if !token.is_null() {
            check_hr(com_call_slot(
                ptr,
                27,
                &TOKEN as *const Guid as u64,
                token as u64,
                0,
            ))?;
        }
        Ok(sample)
    }
}

unsafe extern "win64" fn query(
    this: *mut Endpoint,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let iid = iid.read_unaligned();
    let own = if (*this).index.is_some() {
        IID_IMFMediaStream
    } else {
        IID_IMFMediaSource
    };
    if iid != IID_IUnknown && iid != IID_IMFMediaEventGenerator && iid != own {
        return E_NOINTERFACE;
    }
    add_ref(this);
    out.write_unaligned(this.cast());
    S_OK
}

unsafe extern "win64" fn add_ref(this: *mut Endpoint) -> u32 {
    (*(*this).parent).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn release(this: *mut Endpoint) -> u32 {
    let source = (*this).parent;
    let count = (*source).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if count == 0 {
        drop(Box::from_raw(source));
    }
    count
}

unsafe extern "win64" fn get_event(
    this: *mut Endpoint,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    com_call_slot((*this).events.as_ptr(), 3, flags as u64, out as u64, 0)
}

unsafe extern "win64" fn begin_event(
    this: *mut Endpoint,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    com_call_slot((*this).events.as_ptr(), 4, callback as u64, state as u64, 0)
}

unsafe extern "win64" fn end_event(
    this: *mut Endpoint,
    result: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    com_call_slot((*this).events.as_ptr(), 5, result as u64, out as u64, 0)
}

unsafe extern "win64" fn queue_event(
    this: *mut Endpoint,
    event: u32,
    extended: *const Guid,
    status: HRESULT,
    value: *const u8,
) -> HRESULT {
    (*this).queue(7, event, extended, status, value as u64)
}

unsafe extern "win64" fn characteristics(this: *mut Endpoint, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if (*(*this).parent).state().phase == Phase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    out.write_unaligned(0x02 | 0x04 | 0x80); // seekable, pausable, local
    S_OK
}

unsafe extern "win64" fn presentation(this: *mut Endpoint, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let source = &*(*this).parent;
    if source.state().phase == Phase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    com_call_slot(source.descriptor.as_ptr(), 37, out as u64, 0, 0)
}

unsafe fn validate_selected(source: &Source, pd: *mut c_void) -> Result<Vec<bool>, HRESULT> {
    let mut count = 0u32;
    check_hr(com_call_slot(pd, 33, (&mut count as *mut u32) as u64, 0, 0))?;
    if count as usize != source.streams.len() {
        return Err(E_INVALIDARG);
    }
    let mut selected = Vec::with_capacity(count as usize);
    for (i, stream) in source.streams.iter().enumerate() {
        let mut flag = 0i32;
        let sd = receive_com(|out| {
            com_call_slot(pd, 34, i as u64, (&mut flag as *mut i32) as u64, out as u64)
        })?;
        let mut id = 0u32;
        check_hr(com_call_slot(
            sd.as_ptr(),
            33,
            &mut id as *mut _ as u64,
            0,
            0,
        ))?;
        if id != stream.id {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        selected.push(flag != 0);
    }
    if !selected.iter().any(|v| *v) {
        return Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
    }
    Ok(selected)
}

fn time_variant(position: i64) -> [u8; 24] {
    let mut value = [0u8; 24];
    value[0] = 20; // VT_I8
    value[8..16].copy_from_slice(&position.to_le_bytes());
    value
}

unsafe extern "win64" fn start(
    this: *mut Endpoint,
    pd: *mut c_void,
    format: *const Guid,
    position: *const u8,
) -> HRESULT {
    if pd.is_null() || position.is_null() {
        return E_POINTER;
    }
    let source = &*(*this).parent;
    if source.state().phase == Phase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    if read_guid(format).is_some_and(|value| value != Guid::ZERO) {
        return MF_E_UNSUPPORTED_TIME_FORMAT;
    }
    let target = match position.cast::<u16>().read_unaligned() {
        0 => None,
        20 => {
            let ts = position.add(8).cast::<i64>().read_unaligned();
            if ts < 0 || ts > source.duration {
                return MF_E_INVALID_POSITION;
            }
            Some(ts)
        }
        _ => return MF_E_INVALID_POSITION,
    };
    let selected = match validate_selected(source, pd) {
        Ok(selected) => selected,
        Err(hr) => return hr,
    };
    let (updates, seek, current) = {
        let mut st = source.state();
        if st.phase == Phase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.reading {
            return MF_E_NOTACCEPTING;
        }
        let starting = st.phase == Phase::Stopped;
        let current = target.unwrap_or_else(|| {
            if starting {
                return 0;
            }
            st.streams
                .iter()
                .zip(&source.streams)
                .filter(|(state, _)| state.selected && !state.eos)
                .map(|(state, stream)| stream.timeline.time(state.frame))
                .min()
                .unwrap_or(0)
                .max(0)
        });
        let mut updates = Vec::new();
        for (i, state) in st.streams.iter_mut().enumerate() {
            if !selected[i] {
                state.selected = false;
                continue;
            }
            let timeline = &source.streams[i].timeline;
            if starting || target.is_some() || !state.selected {
                state.frame = timeline.seek(current);
                state.discontinuity = true;
                state.eos = false;
            }
            updates.push((i, !state.announced, timeline.time(state.frame)));
            state.selected = true;
            state.announced = true;
        }
        st.phase = Phase::Started;
        (updates, !starting && target.is_some(), current)
    };
    for (i, new_stream, actual) in updates {
        let endpoint = &source.streams[i].endpoint;
        let hr = source.source.object_event(
            if new_stream {
                ME_NEW_STREAM
            } else {
                ME_UPDATED_STREAM
            },
            (endpoint as *const Endpoint).cast_mut().cast(),
        );
        if hr < 0 {
            return hr;
        }
        let time = time_variant(actual);
        let hr = endpoint.event(
            if seek {
                ME_STREAM_SEEKED
            } else {
                ME_STREAM_STARTED
            },
            time.as_ptr(),
        );
        if hr < 0 {
            return hr;
        }
    }
    source.source.event(
        if seek {
            ME_SOURCE_SEEKED
        } else {
            ME_SOURCE_STARTED
        },
        time_variant(current).as_ptr(),
    )
}

unsafe fn change_phase(
    this: *mut Endpoint,
    next: Phase,
    stream_event: u32,
    source_event: u32,
) -> HRESULT {
    let source = &*(*this).parent;
    let announced = {
        let mut st = source.state();
        if st.phase == Phase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.reading {
            return MF_E_NOTACCEPTING;
        }
        if next == Phase::Paused && st.phase != Phase::Started {
            return MF_E_INVALID_STATE_TRANSITION;
        }
        st.phase = next;
        st.streams
            .iter()
            .enumerate()
            .filter_map(|(i, state)| (state.selected && state.announced).then_some(i))
            .collect::<Vec<_>>()
    };
    for i in announced {
        let hr = source.streams[i].endpoint.event(stream_event, null());
        if hr < 0 {
            return hr;
        }
    }
    source.source.event(source_event, null())
}

unsafe extern "win64" fn stop(this: *mut Endpoint) -> HRESULT {
    change_phase(this, Phase::Stopped, ME_STREAM_STOPPED, ME_SOURCE_STOPPED)
}

unsafe extern "win64" fn pause(this: *mut Endpoint) -> HRESULT {
    change_phase(this, Phase::Paused, ME_STREAM_PAUSED, ME_SOURCE_PAUSED)
}

unsafe extern "win64" fn shutdown(this: *mut Endpoint) -> HRESULT {
    let source = &*(*this).parent;
    {
        let mut st = source.state();
        if st.phase == Phase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        st.phase = Phase::Shutdown;
    }
    // An event subscription can retain any endpoint. Detach every queue
    // before closing the shared byte stream, outside the state lock.
    let _ = com_call_slot(source.source.events.as_ptr(), 9, 0, 0, 0);
    for stream in &source.streams {
        let _ = com_call_slot(stream.endpoint.events.as_ptr(), 9, 0, 0, 0);
    }
    let _ = com_call_slot(source.byte_stream.as_ptr(), 17, 0, 0, 0);
    S_OK
}

unsafe extern "win64" fn parent_source(this: *mut Endpoint, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if (*(*this).parent).state().phase == Phase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    let endpoint = std::ptr::addr_of_mut!((*(*this).parent).source);
    add_ref(endpoint);
    out.write_unaligned(endpoint.cast());
    S_OK
}

unsafe extern "win64" fn stream_descriptor(this: *mut Endpoint, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let source = &*(*this).parent;
    if source.state().phase == Phase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    let Some(index) = (*this).index else {
        return E_INVALIDARG;
    };
    out.write_unaligned(source.streams[index].descriptor.clone().into_raw());
    S_OK
}

unsafe extern "win64" fn request_sample(this: *mut Endpoint, token: *mut c_void) -> HRESULT {
    let source = &*(*this).parent;
    let Some(index) = (*this).index else {
        return E_INVALIDARG;
    };
    let stream = &source.streams[index];
    let (frame, discontinuity) = {
        let mut st = source.state();
        if st.phase == Phase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.phase != Phase::Started || !st.streams[index].selected {
            return MF_E_MEDIA_SOURCE_WRONGSTATE;
        }
        if st.streams[index].eos {
            return MF_E_END_OF_STREAM;
        }
        // SetCurrentPosition and Read form one operation on the shared
        // stream. Never hold the Rust state lock across those guest calls.
        if st.reading {
            return MF_E_NOTACCEPTING;
        }
        if st.streams[index].frame == stream.timeline.len() {
            st.streams[index].eos = true;
            let end = st.streams.iter().all(|state| !state.selected || state.eos);
            drop(st);
            let hr = stream.endpoint.event(ME_END_OF_STREAM, null());
            if hr < 0 || !end {
                return hr;
            }
            return source.source.event(ME_END_OF_PRESENTATION, null());
        }
        st.reading = true;
        let state = &st.streams[index];
        (state.frame, state.discontinuity)
    };
    let packet = stream.timeline.packet(frame);
    let result = source.sample(stream, frame, &packet, token, discontinuity);
    {
        let mut st = source.state();
        st.reading = false;
        if st.phase == Phase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        if result.is_ok() {
            st.streams[index].frame += packet.frames;
            st.streams[index].discontinuity = false;
        }
    }
    match result {
        Ok(sample) => stream
            .endpoint
            .object_event(ME_MEDIA_SAMPLE, sample.as_ptr()),
        Err(hr) => hr,
    }
}

fn source_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            get_event as *const () as usize,
            begin_event as *const () as usize,
            end_event as *const () as usize,
            queue_event as *const () as usize,
            characteristics as *const () as usize,
            presentation as *const () as usize,
            start as *const () as usize,
            stop as *const () as usize,
            pause as *const () as usize,
            shutdown as *const () as usize,
        ]
    })
}

fn stream_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            get_event as *const () as usize,
            begin_event as *const () as usize,
            end_event as *const () as usize,
            queue_event as *const () as usize,
            parent_source as *const () as usize,
            stream_descriptor as *const () as usize,
            request_sample as *const () as usize,
        ]
    })
}

pub(super) unsafe fn open(stream: &ComPtr) -> Result<ComPtr, HRESULT> {
    open_type(stream, Handler::Auto)
}

pub(crate) unsafe fn open_mp4_stream(stream: *mut c_void) -> Result<ComPtr, HRESULT> {
    let stream = ComPtr::retain(stream).ok_or(E_POINTER)?;
    open_type(&stream, Handler::Mpeg4)
}

pub(super) unsafe fn open_type(stream: &ComPtr, handler: Handler) -> Result<ComPtr, HRESULT> {
    let bs = stream.as_ptr();
    let mut caps = 0u32;
    check_hr(com_call_slot(bs, 3, (&mut caps as *mut u32) as u64, 0, 0))?;
    if caps & 1 == 0 {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    if caps & 4 == 0 {
        return Err(MF_E_BYTESTREAM_NOT_SEEKABLE);
    }
    let mut saved = 0u64;
    check_hr(com_call_slot(bs, 6, (&mut saved as *mut u64) as u64, 0, 0))?;
    let parsed = parse(bs, handler);
    let restore = com_call_slot(bs, 7, saved, 0, 0);
    let file = parsed?;
    check_hr(restore)?;
    let audio = match file {
        File::Audio(audio) => audio,
        File::Movie(length, movie) => return movie::open(stream, length, movie),
        File::Avi => return crate::misc::mfsrcsnk::open_avi_stream(bs),
        File::Asf => return crate::misc::mfasfsrcsnk::open_asf_stream(bs),
    };
    let mt = receive_com(|out| MFCreateMediaType(out))?;
    check_hr(MFInitMediaTypeFromWaveFormatEx(
        mt.as_ptr(),
        audio.format.as_ptr(),
        audio.format.len() as u32,
    ))?;
    create_source(
        stream,
        audio.mime,
        audio.file_length,
        vec![Input {
            id: 1,
            media_type: mt,
            timeline: Timeline::Audio(audio),
            transform: None,
        }],
    )
}

unsafe fn create_source(
    stream: &ComPtr,
    mime: &str,
    length: u64,
    tracks: Vec<Input>,
) -> Result<ComPtr, HRESULT> {
    if tracks.is_empty() || tracks.len() > u32::MAX as usize {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let mut streams = Vec::with_capacity(tracks.len());
    let mut ids = std::collections::HashSet::new();
    let mut duration = 0;
    for track in tracks {
        if !ids.insert(track.id) {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        let mt = track.media_type;
        let sd = receive_com(|out| MFCreateStreamDescriptor(track.id, 1, &mt.as_ptr(), out))?;
        let handler = receive_com(|out| com_call_slot(sd.as_ptr(), 34, out as u64, 0, 0))?;
        check_hr(com_call_slot(
            handler.as_ptr(),
            6,
            mt.as_usize() as u64,
            0,
            0,
        ))?;
        duration = duration.max(track.timeline.duration());
        streams.push(Stream {
            endpoint: Endpoint {
                vtable: stream_vtable(),
                parent: null_mut(),
                events: receive_com(|out| MFCreateEventQueue(out))?,
                index: Some(streams.len()),
            },
            id: track.id,
            descriptor: sd,
            timeline: track.timeline,
            transform: track.transform,
        });
    }
    let descriptors: Vec<_> = streams.iter().map(|s| s.descriptor.as_ptr()).collect();
    let pd = receive_com(|out| {
        MFCreatePresentationDescriptor(descriptors.len() as u32, descriptors.as_ptr(), out)
    })?;
    for index in 0..streams.len() {
        check_hr(com_call_slot(pd.as_ptr(), 35, index as u64, 0, 0))?;
    }
    for (key, value) in [(&DURATION, duration as u64), (&FILE_SIZE, length)] {
        check_hr(com_call_slot(
            pd.as_ptr(),
            22,
            key as *const Guid as u64,
            value,
            0,
        ))?;
    }
    let mime: Vec<u16> = mime.encode_utf16().chain([0]).collect();
    check_hr(com_call_slot(
        pd.as_ptr(),
        25,
        &MIME_TYPE as *const Guid as u64,
        mime.as_ptr() as u64,
        0,
    ))?;
    let state = State {
        phase: Phase::Stopped,
        streams: streams.iter().map(|_| StreamState::default()).collect(),
        reading: false,
    };
    let source = Box::new(Source {
        source: Endpoint {
            vtable: source_vtable(),
            parent: null_mut(),
            events: receive_com(|out| MFCreateEventQueue(out))?,
            index: None,
        },
        streams: streams.into_boxed_slice(),
        refs: AtomicU32::new(1),
        byte_stream: stream.clone(),
        descriptor: pd,
        duration,
        state: Mutex::new(state),
    });
    let ptr = Box::into_raw(source);
    (*ptr).source.parent = ptr;
    for stream in &mut (*ptr).streams {
        stream.endpoint.parent = ptr;
    }
    ComPtr::from_raw(ptr.cast()).ok_or(E_UNEXPECTED)
}
