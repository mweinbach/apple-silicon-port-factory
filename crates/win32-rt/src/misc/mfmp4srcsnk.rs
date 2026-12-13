// Ported from Wine 11.23 dlls/mfmp4srcsnk/ (LGPL-2.1-or-later)
//! `mfmp4srcsnk.dll`: Media Foundation MPEG-4 Byte Stream Handler and MP3/MPEG-4/fMP4/3GP
//! Media Sink COM implementations.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mf::{
    check_hr, compressed_audio::{self, Framing, Kind as AudioKind},
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFStreamSink, MEDIASINK_FIXED_STREAMS,
    MEDIASINK_RATELESS, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};
use crate::misc::mfasfsrcsnk::IID_IMFFinalizableMediaSink;
use crate::misc::mfreadwrite::{Mp4Mode, Mp4Sink};
use crate::misc::mferror::{
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST, MF_E_NOTACCEPTING,
    MF_E_INVALIDINDEX, MF_E_INVALIDSTREAMNUMBER, MF_E_NOT_INITIALIZED,
    MF_E_NO_CLOCK, MF_E_NO_MORE_TYPES, MF_E_SHUTDOWN, MF_E_STREAMSINKS_FIXED,
    MF_E_STREAMSINK_REMOVED,
};
use crate::misc::mfplat::format_helpers::{
    mediatype_guid, MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO,
};
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFMediaTypeHandler, MFCreateAsyncResult, MFCreateEventQueue,
    MFCreateMediaType, MFPutWorkItemEx, MFASYNC_CALLBACK_QUEUE_STANDARD, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs & IIDs (mfmp4srcsnk.idl / wine/mfinternal.idl)
// ============================================================================

pub const CLSID_MPEG4ByteStreamHandlerPlugin: Guid =
    guid("271c3902-6095-4c45-a22f-20091816ee9e");
pub const CLSID_MFMP3SinkClassFactory: Guid = guid("11275a82-5e5a-47fd-a01c-3683c12fb196");
pub const CLSID_MFMPEG4SinkClassFactory: Guid = guid("a22c4fc7-6e91-4e1d-89e9-53b2667b72ba");
pub const CLSID_MFFMPEG4SinkClassFactory: Guid = guid("60f9f51e-4613-4b35-ae88-332542b567b8");
pub const CLSID_MF3GPSinkClassFactory: Guid = guid("e54cdfaf-2381-4cad-ab99-f38517127d5c");

pub const IID_IMFSinkClassFactory: Guid = guid("37aa1c3b-620f-477e-bef9-ac4aa85be95d");

const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
const GUID_NULL: Guid = Guid::ZERO;

static SERVER_LOCKS: AtomicU64 = AtomicU64::new(0);

// ============================================================================
// Lock-Safe Owned COM Pointer Wrapper & Helpers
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

unsafe fn clone_media_type(src: *mut c_void) -> Result<Arc<OwnedCom>, HRESULT> {
    let mut dst: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut dst);
    if hr < 0 || dst.is_null() {
        return Err(if hr < 0 { hr } else { E_OUTOFMEMORY });
    }
    let chr = com_call_slot(src, 32, dst as u64, 0, 0);
    if chr < 0 {
        com_call_release(dst);
        return Err(chr);
    }
    OwnedCom::from_raw(dst).ok_or(E_OUTOFMEMORY)
}

unsafe fn media_type_major(mt: *mut c_void) -> Option<Guid> {
    let mut g = Guid::ZERO;
    let hr = com_call_slot(
        mt,
        10,
        &MF_MT_MAJOR_TYPE as *const Guid as u64,
        (&mut g as *mut Guid) as u64,
        0,
    );
    if hr >= 0 {
        Some(g)
    } else {
        None
    }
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
    let out = if lhr < 0 {
        Err(lhr)
    } else {
        let mut bytes = Vec::new();
        let result = if cur_len > max_len || (cur_len != 0 && data_ptr.is_null()) {
            Err(E_FAIL)
        } else if bytes.try_reserve_exact(cur_len as usize).is_err() {
            Err(E_OUTOFMEMORY)
        } else {
            if cur_len != 0 {
                bytes.extend_from_slice(std::slice::from_raw_parts(data_ptr, cur_len as usize));
            }
            Ok(bytes)
        };
        let unlocked = com_call_slot(buf, 4, 0, 0, 0);
        result.and_then(|bytes| check_hr(unlocked).map(|_| bytes))
    };
    com_call_release(buf);
    out
}

unsafe fn bs_write_all(bs: *mut c_void, mut data: &[u8]) -> HRESULT {
    while !data.is_empty() {
        let size = data.len().min(u32::MAX as usize);
        let mut written = 0u32;
        let hr = com_call_slot(bs, 12, data.as_ptr() as u64, size as u64, &mut written as *mut u32 as u64);
        if hr < 0 {
            return hr;
        }
        if written == 0 || written as usize > size {
            return E_FAIL;
        }
        data = &data[written as usize..];
    }
    S_OK
}

// ============================================================================
// Container Media Sink (MP3, MPEG-4, fMP4, 3GP)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
    Audio(AudioKind),
    Mp3,
    Mpeg4,
    FMpeg4,
    ThreeGp,
}

/// The transcode profile negotiator and fixed-stream sink must agree on
/// which coded elementary streams this muxer can describe.
pub(crate) fn mp4_supports_subtype(three_gp: bool, major: Guid, subtype: Guid) -> bool {
    use crate::misc::mfreadwrite::{
        MFAudioFormat_AAC, MFAudioFormat_Float, MFAudioFormat_PCM, MFVideoFormat_H264,
        MFVideoFormat_HEVC,
    };
    if major == MF_MEDIA_TYPE_VIDEO {
        subtype == MFVideoFormat_H264 || (!three_gp && subtype == MFVideoFormat_HEVC)
    } else if major == MF_MEDIA_TYPE_AUDIO {
        subtype == MFAudioFormat_AAC
            || (!three_gp && (subtype == MFAudioFormat_Float || subtype == MFAudioFormat_PCM))
    } else {
        false
    }
}

impl ContainerKind {
    fn mp4_mode(self) -> Option<Mp4Mode> {
        match self {
            Self::Mpeg4 => Some(Mp4Mode::File),
            Self::FMpeg4 => Some(Mp4Mode::Fragmented),
            Self::ThreeGp => Some(Mp4Mode::ThreeGp),
            _ => None,
        }
    }

    unsafe fn framing(self, mt: *mut c_void, major: Guid) -> Result<Framing, HRESULT> {
        if media_type_major(mt) != Some(major) {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        match self {
            Self::Audio(kind) => kind.framing(mt),
            Self::Mp3 if compressed_audio::subtype(mt)? != mediatype_guid(0x55) => {
                Err(MF_E_INVALIDMEDIATYPE)
            }
            Self::Mpeg4 | Self::FMpeg4 | Self::ThreeGp => {
                // Profiles can still negotiate rate, dimensions and codec
                // configuration before ProcessSample. Require a declared,
                // supported codec now and validate its full description when
                // opening the muxer, before writing even the file header.
                let subtype = compressed_audio::subtype(mt)?;
                if !mp4_supports_subtype(self == Self::ThreeGp, major, subtype) {
                    log::warn!(target:"mf", "Unsupported media subtype for the requested MP4 or 3GP container");
                    return Err(MF_E_INVALIDMEDIATYPE);
                }
                Ok(Framing::PassThrough)
            }
            Self::Mp3 => Ok(Framing::PassThrough),
        }
    }
}

struct ContainerStream {
    id: u32,
    major_type: Guid,
    framing: Framing,
    media_type: Arc<OwnedCom>,
    event_queue: Arc<OwnedCom>,
}

struct ContainerSinkState {
    kind: ContainerKind,
    shutdown: bool,
    finalized: bool,
    writing: bool,
    started: bool,
    muxer: Option<Mp4Sink>,
    bytestream: Arc<OwnedCom>,
    event_queue: Arc<OwnedCom>,
    clock: Option<Arc<OwnedCom>>,
    streams: Vec<ContainerStream>,
}

// Hold the muxer outside the state lock throughout a guest byte-stream call.
// Media types can change until the first packet. Only the first write needs
// a snapshot of their attributes.
struct OutputPass {
    muxer: Option<Mp4Sink>,
    setup: Option<(Mp4Mode, Vec<Arc<OwnedCom>>)>,
}

impl OutputPass {
    fn take(st: &mut ContainerSinkState) -> Self {
        let setup = st.kind.mp4_mode().filter(|_| st.muxer.is_none())
            .map(|mode| (mode, st.streams.iter().map(|s| s.media_type.clone()).collect()));
        Self { muxer: st.muxer.take(), setup }
    }

