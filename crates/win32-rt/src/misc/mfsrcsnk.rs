// Ported from Wine 11.23 dlls/mfsrcsnk/ (LGPL-2.1-or-later)
//! `mfsrcsnk.dll`: Media Foundation WAVE Media Sink (`MFCreateWAVEMediaSink`), AVI/WAV/MP3
//! Byte Stream Handlers, and forwarding entry points for ASF/MP3/MPEG-4 media sinks.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mf::{
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFStreamSink, MEDIASINK_FIXED_STREAMS,
    MEDIASINK_RATELESS, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};
use crate::misc::mfasfsrcsnk::{
    self, CLSID_AsfByteStreamPlugin, IID_IMFByteStreamHandler, IID_IMFFinalizableMediaSink,
};
use crate::misc::mferror::{
    MF_E_INVALIDINDEX, MF_E_INVALIDSTREAMNUMBER, MF_E_NOT_FOUND, MF_E_NO_CLOCK, MF_E_SHUTDOWN,
    MF_E_STREAMSINKS_FIXED, MF_E_STREAMSINK_REMOVED, MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
};
use crate::misc::mfmp4srcsnk::{
    self, CLSID_MF3GPSinkClassFactory, CLSID_MFFMPEG4SinkClassFactory, CLSID_MFMP3SinkClassFactory,
    CLSID_MFMPEG4SinkClassFactory, CLSID_MPEG4ByteStreamHandlerPlugin, IID_IMFSinkClassFactory,
};
use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_AUDIO;
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFMediaTypeHandler, MFCreateAsyncResult, MFCreateEventQueue,
    MFCreateMediaType, MFCreateWaveFormatExFromMFMediaType, MFPutWorkItemEx,
    MFASYNC_CALLBACK_QUEUE_STANDARD,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs (mfsrcsnk.idl / wine/mfinternal.idl)
// ============================================================================

pub const CLSID_AVIByteStreamPlugin: Guid = guid("7afa253e-f823-42f6-a5d9-714bde467412");
pub const CLSID_WAVByteStreamPlugin: Guid = guid("42c9b9f5-16fc-47ef-af22-da05f7c842e3");
pub const CLSID_MP3ByteStreamPlugin: Guid = guid("a82e50ba-8e92-41eb-9df2-433f50ec2993");
pub const CLSID_MFWAVESinkClassFactory: Guid = guid("36f99745-23c9-4c9c-8dd5-cc31ce964390");

const MF_OBJECT_MEDIASOURCE: u32 = 0;
const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
const GUID_NULL: Guid = Guid::ZERO;

const SINK_SHUT_DOWN: u32 = 0x1;
const SINK_HEADER_WRITTEN: u32 = 0x2;
const SINK_DATA_CHUNK_STARTED: u32 = 0x4;
const SINK_DATA_FINALIZED: u32 = 0x8;

static SERVER_LOCKS: AtomicU64 = AtomicU64::new(0);

