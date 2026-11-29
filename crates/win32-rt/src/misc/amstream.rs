// Ported from Wine 11.23 dlls/amstream/ (LGPL-2.1-or-later)
//! `amstream.dll`: DirectShow Multimedia Streaming (`CLSID_AMMultiMediaStream`,
//! `CLSID_AMDirectDrawStream`, `CLSID_AMAudioStream`, `CLSID_AMAudioData`,
//! `CLSID_MediaStreamFilter`) exposing `IAMMultiMediaStream`, `IMultiMediaStream`,
//! `IAMMediaStream`, `IDirectDrawMediaStream`, `IAudioMediaStream`, `IAudioData`,
//! `IMemoryData`, and `IMediaStreamFilter`.

#![allow(non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid,
    qi_helper, read_guid, register_vtable_once, warn_qi_failed_once, write_guid, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::quartz::abi::{
    alloc_cotask_wide, encode_fixed_wide, FilterInfo, CLASS_E_CLASSNOTAVAILABLE,
    CLASS_E_NOAGGREGATION, CLSID_FilterGraph, IID_IBaseFilter, IID_IGraphBuilder,
    IID_IMediaControl, IID_IMediaFilter, IID_IMediaSeeking, MAX_FILTER_NAME, STATE_PAUSED,
    STATE_RUNNING, STATE_STOPPED, VFW_E_NOT_FOUND,
};
use crate::misc::quartz::filters::create_enum_pins;
use crate::strings::from_wide;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & MSPIDs (amstream_classes.idl / mmstream.idl / ddstream.idl / austream.idl)
// ---------------------------------------------------------------------------

pub const CLSID_MediaStreamFilter: Guid = guid("49c47ce0-9ba4-11d0-8212-00c04fc32c45");
pub const CLSID_AMDirectDrawStream: Guid = guid("49c47ce4-9ba4-11d0-8212-00c04fc32c45");
pub const CLSID_AMMultiMediaStream: Guid = guid("49c47ce5-9ba4-11d0-8212-00c04fc32c45");
pub const CLSID_AMAudioStream: Guid = guid("8496e040-af4c-11d0-8212-00c04fc32c45");
pub const CLSID_AMAudioData: Guid = guid("f2468580-af8a-11d0-8212-00c04fc32c45");

pub const IID_IMultiMediaStream: Guid = guid("b502d1bc-9a57-11d0-8fde-00c04fd9189d");
pub const IID_IMediaStream: Guid = guid("b502d1bd-9a57-11d0-8fde-00c04fd9189d");
pub const IID_IStreamSample: Guid = guid("b502d1be-9a57-11d0-8fde-00c04fd9189d");
pub const IID_IAMMultiMediaStream: Guid = guid("bebe595c-9a6f-11d0-8fde-00c04fd9189d");
pub const IID_IAMMediaStream: Guid = guid("bebe595d-9a6f-11d0-8fde-00c04fd9189d");
pub const IID_IMediaStreamFilter: Guid = guid("bebe595e-9a6f-11d0-8fde-00c04fd9189d");
pub const IID_IDirectDrawMediaStream: Guid = guid("f4104fce-9a70-11d0-8fde-00c04fd9189d");
pub const IID_IDirectDrawStreamSample: Guid = guid("f4104fcf-9a70-11d0-8fde-00c04fd9189d");
pub const IID_IAudioMediaStream: Guid = guid("f7537560-a3be-11d0-8212-00c04fc32c45");
pub const IID_IAudioStreamSample: Guid = guid("345fee00-aba5-11d0-8212-00c04fc32c45");
pub const IID_IMemoryData: Guid = guid("327fc560-af60-11d0-8212-00c04fc32c45");
pub const IID_IAudioData: Guid = guid("54c719c0-af60-11d0-8212-00c04fc32c45");

pub const MSPID_PrimaryVideo: Guid = guid("a35ff56a-9fda-11d0-8fdf-00c04fd9189d");
pub const MSPID_PrimaryAudio: Guid = guid("a35ff56b-9fda-11d0-8fdf-00c04fd9189d");

const MS_S_ENDOFSTREAM: HRESULT = 0x0004_0001;
const MS_E_NOSTREAM: HRESULT = 0x8004_0402u32 as HRESULT;
const MS_E_PURPOSEID: HRESULT = 0x8004_0405u32 as HRESULT;
const STREAMTYPE_READ: u32 = 0;
const STREAMSTATE_STOP: u32 = 0;
const STREAMSTATE_RUN: u32 = 1;
const AMMSF_ADDDEFAULTRENDERER: u32 = 0x01;

// ---------------------------------------------------------------------------
// CLSID_AMAudioData (IAudioData : IMemoryData)
// ---------------------------------------------------------------------------

struct AudioDataState {
    buffer: usize,
    size: u32,
    actual: u32,
    wave_fmt: [u8; 18], // WAVEFORMATEX
}

struct AudioDataInner {
    state: Mutex<AudioDataState>,
}

unsafe extern "win64" fn ad_qi(
    this: *mut ComObj<AudioDataInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMemoryData, IID_IAudioData])
}

unsafe extern "win64" fn ad_set_buffer(
    this: *mut ComObj<AudioDataInner>,
    cb_size: u32,
    pb_data: *mut u8,
    dw_flags: u32,
) -> HRESULT {
    if this.is_null() || cb_size == 0 || dw_flags != 0 {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.size = cb_size;
    st.buffer = pb_data as usize;
    st.actual = 0;
    S_OK
}

unsafe extern "win64" fn ad_get_info(
    this: *mut ComObj<AudioDataInner>,
    pdw_length: *mut u32,
    ppb_data: *mut *mut u8,
    pcb_actual: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !pdw_length.is_null() {
        std::ptr::write_unaligned(pdw_length, st.size);
    }
    if !ppb_data.is_null() {
        std::ptr::write_unaligned(ppb_data, st.buffer as *mut u8);
    }
    if !pcb_actual.is_null() {
        std::ptr::write_unaligned(pcb_actual, st.actual);
    }
    S_OK
}

unsafe extern "win64" fn ad_set_actual(
    this: *mut ComObj<AudioDataInner>,
    cb_valid: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if cb_valid > st.size {
        return E_INVALIDARG;
    }
    st.actual = cb_valid;
    S_OK
}

unsafe extern "win64" fn ad_get_format(
    this: *mut ComObj<AudioDataInner>,
    p_wf: *mut u8,
) -> HRESULT {
    if p_wf.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let fmt = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).wave_fmt;
    std::ptr::copy_nonoverlapping(fmt.as_ptr(), p_wf, 18);
    S_OK
}

unsafe extern "win64" fn ad_set_format(
    this: *mut ComObj<AudioDataInner>,
    p_wf: *const u8,
) -> HRESULT {
    if p_wf.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut fmt = [0u8; 18];
    std::ptr::copy_nonoverlapping(p_wf, fmt.as_mut_ptr(), 18);
    // Validate PCM format tag (1)
    if u16::from_le_bytes([fmt[0], fmt[1]]) != 1 {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).wave_fmt = fmt;
    S_OK
}

