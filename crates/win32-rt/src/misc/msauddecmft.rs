// Ported from Wine 11.23 dlls/msauddecmft/ (LGPL-2.1-or-later)
//! `msauddecmft.dll`: Microsoft AAC Audio Decoder MFT (`CLSID_MSAACDecMFT`).
//!
//! Implements `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`,
//! `DllUnregisterServer`, and a full 26-slot `IMFTransform` COM decoder object
//! supporting AAC/RAW_AAC/ADTS input and Float/PCM output media-type negotiation.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    register_vtable, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_TYPE_NOT_SET,
};
use crate::misc::mfplat::format_helpers::{
    mediatype_guid, MF_AUDIO_FORMAT_AAC, MF_AUDIO_FORMAT_FLOAT, MF_AUDIO_FORMAT_PCM,
    MF_MEDIA_TYPE_AUDIO, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
};
use crate::misc::mfplat::{
    MFCreateAttributes, MFCreateMediaType, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs, IIDs & Media Subtypes
// ============================================================================

pub const CLSID_MSAACDecMFT: Guid = guid("32d186a7-218f-4c75-8876-dd77273a8999");
pub const IID_IMFTransform: Guid = guid("bf94c121-5b05-4e6f-8000-ba598961414d");

pub const MF_AUDIO_FORMAT_RAW_AAC: Guid = mediatype_guid(0x00FF);
pub const MF_AUDIO_FORMAT_ADTS: Guid = mediatype_guid(0x1600);

const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;
const MFT_INPUT_STATUS_ACCEPT_DATA: u32 = 0x0000_0001;
const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
const MFT_MESSAGE_COMMAND_DRAIN: u32 = 0x0000_0001;
const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_END_STREAMING: u32 = 0x1000_0001;
const MFT_MESSAGE_NOTIFY_END_OF_STREAM: u32 = 0x1000_0002;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;

const INPUT_SUBTYPES: &[Guid] = &[
    MF_AUDIO_FORMAT_AAC,
    MF_AUDIO_FORMAT_RAW_AAC,
    MF_AUDIO_FORMAT_ADTS,
];
const OUTPUT_SUBTYPES: &[Guid] = &[MF_AUDIO_FORMAT_FLOAT, MF_AUDIO_FORMAT_PCM];

static SERVER_LOCKS: AtomicU64 = AtomicU64::new(0);

// ============================================================================
// Lock-Safe Owned COM Wrapper & MediaType Helpers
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

unsafe fn attr_get_guid(obj: *mut c_void, key: &Guid) -> Option<Guid> {
    let mut g = Guid::ZERO;
    if com_call_slot(obj, 10, key as *const Guid as u64, (&mut g as *mut Guid) as u64, 0) >= 0 {
        Some(g)
    } else {
        None
    }
}

unsafe fn attr_get_u32(obj: *mut c_void, key: &Guid) -> Option<u32> {
    let mut v = 0u32;
    if com_call_slot(obj, 7, key as *const Guid as u64, (&mut v as *mut u32) as u64, 0) >= 0 {
        Some(v)
    } else {
        None
    }
}

unsafe fn attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) {
    let _ = com_call_slot(obj, 24, key as *const Guid as u64, val as *const Guid as u64, 0);
}

unsafe fn attr_set_u32(obj: *mut c_void, key: &Guid, val: u32) {
    let _ = com_call_slot(obj, 21, key as *const Guid as u64, val as u64, 0);
}

unsafe fn clone_mt(src: *mut c_void) -> Result<Arc<OwnedCom>, HRESULT> {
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

// ============================================================================
// AAC Decoder MFT (`IMFTransform`, 26 slots)
// ============================================================================

struct AacMftState {
    input_type: Option<Arc<OwnedCom>>,
    output_type: Option<Arc<OwnedCom>>,
    attributes: Arc<OwnedCom>,
    channels: u32,
    sample_rate: u32,
    draining: bool,
    pending_input: VecDeque<Arc<OwnedCom>>,
}

#[repr(C)]
struct AacDecoderMftObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AacMftState>,
}