// ============================================================================
// Lock-Safe Owned COM Pointer Wrapper & ByteStream Helpers
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    unsafe fn retain(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            com_call_add_ref(ptr);
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    unsafe fn clone_raw(&self) -> *mut c_void {
        let p = self.as_ptr();
        com_call_add_ref(p);
        p
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

unsafe fn bs_write(bs: *mut c_void, data: &[u8]) -> HRESULT {
    let mut written = 0u32;
    com_call_slot(
        bs,
        12,
        data.as_ptr() as u64,
        data.len() as u64,
        (&mut written as *mut u32) as u64,
    )
}

unsafe fn bs_get_pos(bs: *mut c_void) -> Result<u64, HRESULT> {
    let mut pos = 0u64;
    let hr = com_call_slot(bs, 6, (&mut pos as *mut u64) as u64, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(pos)
    }
}

unsafe fn bs_set_pos(bs: *mut c_void, pos: u64) -> HRESULT {
    com_call_slot(bs, 7, pos, 0, 0)
}

unsafe fn read_sample_bytes(sample: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    let mut buf: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || buf.is_null() {
        if !buf.is_null() {
            com_call_release(buf);
        }
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let lhr = com_call_slot(
        buf,
        3,
        (&mut data_ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    let res = if lhr < 0 {
        Err(lhr)
    } else {
        let mut out = vec![0u8; cur_len as usize];
        if cur_len > 0 && !data_ptr.is_null() {
            std::ptr::copy_nonoverlapping(data_ptr, out.as_mut_ptr(), cur_len as usize);
        }
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        Ok(out)
    };
    com_call_release(buf);
    res
}

// ============================================================================
// WAVE Media Sink (Ported from Wine 11.23 dlls/mfsrcsnk/wave.c)
// ============================================================================

struct WaveSinkState {
    flags: u32,
    event_queue: Arc<OwnedCom>,
    stream_event_queue: Arc<OwnedCom>,
    clock: Option<Arc<OwnedCom>>,
    media_type: Arc<OwnedCom>,
    fmt_bytes: Vec<u8>, // 18-byte WAVEFORMATEX (or extended)
    bytestream: Arc<OwnedCom>,
    riff_size_offset: u64,
    data_size_offset: u64,
    data_length: u32,
    full_length: u32,
}

#[repr(C)]
struct WaveSinkObj {
    vtbl_sink: *const usize,         // offset 0: IMFFinalizableMediaSink / IMFMediaSink
    vtbl_events: *const usize,       // offset 8: IMFMediaEventGenerator
    vtbl_clock_sink: *const usize,   // offset 16: IMFClockStateSink
    vtbl_type_handler: *const usize, // offset 24: IMFMediaTypeHandler
    vtbl_stream_sink: *const usize,  // offset 32: IMFStreamSink
    refs: AtomicU32,
    state: Mutex<WaveSinkState>,
}

const WAVE_OFF_EVENTS: usize = std::mem::offset_of!(WaveSinkObj, vtbl_events);
const WAVE_OFF_CLOCK: usize = std::mem::offset_of!(WaveSinkObj, vtbl_clock_sink);
const WAVE_OFF_TH: usize = std::mem::offset_of!(WaveSinkObj, vtbl_type_handler);
const WAVE_OFF_STREAM: usize = std::mem::offset_of!(WaveSinkObj, vtbl_stream_sink);

#[inline]
unsafe fn wave_from_offset<'a>(this: usize, off: usize) -> Option<&'a WaveSinkObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const WaveSinkObj))
    }
}

unsafe extern "win64" fn wave_sink_qi_common(
    base: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = wave_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown
        || iid == IID_IMFMediaSink
        || iid == IID_IMFFinalizableMediaSink
    {
        base
    } else if iid == IID_IMFMediaEventGenerator {
        base + WAVE_OFF_EVENTS
    } else if iid == IID_IMFClockStateSink {
        base + WAVE_OFF_CLOCK
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wave_stream_qi_common(
    base: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = wave_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown
        || iid == IID_IMFStreamSink
        || iid == IID_IMFMediaEventGenerator
    {
        base + WAVE_OFF_STREAM
    } else if iid == IID_IMFMediaTypeHandler {
        base + WAVE_OFF_TH
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wave_add_ref_base(base: usize) -> u32 {
    wave_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn wave_release_base(base: usize) -> u32 {
    let Some(obj) = wave_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut WaveSinkObj);
        0
    } else {
        prev - 1
    }
}

// --- IMFFinalizableMediaSink / IMFMediaSink (14 slots) ---

unsafe extern "win64" fn wave_sink_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    wave_sink_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn wave_sink_add_ref(this: usize) -> u32 {
    wave_add_ref_base(this)
}
unsafe extern "win64" fn wave_sink_release(this: usize) -> u32 {
    wave_release_base(this)
}
unsafe extern "win64" fn wave_sink_get_characteristics(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw, MEDIASINK_FIXED_STREAMS | MEDIASINK_RATELESS);
    S_OK
}
unsafe extern "win64" fn wave_sink_add_stream_sink(
    this: usize,
    _id: u32,
    _mt: *mut c_void,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    if !pp_ss.is_null() {
        write_null_out(pp_ss);
    }
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}
unsafe extern "win64" fn wave_sink_remove_stream_sink(this: usize, _id: u32) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}
unsafe extern "win64" fn wave_sink_get_stream_sink_count(this: usize, pc: *mut u32) -> HRESULT {
    if pc.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pc, 1);
    S_OK
}
unsafe extern "win64" fn wave_sink_get_stream_sink_by_index(
    this: usize,
    index: u32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    if index != 0 {
        return MF_E_INVALIDINDEX;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_stream, (this + WAVE_OFF_STREAM) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_sink_get_stream_sink_by_id(
    this: usize,
    stream_sink_id: u32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    if stream_sink_id != 1 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_stream, (this + WAVE_OFF_STREAM) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_sink_set_presentation_clock(
    this: usize,
    p_clock: *mut c_void,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let new_clk = OwnedCom::retain(p_clock);
    let old_clk = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            drop(st);
            drop(new_clk);
            return MF_E_SHUTDOWN;
        }
        std::mem::replace(&mut st.clock, new_clk.clone())
    };
    let clk_sink = (this + WAVE_OFF_CLOCK) as u64;
    if let Some(old) = old_clk {
        let _ = com_call_slot(old.as_ptr(), 12, clk_sink, 0, 0);
    }
    if let Some(clk) = new_clk {
        let _ = com_call_slot(clk.as_ptr(), 11, clk_sink, 0, 0);
    }
    S_OK
}
unsafe extern "win64" fn wave_sink_get_presentation_clock(
    this: usize,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_SHUTDOWN;
        }
        st.clock.clone()
    };
    let Some(clk) = clk else {
        return MF_E_NO_CLOCK;
    };
    std::ptr::write_unaligned(pp_clock, clk.clone_raw());
    S_OK
}
unsafe extern "win64" fn wave_sink_shutdown(this: usize) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, seq, old_clk) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_SHUTDOWN;
        }
        st.flags |= SINK_SHUT_DOWN;
        (
            Arc::clone(&st.event_queue),
            Arc::clone(&st.stream_event_queue),
            st.clock.take(),
        )
    };
    let _ = com_call_slot(eq.as_ptr(), 9, 0, 0, 0);
    let _ = com_call_slot(seq.as_ptr(), 9, 0, 0, 0);
    if let Some(clk) = old_clk {
        let _ = com_call_slot(clk.as_ptr(), 12, (this + WAVE_OFF_CLOCK) as u64, 0, 0);
    }
    S_OK
}

unsafe fn wave_write_at(bs: *mut c_void, data: &[u8], offset: u64) -> HRESULT {
    let saved_pos = match bs_get_pos(bs) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = bs_set_pos(bs, offset);
    if hr < 0 {
        return hr;
    }
    let whr = bs_write(bs, data);
    let _ = bs_set_pos(bs, saved_pos);
    whr
}

unsafe fn wave_ensure_header_and_data_chunk(obj: &WaveSinkObj) -> HRESULT {
    let (need_hdr, need_data, bs, fmt_bytes) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            (st.flags & SINK_HEADER_WRITTEN) == 0,
            (st.flags & SINK_DATA_CHUNK_STARTED) == 0,
            Arc::clone(&st.bytestream),
            st.fmt_bytes.clone(),
        )
    };
    let mut added_len = 0u32;
    let mut riff_off = None;
    let mut data_off = None;

    if need_hdr {
        // Matches Wine wave.c: "RIFF" + 4B size + "WAVE" + "JUNK"(28 zeros) + "fmt " + 4B size + fmt
        let hr = bs_write(bs.as_ptr(), b"RIFF");
        if hr < 0 {
            return hr;
        }
        added_len += 4;
        riff_off = Some(bs_get_pos(bs.as_ptr()).unwrap_or(4));
        let mut hdr = Vec::with_capacity(4 + 4 + 36 + 8 + fmt_bytes.len());
        hdr.extend_from_slice(&0u32.to_le_bytes()); // RIFF size placeholder
        hdr.extend_from_slice(b"WAVE");
        hdr.extend_from_slice(b"JUNK");
        hdr.extend_from_slice(&28u32.to_le_bytes());
        hdr.extend_from_slice(&[0u8; 28]);
        hdr.extend_from_slice(b"fmt ");
        hdr.extend_from_slice(&(fmt_bytes.len() as u32).to_le_bytes());
        hdr.extend_from_slice(&fmt_bytes);
        let hr2 = bs_write(bs.as_ptr(), &hdr);
        if hr2 < 0 {
            return hr2;
        }
        added_len += hdr.len() as u32;
    }

    if need_data {
        let hr = bs_write(bs.as_ptr(), b"data");
        if hr < 0 {
            return hr;
        }
        added_len += 4;
        data_off = Some(bs_get_pos(bs.as_ptr()).unwrap_or(0));
        let hr2 = bs_write(bs.as_ptr(), &0u32.to_le_bytes());
        if hr2 < 0 {
            return hr2;
        }
        added_len += 4;
    }

    if added_len > 0 || riff_off.is_some() || data_off.is_some() {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ro) = riff_off {
            st.riff_size_offset = ro;
            st.flags |= SINK_HEADER_WRITTEN;
        }
        if let Some(doff) = data_off {
            st.data_size_offset = doff;
            st.flags |= SINK_DATA_CHUNK_STARTED;
        }
        st.full_length = st.full_length.saturating_add(added_len);
    }
    S_OK
}

