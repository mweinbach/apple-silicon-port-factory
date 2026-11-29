// Ported from Wine 11.23 dlls/xapofx1_5/ and dlls/xaudio2_7/xapofx.c (LGPL-2.1-or-later)

//! `xapofx1_5.dll`: XAPOFX 1.5 audio effect factory (`CreateFX`).
//!
//! Returns genuine dual-interface COM objects implementing both `IXAPO` (13 vtable slots) and
//! `IXAPOParameters` (5 vtable slots) with real float32 DSP `Process` for:
//! - `CLSID_FXEQ` / `CLSID_FXEQ27` (4-band parametric biquad EQ)
//! - `CLSID_FXMasteringLimiter` / `CLSID_FXMasteringLimiter27` (envelope peak limiter)
//! - `CLSID_FXReverb` / `CLSID_FXReverb27` (multichannel Schroeder/Freeverb)
//! - `CLSID_FXEcho` / `CLSID_FXEcho27` (multichannel fractional delay + feedback)
//!
//! Uses the exact 2-argument XAPOFX 1.5 `CreateFX(REFCLSID, IUnknown**)` ABI (so uninitialized
//! `r8`/`r9` registers are never read as `pInitDat`/`InitDataByteSize`), falling back to
//! `ole32::CoCreateInstance` for unknown CLSIDs matching Wine `xapofx.c`.

use crate::audio::com::{GUID, IID_IUnknown};
use crate::audio::format::{SampleType, WaveFormat, WAVEFORMATEX, WAVE_FORMAT_IEEE_FLOAT};
use crate::com::{com_call_qi, com_call_release, register_vtable, write_null_out, Guid};
use crate::strings::{rd, wr};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "CreateFX")];

// ============================================================================
// Constants, IIDs & Official XAPOFX CLSIDs (xapofx.h / xapo.h)
// ============================================================================

const CLSCTX_INPROC_SERVER: u32 = 0x1;
const XAPO_E_FORMAT_UNSUPPORTED: i32 = 0x8897_0001u32 as i32;

const XAUDIO2_MIN_SAMPLE_RATE: u32 = 1000;
const XAUDIO2_MAX_SAMPLE_RATE: u32 = 200_000;
const XAUDIO2_MAX_AUDIO_CHANNELS: usize = 64;

const XAPO_REGISTRATION_STRING_LENGTH: usize = 256;
const XAPO_FLAG_CHANNELS_MUST_MATCH: u32 = 0x0000_0001;
const XAPO_FLAG_FRAMERATE_MUST_MATCH: u32 = 0x0000_0002;
const XAPO_FLAG_BITSPERSAMPLE_MUST_MATCH: u32 = 0x0000_0004;
const XAPO_FLAG_BUFFERCOUNT_MUST_MATCH: u32 = 0x0000_0008;
const XAPO_FLAG_INPLACE_SUPPORTED: u32 = 0x0000_0010;
const XAPOBASE_DEFAULT_FLAG: u32 = XAPO_FLAG_CHANNELS_MUST_MATCH
    | XAPO_FLAG_FRAMERATE_MUST_MATCH
    | XAPO_FLAG_BITSPERSAMPLE_MUST_MATCH
    | XAPO_FLAG_BUFFERCOUNT_MUST_MATCH
    | XAPO_FLAG_INPLACE_SUPPORTED;

pub const XAPO_BUFFER_SILENT: u32 = 0;
pub const XAPO_BUFFER_VALID: u32 = 1;

pub const FXECHO_MIN_WETDRYMIX: f32 = 0.0;
pub const FXECHO_MAX_WETDRYMIX: f32 = 1.0;
pub const FXECHO_DEFAULT_WETDRYMIX: f32 = 0.5;
pub const FXECHO_MIN_FEEDBACK: f32 = 0.0;
pub const FXECHO_MAX_FEEDBACK: f32 = 1.0;
pub const FXECHO_DEFAULT_FEEDBACK: f32 = 0.5;
pub const FXECHO_MIN_DELAY: f32 = 1.0;
pub const FXECHO_MAX_DELAY: f32 = 2000.0;
pub const FXECHO_DEFAULT_DELAY: f32 = 500.0;

pub const IID_IXAPO: GUID = GUID::new(
    0xA410_B984,
    0x9839,
    0x4819,
    [0xA0, 0xBE, 0x28, 0x56, 0xAE, 0x6B, 0x3A, 0xDB],
);
pub const IID_IXAPO_PARAMETERS: GUID = GUID::new(
    0x26D9_5C66,
    0x80F2,
    0x499A,
    [0xAD, 0x54, 0x5A, 0xE7, 0xF0, 0x1C, 0x6D, 0x98],
);

// Modern (XAudio 2.8+) CLSIDs (xapofx.h)
pub const CLSID_FX_EQ: GUID = GUID::new(
    0xF5E0_1117,
    0xD6C4,
    0x485A,
    [0xA3, 0xF5, 0x69, 0x51, 0x96, 0xF3, 0xDB, 0xFA],
);
pub const CLSID_FX_MASTERING_LIMITER: GUID = GUID::new(
    0xC413_7916,
    0x2BE1,
    0x46FD,
    [0x85, 0x99, 0x44, 0x15, 0x36, 0xF4, 0x98, 0x56],
);
pub const CLSID_FX_REVERB: GUID = GUID::new(
    0x7D9A_CA56,
    0xCB68,
    0x4807,
    [0xB6, 0x32, 0xB1, 0x37, 0x35, 0x2E, 0x85, 0x96],
);
pub const CLSID_FX_ECHO: GUID = GUID::new(
    0x5039_D740,
    0xF736,
    0x449A,
    [0x84, 0xD3, 0xA5, 0x62, 0x02, 0x55, 0x7B, 0x87],
);