fn audio_data_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ad_qi as *const () as usize,
            com_add_ref::<AudioDataInner> as *const () as usize,
            com_release::<AudioDataInner> as *const () as usize,
            ad_set_buffer as *const () as usize,
            ad_get_info as *const () as usize,
            ad_set_actual as *const () as usize,
            ad_get_format as *const () as usize,
            ad_set_format as *const () as usize,
        ]
    })
}

unsafe fn create_audio_data(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    // Default PCM 11025 Hz, 1 channel, 16-bit (matching Wine amstream)
    let mut wf = [0u8; 18];
    wf[0..2].copy_from_slice(&1u16.to_le_bytes()); // WAVE_FORMAT_PCM
    wf[2..4].copy_from_slice(&1u16.to_le_bytes()); // nChannels
    wf[4..8].copy_from_slice(&11025u32.to_le_bytes()); // nSamplesPerSec
    wf[8..12].copy_from_slice(&22050u32.to_le_bytes()); // nAvgBytesPerSec
    wf[12..14].copy_from_slice(&2u16.to_le_bytes()); // nBlockAlign
    wf[14..16].copy_from_slice(&16u16.to_le_bytes()); // wBitsPerSample
    let obj = ComObj::new(
        audio_data_vtable(),
        AudioDataInner {
            state: Mutex::new(AudioDataState {
                buffer: 0,
                size: 0,
                actual: 0,
                wave_fmt: wf,
            }),
        },
    );
    let hr = ad_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IStreamSample / IDirectDrawStreamSample / IAudioStreamSample
// ---------------------------------------------------------------------------

struct StreamSampleState {
    parent_stream: usize, // AddRef'd IMediaStream*
    is_video: bool,
    start_time: i64,
    end_time: i64,
    audio_data: usize, // AddRef'd IAudioData*
    dd_surface: usize, // AddRef'd IDirectDrawSurface*
    rect: [i32; 4],
}

struct StreamSampleInner {
    state: Mutex<StreamSampleState>,
}

impl Drop for StreamSampleInner {
    fn drop(&mut self) {
        let (p, ad, surf) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut st.parent_stream, 0),
                std::mem::replace(&mut st.audio_data, 0),
                std::mem::replace(&mut st.dd_surface, 0),
            )
        };
        unsafe {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
            if ad != 0 {
                com_call_release(ad as *mut c_void);
            }
            if surf != 0 {
                com_call_release(surf as *mut c_void);
            }
        }
    }
}

unsafe extern "win64" fn ss_qi(
    this: *mut ComObj<StreamSampleInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let is_video = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_video;
    if is_video {
        qi_helper(this, riid, ppv, &[IID_IStreamSample, IID_IDirectDrawStreamSample])
    } else {
        qi_helper(this, riid, ppv, &[IID_IStreamSample, IID_IAudioStreamSample])
    }
}

unsafe extern "win64" fn ss_get_media_stream(
    this: *mut ComObj<StreamSampleInner>,
    pp_ms: *mut *mut c_void,
) -> HRESULT {
    if pp_ms.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_ms);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parent_stream;
    if p != 0 {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp_ms, p as *mut c_void);
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ss_get_sample_times(
    this: *mut ComObj<StreamSampleInner>,
    p_start: *mut i64,
    p_end: *mut i64,
    p_cur: *mut i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !p_start.is_null() {
        std::ptr::write_unaligned(p_start, st.start_time);
    }
    if !p_end.is_null() {
        std::ptr::write_unaligned(p_end, st.end_time);
    }
    if !p_cur.is_null() {
        std::ptr::write_unaligned(p_cur, st.start_time);
    }
    S_OK
}

unsafe extern "win64" fn ss_set_sample_times(
    this: *mut ComObj<StreamSampleInner>,
    p_start: *const i64,
    p_end: *const i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !p_start.is_null() {
        st.start_time = std::ptr::read_unaligned(p_start);
    }
    if !p_end.is_null() {
        st.end_time = std::ptr::read_unaligned(p_end);
    }
    S_OK
}

unsafe extern "win64" fn ss_update(
    this: *mut ComObj<StreamSampleInner>,
    _flags: u32,
    h_event: HANDLE,
    _pfn_apc: usize,
    _apc_data: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !h_event.is_null() {
        crate::kernel32::threads::SetEvent(h_event);
    }
    MS_S_ENDOFSTREAM
}

unsafe extern "win64" fn ss_completion_status(
    this: *mut ComObj<StreamSampleInner>,
    _flags: u32,
    _ms: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn ss_get_surface_or_audio(
    this: *mut ComObj<StreamSampleInner>,
    pp_out: *mut *mut c_void,
    p_rect: *mut [i32; 4],
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (is_video, ad, surf, rect) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.is_video, st.audio_data, st.dd_surface, st.rect)
    };
    if is_video {
        if !pp_out.is_null() {
            if surf != 0 {
                com_call_add_ref(surf as *mut c_void);
            }
            std::ptr::write_unaligned(pp_out, surf as *mut c_void);
        }
        if !p_rect.is_null() {
            std::ptr::write_unaligned(p_rect, rect);
        }
        S_OK
    } else {
        if pp_out.is_null() {
            return E_POINTER;
        }
        write_null_out(pp_out);
        if ad != 0 {
            com_call_add_ref(ad as *mut c_void);
            std::ptr::write_unaligned(pp_out, ad as *mut c_void);
        }
        S_OK
    }
}

unsafe extern "win64" fn ss_set_rect(
    this: *mut ComObj<StreamSampleInner>,
    p_rect: *const [i32; 4],
) -> HRESULT {
    if p_rect.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).rect =
        std::ptr::read_unaligned(p_rect);
    S_OK
}

fn stream_sample_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ss_qi as *const () as usize,
            com_add_ref::<StreamSampleInner> as *const () as usize,
            com_release::<StreamSampleInner> as *const () as usize,
            ss_get_media_stream as *const () as usize,
            ss_get_sample_times as *const () as usize,
            ss_set_sample_times as *const () as usize,
            ss_update as *const () as usize,
            ss_completion_status as *const () as usize,
            ss_get_surface_or_audio as *const () as usize,
            ss_set_rect as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// CLSID_AMDirectDrawStream & CLSID_AMAudioStream
// ---------------------------------------------------------------------------

struct MediaStreamState {
    is_video: bool,
    purpose_id: Guid,
    stream_type: u32,
    parent_mm: usize, // non-owning IAMMultiMediaStream*
    filter: usize,    // non-owning IMediaStreamFilter*
    graph: usize,     // non-owning IFilterGraph*
    ddraw: usize,     // AddRef'd IDirectDraw*
    wave_fmt: [u8; 18],
    frame_time_100ns: i64,
}