unsafe extern "win64" fn wave_sink_begin_finalize(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let already_or_params = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_SHUTDOWN;
        }
        if (st.flags & SINK_DATA_FINALIZED) != 0 {
            None
        } else {
            st.flags |= SINK_DATA_FINALIZED;
            Some((
                Arc::clone(&st.bytestream),
                (st.flags & SINK_HEADER_WRITTEN) != 0,
                st.riff_size_offset,
                st.data_size_offset,
                st.full_length,
                st.data_length,
            ))
        }
    };
    let status = match already_or_params {
        None => E_INVALIDARG,
        Some((bs, hdr_written, mut riff_off, mut data_off, mut full_len, data_len)) => {
            let mut st_hr = S_OK;
            if !hdr_written {
                st_hr = wave_ensure_header_and_data_chunk(obj);
                let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                riff_off = st.riff_size_offset;
                data_off = st.data_size_offset;
                full_len = st.full_length;
            }
            if st_hr >= 0 {
                let riff_size = full_len.saturating_sub(8);
                st_hr = wave_write_at(bs.as_ptr(), &riff_size.to_le_bytes(), riff_off);
                if st_hr >= 0 {
                    st_hr = wave_write_at(bs.as_ptr(), &data_len.to_le_bytes(), data_off);
                }
            }
            st_hr
        }
    };

    if !p_callback.is_null() {
        let mut ar: *mut c_void = std::ptr::null_mut();
        let hr = MFCreateAsyncResult(std::ptr::null_mut(), p_callback, punk_state, &mut ar);
        if hr < 0 {
            return hr;
        }
        let _ = com_call_slot(ar, 5, status as u32 as u64, 0, 0);
        let phr = MFPutWorkItemEx(MFASYNC_CALLBACK_QUEUE_STANDARD, ar);
        com_call_release(ar);
        return phr;
    }
    status
}

unsafe extern "win64" fn wave_sink_end_finalize(
    _this: usize,
    p_result: *mut c_void,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    com_call_slot(p_result, 4, 0, 0, 0)
}

fn wave_sink_vtable() -> &'static [usize; 14] {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_sink_qi as *const () as usize,
            wave_sink_add_ref as *const () as usize,
            wave_sink_release as *const () as usize,
            wave_sink_get_characteristics as *const () as usize,
            wave_sink_add_stream_sink as *const () as usize,
            wave_sink_remove_stream_sink as *const () as usize,
            wave_sink_get_stream_sink_count as *const () as usize,
            wave_sink_get_stream_sink_by_index as *const () as usize,
            wave_sink_get_stream_sink_by_id as *const () as usize,
            wave_sink_set_presentation_clock as *const () as usize,
            wave_sink_get_presentation_clock as *const () as usize,
            wave_sink_shutdown as *const () as usize,
            wave_sink_begin_finalize as *const () as usize,
            wave_sink_end_finalize as *const () as usize,
        ])
    })
}

// --- WAVE Sink IMFMediaEventGenerator (7 slots) ---

unsafe extern "win64" fn wave_ev_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_EVENTS {
        return E_INVALIDARG;
    }
    wave_sink_qi_common(this - WAVE_OFF_EVENTS, riid, ppv)
}
unsafe extern "win64" fn wave_ev_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_EVENTS {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_EVENTS)
}
unsafe extern "win64" fn wave_ev_release(this: usize) -> u32 {
    if this < WAVE_OFF_EVENTS {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_EVENTS)
}
unsafe extern "win64" fn wave_ev_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 3, flags as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ev_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 4, cb as u64, state as u64, 0)
}
unsafe extern "win64" fn wave_ev_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 5, res as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ev_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot_raw(
        eq.as_ptr(),
        7,
        &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

fn wave_events_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_ev_qi as *const () as usize,
            wave_ev_add_ref as *const () as usize,
            wave_ev_release as *const () as usize,
            wave_ev_get_event as *const () as usize,
            wave_ev_begin_get_event as *const () as usize,
            wave_ev_end_get_event as *const () as usize,
            wave_ev_queue_event as *const () as usize,
        ])
    })
}

// --- WAVE Sink IMFClockStateSink (8 slots, slot 7 bridged for f32) ---

unsafe extern "win64" fn wave_clk_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_CLOCK {
        return E_INVALIDARG;
    }
    wave_sink_qi_common(this - WAVE_OFF_CLOCK, riid, ppv)
}
unsafe extern "win64" fn wave_clk_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_CLOCK {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_CLOCK)
}
unsafe extern "win64" fn wave_clk_release(this: usize) -> u32 {
    if this < WAVE_OFF_CLOCK {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_CLOCK)
}

unsafe fn wave_queue_stream_event(obj: &WaveSinkObj, met: u32) -> HRESULT {
    let seq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).stream_event_queue);
    com_call_slot_raw(
        seq.as_ptr(),
        7,
        &[met as u64, &GUID_NULL as *const Guid as u64, S_OK as u32 as u64, 0],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

unsafe extern "win64" fn wave_clk_on_start(this: usize, _systime: i64, _offset: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_STARTED)
}
unsafe extern "win64" fn wave_clk_on_stop(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_STOPPED)
}
unsafe extern "win64" fn wave_clk_on_pause(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_PAUSED)
}
unsafe extern "win64" fn wave_clk_on_restart(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_STARTED)
}