    unsafe fn prepare(&mut self, stream: *mut c_void) -> Result<(), HRESULT> {
        if let Some((mode, types)) = self.setup.take() {
            let pointers: Vec<_> = types.iter().map(|mt| mt.as_ptr()).collect();
            self.muxer = Some(Mp4Sink::open(stream, mode, &pointers)?);
        }
        Ok(())
    }
}

#[repr(C)]
struct ContainerSinkObj {
    vtbl_sink: *const usize,       // offset 0: IMFFinalizableMediaSink / IMFMediaSink
    vtbl_events: *const usize,     // offset 8: IMFMediaEventGenerator
    vtbl_clock_sink: *const usize, // offset 16: IMFClockStateSink
    refs: AtomicU32,
    state: Mutex<ContainerSinkState>,
}

const OFF_EVENTS: usize = std::mem::offset_of!(ContainerSinkObj, vtbl_events);
const OFF_CLOCK: usize = std::mem::offset_of!(ContainerSinkObj, vtbl_clock_sink);

#[inline]
unsafe fn sink_from_offset<'a>(this: usize, off: usize) -> Option<&'a ContainerSinkObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const ContainerSinkObj))
    }
}

#[repr(C)]
struct ContainerStreamSinkObj {
    vtbl_stream: *const usize,       // offset 0: IMFStreamSink
    vtbl_type_handler: *const usize, // offset 8: IMFMediaTypeHandler
    refs: AtomicU32,
    parent_sink: usize, // AddRef'd ContainerSinkObj*
    stream_id: u32,
}

const OFF_TH: usize = std::mem::offset_of!(ContainerStreamSinkObj, vtbl_type_handler);

#[inline]
unsafe fn stream_from_offset<'a>(this: usize, off: usize) -> Option<&'a ContainerStreamSinkObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const ContainerStreamSinkObj))
    }
}

unsafe extern "win64" fn csink_qi_common(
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
    let Some(obj) = sink_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown
        || iid == IID_IMFMediaSink
        || iid == IID_IMFFinalizableMediaSink
    {
        base
    } else if iid == IID_IMFMediaEventGenerator {
        base + OFF_EVENTS
    } else if iid == IID_IMFClockStateSink {
        base + OFF_CLOCK
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn csink_add_ref_base(base: usize) -> u32 {
    sink_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn csink_release_base(base: usize) -> u32 {
    let Some(obj) = sink_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut ContainerSinkObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn csink_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    csink_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn csink_add_ref(this: usize) -> u32 {
    csink_add_ref_base(this)
}
unsafe extern "win64" fn csink_release(this: usize) -> u32 {
    csink_release_base(this)
}
unsafe extern "win64" fn csink_get_characteristics(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw, MEDIASINK_FIXED_STREAMS | MEDIASINK_RATELESS);
    S_OK
}
unsafe extern "win64" fn csink_add_stream_sink(
    this: usize,
    _id: u32,
    _mt: *mut c_void,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    if !pp_ss.is_null() {
        write_null_out(pp_ss);
    }
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}
unsafe extern "win64" fn csink_remove_stream_sink(this: usize, _id: u32) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}
unsafe extern "win64" fn csink_get_stream_sink_count(this: usize, pc: *mut u32) -> HRESULT {
    if pc.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pc, st.streams.len() as u32);
    S_OK
}
unsafe extern "win64" fn csink_get_stream_sink_by_index(
    this: usize,
    idx: u32,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    if pp_ss.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_ss);
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let id = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        match st.streams.get(idx as usize) {
            Some(s) => s.id,
            None => return MF_E_INVALIDINDEX,
        }
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let ss = Box::new(ContainerStreamSinkObj {
        vtbl_stream: cstream_vtable().as_ptr(),
        vtbl_type_handler: cth_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        parent_sink: this,
        stream_id: id,
    });
    std::ptr::write_unaligned(pp_ss, Box::into_raw(ss) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn csink_get_stream_sink_by_id(
    this: usize,
    id: u32,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    if pp_ss.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_ss);
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if !st.streams.iter().any(|s| s.id == id) {
            return MF_E_INVALIDSTREAMNUMBER;
        }
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let ss = Box::new(ContainerStreamSinkObj {
        vtbl_stream: cstream_vtable().as_ptr(),
        vtbl_type_handler: cth_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        parent_sink: this,
        stream_id: id,
    });
    std::ptr::write_unaligned(pp_ss, Box::into_raw(ss) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn csink_set_presentation_clock(
    this: usize,
    p_clock: *mut c_void,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let new_clk = OwnedCom::retain(p_clock);
    let old_clk = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            drop(new_clk);
            return MF_E_SHUTDOWN;
        }
        std::mem::replace(&mut st.clock, new_clk.clone())
    };
    let clk_sink_ptr = (this + OFF_CLOCK) as u64;
    if let Some(old) = old_clk {
        let _ = com_call_slot(old.as_ptr(), 12, clk_sink_ptr, 0, 0);
    }
    if let Some(clk) = new_clk {
        let _ = com_call_slot(clk.as_ptr(), 11, clk_sink_ptr, 0, 0);
    }
    S_OK
}
unsafe extern "win64" fn csink_get_presentation_clock(
    this: usize,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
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
unsafe extern "win64" fn csink_shutdown(this: usize) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, old_clk, seqs) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.shutdown = true;
        let eq = Arc::clone(&st.event_queue);
        let clk = st.clock.take();
        let seqs: Vec<Arc<OwnedCom>> = st
            .streams
            .iter()
            .map(|s| Arc::clone(&s.event_queue))
            .collect();
        (eq, clk, seqs)
    };
    let _ = com_call_slot(eq.as_ptr(), 9, 0, 0, 0);
    for seq in seqs {
        let _ = com_call_slot(seq.as_ptr(), 9, 0, 0, 0);
    }
    if let Some(clk) = old_clk {
        let _ = com_call_slot(clk.as_ptr(), 12, (this + OFF_CLOCK) as u64, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn csink_begin_finalize(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let prep = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.writing {
            return MF_E_NOTACCEPTING;
        }
        if st.finalized {
            Err(E_INVALIDARG)
        } else {
            st.finalized = true;
            Ok((Arc::clone(&st.bytestream), OutputPass::take(&mut st)))
        }
    };
    let status = match prep {
        Err(e) => e,
        Ok((bs, mut pass)) => pass.prepare(bs.as_ptr()).and_then(|()| {
            match pass.muxer {
                Some(muxer) => muxer.finalize(),
                // MP3, ADTS and AC-3 have no container trailer.
                None => Ok(()),
            }
        }).map_or_else(|hr| hr, |_| S_OK),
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

unsafe extern "win64" fn csink_end_finalize(_this: usize, p_result: *mut c_void) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    com_call_slot(p_result, 4, 0, 0, 0)
}

fn csink_vtable() -> &'static [usize; 14] {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            csink_qi as *const () as usize,
            csink_add_ref as *const () as usize,
            csink_release as *const () as usize,
            csink_get_characteristics as *const () as usize,
            csink_add_stream_sink as *const () as usize,
            csink_remove_stream_sink as *const () as usize,
            csink_get_stream_sink_count as *const () as usize,
            csink_get_stream_sink_by_index as *const () as usize,
            csink_get_stream_sink_by_id as *const () as usize,
            csink_set_presentation_clock as *const () as usize,
            csink_get_presentation_clock as *const () as usize,
            csink_shutdown as *const () as usize,
            csink_begin_finalize as *const () as usize,
            csink_end_finalize as *const () as usize,
        ])
    })
}

// --- IMFMediaEventGenerator (7 slots) ---