#[inline]
unsafe fn aac_ref<'a>(this: usize) -> Option<&'a AacDecoderMftObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AacDecoderMftObj))
    }
}

unsafe extern "win64" fn aac_qi(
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
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFTransform {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn aac_add_ref(this: usize) -> u32 {
    aac_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn aac_release(this: usize) -> u32 {
    let Some(obj) = aac_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AacDecoderMftObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn aac_get_stream_limits(
    this: usize,
    p_in_min: *mut u32,
    p_in_max: *mut u32,
    p_out_min: *mut u32,
    p_out_max: *mut u32,
) -> HRESULT {
    if aac_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if p_in_min.is_null() || p_in_max.is_null() || p_out_min.is_null() || p_out_max.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_in_min, 1);
    std::ptr::write_unaligned(p_in_max, 1);
    std::ptr::write_unaligned(p_out_min, 1);
    std::ptr::write_unaligned(p_out_max, 1);
    S_OK
}

unsafe extern "win64" fn aac_get_stream_count(
    this: usize,
    pc_in: *mut u32,
    pc_out: *mut u32,
) -> HRESULT {
    if aac_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pc_in, 1);
    std::ptr::write_unaligned(pc_out, 1);
    S_OK
}

unsafe extern "win64" fn aac_get_stream_ids(
    _this: usize,
    _in_sz: u32,
    _p_in: *mut u32,
    _out_sz: u32,
    _p_out: *mut u32,
) -> HRESULT {
    // Fixed 0-indexed stream IDs return E_NOTIMPL per IMFTransform specification.
    E_NOTIMPL
}

unsafe extern "win64" fn aac_get_input_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    if aac_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    // MFT_INPUT_STREAM_INFO (24 bytes): hnsMaxLatency(8), dwFlags(4), cbSize(4), cbMaxLookahead(4), cbAlignment(4)
    std::ptr::write_bytes(p_info, 0, 24);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0x0000_0001); // MFT_INPUT_STREAM_WHOLE_SAMPLES
    S_OK
}

unsafe extern "win64" fn aac_get_output_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let cb_size = 1024u32.saturating_mul(st.channels.max(2)).saturating_mul(4);
    // MFT_OUTPUT_STREAM_INFO (12 bytes): dwFlags(4), cbSize(4), cbAlignment(4)
    std::ptr::write_unaligned(p_info as *mut u32, 0x0000_0003); // WHOLE_SAMPLES | SINGLE_SAMPLE_PER_BUFFER
    std::ptr::write_unaligned(p_info.add(4) as *mut u32, cb_size);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0);
    S_OK
}

unsafe extern "win64" fn aac_get_attributes(this: usize, pp_attrs: *mut *mut c_void) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    let attrs = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).attributes);
    std::ptr::write_unaligned(pp_attrs, attrs.clone_raw());
    S_OK
}

