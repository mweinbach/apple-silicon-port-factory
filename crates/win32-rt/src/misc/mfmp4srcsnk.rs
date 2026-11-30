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
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFStreamSink, MEDIASINK_FIXED_STREAMS,
    MEDIASINK_RATELESS, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};
use crate::misc::mfasfsrcsnk::{IID_IMFByteStreamHandler, IID_IMFFinalizableMediaSink};
use crate::misc::mferror::{
    MF_E_INVALIDINDEX, MF_E_INVALIDSTREAMNUMBER, MF_E_NOT_FOUND, MF_E_NOT_INITIALIZED,
    MF_E_NO_CLOCK, MF_E_NO_MORE_TYPES, MF_E_SHUTDOWN, MF_E_STREAMSINKS_FIXED,
    MF_E_STREAMSINK_REMOVED, MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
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

const MF_OBJECT_MEDIASOURCE: u32 = 0;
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
        let mut bytes = vec![0u8; cur_len as usize];
        if cur_len > 0 && !data_ptr.is_null() {
            std::ptr::copy_nonoverlapping(data_ptr, bytes.as_mut_ptr(), cur_len as usize);
        }
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        Ok(bytes)
    };
    com_call_release(buf);
    out
}

unsafe fn bs_write_all(bs: *mut c_void, data: &[u8]) -> HRESULT {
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

// ============================================================================
// Container Media Sink (MP3, MPEG-4, fMP4, 3GP)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
    Mp3,
    Mpeg4,
    FMpeg4,
    ThreeGp,
}

impl ContainerKind {
    fn ftyp_brand(self) -> Option<&'static [u8; 4]> {
        match self {
            Self::Mp3 => None,
            Self::Mpeg4 => Some(b"isom"),
            Self::FMpeg4 => Some(b"iso5"),
            Self::ThreeGp => Some(b"3gp4"),
        }
    }
}

struct ContainerStream {
    id: u32,
    major_type: Guid,
    media_type: Arc<OwnedCom>,
    event_queue: Arc<OwnedCom>,
}

struct ContainerSinkState {
    kind: ContainerKind,
    shutdown: bool,
    finalized: bool,
    header_written: bool,
    mdat_size_offset: u64,
    mdat_payload_bytes: u64,
    bytestream: Arc<OwnedCom>,
    event_queue: Arc<OwnedCom>,
    clock: Option<Arc<OwnedCom>>,
    streams: Vec<ContainerStream>,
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

unsafe fn csink_ensure_header(obj: &ContainerSinkObj) -> HRESULT {
    let (kind, bs) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.header_written {
            return S_OK;
        }
        (st.kind, Arc::clone(&st.bytestream))
    };
    if let Some(brand) = kind.ftyp_brand() {
        // ISO BMFF 'ftyp' box (24 bytes): size(4) + "ftyp"(4) + major_brand(4) + minor_ver(4) + compat[2](8)
        let mut ftyp = [0u8; 24];
        ftyp[0..4].copy_from_slice(&24u32.to_be_bytes());
        ftyp[4..8].copy_from_slice(b"ftyp");
        ftyp[8..12].copy_from_slice(brand);
        ftyp[12..16].copy_from_slice(&0x0000_0200u32.to_be_bytes());
        ftyp[16..20].copy_from_slice(brand);
        ftyp[20..24].copy_from_slice(b"mp41");
        let hr = bs_write_all(bs.as_ptr(), &ftyp);
        if hr < 0 {
            return hr;
        }
        let mdat_off = bs_get_pos(bs.as_ptr()).unwrap_or(24);
        let mut mdat_hdr = [0u8; 8];
        mdat_hdr[0..4].copy_from_slice(&8u32.to_be_bytes());
        mdat_hdr[4..8].copy_from_slice(b"mdat");
        let mhr = bs_write_all(bs.as_ptr(), &mdat_hdr);
        if mhr < 0 {
            return mhr;
        }
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.header_written = true;
        st.mdat_size_offset = mdat_off;
    } else {
        obj.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .header_written = true;
    }
    S_OK
}