#[repr(C)]
struct MediaStreamObj {
    vtbl_am_stream: *const usize,  // IAMMediaStream : IMediaStream
    vtbl_typed: *const usize,      // IDirectDrawMediaStream or IAudioMediaStream : IMediaStream
    refs: AtomicU32,
    state: Mutex<MediaStreamState>,
}

const MS_OFF_TYPED: usize = std::mem::offset_of!(MediaStreamObj, vtbl_typed);

#[inline]
unsafe fn mstrm_from_off<'a>(this: usize, off: usize) -> Option<&'a MediaStreamObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const MediaStreamObj))
    }
}

unsafe fn mstrm_qi_inner(
    obj: &MediaStreamObj,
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
    let is_video = obj.state.lock().unwrap_or_else(|e| e.into_inner()).is_video;
    let base = obj as *const MediaStreamObj as usize;
    if iid == IID_IUnknown || iid == IID_IMediaStream || iid == IID_IAMMediaStream {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if (is_video && iid == IID_IDirectDrawMediaStream)
        || (!is_video && iid == IID_IAudioMediaStream)
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + MS_OFF_TYPED) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("AMMediaStream", &iid);
        E_NOINTERFACE
    }
}

unsafe fn mstrm_release_inner(base_ptr: *mut MediaStreamObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let dd = std::mem::replace(
            &mut (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner()).ddraw,
            0,
        );
        if dd != 0 {
            com_call_release(dd as *mut c_void);
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn msa_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = mstrm_from_off(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    mstrm_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn msa_add_ref(this: usize) -> u32 {
    mstrm_from_off(this, 0)
        .map(|o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
        .unwrap_or(0)
}
unsafe extern "win64" fn msa_release(this: usize) -> u32 {
    mstrm_release_inner(this as *mut MediaStreamObj)
}

unsafe extern "win64" fn mst_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    mstrm_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn mst_add_ref(this: usize) -> u32 {
    mstrm_from_off(this, MS_OFF_TYPED)
        .map(|o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
        .unwrap_or(0)
}
unsafe extern "win64" fn mst_release(this: usize) -> u32 {
    if this < MS_OFF_TYPED {
        return 0;
    }
    mstrm_release_inner((this - MS_OFF_TYPED) as *mut MediaStreamObj)
}

// Common IMediaStream implementations parameterized by offset
unsafe fn mstrm_get_mm(obj: &MediaStreamObj, pp_mm: *mut *mut c_void) -> HRESULT {
    if pp_mm.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mm);
    let p = obj.state.lock().unwrap_or_else(|e| e.into_inner()).parent_mm;
    if p != 0 {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp_mm, p as *mut c_void);
    }
    S_OK
}

unsafe fn mstrm_get_info(
    obj: &MediaStreamObj,
    p_purpose: *mut Guid,
    p_type: *mut u32,
) -> HRESULT {
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !p_purpose.is_null() {
        write_guid(p_purpose, st.purpose_id);
    }
    if !p_type.is_null() {
        std::ptr::write_unaligned(p_type, st.stream_type);
    }
    S_OK
}

unsafe fn mstrm_alloc_sample(
    obj: &MediaStreamObj,
    pp_sample: *mut *mut c_void,
) -> HRESULT {
    if pp_sample.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sample);
    let is_video = obj.state.lock().unwrap_or_else(|e| e.into_inner()).is_video;
    let parent = obj as *const MediaStreamObj as usize;
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let smp = ComObj::new(
        stream_sample_vtable(),
        StreamSampleInner {
            state: Mutex::new(StreamSampleState {
                parent_stream: parent,
                is_video,
                start_time: 0,
                end_time: 0,
                audio_data: 0,
                dd_surface: 0,
                rect: [0; 4],
            }),
        },
    );
    std::ptr::write_unaligned(pp_sample, smp as *mut c_void);
    S_OK
}

unsafe extern "win64" fn msa_get_mm(this: usize, pp: *mut *mut c_void) -> HRESULT {
    mstrm_from_off(this, 0)
        .map(|o| mstrm_get_mm(o, pp))
        .unwrap_or(E_INVALIDARG)
}
unsafe extern "win64" fn msa_get_info(this: usize, g: *mut Guid, t: *mut u32) -> HRESULT {
    mstrm_from_off(this, 0)
        .map(|o| mstrm_get_info(o, g, t))
        .unwrap_or(E_INVALIDARG)
}
unsafe extern "win64" fn msa_set_same_fmt(_this: usize, _s: *mut c_void, _f: u32) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn msa_alloc_sample(
    this: usize,
    _f: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    mstrm_from_off(this, 0)
        .map(|o| mstrm_alloc_sample(o, pp))
        .unwrap_or(E_INVALIDARG)
}
unsafe extern "win64" fn msa_create_shared(
    this: usize,
    _ex: *mut c_void,
    _f: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    mstrm_from_off(this, 0)
        .map(|o| mstrm_alloc_sample(o, pp))
        .unwrap_or(E_INVALIDARG)
}
unsafe extern "win64" fn msa_send_eos(_this: usize, _f: u32) -> HRESULT {
    S_OK
}

// IAMMediaStream slots 9..13
unsafe extern "win64" fn msa_initialize(
    this: usize,
    _src: *mut c_void,
    _flags: u32,
    purpose: *const Guid,
    stream_type: u32,
) -> HRESULT {
    let Some(obj) = mstrm_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = read_guid(purpose) {
        st.purpose_id = p;
    }
    st.stream_type = stream_type;
    S_OK
}
unsafe extern "win64" fn msa_set_state(_this: usize, _state: i32) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn msa_join_mm(this: usize, mm: *mut c_void) -> HRESULT {
    let Some(obj) = mstrm_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).parent_mm = mm as usize;
    S_OK
}
unsafe extern "win64" fn msa_join_filter(this: usize, flt: *mut c_void) -> HRESULT {
    let Some(obj) = mstrm_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).filter = flt as usize;
    S_OK
}
unsafe extern "win64" fn msa_join_graph(this: usize, g: *mut c_void) -> HRESULT {
    let Some(obj) = mstrm_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).graph = g as usize;
    S_OK
}