unsafe extern "win64" fn cev_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < OFF_EVENTS {
        return E_INVALIDARG;
    }
    csink_qi_common(this - OFF_EVENTS, riid, ppv)
}
unsafe extern "win64" fn cev_add_ref(this: usize) -> u32 {
    if this < OFF_EVENTS {
        return 0;
    }
    csink_add_ref_base(this - OFF_EVENTS)
}
unsafe extern "win64" fn cev_release(this: usize) -> u32 {
    if this < OFF_EVENTS {
        return 0;
    }
    csink_release_base(this - OFF_EVENTS)
}
unsafe extern "win64" fn cev_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 3, flags as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn cev_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 4, cb as u64, state as u64, 0)
}
unsafe extern "win64" fn cev_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 5, res as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn cev_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_EVENTS) else {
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

fn cevents_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            cev_qi as *const () as usize,
            cev_add_ref as *const () as usize,
            cev_release as *const () as usize,
            cev_get_event as *const () as usize,
            cev_begin_get_event as *const () as usize,
            cev_end_get_event as *const () as usize,
            cev_queue_event as *const () as usize,
        ])
    })
}

// --- IMFClockStateSink (8 slots, slot 7 bridged for f32) ---

unsafe extern "win64" fn cclk_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < OFF_CLOCK {
        return E_INVALIDARG;
    }
    csink_qi_common(this - OFF_CLOCK, riid, ppv)
}
unsafe extern "win64" fn cclk_add_ref(this: usize) -> u32 {
    if this < OFF_CLOCK {
        return 0;
    }
    csink_add_ref_base(this - OFF_CLOCK)
}
unsafe extern "win64" fn cclk_release(this: usize) -> u32 {
    if this < OFF_CLOCK {
        return 0;
    }
    csink_release_base(this - OFF_CLOCK)
}

unsafe fn broadcast_stream_event(obj: &ContainerSinkObj, met: u32) -> HRESULT {
    let eqs: Vec<Arc<OwnedCom>> = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.streams.iter().map(|s| Arc::clone(&s.event_queue)).collect()
    };
    for eq in eqs {
        let _ = com_call_slot_raw(
            eq.as_ptr(),
            7,
            &[met as u64, &GUID_NULL as *const Guid as u64, S_OK as u32 as u64, 0],
        );
    }
    S_OK
}

unsafe extern "win64" fn cclk_on_start(this: usize, _systime: i64, _offset: i64) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    broadcast_stream_event(obj, ME_STREAM_SINK_STARTED)
}
unsafe extern "win64" fn cclk_on_stop(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    broadcast_stream_event(obj, ME_STREAM_SINK_STOPPED)
}
unsafe extern "win64" fn cclk_on_pause(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    broadcast_stream_event(obj, ME_STREAM_SINK_PAUSED)
}
unsafe extern "win64" fn cclk_on_restart(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    broadcast_stream_event(obj, ME_STREAM_SINK_STARTED)
}

unsafe extern "win64" fn cclk_on_set_rate(this: usize, _systime: i64, _rate: f32) -> HRESULT {
    if sink_from_offset(this, OFF_CLOCK).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
crate::win64_bridge!(fn cclk_on_set_rate(usize, i64, f32) -> HRESULT);

fn cclock_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            cclk_qi as *const () as usize,
            cclk_add_ref as *const () as usize,
            cclk_release as *const () as usize,
            cclk_on_start as *const () as usize,
            cclk_on_stop as *const () as usize,
            cclk_on_pause as *const () as usize,
            cclk_on_restart as *const () as usize,
            crate::bridge_entry!(cclk_on_set_rate) as usize,
        ])
    })
}

// --- IMFStreamSink (13 slots) + IMFMediaTypeHandler (9 slots) ---

unsafe extern "win64" fn css_qi_common(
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
    let Some(ss) = stream_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown || iid == IID_IMFStreamSink || iid == IID_IMFMediaEventGenerator
    {
        base
    } else if iid == IID_IMFMediaTypeHandler {
        base + OFF_TH
    } else {
        return E_NOINTERFACE;
    };
    ss.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn css_add_ref_base(base: usize) -> u32 {
    stream_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn css_release_base(base: usize) -> u32 {
    let Some(ss) = stream_from_offset(base, 0) else {
        return 0;
    };
    let prev = ss.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let boxed = Box::from_raw(base as *mut ContainerStreamSinkObj);
        let parent = boxed.parent_sink;
        drop(boxed);
        if parent != 0 {
            csink_release_base(parent);
        }
        0
    } else {
        prev - 1
    }
}

unsafe fn css_lookup_eq(ss: &ContainerStreamSinkObj) -> Result<Arc<OwnedCom>, HRESULT> {
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return Err(MF_E_STREAMSINK_REMOVED);
    };
    let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return Err(MF_E_STREAMSINK_REMOVED);
    }
    st.streams
        .iter()
        .find(|s| s.id == ss.stream_id)
        .map(|s| Arc::clone(&s.event_queue))
        .ok_or(MF_E_STREAMSINK_REMOVED)
}

unsafe extern "win64" fn css_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    css_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn css_add_ref(this: usize) -> u32 {
    css_add_ref_base(this)
}
unsafe extern "win64" fn css_release(this: usize) -> u32 {
    css_release_base(this)
}
unsafe extern "win64" fn css_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match css_lookup_eq(ss) {
        Ok(eq) => com_call_slot(eq.as_ptr(), 3, flags as u64, pp_ev as u64, 0),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn css_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match css_lookup_eq(ss) {
        Ok(eq) => com_call_slot(eq.as_ptr(), 4, cb as u64, state as u64, 0),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn css_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match css_lookup_eq(ss) {
        Ok(eq) => com_call_slot(eq.as_ptr(), 5, res as u64, pp_ev as u64, 0),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn css_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match css_lookup_eq(ss) {
        Ok(eq) => com_call_slot_raw(
            eq.as_ptr(),
            7,
            &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(E_FAIL),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn css_get_media_sink(this: usize, pp_sink: *mut *mut c_void) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    if parent.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_STREAMSINK_REMOVED;
    }
    parent.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_sink, ss.parent_sink as *mut c_void);
    S_OK
}
unsafe extern "win64" fn css_get_identifier(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pdw, ss.stream_id);
    S_OK
}
unsafe extern "win64" fn css_get_media_type_handler(
    this: usize,
    pp_th: *mut *mut c_void,
) -> HRESULT {
    if pp_th.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_th);
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    ss.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_th, (this + OFF_TH) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn css_process_sample(this: usize, p_sample: *mut c_void) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let (bs, framing, mut pass) = {
        let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        if st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        if st.writing {
            return MF_E_NOTACCEPTING;
        }
        let Some(framing) = st.streams.iter().find(|s| s.id == ss.stream_id).map(|s| s.framing) else {
            return MF_E_STREAMSINK_REMOVED;
        };
        st.writing = true;
        (Arc::clone(&st.bytestream), framing, OutputPass::take(&mut st))
    };
    // Do not lock across a guest sample or stream callback. Reentrant
    // ProcessSample and BeginFinalize observe writing until the packet is done.
    let result = (|| {
        let bytes = framing.packet(read_sample_bytes(p_sample)?)?;
        if parent.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
            return Err(MF_E_STREAMSINK_REMOVED);
        }
        pass.prepare(bs.as_ptr())?;
        if let Some(muxer) = &mut pass.muxer {
            return muxer.sample((ss.stream_id - 1) as usize, p_sample, &bytes);
        }
        check_hr(bs_write_all(bs.as_ptr(), &bytes))?;
        Ok(bytes.len() as u64)
    })();
    let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
    st.writing = false;
    st.started |= result.is_ok() || pass.muxer.as_ref().is_some_and(Mp4Sink::started);
    st.muxer = pass.muxer;
    result.map_or_else(|hr| hr, |_| S_OK)
}
unsafe extern "win64" fn css_place_marker(
    this: usize,
    marker_type: u32,
    marker_val: *const u8,
    ctx_val: *const u8,
) -> HRESULT {
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    if marker_type > 3 || (marker_type >= 2 && marker_val.is_null()) {
        return E_INVALIDARG;
    }
    {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        if st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        if st.writing {
            return MF_E_NOTACCEPTING;
        }
    }
    // The compressed sink writes synchronously, so all prior packets have
    // been consumed when this event is queued. The queue copies the context.
    css_queue_event(this, crate::misc::mf::ME_STREAM_SINK_MARKER, &GUID_NULL, S_OK, ctx_val)
}
unsafe extern "win64" fn css_flush(this: usize) -> HRESULT {
    let Some(ss) = stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if css_lookup_eq(ss).is_err() {
        return MF_E_STREAMSINK_REMOVED;
    }
    S_OK
}