// Legacy DirectX SDK (XAPOFX 1.0..1.5 / XAudio 2.7) CLSIDs (xapofx.h)
pub const CLSID_FX_EQ_27: GUID = GUID::new(
    0xA90B_C001,
    0xE897,
    0xE897,
    [0x74, 0x39, 0x43, 0x55, 0x00, 0x00, 0x00, 0x00],
);
pub const CLSID_FX_MASTERING_LIMITER_27: GUID = GUID::new(
    0xA90B_C001,
    0xE897,
    0xE897,
    [0x74, 0x39, 0x43, 0x55, 0x00, 0x00, 0x00, 0x01],
);
pub const CLSID_FX_REVERB_27: GUID = GUID::new(
    0xA90B_C001,
    0xE897,
    0xE897,
    [0x74, 0x39, 0x43, 0x55, 0x00, 0x00, 0x00, 0x02],
);
pub const CLSID_FX_ECHO_27: GUID = GUID::new(
    0xA90B_C001,
    0xE897,
    0xE897,
    [0x74, 0x39, 0x43, 0x55, 0x00, 0x00, 0x00, 0x03],
);

// ============================================================================
// XAPO / FXEcho Win64 ABI Structures
// ============================================================================

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct XapoRegistrationProperties {
    pub clsid: GUID,
    pub friendly_name: [u16; XAPO_REGISTRATION_STRING_LENGTH],
    pub copyright_info: [u16; XAPO_REGISTRATION_STRING_LENGTH],
    pub major_version: u32,
    pub minor_version: u32,
    pub flags: u32,
    pub min_input_buffer_count: u32,
    pub max_input_buffer_count: u32,
    pub min_output_buffer_count: u32,
    pub max_output_buffer_count: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct XapoLockForProcessBufferParameters {
    pub format: *const WAVEFORMATEX,
    pub max_frame_count: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct XapoProcessBufferParameters {
    pub buffer: *mut c_void,
    pub buffer_flags: u32,
    pub valid_frame_count: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug)]
pub struct FxEchoParameters {
    pub wet_dry_mix: f32,
    pub feedback: f32,
    pub delay: f32,
}

impl Default for FxEchoParameters {
    fn default() -> Self {
        Self {
            wet_dry_mix: FXECHO_DEFAULT_WETDRYMIX,
            feedback: FXECHO_DEFAULT_FEEDBACK,
            delay: FXECHO_DEFAULT_DELAY,
        }
    }
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug)]
pub struct FxEchoInitData {
    pub max_delay: f32,
}

const _: () = assert!(std::mem::size_of::<XapoRegistrationProperties>() == 1068);
const _: () = assert!(std::mem::size_of::<XapoLockForProcessBufferParameters>() == 12);
const _: () = assert!(std::mem::size_of::<XapoProcessBufferParameters>() == 16);
const _: () = assert!(std::mem::size_of::<FxEchoParameters>() == 12);
const _: () = assert!(std::mem::size_of::<FxEchoInitData>() == 4);

// ============================================================================
// FXEcho Dual-Interface COM Object (exact CLSID_FXEcho = 5039d740-...-02557b87)
// ============================================================================

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if !x.is_finite() || x.abs() < 1e-20 {
        0.0
    } else {
        x
    }
}

fn write_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
    dst.fill(0);
    for (slot, unit) in dst.iter_mut().take(N.saturating_sub(1)).zip(s.encode_utf16()) {
        *slot = unit;
    }
}