unsafe extern "win64" fn wave_clk_on_set_rate(this: usize, _systime: i64, _rate: f32) -> HRESULT {
    if wave_from_offset(this, WAVE_OFF_CLOCK).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
crate::win64_bridge!(fn wave_clk_on_set_rate(usize, i64, f32) -> HRESULT);

fn wave_clock_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_clk_qi as *const () as usize,
            wave_clk_add_ref as *const () as usize,
            wave_clk_release as *const () as usize,
            wave_clk_on_start as *const () as usize,
            wave_clk_on_stop as *const () as usize,
            wave_clk_on_pause as *const () as usize,
            wave_clk_on_restart as *const () as usize,
            crate::bridge_entry!(wave_clk_on_set_rate) as usize,
        ])
    })
}

// --- WAVE Sink IMFStreamSink (13 slots) ---

unsafe extern "win64" fn wave_ss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_STREAM {
        return E_INVALIDARG;
    }
    wave_stream_qi_common(this - WAVE_OFF_STREAM, riid, ppv)
}
unsafe extern "win64" fn wave_ss_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_STREAM {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_STREAM)
}
unsafe extern "win64" fn wave_ss_release(this: usize) -> u32 {
    if this < WAVE_OFF_STREAM {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_STREAM)
}
unsafe extern "win64" fn wave_ss_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot(seq.as_ptr(), 3, flags as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ss_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot(seq.as_ptr(), 4, cb as u64, state as u64, 0)
}
unsafe extern "win64" fn wave_ss_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot(seq.as_ptr(), 5, res as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ss_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot_raw(
        seq.as_ptr(),
        7,
        &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}
unsafe extern "win64" fn wave_ss_get_media_sink(this: usize, pp_sink: *mut *mut c_void) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_sink, (this - WAVE_OFF_STREAM) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_ss_get_identifier(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    std::ptr::write_unaligned(pdw, 1);
    S_OK
}
unsafe extern "win64" fn wave_ss_get_media_type_handler(
    this: usize,
    pp_th: *mut *mut c_void,
) -> HRESULT {
    if pp_th.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_th);
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_th, (this - WAVE_OFF_STREAM + WAVE_OFF_TH) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_ss_process_sample(this: usize, p_sample: *mut c_void) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let bs = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.bytestream)
    };
    let hdr_hr = wave_ensure_header_and_data_chunk(obj);
    if hdr_hr < 0 {
        return hdr_hr;
    }
    let bytes = match read_sample_bytes(p_sample) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let whr = bs_write(bs.as_ptr(), &bytes);
    if whr >= 0 {
        let len = bytes.len() as u32;
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.data_length = st.data_length.saturating_add(len);
        st.full_length = st.full_length.saturating_add(len);
    }
    whr
}
unsafe extern "win64" fn wave_ss_place_marker(
    _this: usize,
    _marker_type: u32,
    _marker_val: *const u8,
    _ctx_val: *const u8,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn wave_ss_flush(_this: usize) -> HRESULT {
    E_NOTIMPL
}

fn wave_stream_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_ss_qi as *const () as usize,
            wave_ss_add_ref as *const () as usize,
            wave_ss_release as *const () as usize,
            wave_ss_get_event as *const () as usize,
            wave_ss_begin_get_event as *const () as usize,
            wave_ss_end_get_event as *const () as usize,
            wave_ss_queue_event as *const () as usize,
            wave_ss_get_media_sink as *const () as usize,
            wave_ss_get_identifier as *const () as usize,
            wave_ss_get_media_type_handler as *const () as usize,
            wave_ss_process_sample as *const () as usize,
            wave_ss_place_marker as *const () as usize,
            wave_ss_flush as *const () as usize,
        ])
    })
}

// --- WAVE Sink IMFMediaTypeHandler (9 slots) ---

unsafe extern "win64" fn wave_th_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_TH {
        return E_INVALIDARG;
    }
    wave_stream_qi_common(this - WAVE_OFF_TH, riid, ppv)
}
unsafe extern "win64" fn wave_th_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_TH {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_TH)
}
unsafe extern "win64" fn wave_th_release(this: usize) -> u32 {
    if this < WAVE_OFF_TH {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_TH)
}
unsafe extern "win64" fn wave_th_is_supported(
    _this: usize,
    _in_type: *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    if !pp_out.is_null() {
        write_null_out(pp_out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn wave_th_get_count(_this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw, 1);
    S_OK
}
unsafe extern "win64" fn wave_th_get_by_index(
    this: usize,
    index: u32,
    pp_mt: *mut *mut c_void,
) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    if index != 0 {
        return MF_E_INVALIDINDEX;
    }
    wave_th_get_current(this, pp_mt)
}
unsafe extern "win64" fn wave_th_set_current(_this: usize, _mt: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn wave_th_get_current(this: usize, pp_mt: *mut *mut c_void) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    let Some(obj) = wave_from_offset(this, WAVE_OFF_TH) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.media_type)
    };
    std::ptr::write_unaligned(pp_mt, mt.clone_raw());
    S_OK
}
unsafe extern "win64" fn wave_th_get_major_type(this: usize, p_guid: *mut Guid) -> HRESULT {
    if p_guid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_TH) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    write_guid(p_guid, MF_MEDIA_TYPE_AUDIO);
    S_OK
}

fn wave_th_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_th_qi as *const () as usize,
            wave_th_add_ref as *const () as usize,
            wave_th_release as *const () as usize,
            wave_th_is_supported as *const () as usize,
            wave_th_get_count as *const () as usize,
            wave_th_get_by_index as *const () as usize,
            wave_th_set_current as *const () as usize,
            wave_th_get_current as *const () as usize,
            wave_th_get_major_type as *const () as usize,
        ])
    })
}

// ============================================================================
// AVI / WAV / MP3 Byte Stream Handlers + WAVE Sink ClassFactory
// ============================================================================

#[derive(Clone, Copy)]
enum SrcSnkKind {
    AviHandler,
    WavHandler,
    Mp3Handler,
    WaveSinkFactory,
}

