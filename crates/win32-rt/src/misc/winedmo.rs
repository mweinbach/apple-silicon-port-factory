//! Wine private DMO demultiplexer ABI, implemented in-process. The input
//! belongs to the caller. Never open the URL or follow secondary resources.
//!
//! Adapted from Wine 12.0-rc2 include/wine/winedmo.h and dlls/winedmo/
//! {main,unixlib,unix_demuxer,unix_media_type}.c. Copyright 2024 Rémi Bernon
//! for CodeWeavers, LGPL-2.1-or-later.
use crate::com::{com_call_qi, com_call_slot, guid, ComPtr, Guid};
use crate::kernel32::memory::inaccessible;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
mod av;
mod input;
mod wave;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const OK: i32 = 0;
const FAILED: i32 = 0xc0000001u32 as i32;
const HANDLE: i32 = 0xc0000008u32 as i32;
const INVALID: i32 = 0xc000000du32 as i32;
const END: i32 = 0xc0000011u32 as i32;
const NO_MEMORY: i32 = 0xc0000017u32 as i32;
const SHORT: i32 = 0xc0000023u32 as i32;
const UNSUPPORTED: i32 = 0xc00000bbu32 as i32;
const NOT_FOUND: i32 = 0xc0000225u32 as i32;
const BUSY: i32 = 0x80000011u32 as i32;
const AUDIO: Guid = guid("73647561-0000-0010-8000-00aa00389b71");
const VIDEO: Guid = guid("73646976-0000-0010-8000-00aa00389b71");
const DECODE_TIME: Guid = guid("73a954d4-09e2-4861-befc-94bd97c08e6e");
const CLEAN_POINT: Guid = guid("9cdf01d8-a0f0-43ba-b077-eaa06cbd728a");

type Object = *mut c_void;
type Result<T> = std::result::Result<T, i32>;
type StreamId = u64;
struct Track {
    format: Option<(Guid, Vec<u8>)>,
    language: Option<String>,
    title: Option<String>,
}
struct Packet {
    stream: u32,
    pts: i64,
    dts: i64,
    duration: i64,
    key: bool,
    data: Vec<u8>,
}
enum Source {
    Av(av::Reader),
    Wave(wave::Reader),
}
struct Session {
    source: Source,
    duration: i64,
    mime: &'static str,
    tracks: Vec<Track>,
    pending: Option<Packet>,
}
impl Session {
    unsafe fn next(&mut self) -> Result<&Packet> {
        if self.pending.is_none() {
            self.pending = Some(match &mut self.source {
                Source::Av(src) => src.next()?,
                Source::Wave(src) => src.next()?,
            });
        }
        Ok(self.pending.as_ref().unwrap())
    }

    unsafe fn seek(&mut self, time: i64) -> Result<()> {
        if time < 0 {
            return Err(INVALID);
        }
        match &mut self.source {
            Source::Av(src) => src.seek(time)?,
            Source::Wave(src) => src.seek(time)?,
        }
        self.pending = None;
        Ok(())
    }
}

// Move a session out of the table for each operation. Both guest stream
// callbacks and IMediaBuffer methods can reenter on this or another thread.
static SESSIONS: LazyLock<Mutex<HashMap<StreamId, Option<Box<Session>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT: AtomicU64 = AtomicU64::new(1);
struct CheckedOut {
    key: StreamId,
    value: Option<Box<Session>>,
}
impl Drop for CheckedOut {
    fn drop(&mut self) {
        let mut table = SESSIONS.lock().unwrap();
        if let Some(slot) = table.get_mut(&self.key) {
            *slot = self.value.take();
        }
    }
}
unsafe fn with_session(key: StreamId, operation: impl FnOnce(&mut Session) -> Result<()>) -> i32 {
    let value = {
        let mut table = SESSIONS.lock().unwrap();
        let Some(slot) = table.get_mut(&key) else {
            return HANDLE;
        };
        let Some(state) = slot.take() else {
            return BUSY;
        };
        state
    };
    let mut entry = CheckedOut {
        key,
        value: Some(value),
    };
    operation(entry.value.as_deref_mut().unwrap())
        .err()
        .unwrap_or(OK)
}

fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_none()
}

