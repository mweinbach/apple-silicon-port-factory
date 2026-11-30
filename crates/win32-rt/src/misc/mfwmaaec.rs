// Ported from Wine 11.23 dlls/mfwmaaec/ (LGPL-2.1-or-later)

//! `mfwmaaec.dll`: Microsoft Voice Capture / Acoustic Echo Cancellation DSP
//! (`CLSID_CWMAudioAEC`).
//!
//! Exports `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`, and
//! `DllUnregisterServer`. Instantiates a multi-interface COM object supporting
//! aggregation (`IUnknown`, `IMFTransform`, `IMediaObject`, `IPropertyStore`),
//! all `MFPKEY_WMAAECMA_*` configuration properties, mono PCM capture/filter
//! negotiation (8000 / 11025 / 16000 / 22050 Hz), and Voice Activity Detection
//! (VAD) LSB tagging.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::colorcnv::{
    mf_attr_get_guid, mf_attr_get_u32, mf_attr_set_guid, mf_attr_set_u32, read_dmo_buffer,
    read_mf_sample, write_dmo_buffer, write_mf_sample, DmoMediaType, DmoOutputDataBuffer,
    MftInputStreamInfo, PropVariantRaw, PropertyKey, CLASS_E_CLASSNOTAVAILABLE,
    DMO_E_INVALIDSTREAMINDEX, DMO_E_INVALIDTYPE, DMO_E_NOTACCEPTING, DMO_E_NO_MORE_ITEMS,
    DMO_E_TYPE_NOT_ACCEPTED, DMO_E_TYPE_NOT_SET, DMO_INPUT_DATA_BUFFERF_SYNCPOINT,
    DMO_INPUT_DATA_BUFFERF_TIME, DMO_INPUT_DATA_BUFFERF_TIMELENGTH, DMO_INPUT_STATUSF_ACCEPT_DATA,
    DMO_INPUT_STREAMF_WHOLE_SAMPLES, DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE,
    DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT, DMO_OUTPUT_DATA_BUFFERF_TIME,
    DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES,
    DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER, DMO_SET_TYPEF_CLEAR,
    DMO_SET_TYPEF_TEST_ONLY, FORMAT_WAVE_FORMAT_EX, IID_IMediaObject, IID_IPropertyStore,
    MFT_INPUT_STATUS_ACCEPT_DATA, MFT_INPUT_STREAM_WHOLE_SAMPLES, MFT_OUTPUT_STATUS_SAMPLE_READY,
    MFT_OUTPUT_STREAM_WHOLE_SAMPLES, MFT_SET_TYPE_TEST_ONLY,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_FLUSH,
};
use crate::misc::mfplat::format_helpers::{
    MF_AUDIO_FORMAT_PCM, MF_MEDIA_TYPE_AUDIO, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, WAVE_FORMAT_PCM,
};
use crate::misc::mfplat::{
    MFCreateMediaType, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING,
    MF_E_NO_MORE_TYPES, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::mp3dmod::WaveFormatEx;
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// CLSIDs, Property Keys, Error Codes & Constants (wmcodecdsp.idl / mferror.h)
// ============================================================================

pub const CLSID_CWMAudioAEC: Guid = guid("745057c7-f353-4f2d-a7ee-58434477730e");

const WMAAECMA_FMTID: Guid = guid("6f52c567-0360-4bd2-9617-ccbf1421c939");
const MF_MT_AUDIO_PREFER_WAVEFORMATEX: Guid = guid("a901aaba-e037-458a-bdf6-545be2074042");
const MFSAMPLE_EXTENSION_CLEAN_POINT: Guid = guid("9cdf01d8-a0f0-43ba-b077-eaa06cbd728a");

pub(crate) const MFPKEY_WMAAECMA_SYSTEM_MODE: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 2 };
pub(crate) const MFPKEY_WMAAECMA_DMO_SOURCE_MODE: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 3 };
pub(crate) const MFPKEY_WMAAECMA_DEVICE_INDEXES: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 4 };
pub(crate) const MFPKEY_WMAAECMA_FEATURE_MODE: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 5 };
pub(crate) const MFPKEY_WMAAECMA_FEATR_FRAME_SIZE: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 6 };
pub(crate) const MFPKEY_WMAAECMA_FEATR_NS: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 8 };
pub(crate) const MFPKEY_WMAAECMA_FEATR_AGC: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 9 };
pub(crate) const MFPKEY_WMAAECMA_FEATR_VAD: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 11 };
pub(crate) const MFPKEY_WMAAECMA_FEATR_CENTER_CLIP: PropertyKey = PropertyKey { fmtid: WMAAECMA_FMTID, pid: 12 };

const ALL_PROP_KEYS: &[PropertyKey] = &[
    MFPKEY_WMAAECMA_SYSTEM_MODE,
    MFPKEY_WMAAECMA_DMO_SOURCE_MODE,
    MFPKEY_WMAAECMA_DEVICE_INDEXES,
    MFPKEY_WMAAECMA_FEATURE_MODE,
    MFPKEY_WMAAECMA_FEATR_FRAME_SIZE,
    MFPKEY_WMAAECMA_FEATR_NS,
    MFPKEY_WMAAECMA_FEATR_AGC,
    MFPKEY_WMAAECMA_FEATR_VAD,
    MFPKEY_WMAAECMA_FEATR_CENTER_CLIP,
];

const MF_E_TRANSFORM_PROPERTY_PID_NOT_RECOGNIZED: HRESULT = 0xC00D_6D66u32 as HRESULT;
const MF_E_TRANSFORM_PROPERTY_VARIANT_TYPE_WRONG: HRESULT = 0xC00D_6D67u32 as HRESULT;
const MF_E_TRANSFORM_PROPERTY_VALUE_OUT_OF_RANGE: HRESULT = 0xC00D_6D6Bu32 as HRESULT;

const VT_I4: u16 = 3;
const VT_BOOL: u16 = 11;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

const AEC_VAD_NORMAL: u32 = 1;
const AEC_VAD_FOR_AGC: u32 = 2;
const AEC_VAD_FOR_SILENCE_SUPPRESSION: u32 = 3;

const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_END_STREAMING: u32 = 0x1000_0001;

const SUPPORTED_RATES: &[u32] = &[8000, 11025, 16000, 22050];
const DEFAULT_FRAME_LENGTHS: &[u32] = &[80, 128, 160, 256];
const SUPPORTED_FRAME_LENGTHS: &[u32] = &[80, 128, 160, 240, 256, 320];
const MAX_FRAME_SIZE_MS: u32 = 40;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// CWMAudioAEC Multi-Interface COM Object
// ============================================================================

#[derive(Clone, Copy)]
struct AecAudioFmt {
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    block_align: u16,
    avg_bytes_per_sec: u32,
}

impl Default for AecAudioFmt {
    fn default() -> Self {
        Self {
            channels: 1,
            sample_rate: 8000,
            bits_per_sample: 16,
            block_align: 2,
            avg_bytes_per_sec: 16000,
        }
    }
}