#[repr(C)]
struct GenericByteStreamHandlerObj {
    vtbl: *const usize,
    refs: AtomicU32,
    kind: SrcSnkKind,
}

#[inline]
unsafe fn gbsh_ref<'a>(this: usize) -> Option<&'a GenericByteStreamHandlerObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const GenericByteStreamHandlerObj))
    }
}

unsafe extern "win64" fn gbsh_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = gbsh_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFByteStreamHandler {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn gbsh_add_ref(this: usize) -> u32 {
    gbsh_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn gbsh_release(this: usize) -> u32 {
    let Some(obj) = gbsh_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut GenericByteStreamHandlerObj);
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn gbsh_begin_create_object(
    this: usize,
    p_byte_stream: *mut c_void,
    _pwsz_url: *const u16,
    _dw_flags: u32,
    _p_props: *mut c_void,
    pp_cancel_cookie: *mut *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    if !pp_cancel_cookie.is_null() {
        write_null_out(pp_cancel_cookie);
    }
    let Some(obj) = gbsh_ref(this) else {
        return E_INVALIDARG;
    };
    if p_byte_stream.is_null() || p_callback.is_null() {
        return E_INVALIDARG;
    }
    let mut probe = [0u8; 16];
    let mut bytes_read = 0u32;
    let rhr = com_call_slot(
        p_byte_stream,
        9,
        probe.as_mut_ptr() as u64,
        probe.len() as u64,
        (&mut bytes_read as *mut u32) as u64,
    );
    let matches_magic = rhr >= 0
        && match obj.kind {
            SrcSnkKind::AviHandler => {
                bytes_read >= 12 && &probe[0..4] == b"RIFF" && &probe[8..12] == b"AVI "
            }
            SrcSnkKind::WavHandler => {
                bytes_read >= 12 && &probe[0..4] == b"RIFF" && &probe[8..12] == b"WAVE"
            }
            SrcSnkKind::Mp3Handler => {
                bytes_read >= 3
                    && (&probe[0..3] == b"ID3"
                        || (probe[0] == 0xFF && (probe[1] & 0xE0) == 0xE0))
            }
            SrcSnkKind::WaveSinkFactory => false,
        };
    let status = if matches_magic {
        E_NOTIMPL
    } else {
        MF_E_UNSUPPORTED_BYTESTREAM_TYPE
    };
    let mut ar: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAsyncResult(std::ptr::null_mut(), p_callback, punk_state, &mut ar);
    if hr < 0 {
        return hr;
    }
    let _ = com_call_slot(ar, 5, status as u32 as u64, 0, 0);
    let phr = MFPutWorkItemEx(MFASYNC_CALLBACK_QUEUE_STANDARD, ar);
    com_call_release(ar);
    phr
}
unsafe extern "win64" fn gbsh_end_create_object(
    this: usize,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if gbsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if p_result.is_null() || p_object_type.is_null() || pp_object.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_object);
    std::ptr::write_unaligned(p_object_type, MF_OBJECT_MEDIASOURCE);
    let status = com_call_slot(p_result, 4, 0, 0, 0);
    if status < 0 {
        return status;
    }
    let mut obj: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(p_result, 6, (&mut obj as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    std::ptr::write_unaligned(pp_object, obj);
    S_OK
}
unsafe extern "win64" fn gbsh_cancel(this: usize, _cookie: *mut c_void) -> HRESULT {
    if gbsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    MF_E_NOT_FOUND
}
unsafe extern "win64" fn gbsh_get_max_bytes(this: usize, pqw: *mut u64) -> HRESULT {
    if pqw.is_null() {
        return E_POINTER;
    }
    if gbsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pqw, 16);
    S_OK
}

fn gbsh_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            gbsh_qi as *const () as usize,
            gbsh_add_ref as *const () as usize,
            gbsh_release as *const () as usize,
            gbsh_begin_create_object as *const () as usize,
            gbsh_end_create_object as *const () as usize,
            gbsh_cancel as *const () as usize,
            gbsh_get_max_bytes as *const () as usize,
        ])
    })
}

// --- IClassFactory + IMFSinkClassFactory ---

#[repr(C)]
struct SrcSnkFactoryObj {
    vtbl_cf: *const usize,  // offset 0: IClassFactory
    vtbl_scf: *const usize, // offset 8: IMFSinkClassFactory
    refs: AtomicU32,
    kind: SrcSnkKind,
}

const SSF_OFF_SCF: usize = std::mem::offset_of!(SrcSnkFactoryObj, vtbl_scf);

#[inline]
unsafe fn ssf_from_offset<'a>(this: usize, off: usize) -> Option<&'a SrcSnkFactoryObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const SrcSnkFactoryObj))
    }
}