unsafe fn wide(out: *mut u16, len: u32, value: &str) -> Result<()> {
    let units = value.encode_utf16().count() + 1;
    if out.is_null() {
        return Err(INVALID);
    }
    if units > len as usize {
        return Err(SHORT);
    }
    if inaccessible(out as usize, units * 2, true).is_some() {
        return Err(INVALID);
    }
    for (i, unit) in value.encode_utf16().chain([0]).enumerate() {
        out.add(i).write_unaligned(unit);
    }
    Ok(())
}

pub unsafe extern "win64" fn winedmo_demuxer_check(mime: *const c_char) -> i32 {
    if mime.is_null() {
        return INVALID;
    }
    let mut bytes = [0u8; 256];
    for (i, byte) in bytes.iter_mut().enumerate() {
        let addr = mime.wrapping_add(i);
        if inaccessible(addr as usize, 1, false).is_some() {
            return INVALID;
        }
        *byte = addr.read() as u8;
        if *byte == 0 {
            let name = &bytes[..i];
            return if name == b"audio/wav" || av::supports(name) {
                OK
            } else {
                UNSUPPORTED
            };
        }
    }
    UNSUPPORTED
}

pub unsafe extern "win64" fn winedmo_demuxer_create(
    url: *const u16,
    stream: Object,
    stream_size: u64,
    duration: *mut i64,
    stream_count: *mut u32,
    mime: *mut u16,
    demuxer: *mut StreamId,
) -> i32 {
    if !writable(duration) || !writable(stream_count) || !writable(demuxer) || !writable(mime) {
        return INVALID;
    }
    let input = match input::Input::new(stream, stream_size) {
        Ok(input) => input,
        Err(e) => return e,
    };
    let session = if let Some(api) = av::backend() {
        av::open(api, input, url)
    } else {
        wave::open(input)
    };
    let session = match session {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(e) = wide(mime, 256, session.mime) {
        return e;
    }
    duration.write_unaligned(session.duration);
    stream_count.write_unaligned(session.tracks.len() as u32);
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    SESSIONS
        .lock()
        .unwrap()
        .insert(key, Some(Box::new(session)));
    demuxer.write_unaligned(key);
    OK
}

pub unsafe extern "win64" fn winedmo_demuxer_destroy(demuxer: *mut StreamId) -> i32 {
    if !writable(demuxer) {
        return INVALID;
    }
    let key = demuxer.read_unaligned();
    if key == 0 {
        return OK;
    }
    let old = {
        let mut table = SESSIONS.lock().unwrap();
        match table.get(&key) {
            None => return HANDLE,
            Some(None) => return BUSY,
            Some(Some(_)) => table.remove(&key),
        }
    };
    demuxer.write_unaligned(0);
    drop(old);
    OK
}

pub unsafe extern "win64" fn winedmo_demuxer_seek(demuxer: StreamId, time: i64) -> i32 {
    with_session(demuxer, |session| session.seek(time))
}

pub unsafe extern "win64" fn winedmo_demuxer_stream_lang(
    demuxer: StreamId,
    index: u32,
    out: *mut u16,
    len: u32,
) -> i32 {
    with_session(demuxer, |session| {
        let track = session.tracks.get(index as usize).ok_or(INVALID)?;
        wide(out, len, track.language.as_deref().ok_or(NOT_FOUND)?)
    })
}
pub unsafe extern "win64" fn winedmo_demuxer_stream_name(
    demuxer: StreamId,
    index: u32,
    out: *mut u16,
    len: u32,
) -> i32 {
    with_session(demuxer, |session| {
        let track = session.tracks.get(index as usize).ok_or(INVALID)?;
        wide(out, len, track.title.as_deref().ok_or(NOT_FOUND)?)
    })
}

pub unsafe extern "win64" fn winedmo_demuxer_stream_type(
    demuxer: StreamId,
    index: u32,
    major: *mut Guid,
    format: *mut Object,
) -> i32 {
    if !writable(major) || !writable(format) {
        return INVALID;
    }
    with_session(demuxer, |session| {
        let track = session.tracks.get(index as usize).ok_or(INVALID)?;
        let (kind, bytes) = track.format.as_ref().ok_or(UNSUPPORTED)?;
        // mfsrcsnk releases this via the guest CRT's free().
        let out = crate::heap::alloc(bytes.len(), false);
        if out.is_null() {
            return Err(NO_MEMORY);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len());
        major.write_unaligned(*kind);
        format.write_unaligned(out);
        Ok(())
    })
}

// DMO_OUTPUT_DATA_BUFFER: pBuffer, dwStatus, padding, rtTimestamp, rtTimelength.
#[repr(C)]
struct Output {
    buffer: Object,
    status: u32,
    timestamp: i64,
    length: i64,
}
const _: () = assert!(std::mem::size_of::<Output>() == 32);

unsafe fn set_sample_fields(buffer: Object, p: &Packet) {
    let mut sample = null_mut();
    if com_call_qi(buffer, &crate::misc::mfplat::IID_IMFSample, &mut sample) < 0 {
        return;
    }
    let Some(sample) = ComPtr::from_raw(sample) else {
        return;
    };
    let ptr = sample.as_ptr();
    if p.dts != i64::MIN {
        com_call_slot(
            ptr,
            22,
            (&DECODE_TIME as *const Guid) as u64,
            p.dts as u64,
            0,
        );
    }
    let time = if p.pts == i64::MIN { p.dts } else { p.pts };
    if time != i64::MIN {
        com_call_slot(ptr, 36, time as u64, 0, 0);
    }
    if p.duration != i64::MIN {
        com_call_slot(ptr, 38, p.duration as u64, 0, 0);
    }
    if p.key {
        com_call_slot(ptr, 21, (&CLEAN_POINT as *const Guid) as u64, 1, 0);
    }
}

pub unsafe extern "win64" fn winedmo_demuxer_read(
    demuxer: StreamId,
    index: *mut u32,
    output: Object,
    buffer_size: *mut u32,
) -> i32 {
    let output = output.cast::<Output>();
    if !writable(index) || !writable(output) || !writable(buffer_size) {
        return INVALID;
    }
    let buffer = std::ptr::addr_of!((*output).buffer).read_unaligned();
    if buffer.is_null() || inaccessible(buffer as usize, 8, false).is_some() {
        return INVALID;
    }
    with_session(demuxer, |session| {
        let mut data = null_mut::<u8>();
        let mut capacity = 0u32;
        let len_ptr = (&mut capacity as *mut u32) as u64;
        if com_call_slot(buffer, 5, (&mut data as *mut *mut u8) as u64, len_ptr, 0) < 0
            || com_call_slot(buffer, 4, len_ptr, 0, 0) < 0
        {
            return Err(FAILED);
        }
        let packet = match session.next() {
            Ok(p) => p,
            Err(e) => {
                com_call_slot(buffer, 3, 0, 0, 0);
                std::ptr::addr_of_mut!((*output).status).write_unaligned(0);
                buffer_size.write_unaligned(0);
                index.write_unaligned(0);
                return Err(e);
            }
        };
        let size = packet.data.len();
        if size > capacity as usize {
            com_call_slot(buffer, 3, 0, 0, 0);
            std::ptr::addr_of_mut!((*output).status).write_unaligned(0);
            index.write_unaligned(0);
            buffer_size.write_unaligned(size as u32);
            return Err(SHORT);
        }
        if size > 0 {
            if data.is_null() || inaccessible(data as usize, size, true).is_some() {
                return Err(INVALID);
            }
            std::ptr::copy_nonoverlapping(packet.data.as_ptr(), data, size);
        }
        if com_call_slot(buffer, 3, size as u64, 0, 0) < 0 {
            return Err(FAILED);
        }
        set_sample_fields(buffer, packet);
        let flags = u32::from(packet.key)
            | if packet.pts != i64::MIN { 2 } else { 0 }
            | if packet.duration != i64::MIN { 4 } else { 0 };
        std::ptr::addr_of_mut!((*output).status).write_unaligned(flags);
        std::ptr::addr_of_mut!((*output).timestamp).write_unaligned(packet.pts);
        std::ptr::addr_of_mut!((*output).length).write_unaligned(packet.duration);
        index.write_unaligned(packet.stream);
        buffer_size.write_unaligned(size as u32);
        session.pending = None;
        Ok(())
    })
}

#[cfg(test)]
mod tests;