struct AecState {
    source_mode: bool,
    feature_mode: bool,
    feat_agc: bool,
    feat_center_clip: bool,
    device_indexes: u32,
    system_mode: u32,
    feat_ns: u32,
    feat_frame_size: u32,
    feat_vad: u32,

    input_fmt: Option<AecAudioFmt>,
    output_fmt: Option<AecAudioFmt>,
    output_cb_size: u32,
    output_cb_align: u32,
    streaming: bool,
    frame_length: u32,
    queued_pcm: VecDeque<u8>,
    last_ts: Option<i64>,
    last_dur: Option<i64>,
    last_flags: u32,
}

impl AecState {
    fn new() -> Self {
        Self {
            source_mode: true,
            feature_mode: false,
            feat_agc: false,
            feat_center_clip: true,
            device_indexes: 0xFFFF_FFFF,
            system_mode: 0,
            feat_ns: 1,
            feat_frame_size: 0,
            feat_vad: 0,
            input_fmt: None,
            output_fmt: None,
            output_cb_size: 0,
            output_cb_align: 2,
            streaming: false,
            frame_length: 80,
            queued_pcm: VecDeque::new(),
            last_ts: None,
            last_dur: None,
            last_flags: 0,
        }
    }

    fn start_streaming(&mut self) -> HRESULT {
        if self.streaming {
            return S_OK;
        }
        let Some(fmt) = self.output_fmt else {
            return DMO_E_TYPE_NOT_SET;
        };
        if self.feature_mode && self.feat_frame_size != 0 {
            if !SUPPORTED_FRAME_LENGTHS.contains(&self.feat_frame_size) {
                return E_FAIL;
            }
            self.frame_length = self.feat_frame_size;
        } else if let Some(idx) = SUPPORTED_RATES.iter().position(|&r| r == fmt.sample_rate) {
            self.frame_length = DEFAULT_FRAME_LENGTHS[idx];
        } else {
            return E_FAIL;
        }
        self.streaming = true;
        S_OK
    }

    fn stop_streaming(&mut self) {
        self.streaming = false;
        self.queued_pcm.clear();
    }
}

#[repr(C)]
struct AaecObj {
    vtbl_unk: *const usize,
    vtbl_mft: *const usize,
    vtbl_dmo: *const usize,
    vtbl_props: *const usize,
    /// Non-owning outer `IUnknown*` when aggregated, else `&self.vtbl_unk`.
    outer: usize,
    refs: AtomicU32,
    state: Mutex<AecState>,
}

fn unk_vtbl() -> *const usize {
    static V: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            unk_qi as *const () as usize,
            unk_add_ref as *const () as usize,
            unk_release as *const () as usize,
        ]
    })
}

fn mft_vtbl() -> *const usize {
    static V: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            mft_qi as *const () as usize,
            mft_add_ref as *const () as usize,
            mft_release as *const () as usize,
            mft_get_stream_limits as *const () as usize,
            mft_get_stream_count as *const () as usize,
            mft_get_stream_ids as *const () as usize,
            mft_get_input_stream_info as *const () as usize,
            mft_get_output_stream_info as *const () as usize,
            mft_get_attributes as *const () as usize,
            mft_get_input_stream_attributes as *const () as usize,
            mft_get_output_stream_attributes as *const () as usize,
            mft_delete_input_stream as *const () as usize,
            mft_add_input_streams as *const () as usize,
            mft_get_input_available_type as *const () as usize,
            mft_get_output_available_type as *const () as usize,
            mft_set_input_type as *const () as usize,
            mft_set_output_type as *const () as usize,
            mft_get_input_current_type as *const () as usize,
            mft_get_output_current_type as *const () as usize,
            mft_get_input_status as *const () as usize,
            mft_get_output_status as *const () as usize,
            mft_set_output_bounds as *const () as usize,
            mft_process_event as *const () as usize,
            mft_process_message as *const () as usize,
            mft_process_input as *const () as usize,
            mft_process_output as *const () as usize,
        ]
    })
}

fn dmo_vtbl() -> *const usize {
    static V: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            dmo_qi as *const () as usize,
            dmo_add_ref as *const () as usize,
            dmo_release as *const () as usize,
            dmo_get_stream_count as *const () as usize,
            dmo_get_input_stream_info as *const () as usize,
            dmo_get_output_stream_info as *const () as usize,
            dmo_get_input_type as *const () as usize,
            dmo_get_output_type as *const () as usize,
            dmo_set_input_type as *const () as usize,
            dmo_set_output_type as *const () as usize,
            dmo_get_input_current_type as *const () as usize,
            dmo_get_output_current_type as *const () as usize,
            dmo_get_input_size_info as *const () as usize,
            dmo_get_output_size_info as *const () as usize,
            dmo_get_input_max_latency as *const () as usize,
            dmo_set_input_max_latency as *const () as usize,
            dmo_flush as *const () as usize,
            dmo_discontinuity as *const () as usize,
            dmo_allocate_streaming_resources as *const () as usize,
            dmo_free_streaming_resources as *const () as usize,
            dmo_get_input_status as *const () as usize,
            dmo_process_input as *const () as usize,
            dmo_process_output as *const () as usize,
            dmo_lock as *const () as usize,
        ]
    })
}