unsafe extern "win64" fn ssf_qi_common(
    base: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(obj) = ssf_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown || iid == IID_IClassFactory {
        base
    } else if iid == IID_IMFSinkClassFactory && matches!(obj.kind, SrcSnkKind::WaveSinkFactory) {
        base + SSF_OFF_SCF
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}
unsafe extern "win64" fn ssf_add_ref_base(base: usize) -> u32 {
    ssf_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn ssf_release_base(base: usize) -> u32 {
    let Some(obj) = ssf_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut SrcSnkFactoryObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ssf_cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ssf_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn ssf_cf_add_ref(this: usize) -> u32 {
    ssf_add_ref_base(this)
}
unsafe extern "win64" fn ssf_cf_release(this: usize) -> u32 {
    ssf_release_base(this)
}
unsafe extern "win64" fn ssf_cf_create_instance(
    this: usize,
    p_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !p_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(obj) = ssf_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match obj.kind {
        SrcSnkKind::WaveSinkFactory => ssf_qi_common(this, riid, ppv),
        handler_kind => {
            let h = Box::new(GenericByteStreamHandlerObj {
                vtbl: gbsh_vtable().as_ptr(),
                refs: AtomicU32::new(1),
                kind: handler_kind,
            });
            let ptr = Box::into_raw(h) as *mut c_void;
            let hr = com_call_qi(ptr, riid, ppv);
            com_call_release(ptr);
            hr
        }
    }
}
unsafe extern "win64" fn ssf_cf_lock_server(_this: usize, f_lock: BOOL) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn ssf_cf_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            ssf_cf_qi as *const () as usize,
            ssf_cf_add_ref as *const () as usize,
            ssf_cf_release as *const () as usize,
            ssf_cf_create_instance as *const () as usize,
            ssf_cf_lock_server as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn ssf_scf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < SSF_OFF_SCF {
        return E_INVALIDARG;
    }
    ssf_qi_common(this - SSF_OFF_SCF, riid, ppv)
}
unsafe extern "win64" fn ssf_scf_add_ref(this: usize) -> u32 {
    if this < SSF_OFF_SCF {
        return 0;
    }
    ssf_add_ref_base(this - SSF_OFF_SCF)
}
unsafe extern "win64" fn ssf_scf_release(this: usize) -> u32 {
    if this < SSF_OFF_SCF {
        return 0;
    }
    ssf_release_base(this - SSF_OFF_SCF)
}
unsafe extern "win64" fn ssf_scf_create_media_sink(
    this: usize,
    p_bs: *mut c_void,
    _p_video_mt: *mut c_void,
    p_audio_mt: *mut c_void,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    if ssf_from_offset(this, SSF_OFF_SCF).is_none() {
        return E_INVALIDARG;
    }
    MFCreateWAVEMediaSink(p_bs, p_audio_mt, pp_sink)
}

fn ssf_scf_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            ssf_scf_qi as *const () as usize,
            ssf_scf_add_ref as *const () as usize,
            ssf_scf_release as *const () as usize,
            ssf_scf_create_media_sink as *const () as usize,
        ])
    })
}