/// Build a minimal valid ISO BMFF `moov` box containing an `mvhd` box.
fn build_minimal_moov_box() -> Vec<u8> {
    // mvhd (version 0): 108 bytes total
    let mut mvhd = [0u8; 108];
    mvhd[0..4].copy_from_slice(&108u32.to_be_bytes());
    mvhd[4..8].copy_from_slice(b"mvhd");
    // timescale = 1000
    mvhd[20..24].copy_from_slice(&1000u32.to_be_bytes());
    // rate = 0x00010000 (1.0)
    mvhd[28..32].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    // volume = 0x0100 (1.0)
    mvhd[32..34].copy_from_slice(&0x0100u16.to_be_bytes());
    // unity matrix
    mvhd[44..48].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    mvhd[60..64].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    mvhd[76..80].copy_from_slice(&0x4000_0000u32.to_be_bytes());
    // next_track_ID = 2
    mvhd[104..108].copy_from_slice(&2u32.to_be_bytes());

    let total = (8 + mvhd.len()) as u32;
    let mut moov = Vec::with_capacity(total as usize);
    moov.extend_from_slice(&total.to_be_bytes());
    moov.extend_from_slice(b"moov");
    moov.extend_from_slice(&mvhd);
    moov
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
        if st.finalized {
            Err(E_INVALIDARG)
        } else {
            st.finalized = true;
            Ok((
                st.kind,
                st.header_written,
                Arc::clone(&st.bytestream),
                st.mdat_size_offset,
                st.mdat_payload_bytes,
            ))
        }
    };
    let status = match prep {
        Err(e) => e,
        Ok((kind, hdr_written, bs, mdat_off, payload_bytes)) => {
            let mut st_hr = S_OK;
            if !hdr_written {
                st_hr = csink_ensure_header(obj);
            }
            if st_hr >= 0 && kind.ftyp_brand().is_some() {
                let mdat_off = if hdr_written {
                    mdat_off
                } else {
                    obj.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .mdat_size_offset
                };
                if let Ok(end_pos) = bs_get_pos(bs.as_ptr()) {
                    let mdat_total = 8u64.saturating_add(payload_bytes).min(u32::MAX as u64) as u32;
                    if bs_set_pos(bs.as_ptr(), mdat_off) >= 0 {
                        let _ = bs_write_all(bs.as_ptr(), &mdat_total.to_be_bytes());
                    }
                    let _ = bs_set_pos(bs.as_ptr(), end_pos);
                }
                let moov = build_minimal_moov_box();
                st_hr = bs_write_all(bs.as_ptr(), &moov);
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
    let bytes = match read_sample_bytes(p_sample) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let hdr_hr = csink_ensure_header(parent);
    if hdr_hr < 0 {
        return hdr_hr;
    }
    let bs = {
        let st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.bytestream)
    };
    let whr = bs_write_all(bs.as_ptr(), &bytes);
    if whr >= 0 {
        let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        st.mdat_payload_bytes = st.mdat_payload_bytes.saturating_add(bytes.len() as u64);
    }
    whr
}
unsafe extern "win64" fn css_place_marker(
    _this: usize,
    _marker_type: u32,
    _marker_val: *const u8,
    _ctx_val: *const u8,
) -> HRESULT {
    E_NOTIMPL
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
    if stream_from_offset(this, OFF_TH).is_none() {
        return E_INVALIDARG;
    }
    S_OK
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
    let old = {
        let mut st = parent.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stream) = st.streams.iter_mut().find(|s| s.id == ss.stream_id) else {
            return MF_E_STREAMSINK_REMOVED;
        };
        std::mem::replace(&mut stream.media_type, cloned)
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
        let major = media_type_major(mt_ptr).unwrap_or(default_major);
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
            major_type: major,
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
            header_written: false,
            mdat_size_offset: 0,
            mdat_payload_bytes: 0,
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
// MPEG-4 Byte Stream Handler (IMFByteStreamHandler, 7 slots)
// ============================================================================

#[repr(C)]
struct Mp4ByteStreamHandlerObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

#[inline]
unsafe fn mp4_bsh_ref<'a>(this: usize) -> Option<&'a Mp4ByteStreamHandlerObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const Mp4ByteStreamHandlerObj))
    }
}