fn cstream_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            css_qi as *const () as usize,
            css_add_ref as *const () as usize,
            css_release as *const () as usize,
            css_get_event as *const () as usize,
            css_begin_get_event as *const () as usize,
            css_end_get_event as *const () as usize,
            css_queue_event as *const () as usize,
            css_get_media_sink as *const () as usize,
            css_get_identifier as *const () as usize,
            css_get_media_type_handler as *const () as usize,
            css_process_sample as *const () as usize,
            css_place_marker as *const () as usize,
            css_flush as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn cth_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < OFF_TH {
        return E_INVALIDARG;
    }
    css_qi_common(this - OFF_TH, riid, ppv)
}
unsafe extern "win64" fn cth_add_ref(this: usize) -> u32 {
    if this < OFF_TH {
        return 0;
    }
    css_add_ref_base(this - OFF_TH)
}
unsafe extern "win64" fn cth_release(this: usize) -> u32 {
    if this < OFF_TH {
        return 0;
    }
    css_release_base(this - OFF_TH)
}
unsafe extern "win64" fn cth_is_supported(
    this: usize,
    p_mt: *mut c_void,
    pp_closest: *mut *mut c_void,
) -> HRESULT {
    if !pp_closest.is_null() {
        write_null_out(pp_closest);
    }
    if p_mt.is_null() {
        return E_POINTER;
    }
    let Some(ss) = stream_from_offset(this, OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let (kind, major) = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        let Some(stream) = st.streams.iter().find(|s| s.id == ss.stream_id) else {
            return MF_E_STREAMSINK_REMOVED;
        };
        (st.kind, stream.major_type)
    };
    kind.framing(p_mt, major).map_or_else(|hr| hr, |_| S_OK)
}
unsafe extern "win64" fn cth_get_count(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    if stream_from_offset(this, OFF_TH).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw, 1);
    S_OK
}
unsafe extern "win64" fn cth_get_by_index(
    this: usize,
    idx: u32,
    pp_mt: *mut *mut c_void,
) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    if idx != 0 {
        return MF_E_NO_MORE_TYPES;
    }
    cth_get_current(this, pp_mt)
}
unsafe extern "win64" fn cth_set_current(this: usize, p_mt: *mut c_void) -> HRESULT {
    if p_mt.is_null() {
        return E_POINTER;
    }
    let Some(ss) = stream_from_offset(this, OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let cloned = match clone_media_type(p_mt) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let (kind, major) = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stream) = st.streams.iter().find(|s| s.id == ss.stream_id) else {
            return MF_E_STREAMSINK_REMOVED;
        };
        (st.kind, stream.major_type)
    };
    let framing = match kind.framing(cloned.as_ptr(), major) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        if st.writing || st.finalized || st.started {
            return MF_E_INVALIDREQUEST;
        }
        let Some(stream) = st.streams.iter_mut().find(|s| s.id == ss.stream_id) else {
            return MF_E_STREAMSINK_REMOVED;
        };
        stream.framing = framing;
        let old = std::mem::replace(&mut stream.media_type, cloned);
        // A rejected first sample can leave a prepared muxer. Replace it
        // outside the lock if the caller changes the preliminary media type.
        (old, st.muxer.take())
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn cth_get_current(this: usize, pp_mt: *mut *mut c_void) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    let Some(ss) = stream_from_offset(this, OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let mt = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams
            .iter()
            .find(|s| s.id == ss.stream_id)
            .map(|s| Arc::clone(&s.media_type))
    };
    let Some(mt) = mt else {
        return MF_E_NOT_INITIALIZED;
    };
    std::ptr::write_unaligned(pp_mt, mt.clone_raw());
    S_OK
}
unsafe extern "win64" fn cth_get_major_type(this: usize, p_guid: *mut Guid) -> HRESULT {
    if p_guid.is_null() {
        return E_POINTER;
    }
    let Some(ss) = stream_from_offset(this, OFF_TH) else {
        return E_INVALIDARG;
    };
    let Some(parent) = sink_from_offset(ss.parent_sink, 0) else {
        return MF_E_STREAMSINK_REMOVED;
    };
    let major = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        st.streams
            .iter()
            .find(|s| s.id == ss.stream_id)
            .map(|s| s.major_type)
            .unwrap_or(MF_MEDIA_TYPE_AUDIO)
    };
    write_guid(p_guid, major);
    S_OK
}

fn cth_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            cth_qi as *const () as usize,
            cth_add_ref as *const () as usize,
            cth_release as *const () as usize,
            cth_is_supported as *const () as usize,
            cth_get_count as *const () as usize,
            cth_get_by_index as *const () as usize,
            cth_set_current as *const () as usize,
            cth_get_current as *const () as usize,
            cth_get_major_type as *const () as usize,
        ])
    })
}

unsafe fn create_container_sink(
    kind: ContainerKind,
    p_byte_stream: *mut c_void,
    p_video_mt: *mut c_void,
    p_audio_mt: *mut c_void,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    if p_byte_stream.is_null() || pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    if p_video_mt.is_null() && p_audio_mt.is_null() {
        return E_INVALIDARG;
    }
    let mut caps = 0u32;
    let chr = com_call_slot(p_byte_stream, 3, (&mut caps as *mut u32) as u64, 0, 0);
    if chr < 0 {
        return chr;
    }
    if (caps & MFBYTESTREAM_IS_WRITABLE) == 0 {
        return E_INVALIDARG;
    }
    if kind.mp4_mode().is_some() && caps & 4 == 0 {
        return crate::misc::mferror::MF_E_BYTESTREAM_NOT_SEEKABLE;
    }
    let Some(bs) = OwnedCom::retain(p_byte_stream) else {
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

    let mut streams = Vec::new();
    let mut next_id = 1u32;
    for &(mt_ptr, default_major) in &[
        (p_video_mt, MF_MEDIA_TYPE_VIDEO),
        (p_audio_mt, MF_MEDIA_TYPE_AUDIO),
    ] {
        if mt_ptr.is_null() {
            continue;
        }
        let mt_owned = match clone_media_type(mt_ptr) {
            Ok(c) => c,
            Err(hr) => return hr,
        };
        if matches!(kind, ContainerKind::Mp3) {
            // IMFSinkClassFactory also accepts a partial audio type. Supply the
            // same default as MFCreateMP3MediaSink on our private copy only.
            let key = &MF_MT_SUBTYPE as *const Guid as u64;
            let mut subtype = Guid::ZERO;
            let hr = com_call_slot(mt_owned.as_ptr(), 10, key, &mut subtype as *mut Guid as u64, 0);
            if hr == crate::misc::mfplat::MF_E_ATTRIBUTENOTFOUND {
                let mp3 = mediatype_guid(0x55);
                let hr = com_call_slot(mt_owned.as_ptr(), 24, key, &mp3 as *const Guid as u64, 0);
                if hr < 0 {
                    return hr;
                }
            }
        }
        let framing = match kind.framing(mt_owned.as_ptr(), default_major) {
            Ok(value) => value,
            Err(hr) => return hr,
        };
        let mut seq: *mut c_void = std::ptr::null_mut();
        let shr = MFCreateEventQueue(&mut seq);
        if shr < 0 || seq.is_null() {
            return if shr < 0 { shr } else { E_OUTOFMEMORY };
        }
        let Some(seq_owned) = OwnedCom::from_raw(seq) else {
            return E_OUTOFMEMORY;
        };
        streams.push(ContainerStream {
            id: next_id,
            major_type: default_major,
            framing,
            media_type: mt_owned,
            event_queue: seq_owned,
        });
        next_id += 1;
    }

    let obj = Box::new(ContainerSinkObj {
        vtbl_sink: csink_vtable().as_ptr(),
        vtbl_events: cevents_vtable().as_ptr(),
        vtbl_clock_sink: cclock_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ContainerSinkState {
            kind,
            shutdown: false,
            finalized: false,
            writing: false,
            started: false,
            muxer: None,
            bytestream: bs,
            event_queue: eq_owned,
            clock: None,
            streams,
        }),
    });
    std::ptr::write_unaligned(pp_sink, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// IClassFactory + IMFSinkClassFactory
// ============================================================================

#[derive(Clone, Copy)]
enum FactoryTarget {
    Mpeg4Handler,
    Sink(ContainerKind),
}

#[repr(C)]
struct Mp4FactoryObj {
    vtbl_cf: *const usize,  // offset 0: IClassFactory
    vtbl_scf: *const usize, // offset 8: IMFSinkClassFactory
    refs: AtomicU32,
    target: FactoryTarget,
}

const OFF_SCF: usize = std::mem::offset_of!(Mp4FactoryObj, vtbl_scf);

#[inline]
unsafe fn fac_from_offset<'a>(this: usize, off: usize) -> Option<&'a Mp4FactoryObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const Mp4FactoryObj))
    }
}