fn props_vtbl() -> *const usize {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            props_qi as *const () as usize,
            props_add_ref as *const () as usize,
            props_release as *const () as usize,
            props_get_count as *const () as usize,
            props_get_at as *const () as usize,
            props_get_value as *const () as usize,
            props_set_value as *const () as usize,
            props_commit as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn obj_from_unk(this: usize) -> *mut AaecObj {
    this as *mut AaecObj
}
#[inline]
unsafe fn obj_from_mft(this: usize) -> *mut AaecObj {
    let off = offset_of!(AaecObj, vtbl_mft);
    if this <= off { ptr::null_mut() } else { (this - off) as *mut AaecObj }
}
#[inline]
unsafe fn obj_from_dmo(this: usize) -> *mut AaecObj {
    let off = offset_of!(AaecObj, vtbl_dmo);
    if this <= off { ptr::null_mut() } else { (this - off) as *mut AaecObj }
}
#[inline]
unsafe fn obj_from_props(this: usize) -> *mut AaecObj {
    let off = offset_of!(AaecObj, vtbl_props);
    if this <= off { ptr::null_mut() } else { (this - off) as *mut AaecObj }
}

// --- Inner IUnknown ---

unsafe extern "win64" fn unk_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let obj = obj_from_unk(this);
    if obj.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as usize;
    let target = if iid == IID_IUnknown {
        base
    } else if iid == IID_IMFTransform {
        base + offset_of!(AaecObj, vtbl_mft)
    } else if iid == IID_IMediaObject {
        base + offset_of!(AaecObj, vtbl_dmo)
    } else if iid == IID_IPropertyStore {
        base + offset_of!(AaecObj, vtbl_props)
    } else {
        return E_NOINTERFACE;
    };
    if iid == IID_IUnknown {
        (*obj).refs.fetch_add(1, Ordering::Relaxed);
    } else {
        com_call_add_ref((*obj).outer as *mut c_void);
    }
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe extern "win64" fn unk_add_ref(this: usize) -> u32 {
    let obj = obj_from_unk(this);
    if obj.is_null() {
        return 0;
    }
    (*obj).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn unk_release(this: usize) -> u32 {
    let obj = obj_from_unk(this);
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

// Delegating IUnknown methods for aggregated interfaces
unsafe fn outer_qi(obj: *mut AaecObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    com_call_qi((*obj).outer as *mut c_void, &iid, ppv)
}

unsafe fn outer_add_ref(obj: *mut AaecObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    com_call_add_ref((*obj).outer as *mut c_void)
}

unsafe fn outer_release(obj: *mut AaecObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    com_call_release((*obj).outer as *mut c_void)
}

unsafe extern "win64" fn mft_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(obj_from_mft(this), riid, ppv)
}
unsafe extern "win64" fn mft_add_ref(this: usize) -> u32 {
    outer_add_ref(obj_from_mft(this))
}
unsafe extern "win64" fn mft_release(this: usize) -> u32 {
    outer_release(obj_from_mft(this))
}

unsafe extern "win64" fn dmo_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(obj_from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: usize) -> u32 {
    outer_add_ref(obj_from_dmo(this))
}
unsafe extern "win64" fn dmo_release(this: usize) -> u32 {
    outer_release(obj_from_dmo(this))
}

unsafe extern "win64" fn props_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(obj_from_props(this), riid, ppv)
}
unsafe extern "win64" fn props_add_ref(this: usize) -> u32 {
    outer_add_ref(obj_from_props(this))
}
unsafe extern "win64" fn props_release(this: usize) -> u32 {
    outer_release(obj_from_props(this))
}

// ============================================================================
// Media Type Validation & Construction Helpers
// ============================================================================

unsafe fn validate_dmo_pcm(pmt: *const DmoMediaType) -> Result<AecAudioFmt, HRESULT> {
    if pmt.is_null() {
        return Err(E_POINTER);
    }
    let mt = ptr::read_unaligned(pmt);
    if mt.majortype != MF_MEDIA_TYPE_AUDIO
        || mt.formattype != FORMAT_WAVE_FORMAT_EX
        || mt.subtype != MF_AUDIO_FORMAT_PCM
        || mt.pb_format.is_null()
        || (mt.cb_format as usize) < std::mem::size_of::<WaveFormatEx>()
    {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let wfx = ptr::read_unaligned(mt.pb_format as *const WaveFormatEx);
    if wfx.w_bits_per_sample == 0 || wfx.n_avg_bytes_per_sec == 0 || wfx.n_block_align == 0 {
        return Err(DMO_E_INVALIDTYPE);
    }
    if wfx.n_channels != 1 || wfx.w_format_tag != WAVE_FORMAT_PCM || wfx.w_bits_per_sample > 32 {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let rate = wfx.n_samples_per_sec;
    if !SUPPORTED_RATES.contains(&rate) {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    Ok(AecAudioFmt {
        channels: wfx.n_channels,
        sample_rate: wfx.n_samples_per_sec,
        bits_per_sample: wfx.w_bits_per_sample,
        block_align: wfx.n_block_align,
        avg_bytes_per_sec: wfx.n_avg_bytes_per_sec,
    })
}

fn compute_output_cb_size(fmt: AecAudioFmt) -> u32 {
    let bytes = (MAX_FRAME_SIZE_MS as u64)
        .saturating_mul(fmt.sample_rate as u64)
        .saturating_mul(fmt.bits_per_sample as u64)
        / 8000;
    bytes.min(u32::MAX as u64) as u32
}

unsafe fn write_dmo_pcm(pmt: *mut DmoMediaType, fmt: AecAudioFmt) -> HRESULT {
    if pmt.is_null() {
        return E_POINTER;
    }
    let wfx_sz = std::mem::size_of::<WaveFormatEx>();
    let buf = CoTaskMemAlloc(wfx_sz) as *mut u8;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    let wfx = WaveFormatEx {
        w_format_tag: WAVE_FORMAT_PCM,
        n_channels: fmt.channels,
        n_samples_per_sec: fmt.sample_rate,
        n_avg_bytes_per_sec: fmt.avg_bytes_per_sec,
        n_block_align: fmt.block_align,
        w_bits_per_sample: fmt.bits_per_sample,
        cb_size: 0,
    };
    ptr::write_unaligned(buf as *mut WaveFormatEx, wfx);
    ptr::write_unaligned(
        pmt,
        DmoMediaType {
            majortype: MF_MEDIA_TYPE_AUDIO,
            subtype: MF_AUDIO_FORMAT_PCM,
            b_fixed_size_samples: TRUE,
            b_temporal_compression: 0,
            l_sample_size: fmt.block_align as u32,
            formattype: FORMAT_WAVE_FORMAT_EX,
            p_unk: ptr::null_mut(),
            cb_format: wfx_sz as u32,
            pb_format: buf,
        },
    );
    S_OK
}

unsafe fn create_mf_pcm(fmt: AecAudioFmt) -> Result<*mut c_void, HRESULT> {
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return Err(if hr != S_OK { hr } else { E_OUTOFMEMORY });
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_PCM);
    let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS, fmt.channels as u32);
    let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, fmt.sample_rate);
    let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, fmt.avg_bytes_per_sec);
    let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE, fmt.bits_per_sample as u32);
    let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_BLOCK_ALIGNMENT, fmt.block_align as u32);
    let _ = mf_attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_PREFER_WAVEFORMATEX, 1);
    Ok(mt)
}