// Typed stream (IDirectDrawMediaStream / IAudioMediaStream) methods
unsafe extern "win64" fn mst_get_mm(this: usize, pp: *mut *mut c_void) -> HRESULT {
    mstrm_from_off(this, MS_OFF_TYPED)
        .map(|o| mstrm_get_mm(o, pp))
        .unwrap_or(E_INVALIDARG)
}
unsafe extern "win64" fn mst_get_info(this: usize, g: *mut Guid, t: *mut u32) -> HRESULT {
    mstrm_from_off(this, MS_OFF_TYPED)
        .map(|o| mstrm_get_info(o, g, t))
        .unwrap_or(E_INVALIDARG)
}
unsafe extern "win64" fn mst_alloc_sample(
    this: usize,
    _f: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    mstrm_from_off(this, MS_OFF_TYPED)
        .map(|o| mstrm_alloc_sample(o, pp))
        .unwrap_or(E_INVALIDARG)
}
unsafe extern "win64" fn mst_create_shared(
    this: usize,
    _ex: *mut c_void,
    _f: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    mstrm_from_off(this, MS_OFF_TYPED)
        .map(|o| mstrm_alloc_sample(o, pp))
        .unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn dd_get_format(
    this: usize,
    _cur: *mut u8,
    _pal: *mut *mut c_void,
    _des: *mut u8,
    pdw_flags: *mut u32,
) -> HRESULT {
    if mstrm_from_off(this, MS_OFF_TYPED).is_none() {
        return E_INVALIDARG;
    }
    if !pdw_flags.is_null() {
        std::ptr::write_unaligned(pdw_flags, 0);
    }
    S_OK
}

unsafe extern "win64" fn dd_set_format(
    this: usize,
    _desc: *const u8,
    _pal: *mut c_void,
) -> HRESULT {
    if mstrm_from_off(this, MS_OFF_TYPED).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn dd_get_ddraw(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        return E_INVALIDARG;
    };
    let dd = obj.state.lock().unwrap_or_else(|e| e.into_inner()).ddraw;
    if dd != 0 {
        com_call_add_ref(dd as *mut c_void);
        std::ptr::write_unaligned(pp, dd as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn dd_set_ddraw(this: usize, dd: *mut c_void) -> HRESULT {
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        return E_INVALIDARG;
    };
    if !dd.is_null() {
        com_call_add_ref(dd);
    }
    let old = std::mem::replace(
        &mut obj.state.lock().unwrap_or_else(|e| e.into_inner()).ddraw,
        dd as usize,
    );
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn dd_create_sample(
    this: usize,
    surface: *mut c_void,
    rect: *const [i32; 4],
    _flags: u32,
    pp_sample: *mut *mut c_void,
) -> HRESULT {
    if pp_sample.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sample);
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        return E_INVALIDARG;
    };
    if !surface.is_null() {
        com_call_add_ref(surface);
    }
    let r = if rect.is_null() {
        [0; 4]
    } else {
        std::ptr::read_unaligned(rect)
    };
    let parent = obj as *const MediaStreamObj as usize;
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let smp = ComObj::new(
        stream_sample_vtable(),
        StreamSampleInner {
            state: Mutex::new(StreamSampleState {
                parent_stream: parent,
                is_video: true,
                start_time: 0,
                end_time: 0,
                audio_data: 0,
                dd_surface: surface as usize,
                rect: r,
            }),
        },
    );
    std::ptr::write_unaligned(pp_sample, smp as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dd_get_time_per_frame(this: usize, p_ft: *mut i64) -> HRESULT {
    if p_ft.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_ft,
        obj.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frame_time_100ns,
    );
    S_OK
}

unsafe extern "win64" fn au_get_format(this: usize, p_wf: *mut u8) -> HRESULT {
    if p_wf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        return E_INVALIDARG;
    };
    let wf = obj.state.lock().unwrap_or_else(|e| e.into_inner()).wave_fmt;
    std::ptr::copy_nonoverlapping(wf.as_ptr(), p_wf, 18);
    S_OK
}

unsafe extern "win64" fn au_set_format(this: usize, p_wf: *const u8) -> HRESULT {
    if p_wf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        return E_INVALIDARG;
    };
    let mut wf = [0u8; 18];
    std::ptr::copy_nonoverlapping(p_wf, wf.as_mut_ptr(), 18);
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).wave_fmt = wf;
    S_OK
}

unsafe extern "win64" fn au_create_sample(
    this: usize,
    p_audio_data: *mut c_void,
    _flags: u32,
    pp_sample: *mut *mut c_void,
) -> HRESULT {
    if pp_sample.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sample);
    if p_audio_data.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mstrm_from_off(this, MS_OFF_TYPED) else {
        return E_INVALIDARG;
    };
    com_call_add_ref(p_audio_data);
    let parent = obj as *const MediaStreamObj as usize;
    obj.refs.fetch_add(1, Ordering::AcqRel);
    let smp = ComObj::new(
        stream_sample_vtable(),
        StreamSampleInner {
            state: Mutex::new(StreamSampleState {
                parent_stream: parent,
                is_video: false,
                start_time: 0,
                end_time: 0,
                audio_data: p_audio_data as usize,
                dd_surface: 0,
                rect: [0; 4],
            }),
        },
    );
    std::ptr::write_unaligned(pp_sample, smp as *mut c_void);
    S_OK
}

fn am_stream_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            msa_qi as *const () as usize,
            msa_add_ref as *const () as usize,
            msa_release as *const () as usize,
            msa_get_mm as *const () as usize,
            msa_get_info as *const () as usize,
            msa_set_same_fmt as *const () as usize,
            msa_alloc_sample as *const () as usize,
            msa_create_shared as *const () as usize,
            msa_send_eos as *const () as usize,
            msa_initialize as *const () as usize,
            msa_set_state as *const () as usize,
            msa_join_mm as *const () as usize,
            msa_join_filter as *const () as usize,
            msa_join_graph as *const () as usize,
        ]
    })
}

fn dd_stream_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mst_qi as *const () as usize,
            mst_add_ref as *const () as usize,
            mst_release as *const () as usize,
            mst_get_mm as *const () as usize,
            mst_get_info as *const () as usize,
            msa_set_same_fmt as *const () as usize,
            mst_alloc_sample as *const () as usize,
            mst_create_shared as *const () as usize,
            msa_send_eos as *const () as usize,
            dd_get_format as *const () as usize,
            dd_set_format as *const () as usize,
            dd_get_ddraw as *const () as usize,
            dd_set_ddraw as *const () as usize,
            dd_create_sample as *const () as usize,
            dd_get_time_per_frame as *const () as usize,
        ]
    })
}

fn audio_stream_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mst_qi as *const () as usize,
            mst_add_ref as *const () as usize,
            mst_release as *const () as usize,
            mst_get_mm as *const () as usize,
            mst_get_info as *const () as usize,
            msa_set_same_fmt as *const () as usize,
            mst_alloc_sample as *const () as usize,
            mst_create_shared as *const () as usize,
            msa_send_eos as *const () as usize,
            au_get_format as *const () as usize,
            au_set_format as *const () as usize,
            au_create_sample as *const () as usize,
        ]
    })
}