unsafe extern "win64" fn fac_qi_common(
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
    let Some(obj) = fac_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown || iid == IID_IClassFactory {
        base
    } else if iid == IID_IMFSinkClassFactory && matches!(obj.target, FactoryTarget::Sink(_)) {
        base + OFF_SCF
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}
unsafe extern "win64" fn fac_add_ref_base(base: usize) -> u32 {
    fac_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn fac_release_base(base: usize) -> u32 {
    let Some(obj) = fac_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut Mp4FactoryObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    fac_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    fac_add_ref_base(this)
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    fac_release_base(this)
}
unsafe extern "win64" fn cf_create_instance(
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
    let Some(obj) = fac_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match obj.target {
        FactoryTarget::Mpeg4Handler => {
            let mut ptr = std::ptr::null_mut();
            let hr = crate::misc::mf::source_resolver::create_handler(
                crate::misc::mf::open_mp4_stream, 0, &mut ptr,
            );
            if hr < 0 { return hr; }
            let hr = com_call_qi(ptr, riid, ppv);
            com_call_release(ptr);
            hr
        }
        FactoryTarget::Sink(_) => fac_qi_common(this, riid, ppv),
    }
}
unsafe extern "win64" fn cf_lock_server(_this: usize, f_lock: BOOL) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn mp4_cf_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn scf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < OFF_SCF {
        return E_INVALIDARG;
    }
    fac_qi_common(this - OFF_SCF, riid, ppv)
}
unsafe extern "win64" fn scf_add_ref(this: usize) -> u32 {
    if this < OFF_SCF {
        return 0;
    }
    fac_add_ref_base(this - OFF_SCF)
}
unsafe extern "win64" fn scf_release(this: usize) -> u32 {
    if this < OFF_SCF {
        return 0;
    }
    fac_release_base(this - OFF_SCF)
}
unsafe extern "win64" fn scf_create_media_sink(
    this: usize,
    p_bs: *mut c_void,
    p_video_mt: *mut c_void,
    p_audio_mt: *mut c_void,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = fac_from_offset(this, OFF_SCF) else {
        return E_INVALIDARG;
    };
    match obj.target {
        FactoryTarget::Sink(kind @ (ContainerKind::Mp3 | ContainerKind::Audio(_))) => create_container_sink(
            kind,
            p_bs,
            std::ptr::null_mut(),
            p_audio_mt,
            pp_sink,
        ),
        FactoryTarget::Sink(ContainerKind::Mpeg4) => {
            MFCreateMPEG4MediaSink(p_bs, p_video_mt, p_audio_mt, pp_sink)
        }
        FactoryTarget::Sink(ContainerKind::FMpeg4) => {
            MFCreateFMPEG4MediaSink(p_bs, p_video_mt, p_audio_mt, pp_sink)
        }
        FactoryTarget::Sink(ContainerKind::ThreeGp) => {
            MFCreate3GPMediaSink(p_bs, p_video_mt, p_audio_mt, pp_sink)
        }
        FactoryTarget::Mpeg4Handler => E_NOTIMPL,
    }
}

fn mp4_scf_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            scf_qi as *const () as usize,
            scf_add_ref as *const () as usize,
            scf_release as *const () as usize,
            scf_create_media_sink as *const () as usize,
        ])
    })
}