unsafe fn parse_mf_pcm(mt: *mut c_void) -> Result<AecAudioFmt, HRESULT> {
    if mt.is_null() {
        return Err(E_POINTER);
    }
    let major = mf_attr_get_guid(mt, &MF_MT_MAJOR_TYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let sub = mf_attr_get_guid(mt, &MF_MT_SUBTYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
    if major != MF_MEDIA_TYPE_AUDIO || sub != MF_AUDIO_FORMAT_PCM {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let ch = mf_attr_get_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let sr = mf_attr_get_u32(mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let bits = mf_attr_get_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16);
    if ch != 1 || !SUPPORTED_RATES.contains(&sr) || bits == 0 || bits > 32 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let ba_u32 = mf_attr_get_u32(mt, &MF_MT_AUDIO_BLOCK_ALIGNMENT)
        .unwrap_or_else(|| ch.saturating_mul(bits / 8).max(1));
    if ba_u32 == 0 || ba_u32 > u16::MAX as u32 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let ba = ba_u32 as u16;
    let avg = mf_attr_get_u32(mt, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND)
        .unwrap_or_else(|| sr.saturating_mul(ba as u32));
    if avg == 0 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    Ok(AecAudioFmt {
        channels: ch as u16,
        sample_rate: sr,
        bits_per_sample: bits as u16,
        block_align: ba,
        avg_bytes_per_sec: avg,
    })
}

fn apply_vad_tagging(state: &AecState, pcm: &mut [u8]) {
    if !state.feature_mode || state.feat_vad == 0 || state.feat_vad > AEC_VAD_FOR_SILENCE_SUPPRESSION
    {
        return;
    }
    if pcm.len() < 4 {
        return;
    }
    let vad_result: u16 = match state.feat_vad {
        AEC_VAD_NORMAL => 3,
        AEC_VAD_FOR_SILENCE_SUPPRESSION | AEC_VAD_FOR_AGC => 1,
        _ => 0,
    };
    let s0 = u16::from_le_bytes([pcm[0], pcm[1]]);
    let s1 = u16::from_le_bytes([pcm[2], pcm[3]]);
    let o0 = (s0 & !1u16) | (vad_result & 1);
    let o1 = (s1 & !1u16) | ((vad_result >> 1) & 1);
    pcm[0..2].copy_from_slice(&o0.to_le_bytes());
    pcm[2..4].copy_from_slice(&o1.to_le_bytes());
}

// ============================================================================
// IMFTransform Implementation (slots 3..25)
// ============================================================================

unsafe extern "win64" fn mft_get_stream_limits(
    this: usize,
    in_min: *mut DWORD,
    in_max: *mut DWORD,
    out_min: *mut DWORD,
    out_max: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if in_min.is_null() || in_max.is_null() || out_min.is_null() || out_max.is_null() {
        return E_POINTER;
    }
    let in_cnt = if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode { 0 } else { 1 };
    ptr::write_unaligned(in_min, in_cnt);
    ptr::write_unaligned(in_max, in_cnt);
    ptr::write_unaligned(out_min, 1);
    ptr::write_unaligned(out_max, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_count(
    this: usize,
    c_in: *mut DWORD,
    c_out: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if c_in.is_null() || c_out.is_null() {
        return E_POINTER;
    }
    let in_cnt = if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode { 0 } else { 1 };
    ptr::write_unaligned(c_in, in_cnt);
    ptr::write_unaligned(c_out, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_ids(
    _this: usize,
    _in_sz: DWORD,
    _in_ids: *mut DWORD,
    _out_sz: DWORD,
    _out_ids: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_stream_info(
    this: usize,
    id: DWORD,
    info: *mut MftInputStreamInfo,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source_mode {
        return E_NOTIMPL;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES,
            cb_size: st.output_cb_size,
            cb_max_lookahead: 0,
            cb_alignment: st.output_cb_align,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_stream_info(
    this: usize,
    id: DWORD,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES,
            cb_size: st.output_cb_size,
            cb_alignment: st.output_cb_align,
        },
    );
    if st.output_fmt.is_none() {
        MF_E_TRANSFORM_TYPE_NOT_SET
    } else {
        S_OK
    }
}

unsafe extern "win64" fn mft_get_attributes(_this: usize, pp: *mut *mut c_void) -> HRESULT {
    if !pp.is_null() {
        write_null_out(pp);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn mft_get_input_stream_attributes(
    _this: usize,
    _id: DWORD,
    pp: *mut *mut c_void,
) -> HRESULT {
    if !pp.is_null() {
        write_null_out(pp);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn mft_get_output_stream_attributes(
    _this: usize,
    _id: DWORD,
    pp: *mut *mut c_void,
) -> HRESULT {
    if !pp.is_null() {
        write_null_out(pp);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn mft_delete_input_stream(_this: usize, _id: DWORD) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn mft_add_input_streams(
    _this: usize,
    _c: DWORD,
    _ids: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_available_type(
    this: usize,
    id: DWORD,
    idx: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode {
        return E_NOTIMPL;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if idx > 0 {
        return MF_E_NO_MORE_TYPES;
    }
    match create_mf_pcm(AecAudioFmt::default()) {
        Ok(mt) => {
            ptr::write_unaligned(pp_type, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_output_available_type(
    this: usize,
    id: DWORD,
    idx: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if idx > 0 {
        return MF_E_NO_MORE_TYPES;
    }
    match create_mf_pcm(AecAudioFmt::default()) {
        Ok(mt) => {
            ptr::write_unaligned(pp_type, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_set_input_type(
    this: usize,
    id: DWORD,
    p_type: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode {
        return E_NOTIMPL;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).input_fmt = None;
        }
        return S_OK;
    }
    let fmt = match parse_mf_pcm(p_type) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).input_fmt = Some(fmt);
    }
    S_OK
}

unsafe extern "win64" fn mft_set_output_type(
    this: usize,
    id: DWORD,
    p_type: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
            st.output_fmt = None;
            st.stop_streaming();
        }
        return S_OK;
    }
    let fmt = match parse_mf_pcm(p_type) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_fmt = Some(fmt);
    st.output_cb_size = compute_output_cb_size(fmt);
    st.output_cb_align = fmt.block_align as u32;
    S_OK
}

unsafe extern "win64" fn mft_get_input_current_type(
    this: usize,
    id: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source_mode {
        return E_NOTIMPL;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(fmt) = st.input_fmt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    drop(st);
    match create_mf_pcm(fmt) {
        Ok(mt) => {
            ptr::write_unaligned(pp_type, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_output_current_type(
    this: usize,
    id: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let out_fmt = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).output_fmt;
    let Some(fmt) = out_fmt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_mf_pcm(fmt) {
        Ok(mt) => {
            ptr::write_unaligned(pp_type, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_input_status(
    this: usize,
    id: DWORD,
    p_flags: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source_mode {
        return E_NOTIMPL;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        p_flags,
        if st.queued_pcm.is_empty() { MFT_INPUT_STATUS_ACCEPT_DATA } else { 0 },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_status(this: usize, p_flags: *mut DWORD) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if p_flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source_mode {
        return E_NOTIMPL;
    }
    ptr::write_unaligned(
        p_flags,
        if !st.queued_pcm.is_empty() { MFT_OUTPUT_STATUS_SAMPLE_READY } else { 0 },
    );
    S_OK
}

unsafe extern "win64" fn mft_set_output_bounds(_this: usize, _l: i64, _u: i64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn mft_process_event(_this: usize, _id: DWORD, _e: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_process_message(this: usize, msg: DWORD, _param: usize) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    match msg {
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING => st.start_streaming(),
        MFT_MESSAGE_NOTIFY_END_STREAMING => {
            st.stop_streaming();
            S_OK
        }
        MFT_MESSAGE_COMMAND_FLUSH => {
            st.queued_pcm.clear();
            S_OK
        }
        _ => S_OK,
    }
}

unsafe extern "win64" fn mft_process_input(
    this: usize,
    id: DWORD,
    sample: *mut c_void,
    _flags: DWORD,
) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source_mode {
            return E_NOTIMPL;
        }
        if id != 0 {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        if st.input_fmt.is_none() || st.output_fmt.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if !st.queued_pcm.is_empty() {
            return MF_E_NOTACCEPTING;
        }
    }
    if sample.is_null() {
        return E_POINTER;
    }
    let Some((data, ts, dur)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.queued_pcm.extend(data);
    st.last_ts = ts;
    st.last_dur = dur;
    st.last_flags = DMO_INPUT_DATA_BUFFERF_SYNCPOINT;
    S_OK
}

unsafe extern "win64" fn mft_process_output(
    this: usize,
    _flags: DWORD,
    count: DWORD,
    p_output: *mut MftOutputDataBuffer,
    p_status: *mut DWORD,
) -> HRESULT {
    if !p_status.is_null() {
        ptr::write_unaligned(p_status, 0);
    }
    let obj = obj_from_mft(this);
    if obj.is_null() || count != 1 {
        return E_INVALIDARG;
    }
    if p_output.is_null() {
        return E_POINTER;
    }

    let mut out_buf = ptr::read_unaligned(p_output);
    let (data, ts, dur) = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let hr = st.start_streaming();
        if hr != S_OK {
            return if hr == DMO_E_TYPE_NOT_SET {
                MF_E_TRANSFORM_TYPE_NOT_SET
            } else {
                hr
            };
        }
        if st.queued_pcm.is_empty() || out_buf.p_sample.is_null() {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        }
        let mut v: Vec<u8> = st.queued_pcm.drain(..).collect();
        apply_vad_tagging(&st, &mut v);
        (v, st.last_ts, st.last_dur)
    };

    out_buf.dw_status = 0;
    let hr = write_mf_sample(&mut out_buf.p_sample, &data, ts, dur);
    if hr != S_OK {
        return hr;
    }
    let _ = mf_attr_set_u32(out_buf.p_sample, &MFSAMPLE_EXTENSION_CLEAN_POINT, 1);
    ptr::write_unaligned(p_output, out_buf);
    S_OK
}

// ============================================================================
// IMediaObject Implementation (slots 3..23)
// ============================================================================

unsafe extern "win64" fn dmo_get_stream_count(
    this: usize,
    pc_in: *mut DWORD,
    pc_out: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    let in_cnt = if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode { 0 } else { 1 };
    ptr::write_unaligned(pc_in, in_cnt);
    ptr::write_unaligned(pc_out, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_stream_info(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode {
        return E_NOTIMPL;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(flags, DMO_INPUT_STREAMF_WHOLE_SAMPLES);
    S_OK
}

unsafe extern "win64" fn dmo_get_output_stream_info(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    if obj_from_dmo(this).is_null() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(flags, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_type(
    this: usize,
    idx: DWORD,
    type_idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode {
        return E_NOTIMPL;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if type_idx > 0 {
        return DMO_E_NO_MORE_ITEMS;
    }
    if pmt.is_null() {
        return S_OK;
    }
    write_dmo_pcm(pmt, AecAudioFmt::default())
}

unsafe extern "win64" fn dmo_get_output_type(
    this: usize,
    idx: DWORD,
    type_idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    if obj_from_dmo(this).is_null() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if type_idx > 0 {
        return DMO_E_NO_MORE_ITEMS;
    }
    if pmt.is_null() {
        return S_OK;
    }
    write_dmo_pcm(pmt, AecAudioFmt::default())
}

unsafe extern "win64" fn dmo_set_input_type(
    this: usize,
    idx: DWORD,
    pmt: *const DmoMediaType,
    flags: DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_mode {
        return E_NOTIMPL;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 || pmt.is_null() {
        (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).input_fmt = None;
        return S_OK;
    }
    let fmt = match validate_dmo_pcm(pmt) {
        Ok(f) => f,
        Err(hr) => return if (flags & DMO_SET_TYPEF_TEST_ONLY) != 0 { S_FALSE } else { hr },
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).input_fmt = Some(fmt);
    }
    S_OK
}

unsafe extern "win64" fn dmo_set_output_type(
    this: usize,
    idx: DWORD,
    pmt: *const DmoMediaType,
    flags: DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 || pmt.is_null() {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.output_fmt = None;
        st.stop_streaming();
        return S_OK;
    }
    let fmt = match validate_dmo_pcm(pmt) {
        Ok(f) => f,
        Err(hr) => return if (flags & DMO_SET_TYPEF_TEST_ONLY) != 0 { S_FALSE } else { hr },
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_fmt = Some(fmt);
    st.output_cb_size = compute_output_cb_size(fmt);
    st.output_cb_align = fmt.block_align as u32;
    S_OK
}

unsafe extern "win64" fn dmo_get_input_current_type(
    this: usize,
    idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source_mode {
        return E_NOTIMPL;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let Some(fmt) = st.input_fmt else {
        return DMO_E_TYPE_NOT_SET;
    };
    drop(st);
    write_dmo_pcm(pmt, fmt)
}

unsafe extern "win64" fn dmo_get_output_current_type(
    this: usize,
    idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let out_fmt = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).output_fmt;
    let Some(fmt) = out_fmt else {
        return DMO_E_TYPE_NOT_SET;
    };
    write_dmo_pcm(pmt, fmt)
}

unsafe extern "win64" fn dmo_get_input_size_info(
    _this: usize,
    _idx: DWORD,
    _size: *mut DWORD,
    _lookahead: *mut DWORD,
    _align: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn dmo_get_output_size_info(
    this: usize,
    idx: DWORD,
    p_size: *mut DWORD,
    p_align: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if p_size.is_null() || p_align.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.output_fmt.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    ptr::write_unaligned(p_size, st.output_cb_size);
    ptr::write_unaligned(p_align, st.output_cb_align);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_max_latency(
    _this: usize,
    _idx: DWORD,
    _lat: *mut i64,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn dmo_set_input_max_latency(_this: usize, _idx: DWORD, _lat: i64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn dmo_flush(this: usize) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).queued_pcm.clear();
    S_OK
}
unsafe extern "win64" fn dmo_discontinuity(_this: usize, _idx: DWORD) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn dmo_allocate_streaming_resources(this: usize) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).start_streaming()
}

unsafe extern "win64" fn dmo_free_streaming_resources(this: usize) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).stop_streaming();
    S_OK
}

unsafe extern "win64" fn dmo_get_input_status(
    this: usize,
    idx: DWORD,
    p_flags: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source_mode {
        return E_NOTIMPL;
    }
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if p_flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        p_flags,
        if st.queued_pcm.is_empty() { DMO_INPUT_STATUSF_ACCEPT_DATA } else { 0 },
    );
    S_OK
}

unsafe extern "win64" fn dmo_process_input(
    this: usize,
    idx: DWORD,
    p_buffer: *mut c_void,
    flags: DWORD,
    ts: i64,
    dur: i64,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source_mode {
            return E_NOTIMPL;
        }
        if idx != 0 {
            return DMO_E_INVALIDSTREAMINDEX;
        }
        if st.input_fmt.is_none() || st.output_fmt.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        if !st.queued_pcm.is_empty() {
            return DMO_E_NOTACCEPTING;
        }
    }
    if p_buffer.is_null() {
        return E_POINTER;
    }
    let Some(bytes) = read_dmo_buffer(p_buffer) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.queued_pcm.extend(bytes);
    st.last_flags = flags;
    st.last_ts = if (flags & DMO_INPUT_DATA_BUFFERF_TIME) != 0 { Some(ts) } else { None };
    st.last_dur = if (flags & DMO_INPUT_DATA_BUFFERF_TIMELENGTH) != 0 { Some(dur) } else { None };
    S_OK
}

unsafe extern "win64" fn dmo_process_output(
    this: usize,
    flags: DWORD,
    count: DWORD,
    p_output: *mut DmoOutputDataBuffer,
    p_status: *mut DWORD,
) -> HRESULT {
    if !p_status.is_null() {
        ptr::write_unaligned(p_status, 0);
    }
    let obj = obj_from_dmo(this);
    if obj.is_null() || count != 1 {
        return E_INVALIDARG;
    }
    if p_output.is_null() {
        return E_POINTER;
    }

    let mut out_buf = ptr::read_unaligned(p_output);
    out_buf.dw_status = 0;

    let (data, ts, dur, more) = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let hr = st.start_streaming();
        if hr != S_OK {
            return hr;
        }
        if st.queued_pcm.is_empty() {
            ptr::write_unaligned(p_output, out_buf);
            return S_FALSE;
        }
        if out_buf.p_buffer.is_null() {
            if (flags & DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER) != 0 {
                st.queued_pcm.clear();
                ptr::write_unaligned(p_output, out_buf);
                return S_OK;
            }
            ptr::write_unaligned(p_output, out_buf);
            return S_FALSE;
        }
        let mut v: Vec<u8> = st.queued_pcm.drain(..).collect();
        apply_vad_tagging(&st, &mut v);
        (v, st.last_ts, st.last_dur, !st.queued_pcm.is_empty())
    };

    let hr = write_dmo_buffer(out_buf.p_buffer, &data);
    if hr != S_OK {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        for &b in data.iter().rev() {
            st.queued_pcm.push_front(b);
        }
        return hr;
    }
    out_buf.dw_status |= DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT;
    if let Some(t) = ts {
        out_buf.rt_timestamp = t;
        out_buf.dw_status |= DMO_OUTPUT_DATA_BUFFERF_TIME;
    }
    if let Some(d) = dur {
        out_buf.rt_timelength = d;
        out_buf.dw_status |= DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH;
    }
    if more {
        out_buf.dw_status |= DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE;
    }
    ptr::write_unaligned(p_output, out_buf);
    S_OK
}

unsafe extern "win64" fn dmo_lock(_this: usize, _lock: i32) -> HRESULT {
    E_NOTIMPL
}

// ============================================================================
// IPropertyStore Implementation (slots 3..7)
// ============================================================================

unsafe extern "win64" fn props_get_count(this: usize, p_count: *mut DWORD) -> HRESULT {
    if obj_from_props(this).is_null() {
        return E_INVALIDARG;
    }
    if p_count.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(p_count, ALL_PROP_KEYS.len() as u32);
    S_OK
}

unsafe extern "win64" fn props_get_at(
    this: usize,
    idx: DWORD,
    p_key: *mut PropertyKey,
) -> HRESULT {
    if obj_from_props(this).is_null() {
        return E_INVALIDARG;
    }
    if p_key.is_null() {
        return E_POINTER;
    }
    let Some(&key) = ALL_PROP_KEYS.get(idx as usize) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(p_key, key);
    S_OK
}

unsafe extern "win64" fn props_get_value(
    this: usize,
    p_key: *const PropertyKey,
    p_val: *mut PropVariantRaw,
) -> HRESULT {
    let obj = obj_from_props(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if p_key.is_null() || p_val.is_null() {
        return E_POINTER;
    }
    let key = ptr::read_unaligned(p_key);
    let mut out = PropVariantRaw::default();
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let matched = match key {
        k if k == MFPKEY_WMAAECMA_DMO_SOURCE_MODE => {
            out.vt = VT_BOOL;
            out.val1 = (if st.source_mode { VARIANT_TRUE } else { VARIANT_FALSE }) as u16 as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_DEVICE_INDEXES => {
            out.vt = VT_I4;
            out.val1 = st.device_indexes as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_SYSTEM_MODE => {
            out.vt = VT_I4;
            out.val1 = st.system_mode as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_FEATURE_MODE => {
            out.vt = VT_BOOL;
            out.val1 = (if st.feature_mode { VARIANT_TRUE } else { VARIANT_FALSE }) as u16 as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_FEATR_FRAME_SIZE => {
            out.vt = VT_I4;
            out.val1 = st.feat_frame_size as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_FEATR_NS => {
            out.vt = VT_I4;
            out.val1 = st.feat_ns as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_FEATR_AGC => {
            out.vt = VT_BOOL;
            out.val1 = (if st.feat_agc { VARIANT_TRUE } else { VARIANT_FALSE }) as u16 as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_FEATR_VAD => {
            out.vt = VT_I4;
            out.val1 = st.feat_vad as u64;
            true
        }
        k if k == MFPKEY_WMAAECMA_FEATR_CENTER_CLIP => {
            out.vt = VT_BOOL;
            out.val1 = (if st.feat_center_clip { VARIANT_TRUE } else { VARIANT_FALSE }) as u16 as u64;
            true
        }
        _ => false,
    };
    ptr::write_unaligned(p_val, out);
    if matched {
        S_OK
    } else {
        MF_E_TRANSFORM_PROPERTY_PID_NOT_RECOGNIZED
    }
}

unsafe extern "win64" fn props_set_value(
    this: usize,
    p_key: *const PropertyKey,
    p_val: *const PropVariantRaw,
) -> HRESULT {
    let obj = obj_from_props(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if p_key.is_null() || p_val.is_null() {
        return E_POINTER;
    }
    let key = ptr::read_unaligned(p_key);
    let val = ptr::read_unaligned(p_val);

    let parse_bool = |v: &PropVariantRaw| -> Result<bool, HRESULT> {
        if v.vt != VT_BOOL {
            return Err(MF_E_TRANSFORM_PROPERTY_VARIANT_TYPE_WRONG);
        }
        let b = (v.val1 & 0xFFFF) as i16;
        if b == VARIANT_TRUE {
            Ok(true)
        } else if b == VARIANT_FALSE {
            Ok(false)
        } else {
            Err(MF_E_TRANSFORM_PROPERTY_VALUE_OUT_OF_RANGE)
        }
    };
    let parse_i4 = |v: &PropVariantRaw| -> Result<u32, HRESULT> {
        if v.vt != VT_I4 {
            return Err(MF_E_TRANSFORM_PROPERTY_VARIANT_TYPE_WRONG);
        }
        Ok((v.val1 & 0xFFFF_FFFF) as u32)
    };

    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let res: Result<(), HRESULT> = match key {
        k if k == MFPKEY_WMAAECMA_DMO_SOURCE_MODE => parse_bool(&val).map(|b| st.source_mode = b),
        k if k == MFPKEY_WMAAECMA_DEVICE_INDEXES => parse_i4(&val).map(|n| st.device_indexes = n),
        k if k == MFPKEY_WMAAECMA_SYSTEM_MODE => parse_i4(&val).map(|n| st.system_mode = n),
        k if k == MFPKEY_WMAAECMA_FEATURE_MODE => parse_bool(&val).map(|b| st.feature_mode = b),
        k if k == MFPKEY_WMAAECMA_FEATR_FRAME_SIZE => parse_i4(&val).map(|n| st.feat_frame_size = n),
        k if k == MFPKEY_WMAAECMA_FEATR_NS => parse_i4(&val).map(|n| st.feat_ns = n),
        k if k == MFPKEY_WMAAECMA_FEATR_AGC => parse_bool(&val).map(|b| st.feat_agc = b),
        k if k == MFPKEY_WMAAECMA_FEATR_VAD => parse_i4(&val).map(|n| st.feat_vad = n),
        k if k == MFPKEY_WMAAECMA_FEATR_CENTER_CLIP => parse_bool(&val).map(|b| st.feat_center_clip = b),
        _ => return MF_E_TRANSFORM_PROPERTY_PID_NOT_RECOGNIZED,
    };
    match res {
        Ok(()) => {
            st.stop_streaming();
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn props_commit(_this: usize) -> HRESULT {
    E_NOTIMPL
}

// ============================================================================
// IClassFactory & DLL Exports
// ============================================================================

struct ClassFactoryInner;
type PCF = *mut ComObj<ClassFactoryInner>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: PCF) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_create_instance(
    this: PCF,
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
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if !outer.is_null() && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }

    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(AaecObj {
        vtbl_unk: unk_vtbl(),
        vtbl_mft: mft_vtbl(),
        vtbl_dmo: dmo_vtbl(),
        vtbl_props: props_vtbl(),
        outer: 0,
        refs: AtomicU32::new(1),
        state: Mutex::new(AecState::new()),
    }));
    (*obj).outer = if !outer.is_null() {
        outer as usize
    } else {
        obj as usize
    };
    let hr = unk_qi(obj as usize, &iid, ppv);
    unk_release(obj as usize);
    hr
}

unsafe extern "win64" fn cf_lock_server(this: PCF, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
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
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if clsid != CLSID_CWMAudioAEC {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtable(), ClassFactoryInner);
    ptr::write_unaligned(ppv, cf as *mut c_void);
    S_OK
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
    use crate::com::com_call_slot;

    #[test]
    fn property_store_and_mft_negotiation() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CWMAudioAEC, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IMFTransform as *const Guid) as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            // Default source mode: 0 inputs, 1 output
            let mut cin = 99u32;
            let mut cout = 99u32;
            assert_eq!(
                com_call_slot(
                    mft,
                    4,
                    (&mut cin as *mut u32) as u64,
                    (&mut cout as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!((cin, cout), (0, 1));

            // QI for IPropertyStore and verify default MFPKEY_WMAAECMA_DMO_SOURCE_MODE == VARIANT_TRUE
            let mut ps: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IPropertyStore, &mut ps), S_OK);
            let mut pv = PropVariantRaw::default();
            assert_eq!(
                com_call_slot(
                    ps,
                    5,
                    (&MFPKEY_WMAAECMA_DMO_SOURCE_MODE as *const PropertyKey) as u64,
                    (&mut pv as *mut PropVariantRaw) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(pv.vt, VT_BOOL);
            assert_eq!((pv.val1 & 0xFFFF) as i16, VARIANT_TRUE);

            // Wrong variant type rejected with MF_E_TRANSFORM_PROPERTY_VARIANT_TYPE_WRONG
            let bad_pv = PropVariantRaw { vt: VT_I4, val1: 1, ..Default::default() };
            assert_eq!(
                com_call_slot(
                    ps,
                    6,
                    (&MFPKEY_WMAAECMA_DMO_SOURCE_MODE as *const PropertyKey) as u64,
                    (&bad_pv as *const PropVariantRaw) as u64,
                    0,
                ),
                MF_E_TRANSFORM_PROPERTY_VARIANT_TYPE_WRONG
            );

            // Switch to filter mode and enable VAD tagging
            let false_pv = PropVariantRaw { vt: VT_BOOL, val1: 0, ..Default::default() };
            assert_eq!(
                com_call_slot(
                    ps,
                    6,
                    (&MFPKEY_WMAAECMA_DMO_SOURCE_MODE as *const PropertyKey) as u64,
                    (&false_pv as *const PropVariantRaw) as u64,
                    0,
                ),
                S_OK
            );
            let true_pv = PropVariantRaw {
                vt: VT_BOOL,
                val1: (VARIANT_TRUE as u16) as u64,
                ..Default::default()
            };
            assert_eq!(
                com_call_slot(
                    ps,
                    6,
                    (&MFPKEY_WMAAECMA_FEATURE_MODE as *const PropertyKey) as u64,
                    (&true_pv as *const PropVariantRaw) as u64,
                    0,
                ),
                S_OK
            );
            let vad_pv = PropVariantRaw { vt: VT_I4, val1: AEC_VAD_NORMAL as u64, ..Default::default() };
            assert_eq!(
                com_call_slot(
                    ps,
                    6,
                    (&MFPKEY_WMAAECMA_FEATR_VAD as *const PropertyKey) as u64,
                    (&vad_pv as *const PropVariantRaw) as u64,
                    0,
                ),
                S_OK
            );

            // Now stream count is 1 in, 1 out
            assert_eq!(
                com_call_slot(
                    mft,
                    4,
                    (&mut cin as *mut u32) as u64,
                    (&mut cout as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!((cin, cout), (1, 1));

            // Configure default 8kHz mono PCM on input & output
            let mut mt: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 0, (&mut mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(com_call_slot(mft, 15, 0, mt as u64, 0), S_OK);
            assert_eq!(com_call_slot(mft, 16, 0, mt as u64, 0), S_OK);
            com_call_release(mt);

            // Push PCM sample and pull output with VAD LSB bits (3 = 0b11) set
            let in_pcm = [0x00u8, 0x10, 0x00, 0x20];
            let mut in_samp: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_samp, &in_pcm, Some(1000), Some(500)), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_samp as u64, 0), S_OK);
            com_call_release(in_samp);

            let mut out_samp: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut out_samp, &[0u8; 4], None, None), S_OK);
            let mut odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: out_samp,
                dw_status: 0,
                _pad1: 0,
                p_events: ptr::null_mut(),
            };
            let mut status = 0u32;
            let hr = crate::com::com_call_slot_raw(
                mft,
                25,
                &[
                    0,
                    1,
                    (&mut odb as *mut MftOutputDataBuffer) as u64,
                    (&mut status as *mut u32) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            let (out_pcm, _, _) = read_mf_sample(odb.p_sample).unwrap();
            assert_eq!(out_pcm[0] & 1, 1);
            assert_eq!(out_pcm[2] & 1, 1);

            com_call_release(odb.p_sample);
            com_call_release(ps);
            com_call_release(mft);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn rejects_overflowing_bits_and_preserves_dmo_pcm_on_null_buffer() {
        unsafe {
            // compute_output_cb_size never overflows even for extreme values
            let extreme = AecAudioFmt {
                channels: 1,
                sample_rate: u32::MAX,
                bits_per_sample: u16::MAX,
                block_align: 2,
                avg_bytes_per_sec: 44100,
            };
            assert!(compute_output_cb_size(extreme) > 0);

            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CWMAudioAEC, &IID_IClassFactory, &mut cf), S_OK);
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, (&IID_IMFTransform as *const Guid) as u64, (&mut mft as *mut _) as u64),
                S_OK
            );
            let mut dmo: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IMediaObject, &mut dmo), S_OK);
            let mut ps: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IPropertyStore, &mut ps), S_OK);

            // Switch to filter mode (1 in, 1 out)
            let false_pv = PropVariantRaw { vt: VT_BOOL, val1: 0, ..Default::default() };
            assert_eq!(
                com_call_slot(
                    ps,
                    6,
                    (&MFPKEY_WMAAECMA_DMO_SOURCE_MODE as *const PropertyKey) as u64,
                    (&false_pv as *const PropVariantRaw) as u64,
                    0,
                ),
                S_OK
            );

            // MF SetOutputType must reject bits_per_sample = 65536 (no u16 truncation to 0)
            // and bits_per_sample = 5000 (no u32 multiply overflow)
            for bad_bits in [0u32, 64, 5000, 65536] {
                let mut bad_mt: *mut c_void = ptr::null_mut();
                assert_eq!(MFCreateMediaType(&mut bad_mt), S_OK);
                let _ = mf_attr_set_guid(bad_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
                let _ = mf_attr_set_guid(bad_mt, &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_PCM);
                let _ = mf_attr_set_u32(bad_mt, &MF_MT_AUDIO_NUM_CHANNELS, 1);
                let _ = mf_attr_set_u32(bad_mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 22050);
                let _ = mf_attr_set_u32(bad_mt, &MF_MT_AUDIO_BITS_PER_SAMPLE, bad_bits);
                assert_eq!(com_call_slot(mft, 16, 0, bad_mt as u64, 0), MF_E_INVALIDMEDIATYPE);
                com_call_release(bad_mt);
            }

            // DMO SetOutputType must reject w_bits_per_sample = 5000 without overflowing
            let mut bad_wfx = WaveFormatEx {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 1,
                n_samples_per_sec: 22050,
                n_avg_bytes_per_sec: 44100,
                n_block_align: 2,
                w_bits_per_sample: 5000,
                cb_size: 0,
            };
            let bad_dmo_mt = DmoMediaType {
                majortype: MF_MEDIA_TYPE_AUDIO,
                subtype: MF_AUDIO_FORMAT_PCM,
                b_fixed_size_samples: TRUE,
                b_temporal_compression: 0,
                l_sample_size: 2,
                formattype: FORMAT_WAVE_FORMAT_EX,
                p_unk: ptr::null_mut(),
                cb_format: std::mem::size_of::<WaveFormatEx>() as u32,
                pb_format: (&mut bad_wfx as *mut WaveFormatEx) as *mut u8,
            };
            assert_eq!(
                com_call_slot(dmo, 9, 0, (&bad_dmo_mt as *const DmoMediaType) as u64, 0),
                DMO_E_TYPE_NOT_ACCEPTED
            );

            // Configure valid 8 kHz mono 16-bit PCM on input & output and queue PCM via MFT
            let mut ok_mt: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_slot(mft, 14, 0, 0, (&mut ok_mt as *mut *mut c_void) as u64), S_OK);
            assert_eq!(com_call_slot(mft, 15, 0, ok_mt as u64, 0), S_OK);
            assert_eq!(com_call_slot(mft, 16, 0, ok_mt as u64, 0), S_OK);
            com_call_release(ok_mt);

            let in_pcm = [0x12u8, 0x34, 0x56, 0x78];
            let mut in_samp: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_samp, &in_pcm, Some(2000), Some(500)), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_samp as u64, 0), S_OK);
            com_call_release(in_samp);

            // DMO ProcessOutput with null p_buffer and flags=0 must return S_FALSE and NOT discard PCM
            let mut dmo_odb = DmoOutputDataBuffer {
                p_buffer: ptr::null_mut(),
                dw_status: 0xDEAD,
                rt_timestamp: 0,
                rt_timelength: 0,
            };
            let mut status = 0u32;
            let hr = crate::com::com_call_slot_raw(
                dmo,
                22,
                &[
                    0,
                    1,
                    (&mut dmo_odb as *mut DmoOutputDataBuffer) as u64,
                    (&mut status as *mut u32) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_FALSE);
            assert_eq!(dmo_odb.dw_status, 0);

            // Queued PCM must still be intact and readable via MFT ProcessOutput
            let mut out_samp: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut out_samp, &[0u8; 4], None, None), S_OK);
            let mut mft_odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: out_samp,
                dw_status: 0,
                _pad1: 0,
                p_events: ptr::null_mut(),
            };
            let hr = crate::com::com_call_slot_raw(
                mft,
                25,
                &[
                    0,
                    1,
                    (&mut mft_odb as *mut MftOutputDataBuffer) as u64,
                    (&mut status as *mut u32) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            let (out_pcm, _, _) = read_mf_sample(mft_odb.p_sample).unwrap();
            assert_eq!(out_pcm, in_pcm);
            com_call_release(mft_odb.p_sample);

            // Queue again and verify DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER explicitly discards
            let mut in_samp2: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_samp2, &in_pcm, Some(3000), Some(500)), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_samp2 as u64, 0), S_OK);
            com_call_release(in_samp2);

            let hr = crate::com::com_call_slot_raw(
                dmo,
                22,
                &[
                    DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER as u64,
                    1,
                    (&mut dmo_odb as *mut DmoOutputDataBuffer) as u64,
                    (&mut status as *mut u32) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            let hr = crate::com::com_call_slot_raw(
                dmo,
                22,
                &[
                    0,
                    1,
                    (&mut dmo_odb as *mut DmoOutputDataBuffer) as u64,
                    (&mut status as *mut u32) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_FALSE);

            com_call_release(ps);
            com_call_release(dmo);
            com_call_release(mft);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