unsafe fn create_media_stream(is_video: bool, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let mut wf = [0u8; 18];
    wf[0..2].copy_from_slice(&1u16.to_le_bytes());
    wf[2..4].copy_from_slice(&2u16.to_le_bytes());
    wf[4..8].copy_from_slice(&44100u32.to_le_bytes());
    wf[8..12].copy_from_slice(&176400u32.to_le_bytes());
    wf[12..14].copy_from_slice(&4u16.to_le_bytes());
    wf[14..16].copy_from_slice(&16u16.to_le_bytes());
    let obj = Box::into_raw(Box::new(MediaStreamObj {
        vtbl_am_stream: am_stream_vtable(),
        vtbl_typed: if is_video { dd_stream_vtable() } else { audio_stream_vtable() },
        refs: AtomicU32::new(1),
        state: Mutex::new(MediaStreamState {
            is_video,
            purpose_id: if is_video { MSPID_PrimaryVideo } else { MSPID_PrimaryAudio },
            stream_type: STREAMTYPE_READ,
            parent_mm: 0,
            filter: 0,
            graph: 0,
            ddraw: 0,
            wave_fmt: wf,
            frame_time_100ns: 333_333,
        }),
    }));
    let hr = mstrm_qi_inner(&*obj, iid, out);
    mstrm_release_inner(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_MediaStreamFilter (IMediaStreamFilter : IBaseFilter)
// ---------------------------------------------------------------------------

struct MediaStreamFilterState {
    name: String,
    state: i32,
    graph: usize,
    clock: usize,
    streams: Vec<(Guid, usize)>, // (purpose_id, AddRef'd IAMMediaStream*)
}

struct MediaStreamFilterInner {
    state: Mutex<MediaStreamFilterState>,
}

impl Drop for MediaStreamFilterInner {
    fn drop(&mut self) {
        let (clk, streams) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let c = std::mem::replace(&mut st.clock, 0);
            let s: Vec<usize> = st.streams.drain(..).map(|(_, p)| p).collect();
            (c, s)
        };
        unsafe {
            if clk != 0 {
                com_call_release(clk as *mut c_void);
            }
            for s in streams {
                if s != 0 {
                    com_call_release(s as *mut c_void);
                }
            }
        }
    }
}

unsafe extern "win64" fn msf_qi(
    this: *mut ComObj<MediaStreamFilterInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IPersist, IID_IMediaFilter, IID_IBaseFilter, IID_IMediaStreamFilter],
    )
}

unsafe extern "win64" fn msf_get_class_id(
    this: *mut ComObj<MediaStreamFilterInner>,
    p: *mut Guid,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_guid(p, CLSID_MediaStreamFilter);
    S_OK
}

unsafe extern "win64" fn msf_stop(this: *mut ComObj<MediaStreamFilterInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn msf_pause(this: *mut ComObj<MediaStreamFilterInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn msf_run(this: *mut ComObj<MediaStreamFilterInner>, _t: i64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn msf_get_state(
    this: *mut ComObj<MediaStreamFilterInner>,
    _to: u32,
    p: *mut i32,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).state,
    );
    S_OK
}

unsafe extern "win64" fn msf_set_sync_source(
    this: *mut ComObj<MediaStreamFilterInner>,
    clk: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !clk.is_null() {
        com_call_add_ref(clk);
    }
    let old = std::mem::replace(
        &mut ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).clock,
        clk as usize,
    );
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn msf_get_sync_source(
    this: *mut ComObj<MediaStreamFilterInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let clk = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).clock;
    if clk != 0 {
        com_call_add_ref(clk as *mut c_void);
        std::ptr::write_unaligned(pp, clk as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn msf_enum_pins(
    this: *mut ComObj<MediaStreamFilterInner>,
    pp: *mut *mut c_void,
) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp, create_enum_pins(Vec::new()));
    S_OK
}

unsafe extern "win64" fn msf_find_pin(
    this: *mut ComObj<MediaStreamFilterInner>,
    _id: LPCWSTR,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    if this.is_null() {
        return E_INVALIDARG;
    }
    VFW_E_NOT_FOUND
}

unsafe extern "win64" fn msf_query_filter_info(
    this: *mut ComObj<MediaStreamFilterInner>,
    p_info: *mut FilterInfo,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (name, graph) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.name.clone(), st.graph)
    };
    if graph != 0 {
        com_call_add_ref(graph as *mut c_void);
    }
    std::ptr::write_unaligned(
        p_info,
        FilterInfo {
            ach_name: encode_fixed_wide::<MAX_FILTER_NAME>(&name),
            p_graph: graph as *mut c_void,
        },
    );
    S_OK
}

unsafe extern "win64" fn msf_join_filter_graph(
    this: *mut ComObj<MediaStreamFilterInner>,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    if !p_name.is_null() {
        st.name = from_wide(p_name);
    }
    S_OK
}

unsafe extern "win64" fn msf_query_vendor_info(
    this: *mut ComObj<MediaStreamFilterInner>,
    p: *mut *mut u16,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wide("Microsoft Corporation");
    if s.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p, s);
    S_OK
}

unsafe extern "win64" fn msf_add_media_stream(
    this: *mut ComObj<MediaStreamFilterInner>,
    p_stream: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_stream.is_null() {
        return E_POINTER;
    }
    let mut purpose = Guid::ZERO;
    // IMediaStream::GetInformation = slot 4
    let _ = com_call_slot(p_stream, 4, (&mut purpose as *mut Guid) as u64, 0, 0);
    com_call_add_ref(p_stream);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .streams
        .push((purpose, p_stream as usize));
    S_OK
}

unsafe extern "win64" fn msf_get_media_stream(
    this: *mut ComObj<MediaStreamFilterInner>,
    id_purpose: *const Guid,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(want) = read_guid(id_purpose) else {
        return E_POINTER;
    };
    let found = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .streams
        .iter()
        .find(|(g, _)| *g == want)
        .map(|(_, p)| *p);
    if let Some(p) = found {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp_stream, p as *mut c_void);
        S_OK
    } else {
        MS_E_NOSTREAM
    }
}

unsafe extern "win64" fn msf_enum_media_streams(
    this: *mut ComObj<MediaStreamFilterInner>,
    index: i32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    if this.is_null() || index < 0 {
        return E_INVALIDARG;
    }
    let found = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .streams
        .get(index as usize)
        .map(|(_, p)| *p);
    if let Some(p) = found {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp_stream, p as *mut c_void);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn msf_ok_noop(_this: *mut ComObj<MediaStreamFilterInner>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn msf_get_cur_stream_time(
    this: *mut ComObj<MediaStreamFilterInner>,
    p_time: *mut i64,
) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_time, 0);
    S_OK
}