fn make_float_wfx(channels: usize, sample_rate: u32) -> WAVEFORMATEX {
    let ch = channels.clamp(1, XAUDIO2_MAX_AUDIO_CHANNELS) as u16;
    let block_align = ch * 4;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: ch,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate.saturating_mul(block_align as u32),
        nBlockAlign: block_align,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

unsafe fn parse_xapo_float_format(ptr: *const WAVEFORMATEX) -> Result<(usize, u32), i32> {
    let wf = WaveFormat::from_ptr(ptr).map_err(|_| XAPO_E_FORMAT_UNSUPPORTED)?;
    if wf.sample != SampleType::F32
        || !(XAUDIO2_MIN_SAMPLE_RATE..=XAUDIO2_MAX_SAMPLE_RATE).contains(&wf.rate)
    {
        return Err(XAPO_E_FORMAT_UNSUPPORTED);
    }
    Ok((wf.channels as usize, wf.rate))
}

#[derive(Clone)]
struct DelayLine {
    buf: Vec<f32>,
    write_idx: usize,
}

impl DelayLine {
    fn new(max_samples: usize) -> Self {
        Self {
            buf: vec![0.0; max_samples.max(2)],
            write_idx: 0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write_idx = 0;
    }

    #[inline]
    fn write(&mut self, sample: f32) {
        self.buf[self.write_idx] = flush_denormal(sample);
        self.write_idx += 1;
        if self.write_idx >= self.buf.len() {
            self.write_idx = 0;
        }
    }

    #[inline]
    fn read_int(&self, delay_samples: usize) -> f32 {
        let len = self.buf.len();
        let d = delay_samples.min(len - 1);
        let idx = if self.write_idx >= d {
            self.write_idx - d
        } else {
            len + self.write_idx - d
        };
        self.buf[idx]
    }

    #[inline]
    fn read_frac(&self, delay_samples: f32) -> f32 {
        let len = self.buf.len();
        let max_d = (len - 2) as f32;
        let d = delay_samples.clamp(0.0, max_d);
        let d0 = d.floor() as usize;
        let frac = d - d0 as f32;
        let s0 = self.read_int(d0);
        let s1 = self.read_int(d0 + 1);
        s0 + (s1 - s0) * frac
    }
}

struct FxEchoState {
    max_delay_ms: f32,
    params: FxEchoParameters,
    sample_rate: u32,
    channels: usize,
    locked: bool,
    lines: Vec<DelayLine>,
    tail_frames_remaining: usize,
}

impl FxEchoState {
    fn new() -> Self {
        Self {
            max_delay_ms: FXECHO_MAX_DELAY,
            params: FxEchoParameters::default(),
            sample_rate: 48_000,
            channels: 2,
            locked: false,
            lines: Vec::new(),
            tail_frames_remaining: 0,
        }
    }

    fn configure(&mut self, sample_rate: u32, channels: usize) {
        self.sample_rate = sample_rate.max(XAUDIO2_MIN_SAMPLE_RATE);
        self.channels = channels.clamp(1, XAUDIO2_MAX_AUDIO_CHANNELS);
        let max_samples =
            ((self.max_delay_ms * 0.001 * (self.sample_rate as f32)).ceil() as usize) + 4;
        self.lines = (0..self.channels).map(|_| DelayLine::new(max_samples)).collect();
        self.tail_frames_remaining = 0;
    }

    fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
        self.tail_frames_remaining = 0;
    }

    fn set_max_delay(&mut self, max_delay_ms: f32) -> Result<(), i32> {
        if !max_delay_ms.is_finite()
            || !(FXECHO_MIN_DELAY..=FXECHO_MAX_DELAY).contains(&max_delay_ms)
        {
            return Err(E_INVALIDARG);
        }
        self.max_delay_ms = max_delay_ms;
        if self.params.delay > max_delay_ms {
            self.params.delay = max_delay_ms;
        }
        if !self.lines.is_empty() {
            let ch = self.lines.len();
            self.configure(self.sample_rate, ch);
        }
        Ok(())
    }

    fn validate_params(&self, p: &FxEchoParameters) -> bool {
        let wet = p.wet_dry_mix;
        let fb = p.feedback;
        let del = p.delay;
        wet.is_finite()
            && (FXECHO_MIN_WETDRYMIX..=FXECHO_MAX_WETDRYMIX).contains(&wet)
            && fb.is_finite()
            && (FXECHO_MIN_FEEDBACK..=FXECHO_MAX_FEEDBACK).contains(&fb)
            && del.is_finite()
            && (FXECHO_MIN_DELAY..=self.max_delay_ms).contains(&del)
    }

    fn process(&mut self, src: &[f32], dst: &mut [f32], ch: usize, frames: usize, in_silent: bool) -> bool {
        if frames == 0 || ch == 0 {
            return false;
        }
        if self.lines.len() != ch {
            self.configure(self.sample_rate, ch);
        }
        if in_silent && self.tail_frames_remaining == 0 {
            dst[..frames * ch].fill(0.0);
            return false;
        }

        let wet = self.params.wet_dry_mix.clamp(FXECHO_MIN_WETDRYMIX, FXECHO_MAX_WETDRYMIX);
        let dry = 1.0 - wet;
        let fb = self.params.feedback.clamp(FXECHO_MIN_FEEDBACK, FXECHO_MAX_FEEDBACK);
        let delay_ms = self.params.delay.clamp(FXECHO_MIN_DELAY, self.max_delay_ms);
        let delay_samples = (delay_ms * 0.001 * (self.sample_rate as f32)).max(1.0);

        let mut input_peak = 0.0f32;
        let mut out_peak = 0.0f32;

        for f in 0..frames {
            let base = f * ch;
            for c in 0..ch {
                let x = if in_silent {
                    0.0
                } else {
                    let v = src[base + c];
                    let v = if v.is_finite() { v } else { 0.0 };
                    input_peak = input_peak.max(v.abs());
                    v
                };
                let line = &mut self.lines[c];
                let delayed = line.read_frac(delay_samples);
                let out = dry * x + wet * delayed;
                let store = (x + delayed * fb).clamp(-16.0, 16.0);
                line.write(store);
                out_peak = out_peak.max(out.abs());
                dst[base + c] = out;
            }
        }

        let d_int = delay_samples.ceil() as usize;
        if input_peak > 1e-7 {
            let repeats = if fb <= 0.001 {
                1usize
            } else if fb >= 0.999 {
                32usize
            } else {
                ((-6.5 / fb.log10()).ceil() as usize).clamp(1, 32)
            };
            self.tail_frames_remaining = d_int.saturating_mul(repeats).saturating_add(64);
            true
        } else if out_peak > 1e-7 {
            self.tail_frames_remaining = self.tail_frames_remaining.saturating_sub(frames);
            true
        } else {
            self.tail_frames_remaining = self.tail_frames_remaining.saturating_sub(frames);
            self.tail_frames_remaining > 0
        }
    }
}

#[repr(C)]
struct FxEchoCom {
    xapo_vtbl: *const usize,
    params_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<FxEchoState>,
}

fn echo_xapo_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            echo_qi as *const () as usize,
            echo_add_ref as *const () as usize,
            echo_release as *const () as usize,
            echo_get_reg_props as *const () as usize,
            echo_is_input_supported as *const () as usize,
            echo_is_output_supported as *const () as usize,
            echo_initialize as *const () as usize,
            echo_reset as *const () as usize,
            echo_lock_for_process as *const () as usize,
            echo_unlock_for_process as *const () as usize,
            echo_process as *const () as usize,
            echo_calc_input_frames as *const () as usize,
            echo_calc_output_frames as *const () as usize,
        ])
    })
}