// ============================================================================
// Exported Functions (`mfsrcsnk.dll`)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    let kind = if clsid == CLSID_AVIByteStreamPlugin {
        SrcSnkKind::AviHandler
    } else if clsid == CLSID_WAVByteStreamPlugin {
        SrcSnkKind::WavHandler
    } else if clsid == CLSID_MP3ByteStreamPlugin {
        SrcSnkKind::Mp3Handler
    } else if clsid == CLSID_MFWAVESinkClassFactory {
        SrcSnkKind::WaveSinkFactory
    } else if clsid == CLSID_AsfByteStreamPlugin {
        return mfasfsrcsnk::DllGetClassObject(rclsid, riid, ppv);
    } else if clsid == CLSID_MPEG4ByteStreamHandlerPlugin
        || clsid == CLSID_MFMP3SinkClassFactory
        || clsid == CLSID_MFMPEG4SinkClassFactory
        || clsid == CLSID_MFFMPEG4SinkClassFactory
        || clsid == CLSID_MF3GPSinkClassFactory
    {
        return mfmp4srcsnk::DllGetClassObject(rclsid, riid, ppv);
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };

    let obj = Box::new(SrcSnkFactoryObj {
        vtbl_cf: ssf_cf_vtable().as_ptr(),
        vtbl_scf: ssf_scf_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        kind,
    });
    let ptr = Box::into_raw(obj) as *mut c_void;
    let hr = com_call_qi(ptr, riid, ppv);
    com_call_release(ptr);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn MFCreateWAVEMediaSink(
    p_target_byte_stream: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_media_sink: *mut *mut c_void,
) -> HRESULT {
    if p_target_byte_stream.is_null() || p_audio_media_type.is_null() || pp_media_sink.is_null() {
        if !pp_media_sink.is_null() {
            write_null_out(pp_media_sink);
        }
        return E_POINTER;
    }
    write_null_out(pp_media_sink);

    let mut caps = 0u32;
    let chr = com_call_slot(p_target_byte_stream, 3, (&mut caps as *mut u32) as u64, 0, 0);
    if chr < 0 {
        return chr;
    }
    if (caps & MFBYTESTREAM_IS_WRITABLE) == 0 {
        return E_INVALIDARG;
    }

    let mut wf_ptr: *mut u8 = std::ptr::null_mut();
    let mut wf_size = 0u32;
    let whr = MFCreateWaveFormatExFromMFMediaType(
        p_audio_media_type,
        &mut wf_ptr,
        &mut wf_size,
        0,
    );
    if whr < 0 || wf_ptr.is_null() || wf_size < 18 {
        if !wf_ptr.is_null() {
            CoTaskMemFree(wf_ptr as *mut c_void);
        }
        return if whr < 0 { whr } else { E_INVALIDARG };
    }
    // Copy first 18 bytes (sizeof(WAVEFORMATEX)) as Wine does, then update derived fields.
    let mut fmt_bytes = vec![0u8; 18];
    std::ptr::copy_nonoverlapping(wf_ptr, fmt_bytes.as_mut_ptr(), 18);
    CoTaskMemFree(wf_ptr as *mut c_void);

    let channels = u16::from_le_bytes([fmt_bytes[2], fmt_bytes[3]]);
    let sample_rate =
        u32::from_le_bytes([fmt_bytes[4], fmt_bytes[5], fmt_bytes[6], fmt_bytes[7]]);
    let bits_per_sample = u16::from_le_bytes([fmt_bytes[14], fmt_bytes[15]]);
    let block_align = channels.saturating_mul(bits_per_sample) / 8;
    let avg_bytes = sample_rate.saturating_mul(block_align as u32);
    fmt_bytes[8..12].copy_from_slice(&avg_bytes.to_le_bytes());
    fmt_bytes[12..14].copy_from_slice(&block_align.to_le_bytes());
    fmt_bytes[16..18].copy_from_slice(&0u16.to_le_bytes()); // cbSize = 0 for base WAVEFORMATEX

    let mut mt_clone: *mut c_void = std::ptr::null_mut();
    let mhr = MFCreateMediaType(&mut mt_clone);
    if mhr < 0 || mt_clone.is_null() {
        return if mhr < 0 { mhr } else { E_OUTOFMEMORY };
    }
    let _ = com_call_slot(p_audio_media_type, 32, mt_clone as u64, 0, 0);
    let Some(mt_owned) = OwnedCom::from_raw(mt_clone) else {
        return E_OUTOFMEMORY;
    };

    let Some(bs_owned) = OwnedCom::retain(p_target_byte_stream) else {
        return E_POINTER;
    };

    let mut eq: *mut c_void = std::ptr::null_mut();
    let ehr = MFCreateEventQueue(&mut eq);
    if ehr < 0 || eq.is_null() {
        return if ehr < 0 { ehr } else { E_OUTOFMEMORY };
    }
    let Some(eq_owned) = OwnedCom::from_raw(eq) else {
        return E_OUTOFMEMORY;
    };

    let mut seq: *mut c_void = std::ptr::null_mut();
    let sehr = MFCreateEventQueue(&mut seq);
    if sehr < 0 || seq.is_null() {
        return if sehr < 0 { sehr } else { E_OUTOFMEMORY };
    }
    let Some(seq_owned) = OwnedCom::from_raw(seq) else {
        return E_OUTOFMEMORY;
    };

    let obj = Box::new(WaveSinkObj {
        vtbl_sink: wave_sink_vtable().as_ptr(),
        vtbl_events: wave_events_vtable().as_ptr(),
        vtbl_clock_sink: wave_clock_vtable().as_ptr(),
        vtbl_type_handler: wave_th_vtable().as_ptr(),
        vtbl_stream_sink: wave_stream_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(WaveSinkState {
            flags: 0,
            event_queue: eq_owned,
            stream_event_queue: seq_owned,
            clock: None,
            media_type: mt_owned,
            fmt_bytes,
            bytestream: bs_owned,
            riff_size_offset: 0,
            data_size_offset: 0,
            data_length: 0,
            full_length: 0,
        }),
    });
    std::ptr::write_unaligned(pp_media_sink, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// Forwarding exports for callers resolving split Win10 MF sink/ASF factories from `mfsrcsnk.dll`

pub unsafe extern "win64" fn MFCreateMP3MediaSink(
    p_target_byte_stream: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreateMP3MediaSink(p_target_byte_stream, p_audio_media_type, pp_media_sink)
}

pub unsafe extern "win64" fn MFCreateMPEG4MediaSink(
    p_i_byte_stream: *mut c_void,
    p_video_media_type: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreateMPEG4MediaSink(
        p_i_byte_stream,
        p_video_media_type,
        p_audio_media_type,
        pp_i_media_sink,
    )
}

pub unsafe extern "win64" fn MFCreateFMPEG4MediaSink(
    p_i_byte_stream: *mut c_void,
    p_video_media_type: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreateFMPEG4MediaSink(
        p_i_byte_stream,
        p_video_media_type,
        p_audio_media_type,
        pp_i_media_sink,
    )
}

pub unsafe extern "win64" fn MFCreate3GPMediaSink(
    p_i_byte_stream: *mut c_void,
    p_video_media_type: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreate3GPMediaSink(
        p_i_byte_stream,
        p_video_media_type,
        p_audio_media_type,
        pp_i_media_sink,
    )
}

pub unsafe extern "win64" fn MFCreateASFByteStreamHandler(
    pp_handler: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFByteStreamHandler(pp_handler)
}

pub unsafe extern "win64" fn MFCreateASFMediaSink(
    p_i_byte_stream: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFMediaSink(p_i_byte_stream, pp_i_media_sink)
}

pub unsafe extern "win64" fn MFCreateASFContentInfo(
    pp_i_contentinfo: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFContentInfo(pp_i_contentinfo)
}

pub unsafe extern "win64" fn MFCreateASFProfile(pp_i_profile: *mut *mut c_void) -> HRESULT {
    mfasfsrcsnk::MFCreateASFProfile(pp_i_profile)
}

pub unsafe extern "win64" fn MFCreateASFProfileFromPresentationDescriptor(
    p_ipd: *mut c_void,
    pp_i_profile: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFProfileFromPresentationDescriptor(p_ipd, pp_i_profile)
}

pub unsafe extern "win64" fn MFCreateASFSplitter(pp_i_splitter: *mut *mut c_void) -> HRESULT {
    mfasfsrcsnk::MFCreateASFSplitter(pp_i_splitter)
}

pub unsafe extern "win64" fn MFCreateASFMultiplexer(
    pp_i_multiplexer: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFMultiplexer(pp_i_multiplexer)
}

pub unsafe extern "win64" fn MFCreateASFIndexer(pp_i_indexer: *mut *mut c_void) -> HRESULT {
    mfasfsrcsnk::MFCreateASFIndexer(pp_i_indexer)
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::mfplat::format_helpers::{
        MF_AUDIO_FORMAT_PCM, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_SAMPLES_PER_SECOND,
    };
    use crate::misc::mfplat::{MFCreateMemoryBuffer, MFCreateSample, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE};

    #[repr(C)]
    struct TestByteStream {
        vtbl: *const usize,
        refs: AtomicU32,
        inner: Mutex<(Vec<u8>, usize)>,
    }

    unsafe extern "win64" fn tbs_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if read_guid(riid) == Some(IID_IUnknown) {
            (*(this as *const TestByteStream)).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn tbs_add_ref(this: usize) -> u32 {
        (*(this as *const TestByteStream)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn tbs_release(this: usize) -> u32 {
        let prev = (*(this as *const TestByteStream)).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let _ = Box::from_raw(this as *mut TestByteStream);
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "win64" fn tbs_caps(_this: usize, pdw: *mut u32) -> HRESULT {
        std::ptr::write_unaligned(pdw, 0x07);
        S_OK
    }
    unsafe extern "win64" fn tbs_get_len(this: usize, pqw: *mut u64) -> HRESULT {
        let g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pqw, g.0.len() as u64);
        S_OK
    }
    unsafe extern "win64" fn tbs_set_len(this: usize, len: u64) -> HRESULT {
        let mut g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        g.0.resize(len as usize, 0);
        S_OK
    }
    unsafe extern "win64" fn tbs_get_pos(this: usize, pqw: *mut u64) -> HRESULT {
        let g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pqw, g.1 as u64);
        S_OK
    }
    unsafe extern "win64" fn tbs_set_pos(this: usize, pos: u64) -> HRESULT {
        let mut g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        g.1 = pos as usize;
        S_OK
    }
    unsafe extern "win64" fn tbs_is_eos(this: usize, pf: *mut BOOL) -> HRESULT {
        let g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pf, i32::from(g.1 >= g.0.len()));
        S_OK
    }
    unsafe extern "win64" fn tbs_read(this: usize, pb: *mut u8, cb: u32, pcb: *mut u32) -> HRESULT {
        let mut g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        let avail = g.0.len().saturating_sub(g.1).min(cb as usize);
        if avail > 0 {
            let p = g.1;
            std::ptr::copy_nonoverlapping(g.0.as_ptr().add(p), pb, avail);
            g.1 += avail;
        }
        if !pcb.is_null() {
            std::ptr::write_unaligned(pcb, avail as u32);
        }
        S_OK
    }
    unsafe extern "win64" fn tbs_write(this: usize, pb: *const u8, cb: u32, pcb: *mut u32) -> HRESULT {
        let mut g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        let p = g.1;
        let end = p + cb as usize;
        if g.0.len() < end {
            g.0.resize(end, 0);
        }
        if cb > 0 {
            std::ptr::copy_nonoverlapping(pb, g.0.as_mut_ptr().add(p), cb as usize);
        }
        g.1 = end;
        if !pcb.is_null() {
            std::ptr::write_unaligned(pcb, cb);
        }
        S_OK
    }
    unsafe extern "win64" fn tbs_unimpl(_this: usize) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn tbs_ok(_this: usize) -> HRESULT {
        S_OK
    }

    fn make_test_bs() -> *mut TestByteStream {
        static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
        let vt = VTBL.get_or_init(|| {
            register_vtable([
                tbs_qi as *const () as usize,
                tbs_add_ref as *const () as usize,
                tbs_release as *const () as usize,
                tbs_caps as *const () as usize,
                tbs_get_len as *const () as usize,
                tbs_set_len as *const () as usize,
                tbs_get_pos as *const () as usize,
                tbs_set_pos as *const () as usize,
                tbs_is_eos as *const () as usize,
                tbs_read as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_write as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_ok as *const () as usize,
                tbs_ok as *const () as usize,
            ])
        });
        Box::into_raw(Box::new(TestByteStream {
            vtbl: vt.as_ptr(),
            refs: AtomicU32::new(1),
            inner: Mutex::new((Vec::new(), 0)),
        }))
    }

    #[test]
    fn wave_media_sink_writes_valid_riff_wave_and_patches_sizes_on_finalize() {
        unsafe {
            let bs_raw = make_test_bs();
            let bs = bs_raw as *mut c_void;

            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            assert_eq!(
                com_call_slot(
                    mt,
                    24,
                    &MF_MT_MAJOR_TYPE as *const Guid as u64,
                    &MF_MEDIA_TYPE_AUDIO as *const Guid as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt,
                    24,
                    &MF_MT_SUBTYPE as *const Guid as u64,
                    &MF_AUDIO_FORMAT_PCM as *const Guid as u64,
                    0,
                ),
                S_OK
            );
            // SetUINT32 is slot 21
            assert_eq!(com_call_slot(mt, 21, &MF_MT_AUDIO_NUM_CHANNELS as *const Guid as u64, 2, 0), S_OK);
            assert_eq!(com_call_slot(mt, 21, &MF_MT_AUDIO_SAMPLES_PER_SECOND as *const Guid as u64, 48_000, 0), S_OK);
            assert_eq!(com_call_slot(mt, 21, &MF_MT_AUDIO_BITS_PER_SAMPLE as *const Guid as u64, 16, 0), S_OK);

            let mut sink: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateWAVEMediaSink(bs, mt, &mut sink), S_OK);

            let mut ss: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(sink, 8, 1, (&mut ss as *mut *mut c_void) as u64, 0),
                S_OK
            );

            // Process a 16-byte PCM sample
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMemoryBuffer(16, &mut buf), S_OK);
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut m = 0u32;
            let mut c = 0u32;
            assert_eq!(
                com_call_slot(buf, 3, (&mut p as *mut *mut u8) as u64, (&mut m as *mut u32) as u64, (&mut c as *mut u32) as u64),
                S_OK
            );
            std::ptr::copy_nonoverlapping([0x11u8; 16].as_ptr(), p, 16);
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            let _ = com_call_slot(buf, 6, 16, 0, 0);
            let _ = com_call_slot(sample, 42, buf as u64, 0, 0);
            com_call_release(buf);

            assert_eq!(com_call_slot(ss, 10, sample as u64, 0, 0), S_OK);
            com_call_release(sample);
            com_call_release(ss);

            // BeginFinalize synchronously
            assert_eq!(com_call_slot(sink, 12, 0, 0, 0), S_OK);

            let data = (*bs_raw).inner.lock().unwrap().0.clone();
            // Layout: RIFF(4) + size(4) + WAVE(4) + JUNK(4+4+28=36) + fmt (4+4+18=26) + data(4+4) + payload(16) = 98 bytes
            assert_eq!(data.len(), 98);
            assert_eq!(&data[0..4], b"RIFF");
            assert_eq!(u32::from_le_bytes([data[4], data[5], data[6], data[7]]), 90);
            assert_eq!(&data[8..12], b"WAVE");
            assert_eq!(&data[12..16], b"JUNK");
            assert_eq!(&data[48..52], b"fmt ");
            assert_eq!(&data[74..78], b"data");
            assert_eq!(u32::from_le_bytes([data[78], data[79], data[80], data[81]]), 16);
            assert_eq!(&data[82..98], &[0x11u8; 16]);

            assert_eq!(com_call_slot(sink, 11, 0, 0, 0), S_OK); // Shutdown
            com_call_release(sink);
            com_call_release(mt);
            com_call_release(bs);
        }
    }

    #[test]
    fn dll_get_class_object_resolves_plugins_and_forwards() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            for clsid in [
                CLSID_AVIByteStreamPlugin,
                CLSID_WAVByteStreamPlugin,
                CLSID_MP3ByteStreamPlugin,
                CLSID_MFWAVESinkClassFactory,
                CLSID_AsfByteStreamPlugin,
                CLSID_MPEG4ByteStreamHandlerPlugin,
            ] {
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(DllGetClassObject(&clsid, &IID_IClassFactory, &mut cf), S_OK);
                assert!(!cf.is_null());
                com_call_release(cf);
            }

            let mut prof: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFProfile(&mut prof), S_OK);
            assert!(!prof.is_null());
            com_call_release(prof);
        }
    }
}