fn msf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ok = msf_ok_noop as *const () as usize;
        [
            msf_qi as *const () as usize,
            com_add_ref::<MediaStreamFilterInner> as *const () as usize,
            com_release::<MediaStreamFilterInner> as *const () as usize,
            msf_get_class_id as *const () as usize,
            msf_stop as *const () as usize,
            msf_pause as *const () as usize,
            msf_run as *const () as usize,
            msf_get_state as *const () as usize,
            msf_set_sync_source as *const () as usize,
            msf_get_sync_source as *const () as usize,
            msf_enum_pins as *const () as usize,
            msf_find_pin as *const () as usize,
            msf_query_filter_info as *const () as usize,
            msf_join_filter_graph as *const () as usize,
            msf_query_vendor_info as *const () as usize,
            msf_add_media_stream as *const () as usize,
            msf_get_media_stream as *const () as usize,
            msf_enum_media_streams as *const () as usize,
            ok, // SupportSeeking
            ok, // ReferenceTimeToStreamTime
            msf_get_cur_stream_time as *const () as usize,
            ok, // WaitUntil
            ok, // Flush
            ok, // EndOfStream
        ]
    })
}

unsafe fn create_media_stream_filter(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        msf_vtable(),
        MediaStreamFilterInner {
            state: Mutex::new(MediaStreamFilterState {
                name: String::from("MediaStreamFilter"),
                state: STATE_STOPPED,
                graph: 0,
                clock: 0,
                streams: Vec::new(),
            }),
        },
    );
    let hr = msf_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_AMMultiMediaStream (IAMMultiMediaStream : IMultiMediaStream)
// ---------------------------------------------------------------------------

struct MmStreamState {
    stream_type: u32,
    flags: u32,
    state: u32,
    graph: usize,      // AddRef'd IGraphBuilder*
    filter: usize,     // AddRef'd IMediaStreamFilter*
    streams: Vec<(Guid, usize)>, // (purpose_id, AddRef'd IMediaStream*)
    eos_event: usize,  // Win32 manual-reset HANDLE
}

struct MmStreamInner {
    state: Mutex<MmStreamState>,
}

impl Drop for MmStreamInner {
    fn drop(&mut self) {
        let (graph, flt, streams, eos) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let g = std::mem::replace(&mut st.graph, 0);
            let f = std::mem::replace(&mut st.filter, 0);
            let s: Vec<usize> = st.streams.drain(..).map(|(_, p)| p).collect();
            let e = std::mem::replace(&mut st.eos_event, 0);
            (g, f, s, e)
        };
        unsafe {
            for s in streams {
                if s != 0 {
                    // Detach non-owning parent_mm back-pointer (IAMMediaStream::JoinAMMultiMediaStream)
                    // before releasing the stream, preventing UAF on surviving stream refs.
                    let _ = com_call_slot(s as *mut c_void, 11, 0, 0, 0);
                    com_call_release(s as *mut c_void);
                }
            }
            if flt != 0 {
                com_call_release(flt as *mut c_void);
            }
            if graph != 0 {
                com_call_release(graph as *mut c_void);
            }
            if eos != 0 {
                crate::kernel32::threads::CloseHandle(eos as HANDLE);
            }
        }
    }
}

unsafe extern "win64" fn mms_qi(
    this: *mut ComObj<MmStreamInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMultiMediaStream, IID_IAMMultiMediaStream])
}

unsafe extern "win64" fn mms_get_information(
    this: *mut ComObj<MmStreamInner>,
    pdw_flags: *mut u32,
    p_type: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !pdw_flags.is_null() {
        std::ptr::write_unaligned(pdw_flags, st.flags);
    }
    if !p_type.is_null() {
        std::ptr::write_unaligned(p_type, st.stream_type);
    }
    S_OK
}

unsafe extern "win64" fn mms_get_media_stream(
    this: *mut ComObj<MmStreamInner>,
    id_purpose: *const Guid,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(want) = read_guid(id_purpose) else {
        return E_POINTER;
    };
    let found = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .streams
        .iter()
        .find(|(g, _)| *g == want)
        .map(|(_, p)| *p);
    if let Some(p) = found {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp_stream, p as *mut c_void);
        S_OK
    } else {
        MS_E_NOSTREAM
    }
}

unsafe extern "win64" fn mms_enum_media_streams(
    this: *mut ComObj<MmStreamInner>,
    index: i32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    if this.is_null() || index < 0 {
        return E_INVALIDARG;
    }
    let found = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .streams
        .get(index as usize)
        .map(|(_, p)| *p);
    if let Some(p) = found {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp_stream, p as *mut c_void);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn mms_get_state(
    this: *mut ComObj<MmStreamInner>,
    p_state: *mut u32,
) -> HRESULT {
    if p_state.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p_state,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).state,
    );
    S_OK
}

unsafe extern "win64" fn mms_set_state(
    this: *mut ComObj<MmStreamInner>,
    new_state: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let graph = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.state = new_state;
        st.graph
    };
    if graph != 0 {
        let mut mc: *mut c_void = std::ptr::null_mut();
        if com_call_qi(graph as *mut c_void, &IID_IMediaControl, &mut mc) == S_OK && !mc.is_null() {
            if new_state == STREAMSTATE_RUN {
                let _ = com_call_slot(mc, 7, 0, 0, 0);
            } else {
                let _ = com_call_slot(mc, 9, 0, 0, 0);
            }
            com_call_release(mc);
        }
    }
    S_OK
}

unsafe extern "win64" fn mms_get_time(
    this: *mut ComObj<MmStreamInner>,
    p_time: *mut i64,
) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let graph = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    let mut cur = 0i64;
    if graph != 0 {
        let mut ms: *mut c_void = std::ptr::null_mut();
        if com_call_qi(graph as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK && !ms.is_null() {
            let _ = com_call_slot(ms, 12, (&mut cur as *mut i64) as u64, 0, 0);
            com_call_release(ms);
        }
    }
    std::ptr::write_unaligned(p_time, cur);
    S_OK
}