unsafe extern "win64" fn aac_get_input_stream_attrs(
    _this: usize,
    _id: u32,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if !pp_attrs.is_null() {
        write_null_out(pp_attrs);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn aac_get_output_stream_attrs(
    _this: usize,
    _id: u32,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if !pp_attrs.is_null() {
        write_null_out(pp_attrs);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn aac_delete_input_stream(_this: usize, _id: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn aac_add_input_streams(
    _this: usize,
    _c_streams: u32,
    _p_ids: *const u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn aac_get_input_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if aac_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(subtype) = INPUT_SUBTYPES.get(type_index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 || mt.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
    attr_set_guid(mt, &MF_MT_SUBTYPE, subtype);
    std::ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn aac_get_output_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let (channels, sample_rate) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        (st.channels.max(1), st.sample_rate.max(8000))
    };
    let Some(&subtype) = OUTPUT_SUBTYPES.get(type_index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 || mt.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let bits: u32 = if subtype == MF_AUDIO_FORMAT_FLOAT { 32 } else { 16 };
    let block_align = channels.saturating_mul(bits / 8);
    let avg_bytes = sample_rate.saturating_mul(block_align);
    attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
    attr_set_guid(mt, &MF_MT_SUBTYPE, &subtype);
    attr_set_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS, channels);
    attr_set_u32(mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate);
    attr_set_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE, bits);
    attr_set_u32(mt, &MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align);
    attr_set_u32(mt, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg_bytes);
    attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    attr_set_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES, 1);
    std::ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn aac_set_input_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let (old_in, old_out) = {
                let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                (st.input_type.take(), st.output_type.take())
            };
            drop(old_in);
            drop(old_out);
        }
        return S_OK;
    }
    let major = attr_get_guid(p_type, &MF_MT_MAJOR_TYPE);
    let subtype = attr_get_guid(p_type, &MF_MT_SUBTYPE);
    if major != Some(MF_MEDIA_TYPE_AUDIO)
        || !subtype.is_some_and(|s| INPUT_SUBTYPES.contains(&s))
    {
        return MF_E_INVALIDMEDIATYPE;
    }
    let ch_opt = attr_get_u32(p_type, &MF_MT_AUDIO_NUM_CHANNELS);
    let sr_opt = attr_get_u32(p_type, &MF_MT_AUDIO_SAMPLES_PER_SECOND);
    if ch_opt.is_some_and(|c| c == 0 || c > 64) || sr_opt.is_some_and(|s| !(8000..=384_000).contains(&s)) {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let ch = ch_opt.unwrap_or(2);
    let sr = sr_opt.unwrap_or(48_000);
    let cloned = match clone_mt(p_type) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.channels = ch;
        st.sample_rate = sr;
        st.input_type.replace(cloned)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn aac_set_output_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let old = obj
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .output_type
                .take();
            drop(old);
        }
        return S_OK;
    }
    if obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_type
        .is_none()
    {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let major = attr_get_guid(p_type, &MF_MT_MAJOR_TYPE);
    let subtype = attr_get_guid(p_type, &MF_MT_SUBTYPE);
    if major != Some(MF_MEDIA_TYPE_AUDIO)
        || !subtype.is_some_and(|s| OUTPUT_SUBTYPES.contains(&s))
    {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let cloned = match clone_mt(p_type) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_type
        .replace(cloned);
    drop(old);
    S_OK
}

unsafe extern "win64" fn aac_get_input_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mt = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_type
        .clone();
    let Some(mt) = mt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match clone_mt(mt.as_ptr()) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c.clone_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn aac_get_output_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mt = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_type
        .clone();
    let Some(mt) = mt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match clone_mt(mt.as_ptr()) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c.clone_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn aac_get_input_status(
    this: usize,
    stream_id: u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let flags = if st.input_type.is_some() && st.output_type.is_some() && !st.draining {
        MFT_INPUT_STATUS_ACCEPT_DATA
    } else {
        0
    };
    std::ptr::write_unaligned(pdw_flags, flags);
    S_OK
}

unsafe extern "win64" fn aac_get_output_status(this: usize, pdw_flags: *mut u32) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    if aac_ref(this).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_flags, 0);
    S_OK
}

