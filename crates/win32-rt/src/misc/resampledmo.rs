// Ported from Wine 11.23 dlls/resampledmo/ (LGPL-2.1-or-later)

//! `resampledmo.dll`: Audio Resampler DMO & Media Foundation Transform (`CResamplerMediaObject`).
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`.
//! Instantiates `CLSID_CResamplerMediaObject` (`{f447b69e-1884-4a7e-8055-346f74d6edb3}`) exposing:
//! - `IUnknown` (supporting COM aggregation)
//! - `IMFTransform` (26 vtable slots)
//! - `IMediaObject` (24 vtable slots)
//! - `IPropertyBag` (5 vtable slots)
//! - `IPropertyStore` (8 vtable slots)
//! - `IWMResamplerProps` (5 vtable slots: `SetHalfFilterLength`, `SetUserChannelMtx`)
//!
//! Performs pure-Rust PCM/IEEE-Float sample-format conversion (PCM 8/16/24/32, IEEE float 32/64,
//! `WAVE_FORMAT_EXTENSIBLE`), channel upmix/downmix or custom matrix remixing, and linear or
//! Catmull-Rom cubic sample-rate conversion with continuous fractional phase across buffers.

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, guid, read_guid,
    register_vtable, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mfplat::{
    MFCreateMediaType, MFCreateWaveFormatExFromMFMediaType, MFInitMediaTypeFromWaveFormatEx,
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NO_MORE_TYPES, MF_E_NOTACCEPTING,
};
use crate::misc::msdmo::{
    DMOCATEGORY_AUDIO_EFFECT, DMORegister, DMOUnregister, DmoMediaType, DmoOutputDataBuffer,
    DmoPartialMediaType, MoFreeMediaType, DMO_E_INVALIDSTREAMINDEX,
    DMO_E_INVALIDTYPE, DMO_E_NOTACCEPTING, DMO_E_NO_MORE_ITEMS, DMO_E_TYPE_NOT_SET,
    DMO_INPUT_STATUSF_ACCEPT_DATA, DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE,
    DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT, DMO_OUTPUT_DATA_BUFFERF_TIME,
    DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES, DMO_SET_TYPEF_CLEAR,
    DMO_SET_TYPEF_TEST_ONLY, FORMAT_WAVEFORMATEX, IID_IMediaObject, MEDIASUBTYPE_IEEE_FLOAT,
    MEDIASUBTYPE_PCM, MEDIATYPE_AUDIO,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::strings::to_wide_z;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Constants, CLSIDs, IIDs & ABI Structures (mftransform.idl / wmcodecdsp.idl)
// ============================================================================

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const MF_E_TRANSFORM_TYPE_NOT_SET: HRESULT = 0xC00D_6D60u32 as i32;
const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D_6D72u32 as i32;

const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;
const MFT_INPUT_STATUS_ACCEPT_DATA: u32 = 0x0000_0001;
const MFT_OUTPUT_STATUS_SAMPLE_READY: u32 = 0x0000_0001;
const MFT_OUTPUT_DATA_BUFFER_INCOMPLETE: u32 = 0x0100_0000;
const MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE: u32 = 0x0000_0300;
const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
const MFT_MESSAGE_COMMAND_DRAIN: u32 = 0x0000_0001;
const MFT_MESSAGE_DROP_SAMPLES: u32 = 0x0000_0003;

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

pub const CLSID_CRESAMPLER_MEDIA_OBJECT: Guid = guid("f447b69e-1884-4a7e-8055-346f74d6edb3");
pub const IID_IMFTransform: Guid = guid("bf94c121-5b05-4e6f-8000-ba598961414d");
pub const IID_IPropertyBag: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
pub const IID_IPropertyStore: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
pub const IID_IWMResamplerProps: Guid = guid("e7e9984f-f09f-4da4-903f-6e2e0efe56b5");

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MftInputStreamInfo {
    pub hns_max_latency: i64,
    pub dw_flags: u32,
    pub cb_size: u32,
    pub cb_max_lookahead: u32,
    pub cb_alignment: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MftOutputStreamInfo {
    pub dw_flags: u32,
    pub cb_size: u32,
    pub cb_alignment: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MftOutputDataBuffer {
    pub dw_stream_id: u32,
    pub p_sample: *mut c_void,
    pub dw_status: u32,
    pub p_events: *mut c_void,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
struct WaveFormatExRaw {
    format_tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    cb_size: u16,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct WaveFormatExtensibleRaw {
    format: WaveFormatExRaw,
    valid_bits_per_sample: u16,
    channel_mask: u32,
    sub_format: Guid,
}

const _: () = assert!(std::mem::size_of::<MftInputStreamInfo>() == 24);
const _: () = assert!(std::mem::size_of::<MftOutputStreamInfo>() == 12);
const _: () = assert!(std::mem::size_of::<MftOutputDataBuffer>() == 32);
const _: () = assert!(std::mem::size_of::<WaveFormatExRaw>() == 18);
const _: () = assert!(std::mem::size_of::<WaveFormatExtensibleRaw>() == 40);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Pure-Rust Audio Format Decoding, Encoding, Channel Mixing & Resampling
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PcmEncoding {
    U8,
    I16,
    I24,
    I32,
    F32,
    F64,
}

impl PcmEncoding {
    fn bytes_per_sample(self) -> usize {
        match self {
            PcmEncoding::U8 => 1,
            PcmEncoding::I16 => 2,
            PcmEncoding::I24 => 3,
            PcmEncoding::I32 | PcmEncoding::F32 => 4,
            PcmEncoding::F64 => 8,
        }
    }

    fn subtype_guid(self) -> Guid {
        match self {
            PcmEncoding::F32 | PcmEncoding::F64 => MEDIASUBTYPE_IEEE_FLOAT,
            _ => MEDIASUBTYPE_PCM,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AudioFormat {
    encoding: PcmEncoding,
    channels: usize,
    sample_rate: u32,
    block_align: usize,
    raw_bytes: [u8; 40],
    raw_len: usize,
}

impl AudioFormat {
    unsafe fn parse_from_wfx(ptr: *const u8, len: usize) -> Option<Self> {
        if ptr.is_null() || len < 16 {
            return None;
        }
        let mut raw_bytes = [0u8; 40];
        let copy_len = len.min(40);
        std::ptr::copy_nonoverlapping(ptr, raw_bytes.as_mut_ptr(), copy_len);
        let format_tag = u16::from_le_bytes([raw_bytes[0], raw_bytes[1]]);
        let channels = u16::from_le_bytes([raw_bytes[2], raw_bytes[3]]) as usize;
        let sample_rate = u32::from_le_bytes([raw_bytes[4], raw_bytes[5], raw_bytes[6], raw_bytes[7]]);
        let block_align = u16::from_le_bytes([raw_bytes[12], raw_bytes[13]]) as usize;
        let bits = u16::from_le_bytes([raw_bytes[14], raw_bytes[15]]);
        if channels == 0 || channels > 16 || sample_rate == 0 || bits == 0 {
            return None;
        }
        let eff_tag = if format_tag == WAVE_FORMAT_EXTENSIBLE && len >= 40 {
            let sub = std::ptr::read_unaligned(raw_bytes.as_ptr().add(24) as *const Guid);
            if sub == MEDIASUBTYPE_PCM {
                WAVE_FORMAT_PCM
            } else if sub == MEDIASUBTYPE_IEEE_FLOAT {
                WAVE_FORMAT_IEEE_FLOAT
            } else {
                return None;
            }
        } else {
            format_tag
        };
        let encoding = match (eff_tag, bits) {
            (WAVE_FORMAT_PCM, 8) => PcmEncoding::U8,
            (WAVE_FORMAT_PCM, 16) => PcmEncoding::I16,
            (WAVE_FORMAT_PCM, 24) => PcmEncoding::I24,
            (WAVE_FORMAT_PCM, 32) => PcmEncoding::I32,
            (WAVE_FORMAT_IEEE_FLOAT, 32) => PcmEncoding::F32,
            (WAVE_FORMAT_IEEE_FLOAT, 64) => PcmEncoding::F64,
            _ => return None,
        };
        let expected_align = channels * encoding.bytes_per_sample();
        let align = if block_align == 0 { expected_align } else { block_align };
        if align < expected_align {
            return None;
        }
        Some(Self {
            encoding,
            channels,
            sample_rate,
            block_align: align,
            raw_bytes,
            raw_len: copy_len.max(18),
        })
    }

    fn decode_frames(&self, bytes: &[u8]) -> Vec<f32> {
        let frames = bytes.len() / self.block_align;
        let mut out = Vec::with_capacity(frames * self.channels);
        let bps = self.encoding.bytes_per_sample();
        for f in 0..frames {
            let frame_off = f * self.block_align;
            for c in 0..self.channels {
                let off = frame_off + c * bps;
                let s = match self.encoding {
                    PcmEncoding::U8 => (bytes[off] as f32 - 128.0) / 128.0,
                    PcmEncoding::I16 => {
                        i16::from_le_bytes([bytes[off], bytes[off + 1]]) as f32 / 32768.0
                    }
                    PcmEncoding::I24 => {
                        let b0 = bytes[off] as i32;
                        let b1 = (bytes[off + 1] as i32) << 8;
                        let b2 = ((bytes[off + 2] as i8) as i32) << 16;
                        (b0 | b1 | b2) as f32 / 8_388_608.0
                    }
                    PcmEncoding::I32 => {
                        i32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                            as f32
                            / 2_147_483_648.0
                    }
                    PcmEncoding::F32 => {
                        let v = f32::from_le_bytes([
                            bytes[off],
                            bytes[off + 1],
                            bytes[off + 2],
                            bytes[off + 3],
                        ]);
                        if v.is_finite() { v } else { 0.0 }
                    }
                    PcmEncoding::F64 => {
                        let v = f64::from_le_bytes([
                            bytes[off],
                            bytes[off + 1],
                            bytes[off + 2],
                            bytes[off + 3],
                            bytes[off + 4],
                            bytes[off + 5],
                            bytes[off + 6],
                            bytes[off + 7],
                        ]) as f32;
                        if v.is_finite() { v } else { 0.0 }
                    }
                };
                out.push(s);
            }
        }
        out
    }

    fn encode_frames(&self, samples: &[f32]) -> Vec<u8> {
        let frames = samples.len() / self.channels;
        let mut out = vec![0u8; frames * self.block_align];
        let bps = self.encoding.bytes_per_sample();
        for f in 0..frames {
            let frame_off = f * self.block_align;
            for c in 0..self.channels {
                let off = frame_off + c * bps;
                let s = samples[f * self.channels + c];
                let s = if s.is_finite() { s } else { 0.0 };
                match self.encoding {
                    PcmEncoding::U8 => {
                        let v = ((s.clamp(-1.0, 1.0) * 127.0) + 128.0).round() as u8;
                        out[off] = v;
                    }
                    PcmEncoding::I16 => {
                        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                        out[off..off + 2].copy_from_slice(&v.to_le_bytes());
                    }
                    PcmEncoding::I24 => {
                        let v = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                        out[off] = (v & 0xFF) as u8;
                        out[off + 1] = ((v >> 8) & 0xFF) as u8;
                        out[off + 2] = ((v >> 16) & 0xFF) as u8;
                    }
                    PcmEncoding::I32 => {
                        let v = (s.clamp(-1.0, 1.0) * 2_147_483_647.0).round() as i32;
                        out[off..off + 4].copy_from_slice(&v.to_le_bytes());
                    }
                    PcmEncoding::F32 => {
                        out[off..off + 4].copy_from_slice(&s.to_le_bytes());
                    }
                    PcmEncoding::F64 => {
                        out[off..off + 8].copy_from_slice(&(s as f64).to_le_bytes());
                    }
                }
            }
        }
        out
    }

    unsafe fn to_dmo_media_type(&self, dst: *mut DmoMediaType) -> HRESULT {
        let mem = CoTaskMemAlloc(self.raw_len) as *mut u8;
        if mem.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(self.raw_bytes.as_ptr(), mem, self.raw_len);
        let mt = DmoMediaType {
            majortype: MEDIATYPE_AUDIO,
            subtype: self.encoding.subtype_guid(),
            fixed_size_samples: 1,
            temporal_compression: 0,
            sample_size: self.block_align as u32,
            formattype: FORMAT_WAVEFORMATEX,
            p_unk: std::ptr::null_mut(),
            cb_format: self.raw_len as u32,
            pb_format: mem,
        };
        std::ptr::write_unaligned(dst, mt);
        S_OK
    }
}

fn remix_channels(
    input: &[f32],
    in_ch: usize,
    out_ch: usize,
    user_mtx: Option<&[f32]>,
) -> Vec<f32> {
    let frames = input.len() / in_ch;
    if in_ch == out_ch && user_mtx.is_none() {
        return input.to_vec();
    }
    let mut out = vec![0.0f32; frames * out_ch];
    if let Some(mtx) = user_mtx {
        if mtx.len() >= in_ch * out_ch {
            for f in 0..frames {
                for oc in 0..out_ch {
                    let mut sum = 0.0f32;
                    for ic in 0..in_ch {
                        sum += input[f * in_ch + ic] * mtx[oc * in_ch + ic];
                    }
                    out[f * out_ch + oc] = sum;
                }
            }
            return out;
        }
    }
    for f in 0..frames {
        let src = &input[f * in_ch..(f + 1) * in_ch];
        let dst = &mut out[f * out_ch..(f + 1) * out_ch];
        if in_ch == 1 {
            for s in dst.iter_mut() {
                *s = src[0];
            }
        } else if out_ch == 1 {
            let sum: f32 = src.iter().copied().sum();
            dst[0] = sum / (in_ch as f32);
        } else {
            let n = in_ch.min(out_ch);
            dst[..n].copy_from_slice(&src[..n]);
        }
    }
    out
}

#[inline]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

struct ResamplerState {
    in_fmt: Option<AudioFormat>,
    out_fmt: Option<AudioFormat>,
    half_filter_length: i32,
    user_channel_mtx: Option<Vec<f32>>,
    // Interleaved f32 samples already remixed to out_fmt.channels waiting to be resampled
    pending_in: Vec<f32>,
    // History of previous 2 frames (in out_ch) for cubic interpolation continuity
    prev_frames: Vec<f32>,
    phase: f64,
    next_timestamp: Option<i64>,
    // Resampled output bytes ready to emit (for partial output buffer reads)
    pending_out_bytes: Vec<u8>,
    draining: bool,
    props: HashMap<String, i32>,
}

impl ResamplerState {
    fn new() -> Self {
        Self {
            in_fmt: None,
            out_fmt: None,
            half_filter_length: 30,
            user_channel_mtx: None,
            pending_in: Vec::new(),
            prev_frames: Vec::new(),
            phase: 0.0,
            next_timestamp: None,
            pending_out_bytes: Vec::new(),
            draining: false,
            props: HashMap::new(),
        }
    }

    fn flush(&mut self) {
        self.pending_in.clear();
        self.prev_frames.clear();
        self.phase = 0.0;
        self.next_timestamp = None;
        self.pending_out_bytes.clear();
        self.draining = false;
    }

    fn has_output_ready(&self) -> bool {
        !self.pending_out_bytes.is_empty() || !self.pending_in.is_empty()
    }

    fn push_input(&mut self, data: &[u8], timestamp: Option<i64>) -> Result<(), HRESULT> {
        let Some(in_fmt) = self.in_fmt else {
            return Err(DMO_E_TYPE_NOT_SET);
        };
        let Some(out_fmt) = self.out_fmt else {
            return Err(DMO_E_TYPE_NOT_SET);
        };
        if !self.pending_in.is_empty() || !self.pending_out_bytes.is_empty() {
            return Err(DMO_E_NOTACCEPTING);
        }
        let decoded = in_fmt.decode_frames(data);
        let remixed = remix_channels(
            &decoded,
            in_fmt.channels,
            out_fmt.channels,
            self.user_channel_mtx.as_deref(),
        );
        self.pending_in = remixed;
        if let Some(ts) = timestamp {
            self.next_timestamp = Some(ts);
        }
        self.draining = false;
        self.resample_pending();
        Ok(())
    }

    fn resample_pending(&mut self) {
        let (Some(in_fmt), Some(out_fmt)) = (self.in_fmt, self.out_fmt) else {
            return;
        };
        let ch = out_fmt.channels;
        let in_frames = self.pending_in.len() / ch;
        if in_frames == 0 {
            return;
        }
        let step = (in_fmt.sample_rate as f64) / (out_fmt.sample_rate as f64);
        let use_cubic = self.half_filter_length > 1;
        let prev_count = self.prev_frames.len() / ch;
        let sample_at = |idx: isize, c: usize| -> f32 {
            if idx < 0 {
                let p = (prev_count as isize + idx).clamp(0, prev_count.saturating_sub(1) as isize)
                    as usize;
                if prev_count > 0 {
                    self.prev_frames[p * ch + c]
                } else {
                    self.pending_in[c]
                }
            } else if (idx as usize) >= in_frames {
                self.pending_in[(in_frames - 1) * ch + c]
            } else {
                self.pending_in[(idx as usize) * ch + c]
            }
        };

        let est_out = ((in_frames as f64) / step).ceil() as usize + 4;
        let mut out_samples = Vec::with_capacity(est_out * ch);

        let mut pos = self.phase;
        let limit = in_frames as f64;
        while pos < limit {
            let i = pos.floor() as isize;
            let frac = (pos - (i as f64)) as f32;
            for c in 0..ch {
                let v = if use_cubic {
                    let y0 = sample_at(i - 1, c);
                    let y1 = sample_at(i, c);
                    let y2 = sample_at(i + 1, c);
                    let y3 = sample_at(i + 2, c);
                    catmull_rom(y0, y1, y2, y3, frac)
                } else {
                    let y1 = sample_at(i, c);
                    let y2 = sample_at(i + 1, c);
                    y1 + (y2 - y1) * frac
                };
                out_samples.push(v);
            }
            pos += step;
        }

        // Preserve last 2 frames for seamless cubic boundary across consecutive buffers
        let keep = in_frames.min(2);
        self.prev_frames = self.pending_in[(in_frames - keep) * ch..].to_vec();
        self.phase = pos - limit;
        self.pending_in.clear();
        let encoded = out_fmt.encode_frames(&out_samples);
        self.pending_out_bytes.extend_from_slice(&encoded);
    }

    fn pull_output(&mut self, max_bytes: usize) -> Result<(Vec<u8>, Option<i64>, i64, bool), HRESULT> {
        let Some(out_fmt) = self.out_fmt else {
            return Err(DMO_E_TYPE_NOT_SET);
        };
        if self.in_fmt.is_none() {
            return Err(DMO_E_TYPE_NOT_SET);
        }
        if self.pending_out_bytes.is_empty() {
            return Ok((Vec::new(), None, 0, false));
        }
        let usable = (max_bytes / out_fmt.block_align) * out_fmt.block_align;
        let take = usable.min(self.pending_out_bytes.len());
        let chunk: Vec<u8> = self.pending_out_bytes.drain(..take).collect();
        let frames_out = chunk.len() / out_fmt.block_align;
        let duration_100ns =
            ((frames_out as i64) * 10_000_000) / (out_fmt.sample_rate.max(1) as i64);
        let ts = self.next_timestamp;
        if let Some(t) = self.next_timestamp.as_mut() {
            *t = t.saturating_add(duration_100ns);
        }
        let incomplete = !self.pending_out_bytes.is_empty();
        Ok((chunk, ts, duration_100ns, incomplete))
    }
}

fn mf_hr_from_dmo(hr: HRESULT) -> HRESULT {
    match hr {
        DMO_E_INVALIDSTREAMINDEX => MF_E_INVALIDSTREAMNUMBER,
        DMO_E_INVALIDTYPE | DMO_E_TYPE_NOT_ACCEPTED => MF_E_INVALIDMEDIATYPE,
        DMO_E_TYPE_NOT_SET => MF_E_TRANSFORM_TYPE_NOT_SET,
        DMO_E_NOTACCEPTING => MF_E_NOTACCEPTING,
        DMO_E_NO_MORE_ITEMS => MF_E_NO_MORE_TYPES,
        S_FALSE => MF_E_TRANSFORM_NEED_MORE_INPUT,
        other => other,
    }
}

const DMO_E_TYPE_NOT_ACCEPTED: HRESULT = crate::misc::msdmo::DMO_E_TYPE_NOT_ACCEPTED;

// ============================================================================
// Multi-Interface COM Object (`CResamplerMediaObject`)
// ============================================================================

#[repr(C)]
struct ResamplerCom {
    unk_vtbl: *const usize,
    mft_vtbl: *const usize,
    dmo_vtbl: *const usize,
    bag_vtbl: *const usize,
    store_vtbl: *const usize,
    props_vtbl: *const usize,
    outer: *mut c_void,
    refs: AtomicU32,
    state: Mutex<ResamplerState>,
}

fn unk_vtbl() -> &'static [usize; 3] {
    static V: OnceLock<[usize; 3]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            resampler_inner_qi as *const () as usize,
            resampler_inner_add_ref as *const () as usize,
            resampler_inner_release as *const () as usize,
        ])
    })
}

fn mft_vtbl() -> &'static [usize; 26] {
    static V: OnceLock<[usize; 26]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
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
        ])
    })
}

fn dmo_vtbl() -> &'static [usize; 24] {
    static V: OnceLock<[usize; 24]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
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
            dmo_alloc_streaming as *const () as usize,
            dmo_free_streaming as *const () as usize,
            dmo_get_input_status as *const () as usize,
            dmo_process_input as *const () as usize,
            dmo_process_output as *const () as usize,
            dmo_lock as *const () as usize,
        ])
    })
}

fn bag_vtbl() -> &'static [usize; 5] {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            bag_qi as *const () as usize,
            bag_add_ref as *const () as usize,
            bag_release as *const () as usize,
            bag_read as *const () as usize,
            bag_write as *const () as usize,
        ])
    })
}

fn store_vtbl() -> &'static [usize; 8] {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            store_qi as *const () as usize,
            store_add_ref as *const () as usize,
            store_release as *const () as usize,
            store_get_count as *const () as usize,
            store_get_at as *const () as usize,
            store_get_value as *const () as usize,
            store_set_value as *const () as usize,
            store_commit as *const () as usize,
        ])
    })
}

fn props_vtbl() -> &'static [usize; 5] {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    V.get_or_init(|| {
        register_vtable([
            props_qi as *const () as usize,
            props_add_ref as *const () as usize,
            props_release as *const () as usize,
            props_set_half_filter_length as *const () as usize,
            props_set_user_channel_mtx as *const () as usize,
        ])
    })
}

macro_rules! resampler_iface_offset {
    ($from_fn:ident, $ptr_fn:ident, $field:ident) => {
        #[inline]
        unsafe fn $ptr_fn(base: *mut ResamplerCom) -> *mut c_void {
            (base as *mut u8).add(std::mem::offset_of!(ResamplerCom, $field)) as *mut c_void
        }
        #[inline]
        unsafe fn $from_fn(p: *mut c_void) -> *mut ResamplerCom {
            if p.is_null() {
                std::ptr::null_mut()
            } else {
                (p as *mut u8).sub(std::mem::offset_of!(ResamplerCom, $field)) as *mut ResamplerCom
            }
        }
    };
}

resampler_iface_offset!(from_mft, mft_ptr, mft_vtbl);
resampler_iface_offset!(from_dmo, dmo_ptr, dmo_vtbl);
resampler_iface_offset!(from_bag, bag_ptr, bag_vtbl);
resampler_iface_offset!(from_store, store_ptr, store_vtbl);
resampler_iface_offset!(from_props, props_ptr, props_vtbl);

unsafe fn outer_qi(base: *mut ResamplerCom, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if base.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let outer = (*base).outer;
    if outer == base as *mut c_void {
        resampler_inner_qi(base, riid, ppv)
    } else {
        com_call_qi(outer, riid, ppv)
    }
}

unsafe fn outer_add_ref(base: *mut ResamplerCom) -> u32 {
    if base.is_null() {
        return 0;
    }
    let outer = (*base).outer;
    if outer == base as *mut c_void {
        resampler_inner_add_ref(base)
    } else {
        com_call_add_ref(outer)
    }
}

unsafe fn outer_release(base: *mut ResamplerCom) -> u32 {
    if base.is_null() {
        return 0;
    }
    let outer = (*base).outer;
    if outer == base as *mut c_void {
        resampler_inner_release(base)
    } else {
        com_call_release(outer)
    }
}

unsafe extern "win64" fn resampler_inner_qi(
    this: *mut ResamplerCom,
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
    let target = if iid == IID_IUnknown {
        this as *mut c_void
    } else if iid == IID_IMFTransform {
        mft_ptr(this)
    } else if iid == IID_IMediaObject {
        dmo_ptr(this)
    } else if iid == IID_IPropertyBag {
        bag_ptr(this)
    } else if iid == IID_IPropertyStore {
        store_ptr(this)
    } else if iid == IID_IWMResamplerProps {
        props_ptr(this)
    } else {
        return E_NOINTERFACE;
    };
    if iid == IID_IUnknown {
        resampler_inner_add_ref(this);
    } else {
        outer_add_ref(this);
    }
    std::ptr::write_unaligned(ppv, target);
    S_OK
}

unsafe extern "win64" fn resampler_inner_add_ref(this: *mut ResamplerCom) -> u32 {
    if this.is_null() {
        return 0;
    }
    (&*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn resampler_inner_release(this: *mut ResamplerCom) -> u32 {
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

// --- IMediaObject methods ---

unsafe extern "win64" fn dmo_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: *mut c_void) -> u32 {
    outer_add_ref(from_dmo(this))
}
unsafe extern "win64" fn dmo_release(this: *mut c_void) -> u32 {
    outer_release(from_dmo(this))
}

unsafe extern "win64" fn dmo_get_stream_count(
    this: *mut c_void,
    in_c: *mut u32,
    out_c: *mut u32,
) -> HRESULT {
    if this.is_null() || in_c.is_null() || out_c.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(in_c, 1);
    std::ptr::write_unaligned(out_c, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_stream_info(
    this: *mut c_void,
    index: u32,
    flags: *mut u32,
) -> HRESULT {
    if this.is_null() || flags.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    std::ptr::write_unaligned(flags, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES);
    S_OK
}

unsafe extern "win64" fn dmo_get_output_stream_info(
    this: *mut c_void,
    index: u32,
    flags: *mut u32,
) -> HRESULT {
    if this.is_null() || flags.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    std::ptr::write_unaligned(flags, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES);
    S_OK
}

unsafe fn fill_available_dmo_type(type_index: u32, pmt: *mut DmoMediaType) -> HRESULT {
    let is_float = (type_index % 2) == 0;
    let subtype = if is_float { MEDIASUBTYPE_IEEE_FLOAT } else { MEDIASUBTYPE_PCM };
    let mut wfx = WaveFormatExRaw {
        format_tag: if is_float { WAVE_FORMAT_IEEE_FLOAT } else { WAVE_FORMAT_PCM },
        channels: 0,
        samples_per_sec: 0,
        avg_bytes_per_sec: 0,
        block_align: 0,
        bits_per_sample: 0,
        cb_size: 0,
    };
    if type_index >= 2 {
        wfx.channels = 2;
        wfx.samples_per_sec = 48_000;
        wfx.bits_per_sample = if is_float { 32 } else { 16 };
        wfx.block_align = (wfx.bits_per_sample / 8) * wfx.channels;
        wfx.avg_bytes_per_sec = wfx.samples_per_sec * wfx.block_align as u32;
    }
    let mem = CoTaskMemAlloc(std::mem::size_of::<WaveFormatExRaw>()) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(mem as *mut WaveFormatExRaw, wfx);
    std::ptr::write_unaligned(
        pmt,
        DmoMediaType {
            majortype: MEDIATYPE_AUDIO,
            subtype,
            fixed_size_samples: 1,
            temporal_compression: 0,
            sample_size: wfx.block_align as u32,
            formattype: FORMAT_WAVEFORMATEX,
            p_unk: std::ptr::null_mut(),
            cb_format: std::mem::size_of::<WaveFormatExRaw>() as u32,
            pb_format: mem,
        },
    );
    S_OK
}

unsafe extern "win64" fn dmo_get_input_type(
    this: *mut c_void,
    index: u32,
    type_index: u32,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if type_index >= 2 {
        return DMO_E_NO_MORE_ITEMS;
    }
    if pmt.is_null() {
        return S_OK;
    }
    fill_available_dmo_type(type_index, pmt)
}

unsafe extern "win64" fn dmo_get_output_type(
    this: *mut c_void,
    index: u32,
    type_index: u32,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if type_index >= 4 {
        return DMO_E_NO_MORE_ITEMS;
    }
    if pmt.is_null() {
        return S_OK;
    }
    fill_available_dmo_type(type_index, pmt)
}

unsafe fn parse_dmo_audio_type(pmt: *const DmoMediaType) -> Result<AudioFormat, HRESULT> {
    let mt = std::ptr::read_unaligned(pmt);
    if mt.majortype != MEDIATYPE_AUDIO || mt.formattype != FORMAT_WAVEFORMATEX {
        return Err(DMO_E_INVALIDTYPE);
    }
    if mt.subtype != MEDIASUBTYPE_PCM && mt.subtype != MEDIASUBTYPE_IEEE_FLOAT {
        return Err(DMO_E_INVALIDTYPE);
    }
    AudioFormat::parse_from_wfx(mt.pb_format, mt.cb_format as usize).ok_or(DMO_E_INVALIDTYPE)
}

unsafe extern "win64" fn dmo_set_input_type(
    this: *mut c_void,
    index: u32,
    pmt: *const DmoMediaType,
    flags: u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pmt.is_null() || (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        st.in_fmt = None;
        st.flush();
        return S_OK;
    }
    let fmt = match parse_dmo_audio_type(pmt) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    st.in_fmt = Some(fmt);
    st.flush();
    S_OK
}

unsafe extern "win64" fn dmo_set_output_type(
    this: *mut c_void,
    index: u32,
    pmt: *const DmoMediaType,
    flags: u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pmt.is_null() || (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        st.out_fmt = None;
        st.flush();
        return S_OK;
    }
    let fmt = match parse_dmo_audio_type(pmt) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.in_fmt.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) != 0 {
        return S_OK;
    }
    st.out_fmt = Some(fmt);
    st.flush();
    S_OK
}

unsafe extern "win64" fn dmo_get_input_current_type(
    this: *mut c_void,
    index: u32,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || pmt.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let fmt = (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).in_fmt;
    match fmt {
        Some(f) => f.to_dmo_media_type(pmt),
        None => DMO_E_TYPE_NOT_SET,
    }
}

unsafe extern "win64" fn dmo_get_output_current_type(
    this: *mut c_void,
    index: u32,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || pmt.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let fmt = (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).out_fmt;
    match fmt {
        Some(f) => f.to_dmo_media_type(pmt),
        None => DMO_E_TYPE_NOT_SET,
    }
}

unsafe extern "win64" fn dmo_get_input_size_info(
    this: *mut c_void,
    index: u32,
    size: *mut u32,
    lookahead: *mut u32,
    alignment: *mut u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || size.is_null() || lookahead.is_null() || alignment.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(inf), Some(_)) = (st.in_fmt, st.out_fmt) else {
        return DMO_E_TYPE_NOT_SET;
    };
    std::ptr::write_unaligned(size, inf.block_align as u32);
    std::ptr::write_unaligned(lookahead, 0);
    std::ptr::write_unaligned(alignment, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_output_size_info(
    this: *mut c_void,
    index: u32,
    size: *mut u32,
    alignment: *mut u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || size.is_null() || alignment.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(_), Some(outf)) = (st.in_fmt, st.out_fmt) else {
        return DMO_E_TYPE_NOT_SET;
    };
    std::ptr::write_unaligned(size, outf.block_align as u32);
    std::ptr::write_unaligned(alignment, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_max_latency(
    this: *mut c_void,
    index: u32,
    latency: *mut i64,
) -> HRESULT {
    if this.is_null() || latency.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    std::ptr::write_unaligned(latency, 0);
    S_OK
}

unsafe extern "win64" fn dmo_set_input_max_latency(
    this: *mut c_void,
    index: u32,
    _latency: i64,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    S_OK
}

unsafe extern "win64" fn dmo_flush(this: *mut c_void) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() {
        return E_POINTER;
    }
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).flush();
    S_OK
}

unsafe extern "win64" fn dmo_discontinuity(this: *mut c_void, index: u32) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).draining = true;
    S_OK
}

unsafe extern "win64" fn dmo_alloc_streaming(this: *mut c_void) -> HRESULT {
    if this.is_null() { E_POINTER } else { S_OK }
}

unsafe extern "win64" fn dmo_free_streaming(this: *mut c_void) -> HRESULT {
    if this.is_null() { E_POINTER } else { S_OK }
}

unsafe extern "win64" fn dmo_get_input_status(
    this: *mut c_void,
    index: u32,
    flags: *mut u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || flags.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let f = if !st.has_output_ready() { DMO_INPUT_STATUSF_ACCEPT_DATA } else { 0 };
    std::ptr::write_unaligned(flags, f);
    S_OK
}

unsafe extern "win64" fn dmo_process_input(
    this: *mut c_void,
    index: u32,
    buffer: *mut c_void,
    flags: u32,
    timestamp: i64,
    _timelength: i64,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || buffer.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    // Read input bytes from IMediaBuffer::GetBufferAndLength (slot 5) outside Mutex
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    let hr = com_call_slot_raw(buffer, 5, &[&mut ptr as *mut _ as u64, &mut len as *mut _ as u64])
        .unwrap_or(E_POINTER as u64) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let bytes = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(ptr, len as usize).to_vec()
    };
    let ts = if (flags & crate::misc::msdmo::DMO_INPUT_DATA_BUFFERF_TIME) != 0 {
        Some(timestamp)
    } else {
        None
    };
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.push_input(&bytes, ts) {
        Ok(()) => S_OK,
        Err(e) => e,
    }
}

unsafe extern "win64" fn dmo_process_output(
    this: *mut c_void,
    _flags: u32,
    count: u32,
    buffers: *mut DmoOutputDataBuffer,
    status: *mut u32,
) -> HRESULT {
    let base = from_dmo(this);
    if base.is_null() || buffers.is_null() {
        return E_POINTER;
    }
    if count != 1 {
        return E_INVALIDARG;
    }
    if !status.is_null() {
        std::ptr::write_unaligned(status, 0);
    }
    let mut out_desc = std::ptr::read_unaligned(buffers);
    if out_desc.p_buffer.is_null() {
        // Discard mode
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        let had = !st.pending_out_bytes.is_empty();
        st.pending_out_bytes.clear();
        out_desc.dw_status = 0;
        std::ptr::write_unaligned(buffers, out_desc);
        return if had { S_OK } else { S_FALSE };
    }
    // Query IMediaBuffer::GetMaxLength (slot 4) and GetBufferAndLength (slot 5) outside Mutex
    let mut max_len: u32 = 0;
    let hr = com_call_slot_raw(out_desc.p_buffer, 4, &[&mut max_len as *mut _ as u64])
        .unwrap_or(E_POINTER as u64) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
    let mut cur_len: u32 = 0;
    let hr = com_call_slot_raw(
        out_desc.p_buffer,
        5,
        &[&mut dst_ptr as *mut _ as u64, &mut cur_len as *mut _ as u64],
    )
    .unwrap_or(E_POINTER as u64) as HRESULT;
    if hr < 0 {
        return hr;
    }

    let pulled = {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pull_output(max_len as usize)
    };
    let (bytes, ts, dur, incomplete) = match pulled {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    if !bytes.is_empty() && !dst_ptr.is_null() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst_ptr, bytes.len());
    }
    // IMediaBuffer::SetLength (slot 3)
    let _ = com_call_slot_raw(out_desc.p_buffer, 3, &[bytes.len() as u64]);

    if bytes.is_empty() {
        out_desc.dw_status = 0;
        std::ptr::write_unaligned(buffers, out_desc);
        return S_FALSE;
    }

    let mut out_flags = DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT | DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH;
    if incomplete {
        out_flags |= DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE;
    }
    if let Some(t) = ts {
        out_flags |= DMO_OUTPUT_DATA_BUFFERF_TIME;
        out_desc.rt_timestamp = t;
    }
    out_desc.rt_timelength = dur;
    out_desc.dw_status = out_flags;
    std::ptr::write_unaligned(buffers, out_desc);
    S_OK
}

unsafe extern "win64" fn dmo_lock(this: *mut c_void, _lock: i32) -> HRESULT {
    if this.is_null() { E_POINTER } else { S_OK }
}

// --- IMFTransform methods ---

unsafe extern "win64" fn mft_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_mft(this), riid, ppv)
}
unsafe extern "win64" fn mft_add_ref(this: *mut c_void) -> u32 {
    outer_add_ref(from_mft(this))
}
unsafe extern "win64" fn mft_release(this: *mut c_void) -> u32 {
    outer_release(from_mft(this))
}

unsafe extern "win64" fn mft_get_stream_limits(
    this: *mut c_void,
    in_min: *mut u32,
    in_max: *mut u32,
    out_min: *mut u32,
    out_max: *mut u32,
) -> HRESULT {
    if this.is_null()
        || in_min.is_null()
        || in_max.is_null()
        || out_min.is_null()
        || out_max.is_null()
    {
        return E_POINTER;
    }
    std::ptr::write_unaligned(in_min, 1);
    std::ptr::write_unaligned(in_max, 1);
    std::ptr::write_unaligned(out_min, 1);
    std::ptr::write_unaligned(out_max, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_count(
    this: *mut c_void,
    inputs: *mut u32,
    outputs: *mut u32,
) -> HRESULT {
    if this.is_null() || inputs.is_null() || outputs.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(inputs, 1);
    std::ptr::write_unaligned(outputs, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_ids(
    _this: *mut c_void,
    _in_sz: u32,
    _inputs: *mut u32,
    _out_sz: u32,
    _outputs: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_stream_info(
    this: *mut c_void,
    id: u32,
    info: *mut MftInputStreamInfo,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() || info.is_null() {
        return E_POINTER;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(inf), Some(_)) = (st.in_fmt, st.out_fmt) else {
        std::ptr::write_unaligned(info, MftInputStreamInfo::default());
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    std::ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: 0,
            cb_size: inf.block_align as u32,
            cb_max_lookahead: 0,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_stream_info(
    this: *mut c_void,
    id: u32,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() || info.is_null() {
        return E_POINTER;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(_), Some(outf)) = (st.in_fmt, st.out_fmt) else {
        std::ptr::write_unaligned(info, MftOutputStreamInfo::default());
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    std::ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags: 0,
            cb_size: outf.block_align as u32,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_attributes(_this: *mut c_void, attrs: *mut *mut c_void) -> HRESULT {
    write_null_out(attrs);
    E_NOTIMPL
}
unsafe extern "win64" fn mft_get_input_stream_attributes(
    _this: *mut c_void,
    _id: u32,
    attrs: *mut *mut c_void,
) -> HRESULT {
    write_null_out(attrs);
    E_NOTIMPL
}
unsafe extern "win64" fn mft_get_output_stream_attributes(
    _this: *mut c_void,
    _id: u32,
    attrs: *mut *mut c_void,
) -> HRESULT {
    write_null_out(attrs);
    E_NOTIMPL
}
unsafe extern "win64" fn mft_delete_input_stream(_this: *mut c_void, _id: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn mft_add_input_streams(
    _this: *mut c_void,
    _streams: u32,
    _ids: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe fn mf_type_from_dmo(mt: &DmoMediaType, pp_type: *mut *mut c_void) -> HRESULT {
    let mut mf_mt: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mf_mt);
    if hr < 0 {
        return hr;
    }
    if !mt.pb_format.is_null() && mt.cb_format >= 16 {
        let hr = MFInitMediaTypeFromWaveFormatEx(mf_mt, mt.pb_format, mt.cb_format);
        if hr < 0 {
            com_call_release(mf_mt);
            return hr;
        }
    }
    std::ptr::write_unaligned(pp_type, mf_mt);
    S_OK
}

unsafe extern "win64" fn mft_get_input_available_type(
    this: *mut c_void,
    id: u32,
    index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let base = from_mft(this);
    if base.is_null() {
        return E_POINTER;
    }
    let mut dmo_mt = DmoMediaType::default();
    let hr = mf_hr_from_dmo(dmo_get_input_type(dmo_ptr(base), id, index, &mut dmo_mt));
    if hr < 0 {
        return hr;
    }
    let r = mf_type_from_dmo(&dmo_mt, pp_type);
    MoFreeMediaType(&mut dmo_mt);
    r
}

unsafe extern "win64" fn mft_get_output_available_type(
    this: *mut c_void,
    id: u32,
    index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let base = from_mft(this);
    if base.is_null() {
        return E_POINTER;
    }
    let mut dmo_mt = DmoMediaType::default();
    let hr = mf_hr_from_dmo(dmo_get_output_type(dmo_ptr(base), id, index, &mut dmo_mt));
    if hr < 0 {
        return hr;
    }
    let r = mf_type_from_dmo(&dmo_mt, pp_type);
    MoFreeMediaType(&mut dmo_mt);
    r
}

unsafe fn dmo_type_from_mf(mf_type: *mut c_void) -> Result<DmoMediaType, HRESULT> {
    let mut wfx_ptr: *mut u8 = std::ptr::null_mut();
    let mut wfx_sz: u32 = 0;
    let hr = MFCreateWaveFormatExFromMFMediaType(mf_type, &mut wfx_ptr, &mut wfx_sz, 0);
    if hr < 0 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let parsed = AudioFormat::parse_from_wfx(wfx_ptr, wfx_sz as usize);
    let Some(fmt) = parsed else {
        CoTaskMemFree(wfx_ptr as *mut c_void);
        return Err(MF_E_INVALIDMEDIATYPE);
    };
    let mut dmo_mt = DmoMediaType::default();
    let hr = fmt.to_dmo_media_type(&mut dmo_mt);
    CoTaskMemFree(wfx_ptr as *mut c_void);
    if hr < 0 {
        return Err(hr);
    }
    Ok(dmo_mt)
}

unsafe extern "win64" fn mft_set_input_type(
    this: *mut c_void,
    id: u32,
    mf_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() {
        return E_POINTER;
    }
    let dmo_flags = if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 { DMO_SET_TYPEF_TEST_ONLY } else { 0 };
    if mf_type.is_null() {
        return mf_hr_from_dmo(dmo_set_input_type(dmo_ptr(base), id, std::ptr::null(), dmo_flags));
    }
    let mut dmo_mt = match dmo_type_from_mf(mf_type) {
        Ok(mt) => mt,
        Err(hr) => return hr,
    };
    let hr = mf_hr_from_dmo(dmo_set_input_type(dmo_ptr(base), id, &dmo_mt, dmo_flags));
    MoFreeMediaType(&mut dmo_mt);
    hr
}

unsafe extern "win64" fn mft_set_output_type(
    this: *mut c_void,
    id: u32,
    mf_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() {
        return E_POINTER;
    }
    let dmo_flags = if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 { DMO_SET_TYPEF_TEST_ONLY } else { 0 };
    if mf_type.is_null() {
        return mf_hr_from_dmo(dmo_set_output_type(dmo_ptr(base), id, std::ptr::null(), dmo_flags));
    }
    let mut dmo_mt = match dmo_type_from_mf(mf_type) {
        Ok(mt) => mt,
        Err(hr) => return hr,
    };
    let hr = mf_hr_from_dmo(dmo_set_output_type(dmo_ptr(base), id, &dmo_mt, dmo_flags));
    MoFreeMediaType(&mut dmo_mt);
    hr
}

unsafe extern "win64" fn mft_get_input_current_type(
    this: *mut c_void,
    id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let base = from_mft(this);
    if base.is_null() {
        return E_POINTER;
    }
    let mut dmo_mt = DmoMediaType::default();
    let hr = mf_hr_from_dmo(dmo_get_input_current_type(dmo_ptr(base), id, &mut dmo_mt));
    if hr < 0 {
        return hr;
    }
    let r = mf_type_from_dmo(&dmo_mt, pp_type);
    MoFreeMediaType(&mut dmo_mt);
    r
}

unsafe extern "win64" fn mft_get_output_current_type(
    this: *mut c_void,
    id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let base = from_mft(this);
    if base.is_null() {
        return E_POINTER;
    }
    let mut dmo_mt = DmoMediaType::default();
    let hr = mf_hr_from_dmo(dmo_get_output_current_type(dmo_ptr(base), id, &mut dmo_mt));
    if hr < 0 {
        return hr;
    }
    let r = mf_type_from_dmo(&dmo_mt, pp_type);
    MoFreeMediaType(&mut dmo_mt);
    r
}

unsafe extern "win64" fn mft_get_input_status(
    this: *mut c_void,
    id: u32,
    flags: *mut u32,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() || flags.is_null() {
        return E_POINTER;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        flags,
        if !st.has_output_ready() { MFT_INPUT_STATUS_ACCEPT_DATA } else { 0 },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_status(this: *mut c_void, flags: *mut u32) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() || flags.is_null() {
        return E_POINTER;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        flags,
        if st.has_output_ready() { MFT_OUTPUT_STATUS_SAMPLE_READY } else { 0 },
    );
    S_OK
}

unsafe extern "win64" fn mft_set_output_bounds(_this: *mut c_void, _lo: i64, _hi: i64) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_process_event(
    _this: *mut c_void,
    _id: u32,
    _event: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_process_message(
    this: *mut c_void,
    message: u32,
    _param: usize,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() {
        return E_POINTER;
    }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    match message {
        MFT_MESSAGE_COMMAND_FLUSH | MFT_MESSAGE_DROP_SAMPLES => st.flush(),
        MFT_MESSAGE_COMMAND_DRAIN => st.draining = true,
        _ => {}
    }
    S_OK
}

unsafe extern "win64" fn mft_process_input(
    this: *mut c_void,
    id: u32,
    sample: *mut c_void,
    _flags: u32,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() || sample.is_null() {
        return E_POINTER;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    // IMFSample::GetSampleTime (slot 35)
    let mut ts_val: i64 = 0;
    let ts_hr = com_call_slot_raw(sample, 35, &[&mut ts_val as *mut _ as u64])
        .unwrap_or(E_FAIL as u64) as HRESULT;
    let ts = if ts_hr >= 0 { Some(ts_val) } else { None };

    // IMFSample::ConvertToContiguousBuffer (slot 41)
    let mut buf: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot_raw(sample, 41, &[&mut buf as *mut _ as u64])
        .unwrap_or(E_POINTER as u64) as HRESULT;
    if hr < 0 || buf.is_null() {
        return if hr < 0 { hr } else { E_POINTER };
    }
    // IMFMediaBuffer::Lock (slot 3)
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut max_l: u32 = 0;
    let mut cur_l: u32 = 0;
    let lock_hr = com_call_slot_raw(
        buf,
        3,
        &[
            &mut ptr as *mut _ as u64,
            &mut max_l as *mut _ as u64,
            &mut cur_l as *mut _ as u64,
        ],
    )
    .unwrap_or(E_POINTER as u64) as HRESULT;
    if lock_hr < 0 {
        com_call_release(buf);
        return lock_hr;
    }
    let bytes = if ptr.is_null() || cur_l == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(ptr, cur_l as usize).to_vec()
    };
    let _ = com_call_slot_raw(buf, 4, &[]); // Unlock
    com_call_release(buf);

    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.push_input(&bytes, ts) {
        Ok(()) => S_OK,
        Err(e) => mf_hr_from_dmo(e),
    }
}

const E_FAIL: HRESULT = crate::types::E_FAIL;

unsafe extern "win64" fn mft_process_output(
    this: *mut c_void,
    _flags: u32,
    count: u32,
    outputs: *mut MftOutputDataBuffer,
    status: *mut u32,
) -> HRESULT {
    let base = from_mft(this);
    if base.is_null() || outputs.is_null() {
        return E_POINTER;
    }
    if count != 1 {
        return E_INVALIDARG;
    }
    if !status.is_null() {
        std::ptr::write_unaligned(status, 0);
    }
    let mut out_desc = std::ptr::read_unaligned(outputs);
    out_desc.dw_status = 0;
    if out_desc.p_sample.is_null() {
        return E_INVALIDARG;
    }

    // IMFSample::ConvertToContiguousBuffer (slot 41)
    let mut buf: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot_raw(out_desc.p_sample, 41, &[&mut buf as *mut _ as u64])
        .unwrap_or(E_POINTER as u64) as HRESULT;
    if hr < 0 || buf.is_null() {
        return if hr < 0 { hr } else { E_POINTER };
    }
    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len: u32 = 0;
    let mut cur_len: u32 = 0;
    let lock_hr = com_call_slot_raw(
        buf,
        3,
        &[
            &mut dst_ptr as *mut _ as u64,
            &mut max_len as *mut _ as u64,
            &mut cur_len as *mut _ as u64,
        ],
    )
    .unwrap_or(E_POINTER as u64) as HRESULT;
    if lock_hr < 0 {
        com_call_release(buf);
        return lock_hr;
    }

    let pulled = {
        let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pull_output(max_len as usize)
    };
    let (bytes, ts, dur, incomplete) = match pulled {
        Ok(v) => v,
        Err(hr) => {
            let _ = com_call_slot_raw(buf, 4, &[]);
            com_call_release(buf);
            return mf_hr_from_dmo(hr);
        }
    };

    if !bytes.is_empty() && !dst_ptr.is_null() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst_ptr, bytes.len());
    }
    let _ = com_call_slot_raw(buf, 4, &[]); // Unlock
    let _ = com_call_slot_raw(buf, 6, &[bytes.len() as u64]); // SetCurrentLength
    com_call_release(buf);

    if bytes.is_empty() {
        out_desc.dw_status = MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE;
        std::ptr::write_unaligned(outputs, out_desc);
        return MF_E_TRANSFORM_NEED_MORE_INPUT;
    }

    if let Some(t) = ts {
        let _ = com_call_slot_raw(out_desc.p_sample, 36, &[t as u64]); // SetSampleTime
    }
    let _ = com_call_slot_raw(out_desc.p_sample, 38, &[dur as u64]); // SetSampleDuration
    if incomplete {
        out_desc.dw_status = MFT_OUTPUT_DATA_BUFFER_INCOMPLETE;
    }
    std::ptr::write_unaligned(outputs, out_desc);
    S_OK
}

// --- IPropertyBag / IPropertyStore / IWMResamplerProps ---

unsafe extern "win64" fn bag_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_bag(this), riid, ppv)
}
unsafe extern "win64" fn bag_add_ref(this: *mut c_void) -> u32 {
    outer_add_ref(from_bag(this))
}
unsafe extern "win64" fn bag_release(this: *mut c_void) -> u32 {
    outer_release(from_bag(this))
}
unsafe extern "win64" fn bag_read(
    this: *mut c_void,
    name: *const u16,
    _var: *mut c_void,
    _err: *mut c_void,
) -> HRESULT {
    let base = from_bag(this);
    if base.is_null() || name.is_null() {
        return E_POINTER;
    }
    let key = crate::strings::from_wide(name);
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.props.contains_key(&key) { S_OK } else { E_INVALIDARG }
}
unsafe extern "win64" fn bag_write(
    this: *mut c_void,
    name: *const u16,
    _var: *mut c_void,
) -> HRESULT {
    let base = from_bag(this);
    if base.is_null() || name.is_null() {
        return E_POINTER;
    }
    let key = crate::strings::from_wide(name);
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).props.insert(key, 1);
    S_OK
}

unsafe extern "win64" fn store_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_store(this), riid, ppv)
}
unsafe extern "win64" fn store_add_ref(this: *mut c_void) -> u32 {
    outer_add_ref(from_store(this))
}
unsafe extern "win64" fn store_release(this: *mut c_void) -> u32 {
    outer_release(from_store(this))
}
unsafe extern "win64" fn store_get_count(this: *mut c_void, count: *mut u32) -> HRESULT {
    if this.is_null() || count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(count, 0);
    S_OK
}
unsafe extern "win64" fn store_get_at(_this: *mut c_void, _idx: u32, _key: *mut c_void) -> HRESULT {
    E_INVALIDARG
}
unsafe extern "win64" fn store_get_value(
    _this: *mut c_void,
    _key: *const c_void,
    pv: *mut u8,
) -> HRESULT {
    if pv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_bytes(pv, 0, 24);
    S_OK
}
unsafe extern "win64" fn store_set_value(
    this: *mut c_void,
    _key: *const c_void,
    _pv: *const c_void,
) -> HRESULT {
    if this.is_null() { E_POINTER } else { S_OK }
}
unsafe extern "win64" fn store_commit(this: *mut c_void) -> HRESULT {
    if this.is_null() { E_POINTER } else { S_OK }
}

unsafe extern "win64" fn props_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    outer_qi(from_props(this), riid, ppv)
}
unsafe extern "win64" fn props_add_ref(this: *mut c_void) -> u32 {
    outer_add_ref(from_props(this))
}
unsafe extern "win64" fn props_release(this: *mut c_void) -> u32 {
    outer_release(from_props(this))
}
unsafe extern "win64" fn props_set_half_filter_length(this: *mut c_void, length: i32) -> HRESULT {
    let base = from_props(this);
    if base.is_null() {
        return E_POINTER;
    }
    if !(1..=60).contains(&length) {
        return E_INVALIDARG;
    }
    (&*base)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .half_filter_length = length;
    S_OK
}
unsafe extern "win64" fn props_set_user_channel_mtx(
    this: *mut c_void,
    mtx: *const f32,
) -> HRESULT {
    let base = from_props(this);
    if base.is_null() {
        return E_POINTER;
    }
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if mtx.is_null() {
        st.user_channel_mtx = None;
        return S_OK;
    }
    let (Some(inf), Some(outf)) = (st.in_fmt, st.out_fmt) else {
        return DMO_E_TYPE_NOT_SET;
    };
    let n = inf.channels * outf.channels;
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        let f = std::ptr::read_unaligned(mtx.add(i));
        v.push(if f.is_finite() { f } else { 0.0 });
    }
    st.user_channel_mtx = Some(v);
    S_OK
}

// ============================================================================
// Class Factory & Public DLL Exports
// ============================================================================

struct ResamplerFactory;
type PFactory = *mut ComObj<ResamplerFactory>;

fn factory_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    crate::com::register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            crate::com::com_add_ref::<ResamplerFactory> as *const () as usize,
            crate::com::com_release::<ResamplerFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    crate::com::qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PFactory,
    outer: *mut c_void,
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
    if !outer.is_null() && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    let obj = Box::into_raw(Box::new(ResamplerCom {
        unk_vtbl: unk_vtbl().as_ptr(),
        mft_vtbl: mft_vtbl().as_ptr(),
        dmo_vtbl: dmo_vtbl().as_ptr(),
        bag_vtbl: bag_vtbl().as_ptr(),
        store_vtbl: store_vtbl().as_ptr(),
        props_vtbl: props_vtbl().as_ptr(),
        outer: std::ptr::null_mut(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ResamplerState::new()),
    }));
    (*obj).outer = if outer.is_null() { obj as *mut c_void } else { outer };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let hr = resampler_inner_qi(obj, &iid, ppv);
    resampler_inner_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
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
    if clsid != CLSID_CRESAMPLER_MEDIA_OBJECT {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(factory_vtable(), ResamplerFactory);
    let hr = cf_qi(cf, riid, ppv);
    crate::com::com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    let types = [
        DmoPartialMediaType { r#type: MEDIATYPE_AUDIO, subtype: MEDIASUBTYPE_PCM },
        DmoPartialMediaType { r#type: MEDIATYPE_AUDIO, subtype: MEDIASUBTYPE_IEEE_FLOAT },
    ];
    let name = to_wide_z("Resampler DMO");
    DMORegister(
        name.as_ptr(),
        &CLSID_CRESAMPLER_MEDIA_OBJECT,
        &DMOCATEGORY_AUDIO_EFFECT,
        0,
        types.len() as u32,
        types.as_ptr(),
        types.len() as u32,
        types.as_ptr(),
    )
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    let _ = DMOUnregister(&CLSID_CRESAMPLER_MEDIA_OBJECT, &DMOCATEGORY_AUDIO_EFFECT);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::mfplat::{MFCreateMemoryBuffer, MFCreateSample};

    #[test]
    fn resampler_mft_converts_24khz_mono_i16_to_48khz_stereo_f32() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CRESAMPLER_MEDIA_OBJECT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf as PFactory, std::ptr::null_mut(), &IID_IMFTransform, &mut mft), S_OK);
            com_call_release(cf);

            // Configure input: 24kHz mono PCM16
            let in_wfx = WaveFormatExRaw {
                format_tag: WAVE_FORMAT_PCM,
                channels: 1,
                samples_per_sec: 24_000,
                avg_bytes_per_sec: 48_000,
                block_align: 2,
                bits_per_sample: 16,
                cb_size: 0,
            };
            let mut in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut in_mt), S_OK);
            assert_eq!(
                MFInitMediaTypeFromWaveFormatEx(
                    in_mt,
                    &in_wfx as *const WaveFormatExRaw as *const u8,
                    18
                ),
                S_OK
            );
            assert_eq!(mft_set_input_type(mft, 0, in_mt, 0), S_OK);

            // Configure output: 48kHz stereo float32
            let out_wfx = WaveFormatExRaw {
                format_tag: WAVE_FORMAT_IEEE_FLOAT,
                channels: 2,
                samples_per_sec: 48_000,
                avg_bytes_per_sec: 48_000 * 8,
                block_align: 8,
                bits_per_sample: 32,
                cb_size: 0,
            };
            let mut out_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut out_mt), S_OK);
            assert_eq!(
                MFInitMediaTypeFromWaveFormatEx(
                    out_mt,
                    &out_wfx as *const WaveFormatExRaw as *const u8,
                    18
                ),
                S_OK
            );
            assert_eq!(mft_set_output_type(mft, 0, out_mt, 0), S_OK);

            // Build input sample with 100 frames of constant +0.5 (~16384)
            let mut in_sample: *mut c_void = std::ptr::null_mut();
            let mut in_buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut in_sample), S_OK);
            assert_eq!(MFCreateMemoryBuffer(200, &mut in_buf), S_OK);
            let mut p: *mut u8 = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(in_buf, 3, &[&mut p as *mut _ as u64, 0, 0]).unwrap() as HRESULT, S_OK);
            for i in 0..100 {
                std::ptr::copy_nonoverlapping(&16384i16.to_le_bytes() as *const u8, p.add(i * 2), 2);
            }
            let _ = com_call_slot_raw(in_buf, 4, &[]);
            let _ = com_call_slot_raw(in_buf, 6, &[200]);
            let _ = com_call_slot_raw(in_sample, 42, &[in_buf as u64]);

            assert_eq!(mft_process_input(mft, 0, in_sample, 0), S_OK);

            // Pull output into 48kHz stereo f32 sample (200 frames * 8 bytes = 1600 bytes)
            let mut out_sample: *mut c_void = std::ptr::null_mut();
            let mut out_buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut out_sample), S_OK);
            assert_eq!(MFCreateMemoryBuffer(4096, &mut out_buf), S_OK);
            let _ = com_call_slot_raw(out_sample, 42, &[out_buf as u64]);

            let mut out_data = MftOutputDataBuffer {
                dw_stream_id: 0,
                p_sample: out_sample,
                dw_status: 0,
                p_events: std::ptr::null_mut(),
            };
            let mut st_flags = 0u32;
            assert_eq!(mft_process_output(mft, 0, 1, &mut out_data, &mut st_flags), S_OK);

            let mut out_p: *mut u8 = std::ptr::null_mut();
            let mut out_cur: u32 = 0;
            assert_eq!(
                com_call_slot_raw(out_buf, 3, &[&mut out_p as *mut _ as u64, 0, &mut out_cur as *mut _ as u64])
                    .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(out_cur, 200 * 8);
            let mid_l = f32::from_le_bytes(std::slice::from_raw_parts(out_p.add(100 * 8), 4).try_into().unwrap());
            let mid_r = f32::from_le_bytes(std::slice::from_raw_parts(out_p.add(100 * 8 + 4), 4).try_into().unwrap());
            assert!((mid_l - 0.5).abs() < 0.02, "expected ~0.5, got {mid_l}");
            assert!((mid_r - 0.5).abs() < 0.02, "expected ~0.5, got {mid_r}");
            let _ = com_call_slot_raw(out_buf, 4, &[]);

            com_call_release(in_buf);
            com_call_release(in_sample);
            com_call_release(out_buf);
            com_call_release(out_sample);
            com_call_release(in_mt);
            com_call_release(out_mt);
            assert_eq!(com_call_release(mft), 0);
        }
    }

    #[test]
    fn resampler_qi_all_interfaces_and_props() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CRESAMPLER_MEDIA_OBJECT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut dmo: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf as PFactory, std::ptr::null_mut(), &IID_IMediaObject, &mut dmo), S_OK);
            com_call_release(cf);

            let mut props: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dmo, &IID_IWMResamplerProps, &mut props), S_OK);
            assert_eq!(props_set_half_filter_length(props, 1), S_OK);
            assert_eq!(props_set_half_filter_length(props, 0), E_INVALIDARG);
            assert_eq!(props_set_half_filter_length(props, 61), E_INVALIDARG);
            com_call_release(props);
            assert_eq!(com_call_release(dmo), 0);
        }
    }
}