unsafe extern "win64" fn mms_get_duration(
    this: *mut ComObj<MmStreamInner>,
    p_dur: *mut i64,
) -> HRESULT {
    if p_dur.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let graph = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    let mut dur = 0i64;
    if graph != 0 {
        let mut ms: *mut c_void = std::ptr::null_mut();
        if com_call_qi(graph as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK && !ms.is_null() {
            let _ = com_call_slot(ms, 10, (&mut dur as *mut i64) as u64, 0, 0);
            com_call_release(ms);
        }
    }
    std::ptr::write_unaligned(p_dur, dur);
    S_OK
}

unsafe extern "win64" fn mms_seek(this: *mut ComObj<MmStreamInner>, seek_time: i64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let graph = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    if graph != 0 {
        let mut ms: *mut c_void = std::ptr::null_mut();
        if com_call_qi(graph as *mut c_void, &IID_IMediaSeeking, &mut ms) == S_OK && !ms.is_null() {
            let mut cur = seek_time;
            let _ = crate::com::com_call_slot_raw(
                ms,
                14,
                &[(&mut cur as *mut i64) as u64, 1, 0, 0],
            );
            com_call_release(ms);
        }
    }
    S_OK
}

unsafe extern "win64" fn mms_get_eos_event(
    this: *mut ComObj<MmStreamInner>,
    ph_eos: *mut HANDLE,
) -> HRESULT {
    if ph_eos.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.eos_event == 0 {
        let h = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
        st.eos_event = h as usize;
    }
    std::ptr::write_unaligned(ph_eos, st.eos_event as HANDLE);
    S_OK
}

unsafe extern "win64" fn mms_initialize(
    this: *mut ComObj<MmStreamInner>,
    stream_type: u32,
    dw_flags: u32,
    p_filter_graph: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let graph = if !p_filter_graph.is_null() {
        com_call_add_ref(p_filter_graph);
        p_filter_graph
    } else {
        let mut fg: *mut c_void = std::ptr::null_mut();
        let hr = crate::misc::quartz::create_instance(
            &CLSID_FilterGraph,
            &IID_IGraphBuilder,
            std::ptr::null_mut(),
            &mut fg,
        )
        .unwrap_or(E_FAIL);
        if hr < 0 || fg.is_null() {
            return if hr < 0 { hr } else { E_FAIL };
        }
        fg
    };

    let mut flt: *mut c_void = std::ptr::null_mut();
    let fhr = create_media_stream_filter(&IID_IMediaStreamFilter, &mut flt);
    if fhr < 0 || flt.is_null() {
        com_call_release(graph);
        return if fhr < 0 { fhr } else { E_FAIL };
    }

    let (old_graph, old_flt) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.stream_type = stream_type;
        st.flags = dw_flags;
        (
            std::mem::replace(&mut st.graph, graph as usize),
            std::mem::replace(&mut st.filter, flt as usize),
        )
    };
    if old_flt != 0 {
        com_call_release(old_flt as *mut c_void);
    }
    if old_graph != 0 {
        com_call_release(old_graph as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn mms_get_filter_graph(
    this: *mut ComObj<MmStreamInner>,
    pp_gb: *mut *mut c_void,
) -> HRESULT {
    if pp_gb.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_gb);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let graph = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    if graph != 0 {
        com_call_add_ref(graph as *mut c_void);
        std::ptr::write_unaligned(pp_gb, graph as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn mms_get_filter(
    this: *mut ComObj<MmStreamInner>,
    pp_flt: *mut *mut c_void,
) -> HRESULT {
    if pp_flt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_flt);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let flt = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).filter;
    if flt != 0 {
        com_call_add_ref(flt as *mut c_void);
        std::ptr::write_unaligned(pp_flt, flt as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn mms_add_media_stream(
    this: *mut ComObj<MmStreamInner>,
    _p_stream_object: *mut c_void,
    purpose_id: *const Guid,
    dw_flags: u32,
    pp_new_stream: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_new_stream);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(purpose) = read_guid(purpose_id) else {
        return E_POINTER;
    };
    let is_video = if purpose == MSPID_PrimaryVideo {
        true
    } else if purpose == MSPID_PrimaryAudio {
        false
    } else {
        return MS_E_PURPOSEID;
    };
    if (dw_flags & AMMSF_ADDDEFAULTRENDERER) != 0 && !is_video {
        // Audio default renderer doesn't need to return a stream object.
        return S_OK;
    }
    let mut stream: *mut c_void = std::ptr::null_mut();
    let hr = create_media_stream(is_video, &IID_IMediaStream, &mut stream);
    if hr < 0 {
        return hr;
    }
    // Wire parent via IAMMediaStream::JoinAMMultiMediaStream (slot 11)
    let _ = com_call_slot(stream, 11, this as u64, 0, 0);
    com_call_add_ref(stream);
    let flt = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams.push((purpose, stream as usize));
        st.filter
    };
    if flt != 0 {
        let _ = com_call_slot(flt as *mut c_void, 15, stream as u64, 0, 0);
    }
    if !pp_new_stream.is_null() {
        std::ptr::write_unaligned(pp_new_stream, stream);
    } else {
        com_call_release(stream);
    }
    S_OK
}

unsafe extern "win64" fn mms_open_file(
    this: *mut ComObj<MmStreamInner>,
    psz_file_name: LPCWSTR,
    _dw_flags: u32,
) -> HRESULT {
    if psz_file_name.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let existing = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    if existing == 0 {
        let ihr = mms_initialize(this, STREAMTYPE_READ, 0, std::ptr::null_mut());
        if ihr < 0 {
            return ihr;
        }
    }
    let graph = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    if graph == 0 {
        return E_FAIL;
    }
    // IGraphBuilder::RenderFile = slot 13
    com_call_slot(graph as *mut c_void, 13, psz_file_name as u64, 0, 0)
}

unsafe extern "win64" fn mms_open_moniker(
    this: *mut ComObj<MmStreamInner>,
    _p_ctx: *mut c_void,
    p_moniker: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() || p_moniker.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mms_render(this: *mut ComObj<MmStreamInner>, _dw_flags: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn mm_stream_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mms_qi as *const () as usize,
            com_add_ref::<MmStreamInner> as *const () as usize,
            com_release::<MmStreamInner> as *const () as usize,
            mms_get_information as *const () as usize,
            mms_get_media_stream as *const () as usize,
            mms_enum_media_streams as *const () as usize,
            mms_get_state as *const () as usize,
            mms_set_state as *const () as usize,
            mms_get_time as *const () as usize,
            mms_get_duration as *const () as usize,
            mms_seek as *const () as usize,
            mms_get_eos_event as *const () as usize,
            mms_initialize as *const () as usize,
            mms_get_filter_graph as *const () as usize,
            mms_get_filter as *const () as usize,
            mms_add_media_stream as *const () as usize,
            mms_open_file as *const () as usize,
            mms_open_moniker as *const () as usize,
            mms_render as *const () as usize,
        ]
    })
}

unsafe fn create_mm_stream(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        mm_stream_vtable(),
        MmStreamInner {
            state: Mutex::new(MmStreamState {
                stream_type: STREAMTYPE_READ,
                flags: 0,
                state: STREAMSTATE_STOP,
                graph: 0,
                filter: 0,
                streams: Vec::new(),
                eos_event: 0,
            }),
        },
    );
    let hr = mms_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// Class Registry, IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum AmstreamClass {
    MultiMediaStream,
    DirectDrawStream,
    AudioStream,
    AudioData,
    MediaStreamFilter,
}

fn classify_clsid(clsid: &Guid) -> Option<AmstreamClass> {
    if *clsid == CLSID_AMMultiMediaStream {
        Some(AmstreamClass::MultiMediaStream)
    } else if *clsid == CLSID_AMDirectDrawStream {
        Some(AmstreamClass::DirectDrawStream)
    } else if *clsid == CLSID_AMAudioStream {
        Some(AmstreamClass::AudioStream)
    } else if *clsid == CLSID_AMAudioData {
        Some(AmstreamClass::AudioData)
    } else if *clsid == CLSID_MediaStreamFilter {
        Some(AmstreamClass::MediaStreamFilter)
    } else {
        None
    }
}

unsafe fn instantiate(kind: AmstreamClass, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    match kind {
        AmstreamClass::MultiMediaStream => create_mm_stream(iid, out),
        AmstreamClass::DirectDrawStream => create_media_stream(true, iid, out),
        AmstreamClass::AudioStream => create_media_stream(false, iid, out),
        AmstreamClass::AudioData => create_audio_data(iid, out),
        AmstreamClass::MediaStreamFilter => create_media_stream_filter(iid, out),
    }
}

pub unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let kind = classify_clsid(clsid)?;
    if out.is_null() {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    Some(instantiate(kind, iid, out))
}

struct AmstreamCfInner {
    kind: AmstreamClass,
}

unsafe extern "win64" fn ams_cf_qi(
    this: *mut ComObj<AmstreamCfInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn ams_cf_create(
    this: *mut ComObj<AmstreamCfInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    instantiate(ComObj::inner(this).kind, &iid, ppv)
}

unsafe extern "win64" fn ams_cf_lock(this: *mut ComObj<AmstreamCfInner>, _lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn ams_cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ams_cf_qi as *const () as usize,
            com_add_ref::<AmstreamCfInner> as *const () as usize,
            com_release::<AmstreamCfInner> as *const () as usize,
            ams_cf_create as *const () as usize,
            ams_cf_lock as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(kind) = classify_clsid(&clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(ams_cf_vtable(), AmstreamCfInner { kind });
    let hr = ams_cf_qi(cf, &iid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};

    #[test]
    fn multimedia_stream_and_audio_data_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(
                    &CLSID_AMMultiMediaStream as *const Guid as *const u8,
                    &IID_IClassFactory as *const Guid as *const u8,
                    &mut cf,
                ),
                S_OK
            );
            let mut mms: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IAMMultiMediaStream as *const Guid) as u64,
                    (&mut mms as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            // Initialize auto-creates IGraphBuilder + IMediaStreamFilter
            assert_eq!(com_call_slot(mms, 12, STREAMTYPE_READ as u64, 0, 0), S_OK);
            let mut gb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mms, 13, (&mut gb as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            assert!(!gb.is_null());
            com_call_release(gb);

            // AddMediaStream(MSPID_PrimaryVideo) + GetMediaStream + AllocateSample
            let mut vid_stream: *mut c_void = std::ptr::null_mut();
            let ahr = com_call_slot_raw(
                mms,
                15,
                &[
                    0,
                    (&MSPID_PrimaryVideo as *const Guid) as u64,
                    0,
                    (&mut vid_stream as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(ahr, S_OK);
            assert!(!vid_stream.is_null());

            let mut dd_stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(vid_stream, &IID_IDirectDrawMediaStream, &mut dd_stream), S_OK);
            let mut ft = 0i64;
            assert_eq!(com_call_slot(dd_stream, 14, (&mut ft as *mut i64) as u64, 0, 0), S_OK);
            assert!(ft > 0);
            com_call_release(dd_stream);
            com_call_release(vid_stream);

            // IAudioData SetBuffer / SetActual / GetInfo
            let mut ad: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_AMAudioData, &IID_IAudioData, std::ptr::null_mut(), &mut ad),
                Some(S_OK)
            );
            let mut pcm_buf = [0u8; 256];
            assert_eq!(
                com_call_slot(ad, 3, 256, pcm_buf.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(ad, 5, 128, 0, 0), S_OK);
            let mut len = 0u32;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut act = 0u32;
            assert_eq!(
                com_call_slot(
                    ad,
                    4,
                    (&mut len as *mut u32) as u64,
                    (&mut ptr as *mut *mut u8) as u64,
                    (&mut act as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(len, 256);
            assert_eq!(ptr, pcm_buf.as_mut_ptr());
            assert_eq!(act, 128);

            com_call_release(ad);
            com_call_release(mms);
        }
    }

    #[test]
    fn exports_present_in_amstream_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "amstream.dll").expect("amstream.dll missing");
        for name in ["DllCanUnloadNow", "DllGetClassObject", "DllRegisterServer", "DllUnregisterServer"] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing amstream export {name}");
        }
    }

    #[test]
    fn typed_stream_create_shared_sample_and_parent_detach_on_drop() {
        unsafe {
            let mut mms: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(
                    &CLSID_AMMultiMediaStream,
                    &IID_IAMMultiMediaStream,
                    std::ptr::null_mut(),
                    &mut mms,
                ),
                Some(S_OK)
            );
            assert_eq!(com_call_slot(mms, 12, STREAMTYPE_READ as u64, 0, 0), S_OK);

            // Add video + audio streams (IAMMultiMediaStream::AddMediaStream = slot 15)
            let mut v_stream: *mut c_void = std::ptr::null_mut();
            let hr = crate::com::com_call_slot_raw(
                mms,
                15,
                &[
                    0,
                    (&MSPID_PrimaryVideo as *const Guid) as u64,
                    0,
                    (&mut v_stream as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!v_stream.is_null());

            let mut a_stream: *mut c_void = std::ptr::null_mut();
            let hr2 = crate::com::com_call_slot_raw(
                mms,
                15,
                &[
                    0,
                    (&MSPID_PrimaryAudio as *const Guid) as u64,
                    0,
                    (&mut a_stream as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr2, S_OK);
            assert!(!a_stream.is_null());

            // QI typed IDirectDrawMediaStream and call CreateSharedSample (slot 7) with non-zero dwFlags
            let mut dd_stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(v_stream, &IID_IDirectDrawMediaStream, &mut dd_stream), S_OK);
            let mut shared_v: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(dd_stream, 7, 0, 0x1234, (&mut shared_v as *mut *mut c_void) as u64),
                S_OK
            );
            assert!(!shared_v.is_null());
            com_call_release(shared_v);
            com_call_release(dd_stream);

            // QI typed IAudioMediaStream and call CreateSharedSample (slot 7) with non-zero dwFlags
            let mut au_stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(a_stream, &IID_IAudioMediaStream, &mut au_stream), S_OK);
            let mut shared_a: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(au_stream, 7, 0, 0x5678, (&mut shared_a as *mut *mut c_void) as u64),
                S_OK
            );
            assert!(!shared_a.is_null());
            com_call_release(shared_a);
            com_call_release(au_stream);

            // Release IAMMultiMediaStream while still holding v_stream and a_stream;
            // GetMultiMediaStream (slot 3) must safely return NULL (no UAF).
            com_call_release(mms);

            let mut mm_out: *mut c_void = 0xDEAD as *mut c_void;
            assert_eq!(com_call_slot(v_stream, 3, (&mut mm_out as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert!(mm_out.is_null());

            let mut mm_out2: *mut c_void = 0xBEEF as *mut c_void;
            assert_eq!(com_call_slot(a_stream, 3, (&mut mm_out2 as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert!(mm_out2.is_null());

            com_call_release(a_stream);
            com_call_release(v_stream);
        }
    }
}