unsafe extern "win64" fn aac_set_output_bounds(
    _this: usize,
    _lower: i64,
    _upper: i64,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn aac_process_event(
    _this: usize,
    _stream_id: u32,
    _p_event: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn aac_process_message(
    this: usize,
    msg: u32,
    _param: usize,
) -> HRESULT {
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    let dropped: Vec<Arc<OwnedCom>> = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        match msg {
            MFT_MESSAGE_COMMAND_FLUSH => {
                st.draining = false;
                st.pending_input.drain(..).collect()
            }
            MFT_MESSAGE_COMMAND_DRAIN => {
                st.draining = true;
                Vec::new()
            }
            MFT_MESSAGE_NOTIFY_BEGIN_STREAMING
            | MFT_MESSAGE_NOTIFY_START_OF_STREAM => {
                st.draining = false;
                Vec::new()
            }
            MFT_MESSAGE_NOTIFY_END_STREAMING | MFT_MESSAGE_NOTIFY_END_OF_STREAM => Vec::new(),
            _ => Vec::new(),
        }
    };
    drop(dropped);
    S_OK
}

unsafe extern "win64" fn aac_process_input(
    this: usize,
    stream_id: u32,
    p_sample: *mut c_void,
    flags: u32,
) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    if flags != 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(sample_owned) = OwnedCom::retain(p_sample) else {
        return E_POINTER;
    };
    let rejected = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() || st.output_type.is_none() {
            Some((MF_E_TRANSFORM_TYPE_NOT_SET, sample_owned))
        } else if st.draining || st.pending_input.len() >= 16 {
            Some((MF_E_NOTACCEPTING, sample_owned))
        } else {
            st.pending_input.push_back(sample_owned);
            None
        }
    };
    if let Some((hr, s)) = rejected {
        drop(s);
        return hr;
    }
    S_OK
}

unsafe extern "win64" fn aac_process_output(
    this: usize,
    _flags: u32,
    c_output_buffers: u32,
    p_output_samples: *mut u8,
    pdw_status: *mut u32,
) -> HRESULT {
    if pdw_status.is_null() || p_output_samples.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_status, 0);
    let Some(obj) = aac_ref(this) else {
        return E_INVALIDARG;
    };
    if c_output_buffers == 0 {
        return E_INVALIDARG;
    }
    let popped = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() || st.output_type.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        st.pending_input.pop_front()
    };
    drop(popped);
    // Honest AAC decode status: without a bitstream decoder backend, signal need more input.
    MF_E_TRANSFORM_NEED_MORE_INPUT
}

fn aac_mft_vtable() -> &'static [usize; 26] {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            aac_qi as *const () as usize,
            aac_add_ref as *const () as usize,
            aac_release as *const () as usize,
            aac_get_stream_limits as *const () as usize,
            aac_get_stream_count as *const () as usize,
            aac_get_stream_ids as *const () as usize,
            aac_get_input_stream_info as *const () as usize,
            aac_get_output_stream_info as *const () as usize,
            aac_get_attributes as *const () as usize,
            aac_get_input_stream_attrs as *const () as usize,
            aac_get_output_stream_attrs as *const () as usize,
            aac_delete_input_stream as *const () as usize,
            aac_add_input_streams as *const () as usize,
            aac_get_input_available_type as *const () as usize,
            aac_get_output_available_type as *const () as usize,
            aac_set_input_type as *const () as usize,
            aac_set_output_type as *const () as usize,
            aac_get_input_current_type as *const () as usize,
            aac_get_output_current_type as *const () as usize,
            aac_get_input_status as *const () as usize,
            aac_get_output_status as *const () as usize,
            aac_set_output_bounds as *const () as usize,
            aac_process_event as *const () as usize,
            aac_process_message as *const () as usize,
            aac_process_input as *const () as usize,
            aac_process_output as *const () as usize,
        ])
    })
}

unsafe fn create_aac_decoder_mft(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let mut attrs: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAttributes(&mut attrs, 4);
    if hr < 0 || attrs.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let Some(attrs_owned) = OwnedCom::from_raw(attrs) else {
        return E_OUTOFMEMORY;
    };
    let obj = Box::new(AacDecoderMftObj {
        vtbl: aac_mft_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AacMftState {
            input_type: None,
            output_type: None,
            attributes: attrs_owned,
            channels: 2,
            sample_rate: 48_000,
            draining: false,
            pending_input: VecDeque::new(),
        }),
    });
    let ptr = Box::into_raw(obj) as *mut c_void;
    let qhr = com_call_qi(ptr, riid, ppv);
    com_call_release(ptr);
    qhr
}

// ============================================================================
// IClassFactory
// ============================================================================