// ============================================================================
// Exported Functions (`mfmp4srcsnk.dll`)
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
    let target = if clsid == CLSID_MPEG4ByteStreamHandlerPlugin {
        FactoryTarget::Mpeg4Handler
    } else if clsid == CLSID_MFMP3SinkClassFactory {
        FactoryTarget::Sink(ContainerKind::Mp3)
    } else if clsid == CLSID_MFMPEG4SinkClassFactory {
        FactoryTarget::Sink(ContainerKind::Mpeg4)
    } else if clsid == CLSID_MFFMPEG4SinkClassFactory {
        FactoryTarget::Sink(ContainerKind::FMpeg4)
    } else if clsid == CLSID_MF3GPSinkClassFactory {
        FactoryTarget::Sink(ContainerKind::ThreeGp)
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let obj = Box::new(Mp4FactoryObj {
        vtbl_cf: mp4_cf_vtable().as_ptr(),
        vtbl_scf: mp4_scf_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        target,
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

pub(crate) unsafe fn create_audio_sink(
    kind: AudioKind,
    stream: *mut c_void,
    audio_type: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if audio_type.is_null() {
        return E_POINTER;
    }
    create_container_sink(ContainerKind::Audio(kind), stream, std::ptr::null_mut(), audio_type, out)
}

pub unsafe extern "win64" fn MFCreateMP3MediaSink(
    p_target_byte_stream: *mut c_void,
    pp_media_sink: *mut *mut c_void,
) -> HRESULT {
    if pp_media_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_media_sink);
    if p_target_byte_stream.is_null() {
        return E_POINTER;
    }
    let mut default_mt: *mut c_void = std::ptr::null_mut();
    let mhr = MFCreateMediaType(&mut default_mt);
    if mhr < 0 || default_mt.is_null() {
        return if mhr < 0 { mhr } else { E_OUTOFMEMORY };
    }
    let mp3_subtype = mediatype_guid(0x0055); // WAVE_FORMAT_MPEGLAYER3 / MFAudioFormat_MP3
    let _ = com_call_slot(
        default_mt,
        24,
        &MF_MT_MAJOR_TYPE as *const Guid as u64,
        &MF_MEDIA_TYPE_AUDIO as *const Guid as u64,
        0,
    );
    let _ = com_call_slot(
        default_mt,
        24,
        &MF_MT_SUBTYPE as *const Guid as u64,
        &mp3_subtype as *const Guid as u64,
        0,
    );
    let hr = create_container_sink(
        ContainerKind::Mp3,
        p_target_byte_stream,
        std::ptr::null_mut(),
        default_mt,
        pp_media_sink,
    );
    com_call_release(default_mt);
    hr
}

pub unsafe extern "win64" fn MFCreateMPEG4MediaSink(
    p_i_byte_stream: *mut c_void,
    p_video_media_type: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    create_container_sink(
        ContainerKind::Mpeg4,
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
    create_container_sink(
        ContainerKind::FMpeg4,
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
    create_container_sink(
        ContainerKind::ThreeGp,
        p_i_byte_stream,
        p_video_media_type,
        p_audio_media_type,
        pp_i_media_sink,
    )
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::mfplat::{MFCreateMemoryBuffer, MFCreateSample};

    #[repr(C)]
    struct MemByteStream {
        vtbl: *const usize,
        refs: AtomicU32,
        write_limit: AtomicU32,
        inner: Mutex<(Vec<u8>, usize)>,
    }

    unsafe extern "win64" fn mbs_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if read_guid(riid) == Some(IID_IUnknown) {
            (*(this as *const MemByteStream)).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mbs_add_ref(this: usize) -> u32 {
        (*(this as *const MemByteStream)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn mbs_release(this: usize) -> u32 {
        let prev = (*(this as *const MemByteStream)).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let _ = Box::from_raw(this as *mut MemByteStream);
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "win64" fn mbs_get_caps(_this: usize, pdw: *mut u32) -> HRESULT {
        std::ptr::write_unaligned(pdw, 0x07); // READABLE | WRITABLE | SEEKABLE
        S_OK
    }
    unsafe extern "win64" fn mbs_get_len(this: usize, pqw: *mut u64) -> HRESULT {
        let g = (*(this as *const MemByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pqw, g.0.len() as u64);
        S_OK
    }
    unsafe extern "win64" fn mbs_set_len(this: usize, len: u64) -> HRESULT {
        let mut g = (*(this as *const MemByteStream)).inner.lock().unwrap();
        g.0.resize(len as usize, 0);
        S_OK
    }
    unsafe extern "win64" fn mbs_get_pos(this: usize, pqw: *mut u64) -> HRESULT {
        let g = (*(this as *const MemByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pqw, g.1 as u64);
        S_OK
    }
    unsafe extern "win64" fn mbs_set_pos(this: usize, pos: u64) -> HRESULT {
        let mut g = (*(this as *const MemByteStream)).inner.lock().unwrap();
        g.1 = pos as usize;
        S_OK
    }
    unsafe extern "win64" fn mbs_is_eos(this: usize, pf: *mut BOOL) -> HRESULT {
        let g = (*(this as *const MemByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pf, i32::from(g.1 >= g.0.len()));
        S_OK
    }
    unsafe extern "win64" fn mbs_read(this: usize, pb: *mut u8, cb: u32, pcb: *mut u32) -> HRESULT {
        let mut g = (*(this as *const MemByteStream)).inner.lock().unwrap();
        let avail = g.0.len().saturating_sub(g.1).min(cb as usize);
        if avail > 0 {
            let pos = g.1;
            std::ptr::copy_nonoverlapping(g.0.as_ptr().add(pos), pb, avail);
            g.1 += avail;
        }
        if !pcb.is_null() {
            std::ptr::write_unaligned(pcb, avail as u32);
        }
        S_OK
    }
    unsafe extern "win64" fn mbs_write(this: usize, pb: *const u8, cb: u32, pcb: *mut u32) -> HRESULT {
        let cb = cb.min((*(this as *const MemByteStream)).write_limit.load(Ordering::Acquire));
        let mut g = (*(this as *const MemByteStream)).inner.lock().unwrap();
        let pos = g.1;
        let end = pos + cb as usize;
        if g.0.len() < end {
            g.0.resize(end, 0);
        }
        if cb > 0 {
            std::ptr::copy_nonoverlapping(pb, g.0.as_mut_ptr().add(pos), cb as usize);
        }
        g.1 = end;
        if !pcb.is_null() {
            std::ptr::write_unaligned(pcb, cb);
        }
        S_OK
    }
    unsafe extern "win64" fn mbs_unimpl(_this: usize) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mbs_ok(_this: usize) -> HRESULT {
        S_OK
    }

    fn make_mem_bs() -> *mut MemByteStream {
        static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
        let vt = VTBL.get_or_init(|| {
            register_vtable([
                mbs_qi as *const () as usize,
                mbs_add_ref as *const () as usize,
                mbs_release as *const () as usize,
                mbs_get_caps as *const () as usize,
                mbs_get_len as *const () as usize,
                mbs_set_len as *const () as usize,
                mbs_get_pos as *const () as usize,
                mbs_set_pos as *const () as usize,
                mbs_is_eos as *const () as usize,
                mbs_read as *const () as usize,
                mbs_unimpl as *const () as usize,
                mbs_unimpl as *const () as usize,
                mbs_write as *const () as usize,
                mbs_unimpl as *const () as usize,
                mbs_unimpl as *const () as usize,
                mbs_unimpl as *const () as usize,
                mbs_ok as *const () as usize,
                mbs_ok as *const () as usize,
            ])
        });
        Box::into_raw(Box::new(MemByteStream {
            vtbl: vt.as_ptr(),
            refs: AtomicU32::new(1),
            write_limit: AtomicU32::new(u32::MAX),
            inner: Mutex::new((Vec::new(), 0)),
        }))
    }

    unsafe fn audio_type(subtype: Guid) -> crate::com::ComPtr {
        let mt = crate::misc::mf::receive_com(|p| MFCreateMediaType(p)).unwrap();
        for (key, value) in [(MF_MT_MAJOR_TYPE, MF_MEDIA_TYPE_AUDIO), (MF_MT_SUBTYPE, subtype)] {
            assert_eq!(
                com_call_slot(mt.as_ptr(), 24, &key as *const Guid as u64, &value as *const Guid as u64, 0),
                S_OK
            );
        }
        mt
    }

    unsafe fn packet_sample(bytes: &[u8]) -> crate::com::ComPtr {
        use crate::misc::mf::receive_com;
        let sample = receive_com(|p| MFCreateSample(p)).unwrap();
        let buf = receive_com(|p| MFCreateMemoryBuffer(bytes.len() as u32, p)).unwrap();
        let mut ptr: *mut u8 = std::ptr::null_mut();
        assert_eq!(com_call_slot(buf.as_ptr(), 3, &mut ptr as *mut _ as u64, 0, 0), S_OK);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(buf.as_ptr(), 6, bytes.len() as u64, 0, 0), S_OK);
        assert_eq!(com_call_slot(sample.as_ptr(), 42, buf.as_ptr() as u64, 0, 0), S_OK);
        sample
    }

    #[test]
    fn typed_sinks_write_indexed_aac_and_fragment_decode_times() {
        use crate::com::ComPtr;
        use crate::misc::mf::receive_com;
        use crate::misc::mfreadwrite::{
            MFAudioFormat_AAC, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
        };
        type Factory = unsafe extern "win64" fn(
            *mut c_void, *mut c_void, *mut c_void, *mut *mut c_void,
        ) -> HRESULT;
        let factories: [(Factory, &[u8; 4]); 3] = [
            (MFCreateMPEG4MediaSink, b"isom"),
            (MFCreate3GPMediaSink, b"3gp6"),
            (MFCreateFMPEG4MediaSink, b"iso6"),
        ];
        let frame = [0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];
        unsafe {
            let mt = audio_type(MFAudioFormat_AAC);
            for (key, value) in [(MF_MT_AUDIO_NUM_CHANNELS, 2), (MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)] {
                assert_eq!(com_call_slot(mt.as_ptr(), 21, &key as *const _ as u64, value, 0), S_OK);
            }
            for (factory, brand) in factories {
                let raw = make_mem_bs();
                (*raw).write_limit.store(5, Ordering::Release);
                let bs = ComPtr::from_raw(raw.cast()).unwrap();
                let sink = receive_com(|p| factory(bs.as_ptr(), std::ptr::null_mut(), mt.as_ptr(), p)).unwrap();
                let stream = receive_com(|p| com_call_slot(sink.as_ptr(), 7, 0, p as u64, 0)).unwrap();
                let packet = packet_sample(&frame);
                assert_eq!(
                    com_call_slot(stream.as_ptr(), 10, packet.as_ptr() as u64, 0, 0),
                    crate::misc::mferror::MF_E_NO_SAMPLE_TIMESTAMP
                );
                assert!((*raw).inner.lock().unwrap().0.is_empty());
                for pts in [0u64, 213333, 426666] {
                    assert_eq!(com_call_slot(packet.as_ptr(), 36, pts, 0, 0), S_OK);
                    assert_eq!(com_call_slot(packet.as_ptr(), 38, 213333, 0, 0), S_OK);
                    assert_eq!(com_call_slot(stream.as_ptr(), 10, packet.as_ptr() as u64, 0, 0), S_OK);
                }
                assert_eq!(com_call_slot(sink.as_ptr(), 12, 0, 0, 0), S_OK);
                let (data, position) = (*raw).inner.lock().unwrap().clone();
                assert_eq!(position, data.len());
                assert_eq!(&data[8..12], brand);
                let positions = |name: &[u8; 4]| data.windows(4).enumerate()
                    .filter_map(|(i, word)| (word == name).then_some(i)).collect::<Vec<_>>();
                let u32_at = |i: usize| u32::from_be_bytes(data[i..i+4].try_into().unwrap());
                for name in [b"moov", b"trak", b"mp4a", b"esds"] {
                    assert_eq!(positions(name).len(), 1);
                }
                if brand == b"iso6" {
                    assert_eq!(positions(b"mvex").len(), 1);
                    assert_eq!(positions(b"moof").len(), 3);
                    assert_eq!(positions(b"mdat").len(), 3);
                    for (i, &start) in positions(b"moof").iter().enumerate() {
                        let base = positions(b"tfdt")[i];
                        assert_eq!(u32_at(base + 12), 1024 * i as u32);
                        let run = positions(b"trun")[i];
                        assert_eq!(u32_at(run + 8), 1);
                        assert_eq!(u32_at(run + 16), 1024);
                        assert_eq!(u32_at(run + 20), 6);
                        let offset = start - 4 + u32_at(run + 12) as usize;
                        assert_eq!(&data[offset..offset+6], &frame);
                    }
                } else {
                    assert!(positions(b"moof").is_empty());
                    let table = positions(b"stco")[0];
                    assert_eq!(u32_at(table + 8), 3);
                    for i in 0..3 {
                        let offset = u32_at(table + 12 + i * 4) as usize;
                        assert_eq!(&data[offset..offset+6], &frame);
                    }
                }
                assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
            }
        }
    }

    #[test]
    fn typed_3gp_sink_rejects_raw_pcm_before_any_output() {
        use crate::com::ComPtr;
        use crate::misc::mfreadwrite::{MFAudioFormat_PCM, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND};
        unsafe {
            let mt = audio_type(MFAudioFormat_PCM);
            for (key, value) in [(MF_MT_AUDIO_NUM_CHANNELS, 2), (MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)] {
                assert_eq!(com_call_slot(mt.as_ptr(), 21, &key as *const _ as u64, value, 0), S_OK);
            }
            let raw = make_mem_bs();
            let bs = ComPtr::from_raw(raw.cast()).unwrap();
            let mut sink = bs.as_ptr();
            assert_eq!(
                MFCreate3GPMediaSink(bs.as_ptr(), std::ptr::null_mut(), mt.as_ptr(), &mut sink),
                MF_E_INVALIDMEDIATYPE
            );
            assert!(sink.is_null());
            assert!((*raw).inner.lock().unwrap().0.is_empty());
        }
    }

    #[test]
    fn compressed_sinks_negotiate_and_write_complete_transport_packets() {
        use crate::com::ComPtr;
        use crate::misc::mf::{receive_com, MFCreateAC3MediaSink, MFCreateADTSMediaSink};
        use crate::misc::mfplat::MF_MT_USER_DATA;
        use crate::misc::mfreadwrite::{MFAudioFormat_AAC, MF_MT_AAC_PAYLOAD_TYPE};
        type Factory = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
        let ac3 = guid("e06d802c-db46-11cf-b4d1-00805f6cbbea");
        let ddplus = guid("a7fb87af-2d02-42fb-a4d4-05cd93843bdd");
        let payload = [1u8, 2, 3, 4];
        let adts = [0xff, 0xf1, 0x50, 0x80, 0x01, 0x7f, 0xfc, 1, 2, 3, 4];
        let cases: &[(&str, Factory, Guid, u64, &[u8], &[u8])] = &[
            ("MFCreateAC3MediaSink", MFCreateAC3MediaSink, ac3, 0, &payload, &payload),
            ("MFCreateAC3MediaSink", MFCreateAC3MediaSink, ddplus, 0, &payload, &payload),
            ("MFCreateADTSMediaSink", MFCreateADTSMediaSink, MFAudioFormat_AAC, 0, &payload, &adts),
            ("MFCreateADTSMediaSink", MFCreateADTSMediaSink, MFAudioFormat_AAC, 1, &adts, &adts),
        ];
        unsafe {
            for &(name, factory, subtype, mode, input, expected) in cases {
                assert_eq!(crate::lookup("mf.dll", name), Some(factory as *const ()));
                let raw = make_mem_bs();
                let bs = ComPtr::from_raw(raw.cast()).unwrap();
                (*raw).write_limit.store(2, Ordering::Release);
                let bad = audio_type(mediatype_guid(1));
                let mut buf = [0xffu8; 9];
                let out = buf.as_mut_ptr().add(1).cast::<*mut c_void>();
                assert_eq!(factory(bs.as_ptr(), bad.as_ptr(), out), MF_E_INVALIDMEDIATYPE);
                assert!(out.read_unaligned().is_null());
                let mt = audio_type(subtype);
                if subtype == MFAudioFormat_AAC {
                    let key = &MF_MT_AAC_PAYLOAD_TYPE as *const Guid as u64;
                    assert_eq!(com_call_slot(mt.as_ptr(), 21, key, 2, 0), S_OK);
                    assert_eq!(factory(bs.as_ptr(), mt.as_ptr(), out), MF_E_INVALIDMEDIATYPE);
                    assert_eq!(com_call_slot(mt.as_ptr(), 21, key, mode, 0), S_OK);
                    if mode == 0 {
                        assert_eq!(factory(bs.as_ptr(), mt.as_ptr(), out), MF_E_INVALIDMEDIATYPE);
                        let mut config = [0u8; 14];
                        config[12..].copy_from_slice(&[0x12, 0x10]); // AAC-LC, 44100 Hz, stereo
                        assert_eq!(com_call_slot(mt.as_ptr(), 26, &MF_MT_USER_DATA as *const Guid as u64,
                            config.as_ptr() as u64, config.len() as u64), S_OK);
                    }
                }
                assert_eq!(factory(bs.as_ptr(), mt.as_ptr(), out), S_OK);
                assert_eq!(buf[0], 0xff);
                let sink = ComPtr::from_raw(out.read_unaligned()).unwrap();
                drop(mt);
                let ss = receive_com(|p| com_call_slot(sink.as_ptr(), 7, 0, p as u64, 0)).unwrap();
                let handler = receive_com(|p| com_call_slot(ss.as_ptr(), 9, p as u64, 0, 0)).unwrap();
                assert_eq!(com_call_slot(handler.as_ptr(), 3, bad.as_ptr() as u64, 0, 0), MF_E_INVALIDMEDIATYPE);
                assert_eq!(com_call_slot(handler.as_ptr(), 6, bad.as_ptr() as u64, 0, 0), MF_E_INVALIDMEDIATYPE);
                if subtype == MFAudioFormat_AAC && mode == 0 {
                    let too_long = packet_sample(&vec![0u8; 8185]);
                    assert_eq!(com_call_slot(ss.as_ptr(), 10, too_long.as_ptr() as u64, 0, 0), MF_E_INVALIDMEDIATYPE);
                    assert!((*raw).inner.lock().unwrap().0.is_empty());
                }
                let packet = packet_sample(input);
                assert_eq!(com_call_slot(ss.as_ptr(), 10, packet.as_ptr() as u64, 0, 0), S_OK);
                assert_eq!(com_call_slot(sink.as_ptr(), 12, 0, 0, 0), S_OK);
                assert_eq!(com_call_slot(ss.as_ptr(), 10, packet.as_ptr() as u64, 0, 0), MF_E_INVALIDREQUEST);
                assert_eq!((*raw).inner.lock().unwrap().0.as_slice(), expected);
                assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
                assert_eq!(com_call_slot(ss.as_ptr(), 10, packet.as_ptr() as u64, 0, 0), MF_E_STREAMSINK_REMOVED);
            }
        }
    }

    #[test]
    fn byte_stream_zero_progress_is_not_a_successful_write() {
        unsafe {
            let stream = make_mem_bs();
            (*stream).write_limit.store(0, Ordering::Release);
            assert_eq!(bs_write_all(stream.cast(), &[1]), E_FAIL);
            assert!((*stream).inner.lock().unwrap().0.is_empty());
            com_call_release(stream.cast());
        }
    }

    #[test]
    fn class_factories_instantiate_handlers_and_sinks() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            for clsid in [
                CLSID_MPEG4ByteStreamHandlerPlugin,
                CLSID_MFMP3SinkClassFactory,
                CLSID_MFMPEG4SinkClassFactory,
                CLSID_MFFMPEG4SinkClassFactory,
                CLSID_MF3GPSinkClassFactory,
            ] {
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(DllGetClassObject(&clsid, &IID_IClassFactory, &mut cf), S_OK);
                assert!(!cf.is_null());
                com_call_release(cf);
            }

            let mut scf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MFMPEG4SinkClassFactory, &IID_IMFSinkClassFactory, &mut scf),
                S_OK
            );
            assert!(!scf.is_null());
            com_call_release(scf);
        }
    }

    #[test]
    fn mpeg4_sink_writes_ftyp_mdat_moov_and_finalizes() {
        unsafe {
            let bs_raw = make_mem_bs();
            let bs = bs_raw as *mut c_void;
            let mut vmt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut vmt), S_OK);
            let _ = com_call_slot(
                vmt,
                24,
                &MF_MT_MAJOR_TYPE as *const Guid as u64,
                &MF_MEDIA_TYPE_VIDEO as *const Guid as u64,
                0,
            );

            // An untyped stream cannot yield an MP4 sample description.
            let mut sink = bs;
            assert_eq!(
                MFCreateMPEG4MediaSink(bs, vmt, std::ptr::null_mut(), &mut sink),
                MF_E_INVALIDMEDIATYPE
            );
            assert!(sink.is_null());
            assert!((*bs_raw).inner.lock().unwrap().0.is_empty());
            use crate::misc::mfreadwrite::{MFVideoFormat_H264, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE};
            assert_eq!(com_call_slot(vmt, 24, &MF_MT_SUBTYPE as *const _ as u64,
                &MFVideoFormat_H264 as *const _ as u64, 0), S_OK);
            for (key, value) in [
                (MF_MT_FRAME_SIZE, (16u64 << 32) | 16),
                (MF_MT_FRAME_RATE, (25u64 << 32) | 1),
            ] {
                assert_eq!(com_call_slot(vmt, 22, &key as *const _ as u64, value, 0), S_OK);
            }
            assert_eq!(
                MFCreateMPEG4MediaSink(bs, vmt, std::ptr::null_mut(), &mut sink),
                S_OK
            );
            let mut count = 0u32;
            assert_eq!(com_call_slot(sink, 6, (&mut count as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(count, 1);

            let mut ss: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(sink, 7, 0, (&mut ss as *mut *mut c_void) as u64, 0),
                S_OK
            );

            // A synthetic 16x16 black H.264 Baseline frame at 25 fps.
            let sps = [0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x1e, 0xc0, 0x44, 0x00, 0x00, 0x03,
                0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xca, 0x3c, 0x48, 0x99, 0x20];
            let pps = [0x68, 0xcb, 0x83, 0xcb, 0x20];
            let idr = [0x65, 0x88, 0x84, 0x04, 0xbc, 0x98, 0xa0, 0x00, 0x38, 0xa3, 0x80];
            let mut annex_b = Vec::new();
            let mut avcc = Vec::new();
            for nal in [sps.as_slice(), pps.as_slice(), idr.as_slice()] {
                annex_b.extend_from_slice(&[0, 0, 0, 1]);
                annex_b.extend_from_slice(nal);
                avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                avcc.extend_from_slice(nal);
            }
            let sample = packet_sample(&annex_b);
            assert_eq!(com_call_slot(sample.as_ptr(), 36, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(sample.as_ptr(), 38, 400000, 0, 0), S_OK);
            assert_eq!(com_call_slot(ss, 10, sample.as_ptr() as u64, 0, 0), S_OK);
            com_call_release(ss);

            // Finalize synchronously (null callback)
            assert_eq!(com_call_slot(sink, 12, 0, 0, 0), S_OK);

            // The indexed muxer emits an extended mdat size and normalized
            // length-prefixed NAL units. Check exact atom boundaries.
            let data = (*bs_raw).inner.lock().unwrap().0.clone();
            assert_eq!(&data[4..8], b"ftyp");
            assert_eq!(&data[8..12], b"isom");
            let start = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
            assert_eq!(&data[start..start + 8], b"\x00\x00\x00\x01mdat");
            let mdat_size = u64::from_be_bytes(data[start + 8..start + 16].try_into().unwrap());
            assert_eq!(mdat_size as usize, avcc.len() + 16);
            let end = start + mdat_size as usize;
            assert_eq!(&data[start + 16..end], avcc.as_slice());
            assert_eq!(&data[end + 4..end + 8], b"moov");
            for atom in [b"trak", b"avc1", b"avcC", b"stsz", b"stts"] {
                assert!(data[end..].windows(4).any(|w| w == atom));
            }

            assert_eq!(com_call_slot(sink, 11, 0, 0, 0), S_OK); // Shutdown
            com_call_release(sink);
            com_call_release(vmt);
            com_call_release(bs);
        }
    }

    #[test]
    fn mp3_fmpeg4_and_3gp_sinks_create_cleanly() {
        unsafe {
            let bs_raw = make_mem_bs();
            let bs = bs_raw as *mut c_void;
            let mut amt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut amt), S_OK);
            let _ = com_call_slot(
                amt,
                24,
                &MF_MT_MAJOR_TYPE as *const Guid as u64,
                &MF_MEDIA_TYPE_AUDIO as *const Guid as u64,
                0,
            );

            let mut s1: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMP3MediaSink(bs, &mut s1), S_OK);
            let mut mp3_streams = 0u32;
            assert_eq!(com_call_slot(s1, 6, (&mut mp3_streams as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(mp3_streams, 1);
            com_call_release(s1);

            // Also verify IMFSinkClassFactory::CreateMediaSink for MP3 sink passes caller audio MT
            let mut mp3_scf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MFMP3SinkClassFactory, &IID_IMFSinkClassFactory, &mut mp3_scf),
                S_OK
            );
            let mut s1_scf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    mp3_scf,
                    3,
                    &[bs as u64, 0, amt as u64, (&mut s1_scf as *mut *mut c_void) as u64],
                ),
                Some(S_OK as u64)
            );
            assert!(!s1_scf.is_null());
            {
                use crate::misc::mf::receive_com;
                let ss = receive_com(|p| com_call_slot(s1_scf, 7, 0, p as u64, 0)).unwrap();
                let handler = receive_com(|p| com_call_slot(ss.as_ptr(), 9, p as u64, 0, 0)).unwrap();
                let current = receive_com(|p| com_call_slot(handler.as_ptr(), 7, p as u64, 0, 0)).unwrap();
                assert_eq!(compressed_audio::subtype(current.as_ptr()), Ok(mediatype_guid(0x55)));
                assert!(compressed_audio::subtype(amt).is_err());
                let pcm = audio_type(mediatype_guid(1));
                let mut rejected = s1_scf;
                assert_eq!(
                    com_call_slot_raw(mp3_scf, 3, &[
                        bs as u64, 0, pcm.as_ptr() as u64, &mut rejected as *mut *mut c_void as u64,
                    ]).map(|v| v as HRESULT),
                    Some(MF_E_INVALIDMEDIATYPE),
                );
                assert!(rejected.is_null());
            }
            com_call_release(s1_scf);
            com_call_release(mp3_scf);

            use crate::misc::mfreadwrite::{
                MFAudioFormat_AAC, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
            };
            assert_eq!(com_call_slot(amt, 24, &MF_MT_SUBTYPE as *const _ as u64,
                &MFAudioFormat_AAC as *const _ as u64, 0), S_OK);
            for (key, value) in [(MF_MT_AUDIO_NUM_CHANNELS, 2), (MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)] {
                assert_eq!(com_call_slot(amt, 21, &key as *const _ as u64, value, 0), S_OK);
            }
            let mut s2: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateFMPEG4MediaSink(bs, std::ptr::null_mut(), amt, &mut s2), S_OK);
            com_call_release(s2);

            let mut s3: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreate3GPMediaSink(bs, std::ptr::null_mut(), amt, &mut s3), S_OK);
            com_call_release(s3);

            com_call_release(amt);
            com_call_release(bs);
        }
    }
}