fn echo_params_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            echo_params_qi as *const () as usize,
            echo_params_add_ref as *const () as usize,
            echo_params_release as *const () as usize,
            echo_params_set as *const () as usize,
            echo_params_get as *const () as usize,
        ])
    })
}

impl FxEchoCom {
    fn alloc() -> *mut Self {
        Box::into_raw(Box::new(Self {
            xapo_vtbl: echo_xapo_vtable().as_ptr(),
            params_vtbl: echo_params_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            state: Mutex::new(FxEchoState::new()),
        }))
    }
}

#[inline]
unsafe fn echo_params_ptr(base: *mut FxEchoCom) -> *mut c_void {
    (base as *mut u8).add(std::mem::offset_of!(FxEchoCom, params_vtbl)) as *mut c_void
}

#[inline]
unsafe fn echo_from_params(this_params: *mut c_void) -> *mut FxEchoCom {
    if this_params.is_null() {
        return std::ptr::null_mut();
    }
    (this_params as *mut u8).sub(std::mem::offset_of!(FxEchoCom, params_vtbl)) as *mut FxEchoCom
}

unsafe fn echo_qi_common(base: *mut FxEchoCom, riid: *const GUID, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if base.is_null() {
        return E_NOINTERFACE;
    }
    let Some(iid) = GUID::read(riid) else {
        return E_POINTER;
    };
    let obj = &*base;
    if iid == IID_IUnknown || iid == IID_IXAPO {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        wr(ppv, base as *mut c_void);
        return S_OK;
    }
    if iid == IID_IXAPO_PARAMETERS {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        wr(ppv, echo_params_ptr(base));
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn echo_qi(
    this: *mut FxEchoCom,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    echo_qi_common(this, riid, ppv)
}

unsafe extern "win64" fn echo_add_ref(this: *mut FxEchoCom) -> u32 {
    if this.is_null() {
        return 0;
    }
    (&*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn echo_release(this: *mut FxEchoCom) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn echo_get_reg_props(
    this: *mut FxEchoCom,
    pp_props: *mut *mut XapoRegistrationProperties,
) -> i32 {
    if this.is_null() || pp_props.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_props);
    let mut friendly_name = [0u16; XAPO_REGISTRATION_STRING_LENGTH];
    let mut copyright_info = [0u16; XAPO_REGISTRATION_STRING_LENGTH];
    write_wide_fixed(&mut friendly_name, "FXEcho");
    write_wide_fixed(&mut copyright_info, "Builtin XAPOFX Echo");
    let props = XapoRegistrationProperties {
        clsid: CLSID_FX_ECHO,
        friendly_name,
        copyright_info,
        major_version: 1,
        minor_version: 5,
        flags: XAPOBASE_DEFAULT_FLAG,
        min_input_buffer_count: 1,
        max_input_buffer_count: 1,
        min_output_buffer_count: 1,
        max_output_buffer_count: 1,
    };
    let mem = crate::audio::com::co_alloc(std::mem::size_of::<XapoRegistrationProperties>())
        as *mut XapoRegistrationProperties;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    wr(mem, props);
    wr(pp_props, mem);
    S_OK
}

unsafe fn echo_check_format(
    this: *mut FxEchoCom,
    other: *const WAVEFORMATEX,
    requested: *const WAVEFORMATEX,
    pp_supported: *mut *mut WAVEFORMATEX,
) -> i32 {
    write_null_out(pp_supported);
    if this.is_null() || requested.is_null() {
        return E_POINTER;
    }
    let other_parsed = if other.is_null() {
        None
    } else {
        parse_xapo_float_format(other).ok()
    };
    let ok = match parse_xapo_float_format(requested) {
        Ok((req_ch, req_sr)) => match other_parsed {
            Some((o_ch, o_sr)) => req_ch == o_ch && req_sr == o_sr,
            None => true,
        },
        Err(_) => false,
    };
    if ok {
        return S_OK;
    }
    if !pp_supported.is_null() {
        let req_raw = rd(requested);
        let ch = other_parsed
            .map(|(c, _)| c)
            .unwrap_or_else(|| (req_raw.nChannels as usize).clamp(1, XAUDIO2_MAX_AUDIO_CHANNELS));
        let sr = other_parsed
            .map(|(_, s)| s)
            .unwrap_or_else(|| req_raw.nSamplesPerSec.clamp(XAUDIO2_MIN_SAMPLE_RATE, XAUDIO2_MAX_SAMPLE_RATE));
        let mem = crate::audio::com::co_alloc(std::mem::size_of::<WAVEFORMATEX>())
            as *mut WAVEFORMATEX;
        if !mem.is_null() {
            wr(mem, make_float_wfx(ch, sr));
            wr(pp_supported, mem);
        }
    }
    XAPO_E_FORMAT_UNSUPPORTED
}

unsafe extern "win64" fn echo_is_input_supported(
    this: *mut FxEchoCom,
    p_output: *const WAVEFORMATEX,
    p_req_input: *const WAVEFORMATEX,
    pp_supported: *mut *mut WAVEFORMATEX,
) -> i32 {
    echo_check_format(this, p_output, p_req_input, pp_supported)
}

unsafe extern "win64" fn echo_is_output_supported(
    this: *mut FxEchoCom,
    p_input: *const WAVEFORMATEX,
    p_req_output: *const WAVEFORMATEX,
    pp_supported: *mut *mut WAVEFORMATEX,
) -> i32 {
    echo_check_format(this, p_input, p_req_output, pp_supported)
}

unsafe extern "win64" fn echo_initialize(
    this: *mut FxEchoCom,
    p_data: *const c_void,
    byte_size: u32,
) -> i32 {
    if this.is_null() {
        return E_POINTER;
    }
    if p_data.is_null() && byte_size == 0 {
        return S_OK;
    }
    if p_data.is_null() || (byte_size as usize) < std::mem::size_of::<FxEchoInitData>() {
        return E_INVALIDARG;
    }
    let init = rd(p_data as *const FxEchoInitData);
    let mut st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.set_max_delay(init.max_delay) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn echo_reset(this: *mut FxEchoCom) {
    if this.is_null() {
        return;
    }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).reset();
}

unsafe extern "win64" fn echo_lock_for_process(
    this: *mut FxEchoCom,
    in_count: u32,
    p_in: *const XapoLockForProcessBufferParameters,
    out_count: u32,
    p_out: *const XapoLockForProcessBufferParameters,
) -> i32 {
    if this.is_null() || p_in.is_null() || p_out.is_null() {
        return E_POINTER;
    }
    if in_count != 1 || out_count != 1 {
        return E_INVALIDARG;
    }
    let in_p = rd(p_in);
    let out_p = rd(p_out);
    let Ok((in_ch, in_sr)) = parse_xapo_float_format(in_p.format) else {
        return XAPO_E_FORMAT_UNSUPPORTED;
    };
    let Ok((out_ch, out_sr)) = parse_xapo_float_format(out_p.format) else {
        return XAPO_E_FORMAT_UNSUPPORTED;
    };
    if in_sr != out_sr || in_ch != out_ch {
        return XAPO_E_FORMAT_UNSUPPORTED;
    }
    let mut st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.configure(in_sr, in_ch);
    st.locked = true;
    S_OK
}

unsafe extern "win64" fn echo_unlock_for_process(this: *mut FxEchoCom) {
    if this.is_null() {
        return;
    }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).locked = false;
}

unsafe extern "win64" fn echo_process(
    this: *mut FxEchoCom,
    in_count: u32,
    p_in: *const XapoProcessBufferParameters,
    out_count: u32,
    p_out: *mut XapoProcessBufferParameters,
    is_enabled: i32,
) {
    if this.is_null() || in_count == 0 || out_count == 0 || p_in.is_null() || p_out.is_null() {
        return;
    }
    let in_p = rd(p_in);
    let mut out_p = rd(p_out);
    let frames = in_p.valid_frame_count as usize;
    let in_silent = in_p.buffer_flags == XAPO_BUFFER_SILENT;
    let enabled = is_enabled != 0;

    let mut st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let ch = st.channels;
    let total = frames.saturating_mul(ch);

    let out_valid = if total == 0 || out_p.buffer.is_null() || (!in_silent && in_p.buffer.is_null()) {
        false
    } else if !enabled {
        let mut tmp = vec![0.0f32; total];
        if !in_silent {
            for i in 0..total {
                tmp[i] = rd((in_p.buffer as *const f32).add(i));
            }
        }
        for i in 0..total {
            wr((out_p.buffer as *mut f32).add(i), tmp[i]);
        }
        !in_silent
    } else {
        // Read unaligned safely into temporary buffers so guest pointers need not be 4-byte aligned.
        let mut src_vec = vec![0.0f32; total];
        if !in_silent {
            for i in 0..total {
                src_vec[i] = rd((in_p.buffer as *const f32).add(i));
            }
        }
        let mut dst_vec = vec![0.0f32; total];
        let valid = st.process(&src_vec, &mut dst_vec, ch, frames, in_silent);
        for i in 0..total {
            wr((out_p.buffer as *mut f32).add(i), dst_vec[i]);
        }
        valid
    };

    out_p.valid_frame_count = in_p.valid_frame_count;
    out_p.buffer_flags = if out_valid {
        XAPO_BUFFER_VALID
    } else {
        XAPO_BUFFER_SILENT
    };
    wr(p_out, out_p);
}

unsafe extern "win64" fn echo_calc_input_frames(_this: *mut FxEchoCom, output_frames: u32) -> u32 {
    output_frames
}

unsafe extern "win64" fn echo_calc_output_frames(_this: *mut FxEchoCom, input_frames: u32) -> u32 {
    input_frames
}

unsafe extern "win64" fn echo_params_qi(
    this_params: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    echo_qi_common(echo_from_params(this_params), riid, ppv)
}

unsafe extern "win64" fn echo_params_add_ref(this_params: *mut c_void) -> u32 {
    echo_add_ref(echo_from_params(this_params))
}

unsafe extern "win64" fn echo_params_release(this_params: *mut c_void) -> u32 {
    echo_release(echo_from_params(this_params))
}

unsafe extern "win64" fn echo_params_set(
    this_params: *mut c_void,
    p_params: *const c_void,
    byte_size: u32,
) {
    let base = echo_from_params(this_params);
    if base.is_null()
        || p_params.is_null()
        || (byte_size as usize) != std::mem::size_of::<FxEchoParameters>()
    {
        return;
    }
    let p = rd(p_params as *const FxEchoParameters);
    let mut st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.validate_params(&p) {
        st.params = p;
    }
}

unsafe extern "win64" fn echo_params_get(
    this_params: *mut c_void,
    p_params: *mut c_void,
    byte_size: u32,
) {
    let base = echo_from_params(this_params);
    if base.is_null()
        || p_params.is_null()
        || (byte_size as usize) != std::mem::size_of::<FxEchoParameters>()
    {
        return;
    }
    let st = (&*base).state.lock().unwrap_or_else(|e| e.into_inner());
    wr(p_params as *mut FxEchoParameters, st.params);
}

// ============================================================================
// Internal Factory Helper & Exported `CreateFX`
// ============================================================================

/// Check whether `guid` is one of the 8 XAPOFX builtin CLSIDs (2.7 or 2.8+).
pub(crate) fn is_xapofx_clsid(guid: &GUID) -> bool {
    *guid == CLSID_FX_EQ
        || *guid == CLSID_FX_EQ_27
        || *guid == CLSID_FX_MASTERING_LIMITER
        || *guid == CLSID_FX_MASTERING_LIMITER_27
        || *guid == CLSID_FX_REVERB
        || *guid == CLSID_FX_REVERB_27
        || *guid == CLSID_FX_ECHO
        || *guid == CLSID_FX_ECHO_27
}

/// True if `clsid` is a built-in XAPOFX COM effect class.
pub(crate) fn is_xapofx_com_clsid(clsid: &Guid) -> bool {
    is_xapofx_clsid(&clsid.to_win_guid())
}

/// COM class factory entrypoint wired into `ole32!CoCreateInstance` for XAPOFX CLSIDs.
pub(crate) unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if !is_xapofx_com_clsid(clsid) {
        return None;
    }
    if !outer.is_null() {
        return Some(0x8004_0110u32 as HRESULT); // CLASS_E_NOAGGREGATION
    }
    Some(create_fx_com_instance(clsid, iid, out))
}

/// COM class factory helper for wiring XAPOFX CLSIDs into `ole32::CoCreateInstance`.
pub(crate) unsafe fn create_fx_com_instance(
    clsid: &Guid,
    riid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let win_clsid = clsid.to_win_guid();
    if !is_xapofx_clsid(&win_clsid) {
        return 0x8004_0154u32 as HRESULT; // REGDB_E_CLASSNOTREG
    }
    let mut raw: usize = 0;
    let hr = create_fx_builtin(&win_clsid, &mut raw);
    if hr < 0 || raw == 0 {
        return hr;
    }
    let qi_hr = com_call_qi(raw as *mut c_void, riid, ppv);
    com_call_release(raw as *mut c_void);
    qi_hr
}

unsafe fn create_fx_builtin(guid: &GUID, ppv: *mut usize) -> HRESULT {
    if *guid == CLSID_FX_ECHO || *guid == CLSID_FX_ECHO_27 {
        let obj = FxEchoCom::alloc();
        wr(ppv, obj as usize);
        return S_OK;
    }
    // Delegate FXEQ, FXMasteringLimiter, and FXReverb to xaudio2_9redist::CreateFX with
    // explicit (0, 0) init parameters so XAudio2 voices can take the builtin DSP fast-path.
    crate::misc::xaudio2_9redist::CreateFX(guid as *const GUID as *const u8, ppv, 0, 0)
}

/// `HRESULT CDECL CreateFX(REFCLSID clsid, IUnknown **pEffect)` (XAPOFX 1.1..1.5 ABI).
pub unsafe extern "win64" fn CreateFX(clsid: *const u8, ppv: *mut usize) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    wr(ppv, 0);
    if clsid.is_null() {
        return E_POINTER;
    }
    let guid = rd(clsid as *const GUID);
    let iid_unk = Guid::from_win_guid(IID_IUnknown);
    let mut out_ptr: *mut c_void = std::ptr::null_mut();
    if is_xapofx_clsid(&guid) {
        let g = Guid::from_win_guid(guid);
        let hr = create_fx_com_instance(&g, &iid_unk, &mut out_ptr);
        if hr >= 0 {
            wr(ppv, out_ptr as usize);
        }
        return hr;
    }
    // Wine xapofx.c falls back to CoCreateInstance for arbitrary registered COM effects.
    let hr = crate::misc::ole32::CoCreateInstance(
        clsid,
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        (&iid_unk as *const Guid).cast::<u8>(),
        &mut out_ptr,
    );
    if hr >= 0 {
        wr(ppv, out_ptr as usize);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;

    #[repr(C, packed)]
    #[derive(Clone, Copy)]
    struct FxEqParams {
        f0: f32, g0: f32, b0: f32,
        f1: f32, g1: f32, b1: f32,
        f2: f32, g2: f32, b2: f32,
        f3: f32, g3: f32, b3: f32,
    }

    #[repr(C, packed)]
    #[derive(Clone, Copy)]
    struct FxLimiterParams {
        release: u32,
        loudness: u32,
    }

    #[repr(C, packed)]
    #[derive(Clone, Copy)]
    struct FxReverbParams {
        diffusion: f32,
        room_size: f32,
    }

    unsafe fn exercise_xapo_lifecycle(clsid: &GUID, expected_clsid: &GUID) -> (*mut c_void, *mut c_void) {
        let mut unk_raw: usize = 0;
        let hr = CreateFX(clsid as *const GUID as *const u8, &mut unk_raw);
        assert_eq!(hr, S_OK, "CreateFX failed");
        assert_ne!(unk_raw, 0);

        let unk = unk_raw as *mut c_void;
        let mut xapo: *mut c_void = std::ptr::null_mut();
        let mut params: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(unk, &Guid::from_win_guid(IID_IXAPO), &mut xapo), S_OK);
        assert_eq!(com_call_qi(unk, &Guid::from_win_guid(IID_IXAPO_PARAMETERS), &mut params), S_OK);
        assert!(!xapo.is_null() && !params.is_null());

        // Check GetRegistrationProperties (slot 3).
        let mut props_ptr: *mut XapoRegistrationProperties = std::ptr::null_mut();
        let hr_props = com_call_slot_raw(xapo, 3, &[&mut props_ptr as *mut _ as u64]).unwrap() as i32;
        assert_eq!(hr_props, S_OK);
        assert!(!props_ptr.is_null());
        let props = rd(props_ptr);
        assert_eq!({ props.clsid }, *expected_clsid);
        crate::misc::ole32::CoTaskMemFree(props_ptr as *mut c_void);

        // Check IsInputFormatSupported (slot 4) & IsOutputFormatSupported (slot 5).
        let wfx_f32 = make_float_wfx(2, 48_000);
        let hr_in = com_call_slot_raw(xapo, 4, &[0, &wfx_f32 as *const _ as u64, 0]).unwrap() as i32;
        assert_eq!(hr_in, S_OK);
        let hr_out = com_call_slot_raw(xapo, 5, &[&wfx_f32 as *const _ as u64, &wfx_f32 as *const _ as u64, 0]).unwrap() as i32;
        assert_eq!(hr_out, S_OK);

        // LockForProcess (slot 8).
        let lock_p = XapoLockForProcessBufferParameters {
            format: &wfx_f32,
            max_frame_count: 512,
        };
        let hr_lock = com_call_slot_raw(
            xapo,
            8,
            &[1, &lock_p as *const _ as u64, 1, &lock_p as *const _ as u64],
        )
        .unwrap() as i32;
        assert_eq!(hr_lock, S_OK);

        // Release initial ref; caller owns `xapo` and `params`.
        com_call_release(unk);
        (xapo, params)
    }

    unsafe fn run_process(xapo: *mut c_void, buf: &mut [f32], frames: u32, enabled: bool) -> u32 {
        let in_p = XapoProcessBufferParameters {
            buffer: buf.as_mut_ptr() as *mut c_void,
            buffer_flags: XAPO_BUFFER_VALID,
            valid_frame_count: frames,
        };
        let mut out_p = XapoProcessBufferParameters {
            buffer: buf.as_mut_ptr() as *mut c_void,
            buffer_flags: XAPO_BUFFER_VALID,
            valid_frame_count: frames,
        };
        com_call_slot_raw(
            xapo,
            10,
            &[
                1,
                &in_p as *const _ as u64,
                1,
                &mut out_p as *mut _ as u64,
                if enabled { 1 } else { 0 },
            ],
        );
        out_p.buffer_flags
    }

    #[test]
    fn create_fx_all_four_effects_and_dsp_processing() {
        unsafe {
            // 1. FXEQ (both 2.7 and 2.8+ CLSIDs): boost low band and verify signal energy changes.
            for clsid in [&CLSID_FX_EQ, &CLSID_FX_EQ_27] {
                let (xapo, params) = exercise_xapo_lifecycle(clsid, &CLSID_FX_EQ);
                let eq = FxEqParams {
                    f0: 100.0, g0: 4.0, b0: 1.0,
                    f1: 800.0, g1: 1.0, b1: 1.0,
                    f2: 2000.0, g2: 1.0, b2: 1.0,
                    f3: 10_000.0, g3: 1.0, b3: 1.0,
                };
                com_call_slot_raw(params, 3, &[&eq as *const _ as u64, std::mem::size_of::<FxEqParams>() as u64]);
                let mut got = FxEqParams {
                    f0: 0.0, g0: 0.0, b0: 0.0, f1: 0.0, g1: 0.0, b1: 0.0,
                    f2: 0.0, g2: 0.0, b2: 0.0, f3: 0.0, g3: 0.0, b3: 0.0,
                };
                com_call_slot_raw(params, 4, &[&mut got as *mut _ as u64, std::mem::size_of::<FxEqParams>() as u64]);
                assert!((got.g0 - 4.0).abs() < 1e-5);

                let mut buf = vec![0.0f32; 512];
                for f in 0..256 {
                    let s = 0.25 * (2.0 * std::f32::consts::PI * 100.0 * (f as f32) / 48_000.0).sin();
                    buf[f * 2] = s;
                    buf[f * 2 + 1] = s;
                }
                let in_peak: f32 = buf.iter().map(|v| v.abs()).fold(0.0, f32::max);
                assert_eq!(run_process(xapo, &mut buf, 256, true), XAPO_BUFFER_VALID);
                let out_peak: f32 = buf.iter().map(|v| v.abs()).fold(0.0, f32::max);
                assert!(out_peak > in_peak * 1.5, "FXEQ should boost 100 Hz band ({out_peak} vs {in_peak})");

                com_call_slot_raw(xapo, 9, &[]);
                com_call_release(params);
                com_call_release(xapo);
            }

            // 2. FXMasteringLimiter: clamp loud peaks below ceiling.
            for clsid in [&CLSID_FX_MASTERING_LIMITER, &CLSID_FX_MASTERING_LIMITER_27] {
                let (xapo, params) = exercise_xapo_lifecycle(clsid, &CLSID_FX_MASTERING_LIMITER);
                let lim = FxLimiterParams { release: 6, loudness: 500 }; // ceiling = 0.5
                com_call_slot_raw(params, 3, &[&lim as *const _ as u64, std::mem::size_of::<FxLimiterParams>() as u64]);
                let mut buf = vec![2.0f32; 128];
                assert_eq!(run_process(xapo, &mut buf, 64, true), XAPO_BUFFER_VALID);
                assert!(buf.iter().all(|&v| v.abs() <= 0.501), "Limiter must clamp <= 0.5");
                com_call_slot_raw(xapo, 9, &[]);
                com_call_release(params);
                com_call_release(xapo);
            }

            // 3. FXReverb: impulse produces non-zero reverb tail.
            for clsid in [&CLSID_FX_REVERB, &CLSID_FX_REVERB_27] {
                let (xapo, params) = exercise_xapo_lifecycle(clsid, &CLSID_FX_REVERB);
                let rev = FxReverbParams { diffusion: 0.9, room_size: 0.8 };
                com_call_slot_raw(params, 3, &[&rev as *const _ as u64, std::mem::size_of::<FxReverbParams>() as u64]);
                let mut buf = vec![0.0f32; 1024];
                buf[0] = 1.0;
                buf[1] = 1.0;
                assert_eq!(run_process(xapo, &mut buf, 512, true), XAPO_BUFFER_VALID);
                let mut tail = vec![0.0f32; 1024];
                let tail_flags = run_process(xapo, &mut tail, 512, true);
                assert_eq!(tail_flags, XAPO_BUFFER_VALID);
                assert!(tail.iter().any(|&v| v.abs() > 1e-4), "FXReverb should produce decaying tail");
                com_call_slot_raw(xapo, 9, &[]);
                com_call_release(params);
                com_call_release(xapo);
            }

            // 4. FXEcho (exact MS CLSID ...7B87 and legacy 2.7 CLSID): impulse repeats at delay offset.
            for clsid in [&CLSID_FX_ECHO, &CLSID_FX_ECHO_27] {
                let (xapo, params) = exercise_xapo_lifecycle(clsid, &CLSID_FX_ECHO);
                let init = FxEchoInitData { max_delay: 100.0 };
                let hr_init = com_call_slot_raw(xapo, 6, &[&init as *const _ as u64, 4]).unwrap() as i32;
                assert_eq!(hr_init, S_OK);
                // 1 ms delay at 48 kHz = 48 frames.
                let echo_p = FxEchoParameters { wet_dry_mix: 0.5, feedback: 0.5, delay: 1.0 };
                com_call_slot_raw(params, 3, &[&echo_p as *const _ as u64, std::mem::size_of::<FxEchoParameters>() as u64]);
                let mut got_p = FxEchoParameters { wet_dry_mix: 0.0, feedback: 0.0, delay: 0.0 };
                com_call_slot_raw(params, 4, &[&mut got_p as *mut _ as u64, std::mem::size_of::<FxEchoParameters>() as u64]);
                assert!((got_p.delay - 1.0).abs() < 1e-5);

                let mut buf = vec![0.0f32; 256 * 2];
                buf[0] = 1.0;
                buf[1] = 1.0;
                assert_eq!(run_process(xapo, &mut buf, 256, true), XAPO_BUFFER_VALID);
                // Dry impulse at frame 0 = 0.5; first echo at frame 48 = 0.5; second echo at frame 96 = 0.25.
                assert!((buf[0] - 0.5).abs() < 1e-4);
                assert!((buf[48 * 2] - 0.5).abs() < 1e-3, "expected echo at frame 48, got {}", buf[48 * 2]);
                assert!((buf[96 * 2] - 0.25).abs() < 1e-3, "expected feedback echo at frame 96, got {}", buf[96 * 2]);

                // Reset clears delay line.
                com_call_slot_raw(xapo, 7, &[]);
                let mut quiet = vec![0.0f32; 128 * 2];
                let in_s = XapoProcessBufferParameters {
                    buffer: quiet.as_mut_ptr() as *mut c_void,
                    buffer_flags: XAPO_BUFFER_SILENT,
                    valid_frame_count: 128,
                };
                let mut out_s = XapoProcessBufferParameters {
                    buffer: quiet.as_mut_ptr() as *mut c_void,
                    buffer_flags: XAPO_BUFFER_VALID,
                    valid_frame_count: 128,
                };
                com_call_slot_raw(xapo, 10, &[1, &in_s as *const _ as u64, 1, &mut out_s as *mut _ as u64, 1]);
                assert_eq!({ out_s.buffer_flags }, XAPO_BUFFER_SILENT);

                com_call_slot_raw(xapo, 9, &[]);
                com_call_release(params);
                com_call_release(xapo);
            }
        }
    }

    #[test]
    fn error_paths_and_com_factory() {
        unsafe {
            assert_eq!(CreateFX(std::ptr::null(), std::ptr::null_mut()), E_POINTER);
            let mut out = 0xDEADusize;
            assert_eq!(CreateFX(std::ptr::null(), &mut out), E_POINTER);
            assert_eq!(out, 0);

            let unknown = GUID::new(0x1111_2222, 0x3333, 0x4444, [1, 2, 3, 4, 5, 6, 7, 8]);
            let hr = CreateFX(&unknown as *const GUID as *const u8, &mut out);
            assert!(hr < 0);
            assert_eq!(out, 0);

            // Direct COM factory helper roundtrip.
            let mut iface: *mut c_void = std::ptr::null_mut();
            let hr_com = create_fx_com_instance(
                &Guid::from_win_guid(CLSID_FX_ECHO),
                &Guid::from_win_guid(IID_IXAPO_PARAMETERS),
                &mut iface,
            );
            assert_eq!(hr_com, S_OK);
            assert!(!iface.is_null());
            com_call_release(iface);
        }
    }
}