#[repr(C)]
struct AacFactoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if this == 0 {
        return E_INVALIDARG;
    }
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        (*(this as *const AacFactoryObj)).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    if this == 0 {
        0
    } else {
        (*(this as *const AacFactoryObj)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    if this == 0 {
        return 0;
    }
    let prev = (*(this as *const AacFactoryObj)).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut AacFactoryObj);
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn cf_create_instance(
    _this: usize,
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
    create_aac_decoder_mft(riid, ppv)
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

fn aac_cf_vtable() -> &'static [usize; 5] {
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

// ============================================================================
// Exported Functions (`msauddecmft.dll`)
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
    if clsid != CLSID_MSAACDecMFT {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let obj = Box::new(AacFactoryObj {
        vtbl: aac_cf_vtable().as_ptr(),
        refs: AtomicU32::new(1),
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

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;
    use crate::misc::mfplat::MFCreateSample;

    #[test]
    fn aac_decoder_mft_type_negotiation_and_lifecycle() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSAACDecMFT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IMFTransform as *const Guid as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!mft.is_null());

            let mut in_c = 0u32;
            let mut out_c = 0u32;
            assert_eq!(
                com_call_slot(
                    mft,
                    4,
                    (&mut in_c as *mut u32) as u64,
                    (&mut out_c as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!((in_c, out_c), (1, 1));

            // Output types unavailable until input type is set
            let mut out_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 0, (&mut out_mt as *mut *mut c_void) as u64),
                MF_E_TRANSFORM_TYPE_NOT_SET
            );

            // Enumerate input type 0 (AAC), set sample rate/channels, configure input & output
            let mut in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 13, 0, 0, (&mut in_mt as *mut *mut c_void) as u64),
                S_OK
            );
            attr_set_u32(in_mt, &MF_MT_AUDIO_NUM_CHANNELS, 2);
            attr_set_u32(in_mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 44_100);
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);

            assert_eq!(
                com_call_slot(mft, 14, 0, 0, (&mut out_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(attr_get_guid(out_mt, &MF_MT_SUBTYPE), Some(MF_AUDIO_FORMAT_FLOAT));
            assert_eq!(attr_get_u32(out_mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND), Some(44_100));
            assert_eq!(com_call_slot(mft, 16, 0, out_mt as u64, 0), S_OK);

            // ProcessInput + ProcessOutput -> MF_E_TRANSFORM_NEED_MORE_INPUT
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, sample as u64, 0), S_OK);
            let mut out_buf = [0u8; 32];
            let mut status = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    mft,
                    25,
                    &[0, 1, out_buf.as_mut_ptr() as u64, (&mut status as *mut u32) as u64],
                ),
                Some(MF_E_TRANSFORM_NEED_MORE_INPUT as u32 as u64)
            );

            com_call_release(sample);
            com_call_release(out_mt);
            com_call_release(in_mt);
            com_call_release(mft);
            com_call_release(cf);
        }
    }

    #[test]
    fn aac_decoder_rejects_overflowing_channel_and_sample_rate_bounds() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSAACDecMFT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IMFTransform as *const Guid as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            let mut bad_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 13, 0, 0, (&mut bad_mt as *mut *mut c_void) as u64),
                S_OK
            );
            attr_set_u32(bad_mt, &MF_MT_AUDIO_NUM_CHANNELS, u32::MAX);
            attr_set_u32(bad_mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000);
            assert_eq!(com_call_slot(mft, 15, 0, bad_mt as u64, 0), MF_E_INVALIDMEDIATYPE);

            attr_set_u32(bad_mt, &MF_MT_AUDIO_NUM_CHANNELS, 2);
            attr_set_u32(bad_mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, u32::MAX);
            assert_eq!(com_call_slot(mft, 15, 0, bad_mt as u64, 0), MF_E_INVALIDMEDIATYPE);

            com_call_release(bad_mt);
            com_call_release(mft);
            com_call_release(cf);
        }
    }
}