unsafe extern "win64" fn mp4_bsh_qi(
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
    let Some(obj) = mp4_bsh_ref(this) else {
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
unsafe extern "win64" fn mp4_bsh_add_ref(this: usize) -> u32 {
    mp4_bsh_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn mp4_bsh_release(this: usize) -> u32 {
    let Some(obj) = mp4_bsh_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut Mp4ByteStreamHandlerObj);
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn mp4_bsh_begin_create_object(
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
    if mp4_bsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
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
    let is_isobmff = rhr >= 0
        && bytes_read >= 8
        && matches!(&probe[4..8], b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide");
    let status = if is_isobmff {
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
unsafe extern "win64" fn mp4_bsh_end_create_object(
    this: usize,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if mp4_bsh_ref(this).is_none() {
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
unsafe extern "win64" fn mp4_bsh_cancel(this: usize, _cookie: *mut c_void) -> HRESULT {
    if mp4_bsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    MF_E_NOT_FOUND
}
unsafe extern "win64" fn mp4_bsh_get_max_bytes(this: usize, pqw: *mut u64) -> HRESULT {
    if pqw.is_null() {
        return E_POINTER;
    }
    if mp4_bsh_ref(this).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pqw, 16);
    S_OK
}

fn mp4_bsh_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mp4_bsh_qi as *const () as usize,
            mp4_bsh_add_ref as *const () as usize,
            mp4_bsh_release as *const () as usize,
            mp4_bsh_begin_create_object as *const () as usize,
            mp4_bsh_end_create_object as *const () as usize,
            mp4_bsh_cancel as *const () as usize,
            mp4_bsh_get_max_bytes as *const () as usize,
        ])
    })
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
            let h = Box::new(Mp4ByteStreamHandlerObj {
                vtbl: mp4_bsh_vtable().as_ptr(),
                refs: AtomicU32::new(1),
            });
            let ptr = Box::into_raw(h) as *mut c_void;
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
        FactoryTarget::Sink(ContainerKind::Mp3) => create_container_sink(
            ContainerKind::Mp3,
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
            inner: Mutex::new((Vec::new(), 0)),
        }))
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

            let mut sink: *mut c_void = std::ptr::null_mut();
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

            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMemoryBuffer(12, &mut buf), S_OK);
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut max_l = 0u32;
            let mut cur_l = 0u32;
            assert_eq!(
                com_call_slot(
                    buf,
                    3,
                    (&mut ptr as *mut *mut u8) as u64,
                    (&mut max_l as *mut u32) as u64,
                    (&mut cur_l as *mut u32) as u64,
                ),
                S_OK
            );
            std::ptr::copy_nonoverlapping(b"MP4PAYLOAD!!".as_ptr(), ptr, 12);
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            let _ = com_call_slot(buf, 6, 12, 0, 0);
            let _ = com_call_slot(sample, 42, buf as u64, 0, 0);
            com_call_release(buf);

            assert_eq!(com_call_slot(ss, 10, sample as u64, 0, 0), S_OK);
            com_call_release(sample);
            com_call_release(ss);

            // Finalize synchronously (null callback)
            assert_eq!(com_call_slot(sink, 12, 0, 0, 0), S_OK);

            // Verify ftyp + mdat(size=20) + payload + moov boxes were written
            let data = (*bs_raw).inner.lock().unwrap().0.clone();
            assert_eq!(&data[4..8], b"ftyp");
            assert_eq!(&data[8..12], b"isom");
            assert_eq!(&data[28..32], b"mdat");
            let mdat_sz = u32::from_be_bytes([data[24], data[25], data[26], data[27]]);
            assert_eq!(mdat_sz, 20);
            assert_eq!(&data[32..44], b"MP4PAYLOAD!!");
            assert_eq!(&data[48..52], b"moov");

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
            com_call_release(s1_scf);
            com_call_release(mp3_scf);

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
