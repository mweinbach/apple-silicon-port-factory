// Ported from Wine 11.23 dlls/hrtfapo/ and include/hrtfapoapi.idl (LGPL-2.1-or-later)

//! `hrtfapo.dll`: Windows Head-Related Transfer Function (HRTF) spatialization XAPO.
//!
//! Exports:
//! - `CreateHrtfApo`
//! - `CreateHrtfApoWithDatasetType`
//! - `GetHrtfEngineMinFrameCount`
//! - `IsHrtfApoAvailable`
//! - `CreateHrtfEngineFactory`
//!
//! Returns a dual-interface COM object implementing both `IXAPO` (13 vtable slots) and
//! `IXAPOHrtfParameters` (7 vtable slots, with `SetSourceGain` wrapped via `win64_bridge!`)
//! performing real mono-48kHz to stereo-48kHz binaural HRTF processing (ITD delay line,
//! ILD + head-shadow low-pass filtering, distance decay, directivity patterns, and
//! environment room reflections).

use crate::audio::com::{co_alloc, GUID, IID_IUnknown};
use crate::audio::format::{SampleType, WaveFormat, WAVEFORMATEX, WAVE_FORMAT_IEEE_FLOAT};
use crate::com::{register_vtable, write_null_out};
use crate::misc::xapofx1_5::{
    XapoLockForProcessBufferParameters, XapoProcessBufferParameters, XapoRegistrationProperties,
    IID_IXAPO, XAPO_BUFFER_SILENT, XAPO_BUFFER_VALID,
};
use crate::strings::{rd, wr};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK, TRUE,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Constants, IIDs & Win64 ABI Structures (hrtfapoapi.idl)
// ============================================================================

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const XAPO_E_FORMAT_UNSUPPORTED: HRESULT = 0x8897_0001u32 as i32;

const HRTF_SAMPLE_RATE: u32 = 48_000;
const HRTF_MIN_FRAME_COUNT: u32 = 1024;
pub const HRTF_MAX_GAIN_LIMIT: f32 = 12.0;
pub const HRTF_MIN_GAIN_LIMIT: f32 = -96.0;
pub const HRTF_MIN_UNITY_GAIN_DISTANCE: f32 = 0.05;
pub const HRTF_DEFAULT_UNITY_GAIN_DISTANCE: f32 = 1.0;

pub const IID_IXAPOHRTF_PARAMETERS: GUID = GUID::new(
    0x15b3_cd66,
    0xe9de,
    0x4464,
    [0xb6, 0xe6, 0x2b, 0xc3, 0xcf, 0x63, 0xd4, 0x55],
);

const CLSID_HRTF_APO: GUID = GUID::new(
    0xa53a_f4b7,
    0x7c53,
    0x4a5e,
    [0x92, 0x9c, 0x6c, 0x41, 0x68, 0x9b, 0x90, 0x51],
);

pub const HRTF_DIRECTIVITY_OMNI: u32 = 0;
pub const HRTF_DIRECTIVITY_CARDIOID: u32 = 1;
pub const HRTF_DIRECTIVITY_CONE: u32 = 2;

pub const HRTF_ENV_SMALL: u32 = 0;
pub const HRTF_ENV_MEDIUM: u32 = 1;
pub const HRTF_ENV_LARGE: u32 = 2;
pub const HRTF_ENV_OUTDOORS: u32 = 3;

pub const HRTF_DECAY_NATURAL: u32 = 0;
pub const HRTF_DECAY_CUSTOM: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HrtfPosition {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Default for HrtfPosition {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, z: -1.0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HrtfOrientation {
    pub element: [f32; 9],
}

impl Default for HrtfOrientation {
    fn default() -> Self {
        Self {
            element: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HrtfDirectivity {
    pub r#type: u32,
    pub scaling: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HrtfDirectivityCardioid {
    pub directivity: HrtfDirectivity,
    pub order: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HrtfDirectivityCone {
    pub directivity: HrtfDirectivity,
    pub inner_angle: f32,
    pub outer_angle: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HrtfDistanceDecay {
    pub r#type: u32,
    pub max_gain: f32,
    pub min_gain: f32,
    pub unity_gain_distance: f32,
    pub cutoff_distance: f32,
}

impl Default for HrtfDistanceDecay {
    fn default() -> Self {
        Self {
            r#type: HRTF_DECAY_NATURAL,
            max_gain: HRTF_MAX_GAIN_LIMIT,
            min_gain: HRTF_MIN_GAIN_LIMIT,
            unity_gain_distance: HRTF_DEFAULT_UNITY_GAIN_DISTANCE,
            cutoff_distance: f32::MAX,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HrtfApoInit {
    pub distance_decay: *const HrtfDistanceDecay,
    pub directivity: *const HrtfDirectivity,
}

const _: () = assert!(std::mem::size_of::<HrtfPosition>() == 12);
const _: () = assert!(std::mem::size_of::<HrtfOrientation>() == 36);
const _: () = assert!(std::mem::size_of::<HrtfDistanceDecay>() == 20);
const _: () = assert!(std::mem::size_of::<HrtfApoInit>() == 16);

// ============================================================================
// Binaural HRTF DSP State
// ============================================================================

#[derive(Clone)]
enum DirectivityConfig {
    Omni,
    Cardioid { scaling: f32, order: f32 },
    Cone { scaling: f32, inner_angle: f32, outer_angle: f32 },
}

struct HrtfState {
    dataset_type: u32,
    decay: HrtfDistanceDecay,
    directivity: DirectivityConfig,
    position: HrtfPosition,
    orientation: HrtfOrientation,
    source_gain_db: f32,
    environment: u32,
    locked: bool,
    // ITD delay buffer (mono input history) + simple per-ear head-shadow 1-pole LP state
    delay_buf: Vec<f32>,
    write_pos: usize,
    lp_left: f32,
    lp_right: f32,
    // Early room reflection ring buffer
    refl_buf: Vec<f32>,
    refl_pos: usize,
}

impl HrtfState {
    fn new(decay: HrtfDistanceDecay, directivity: DirectivityConfig, dataset_type: u32) -> Self {
        Self {
            dataset_type,
            decay,
            directivity,
            position: HrtfPosition::default(),
            orientation: HrtfOrientation::default(),
            source_gain_db: 0.0,
            environment: HRTF_ENV_SMALL,
            locked: false,
            delay_buf: vec![0.0; 128],
            write_pos: 0,
            lp_left: 0.0,
            lp_right: 0.0,
            refl_buf: vec![0.0; 2048],
            refl_pos: 0,
        }
    }

    fn reset(&mut self) {
        self.delay_buf.fill(0.0);
        self.write_pos = 0;
        self.lp_left = 0.0;
        self.lp_right = 0.0;
        self.refl_buf.fill(0.0);
        self.refl_pos = 0;
    }

    fn db_to_linear(db: f32) -> f32 {
        if db <= HRTF_MIN_GAIN_LIMIT {
            0.0
        } else {
            10.0f32.powf(db / 20.0)
        }
    }

    fn compute_spatial_params(&self) -> (f32, f32, f32, f32, f32, f32, usize, f32) {
        let px = self.position.x;
        let py = self.position.y;
        let pz = self.position.z;
        let dist = (px * px + py * py + pz * pz).sqrt();

        // Distance attenuation
        let dist_gain = if dist > self.decay.cutoff_distance {
            0.0
        } else {
            let d = dist.max(HRTF_MIN_UNITY_GAIN_DISTANCE);
            let unity = self.decay.unity_gain_distance.max(HRTF_MIN_UNITY_GAIN_DISTANCE);
            let db = match self.decay.r#type {
                HRTF_DECAY_CUSTOM => {
                    let ratio = (unity / d).max(1e-6);
                    let raw_db = 20.0 * ratio.log10();
                    raw_db.clamp(self.decay.min_gain, self.decay.max_gain)
                }
                _ => {
                    let ratio = (unity / d).max(1e-6);
                    (20.0 * ratio.log10()).clamp(HRTF_MIN_GAIN_LIMIT, HRTF_MAX_GAIN_LIMIT)
                }
            };
            Self::db_to_linear(db)
        };

        // Source directivity (relative to source forward axis = -Z column of orientation)
        let dir_gain = if dist > 1e-5 {
            let to_listener = [-px / dist, -py / dist, -pz / dist];
            // Row-major orientation: local -Z axis
            let fwd = [
                -self.orientation.element[2],
                -self.orientation.element[5],
                -self.orientation.element[8],
            ];
            let fwd_len = (fwd[0] * fwd[0] + fwd[1] * fwd[1] + fwd[2] * fwd[2]).sqrt().max(1e-6);
            let cos_theta = ((to_listener[0] * fwd[0]
                + to_listener[1] * fwd[1]
                + to_listener[2] * fwd[2])
                / fwd_len)
                .clamp(-1.0, 1.0);
            match self.directivity {
                DirectivityConfig::Omni => 1.0,
                DirectivityConfig::Cardioid { scaling, order } => {
                    let s = scaling.clamp(0.0, 1.0);
                    let pattern = (0.5 * (1.0 + cos_theta)).max(0.0).powf(order.max(0.01));
                    (1.0 - s) + s * pattern
                }
                DirectivityConfig::Cone { scaling, inner_angle, outer_angle } => {
                    let angle = cos_theta.acos() * 2.0;
                    let s = scaling.clamp(0.0, 1.0);
                    if angle <= inner_angle {
                        1.0
                    } else if angle >= outer_angle || outer_angle <= inner_angle {
                        1.0 - s
                    } else {
                        let t = (angle - inner_angle) / (outer_angle - inner_angle);
                        1.0 - s * t
                    }
                }
            }
        } else {
            1.0
        };

        let master_gain = dist_gain * dir_gain * Self::db_to_linear(self.source_gain_db);

        // Azimuth: +X = right ear, -X = left ear (right-handed coordinate system in HRTF APO)
        let az = if dist > 1e-5 { (px / dist).clamp(-1.0, 1.0) } else { 0.0 };
        // Elevation subtle coloration
        let elev = if dist > 1e-5 { (py / dist).clamp(-1.0, 1.0) } else { 0.0 };

        // ILD gains (constant power panning + head shadow)
        let pan_angle = (az + 1.0) * std::f32::consts::FRAC_PI_4; // 0 = full left, pi/2 = full right
        let gain_l = master_gain * pan_angle.cos();
        let gain_r = master_gain * pan_angle.sin();

        // ITD delay in samples (max ~0.65ms at 48kHz ≈ 31 samples)
        let max_itd = 31.0f32;
        let delay_l = if az > 0.0 { az * max_itd } else { 0.0 };
        let delay_r = if az < 0.0 { -az * max_itd } else { 0.0 };

        // Head-shadow 1-pole LP alpha (1.0 = bypass, lower = darker for occluded ear)
        let shadow_l = (1.0 - az.max(0.0) * 0.65 + elev * 0.08).clamp(0.2, 1.0);
        let shadow_r = (1.0 - (-az).max(0.0) * 0.65 + elev * 0.08).clamp(0.2, 1.0);

        // Environment reflection tap (delay samples, wet gain)
        let (refl_delay, refl_gain) = match self.environment {
            HRTF_ENV_SMALL => (380usize, 0.14f32),
            HRTF_ENV_MEDIUM => (760usize, 0.18f32),
            HRTF_ENV_LARGE => (1440usize, 0.22f32),
            _ => (0usize, 0.0f32), // Outdoors
        };

        (gain_l, gain_r, delay_l, delay_r, shadow_l, shadow_r, refl_delay, refl_gain)
    }

    fn read_delay_frac(&self, delay: f32) -> f32 {
        let len = self.delay_buf.len();
        let d = delay.clamp(0.0, (len - 2) as f32);
        let d0 = d.floor() as usize;
        let frac = d - d0 as f32;
        let i0 = (self.write_pos + len - 1 - d0) % len;
        let i1 = (self.write_pos + len - 2 - d0) % len;
        self.delay_buf[i0] + (self.delay_buf[i1] - self.delay_buf[i0]) * frac
    }

    fn process_frames(&mut self, src: &[f32], dst_stereo: &mut [f32], frames: usize, in_silent: bool) -> bool {
        let _ = self.dataset_type;
        if frames == 0 {
            return false;
        }
        let (gain_l, gain_r, delay_l, delay_r, shadow_l, shadow_r, refl_delay, refl_gain) =
            self.compute_spatial_params();
        let mut peak = 0.0f32;
        let dlen = self.delay_buf.len();
        let rlen = self.refl_buf.len();

        for f in 0..frames {
            let x = if in_silent {
                0.0
            } else {
                let v = src[f];
                if v.is_finite() { v } else { 0.0 }
            };
            self.delay_buf[self.write_pos] = x;
            self.write_pos = (self.write_pos + 1) % dlen;

            let dl = self.read_delay_frac(delay_l) * gain_l;
            let dr = self.read_delay_frac(delay_r) * gain_r;

            self.lp_left += shadow_l * (dl - self.lp_left);
            self.lp_right += shadow_r * (dr - self.lp_right);

            let refl = if refl_delay > 0 {
                let r_idx = (self.refl_pos + rlen - refl_delay) % rlen;
                let r = self.refl_buf[r_idx] * refl_gain;
                self.refl_buf[self.refl_pos] = x * (gain_l + gain_r) * 0.5 + r * 0.35;
                self.refl_pos = (self.refl_pos + 1) % rlen;
                r
            } else {
                0.0
            };

            let out_l = self.lp_left + refl;
            let out_r = self.lp_right + refl;
            peak = peak.max(out_l.abs()).max(out_r.abs());
            dst_stereo[f * 2] = out_l;
            dst_stereo[f * 2 + 1] = out_r;
        }

        peak > 1e-7
    }
}

// ============================================================================
// Dual-Interface COM Object (`IXAPO` + `IXAPOHrtfParameters`)
// ============================================================================

#[repr(C)]
struct HrtfApoCom {
    xapo_vtbl: *const usize,
    params_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<HrtfState>,
}

fn hrtf_xapo_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            hrtf_qi as *const () as usize,
            hrtf_add_ref as *const () as usize,
            hrtf_release as *const () as usize,
            hrtf_get_reg_props as *const () as usize,
            hrtf_is_input_supported as *const () as usize,
            hrtf_is_output_supported as *const () as usize,
            hrtf_initialize as *const () as usize,
            hrtf_reset as *const () as usize,
            hrtf_lock_for_process as *const () as usize,
            hrtf_unlock_for_process as *const () as usize,
            hrtf_process as *const () as usize,
            hrtf_calc_input_frames as *const () as usize,
            hrtf_calc_output_frames as *const () as usize,
        ])
    })
}

fn hrtf_params_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            hrtf_params_qi as *const () as usize,
            hrtf_params_add_ref as *const () as usize,
            hrtf_params_release as *const () as usize,
            hrtf_set_source_position as *const () as usize,
            hrtf_set_source_orientation as *const () as usize,
            crate::bridge_entry!(hrtf_set_source_gain_impl) as usize,
            hrtf_set_environment as *const () as usize,
        ])
    })
}

#[inline]
unsafe fn hrtf_params_ptr(base: *mut HrtfApoCom) -> *mut c_void {
    (base as *mut u8).add(std::mem::offset_of!(HrtfApoCom, params_vtbl)) as *mut c_void
}

#[inline]
unsafe fn hrtf_from_params(p: *mut c_void) -> *mut HrtfApoCom {
    if p.is_null() {
        std::ptr::null_mut()
    } else {
        (p as *mut u8).sub(std::mem::offset_of!(HrtfApoCom, params_vtbl)) as *mut HrtfApoCom
    }
}

unsafe fn hrtf_qi_common(base: *mut HrtfApoCom, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if base.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = GUID::read(riid) else {
        return E_POINTER;
    };
    let obj = &*base;
    if iid == IID_IUnknown || iid == IID_IXAPO {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        wr(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IXAPOHRTF_PARAMETERS {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        wr(ppv, hrtf_params_ptr(base));
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn hrtf_qi(
    this: *mut HrtfApoCom,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    hrtf_qi_common(this, riid, ppv)
}

unsafe extern "win64" fn hrtf_add_ref(this: *mut HrtfApoCom) -> u32 {
    if this.is_null() {
        return 0;
    }
    (&*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn hrtf_release(this: *mut HrtfApoCom) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

fn write_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
    dst.fill(0);
    for (slot, unit) in dst.iter_mut().take(N.saturating_sub(1)).zip(s.encode_utf16()) {
        *slot = unit;
    }
}

fn make_hrtf_wfx(channels: u16) -> WAVEFORMATEX {
    let block_align = channels * 4;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: channels,
        nSamplesPerSec: HRTF_SAMPLE_RATE,
        nAvgBytesPerSec: HRTF_SAMPLE_RATE * block_align as u32,
        nBlockAlign: block_align,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

unsafe extern "win64" fn hrtf_get_reg_props(
    this: *mut HrtfApoCom,
    pp_props: *mut *mut XapoRegistrationProperties,
) -> HRESULT {
    if this.is_null() || pp_props.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_props);
    let mut friendly_name = [0u16; 256];
    let mut copyright_info = [0u16; 256];
    write_wide_fixed(&mut friendly_name, "HRTF Spatial Audio APO");
    write_wide_fixed(&mut copyright_info, "Builtin HRTF XAPO");
    let props = XapoRegistrationProperties {
        clsid: CLSID_HRTF_APO,
        friendly_name,
        copyright_info,
        major_version: 1,
        minor_version: 0,
        flags: 0x0000_000E, // FRAMERATE_MUST_MATCH | BITSPERSAMPLE_MUST_MATCH | BUFFERCOUNT_MUST_MATCH
        min_input_buffer_count: 1,
        max_input_buffer_count: 1,
        min_output_buffer_count: 1,
        max_output_buffer_count: 1,
    };
    let mem = co_alloc(std::mem::size_of::<XapoRegistrationProperties>())
        as *mut XapoRegistrationProperties;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    wr(mem, props);
    wr(pp_props, mem);
    S_OK
}

unsafe fn check_hrtf_format(
    requested: *const WAVEFORMATEX,
    expected_channels: u16,
    pp_supported: *mut *mut WAVEFORMATEX,
) -> HRESULT {
    write_null_out(pp_supported);
    if requested.is_null() {
        return E_POINTER;
    }
    if let Ok(wf) = WaveFormat::from_ptr(requested) {
        if wf.sample == SampleType::F32
            && wf.channels == expected_channels
            && wf.rate == HRTF_SAMPLE_RATE
        {
            return S_OK;
        }
    }
    if !pp_supported.is_null() {
        let mem = co_alloc(std::mem::size_of::<WAVEFORMATEX>()) as *mut WAVEFORMATEX;
        if !mem.is_null() {
            wr(mem, make_hrtf_wfx(expected_channels));
            wr(pp_supported, mem);
        }
    }
    XAPO_E_FORMAT_UNSUPPORTED
}

unsafe extern "win64" fn hrtf_is_input_supported(
    this: *mut HrtfApoCom,
    _p_output: *const WAVEFORMATEX,
    p_req_input: *const WAVEFORMATEX,
    pp_supported: *mut *mut WAVEFORMATEX,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    check_hrtf_format(p_req_input, 1, pp_supported)
}

unsafe extern "win64" fn hrtf_is_output_supported(
    this: *mut HrtfApoCom,
    _p_input: *const WAVEFORMATEX,
    p_req_output: *const WAVEFORMATEX,
    pp_supported: *mut *mut WAVEFORMATEX,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    check_hrtf_format(p_req_output, 2, pp_supported)
}

unsafe extern "win64" fn hrtf_initialize(
    this: *mut HrtfApoCom,
    _p_data: *const c_void,
    _byte_size: u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn hrtf_reset(this: *mut HrtfApoCom) {
    if this.is_null() {
        return;
    }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).reset();
}

unsafe extern "win64" fn hrtf_lock_for_process(
    this: *mut HrtfApoCom,
    in_count: u32,
    p_in: *const XapoLockForProcessBufferParameters,
    out_count: u32,
    p_out: *const XapoLockForProcessBufferParameters,
) -> HRESULT {
    if this.is_null() || p_in.is_null() || p_out.is_null() {
        return E_POINTER;
    }
    if in_count != 1 || out_count != 1 {
        return E_INVALIDARG;
    }
    let in_p = rd(p_in);
    let out_p = rd(p_out);
    if check_hrtf_format(in_p.format, 1, std::ptr::null_mut()) != S_OK {
        return XAPO_E_FORMAT_UNSUPPORTED;
    }
    if check_hrtf_format(out_p.format, 2, std::ptr::null_mut()) != S_OK {
        return XAPO_E_FORMAT_UNSUPPORTED;
    }
    let mut st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.reset();
    st.locked = true;
    S_OK
}

unsafe extern "win64" fn hrtf_unlock_for_process(this: *mut HrtfApoCom) {
    if this.is_null() {
        return;
    }
    (&*this).state.lock().unwrap_or_else(|e| e.into_inner()).locked = false;
}

unsafe extern "win64" fn hrtf_process(
    this: *mut HrtfApoCom,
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

    let out_valid = if frames == 0 || out_p.buffer.is_null() || (!in_silent && in_p.buffer.is_null()) {
        false
    } else if !enabled {
        // Bypass: duplicate mono input into stereo output
        for f in 0..frames {
            let v = if in_silent {
                0.0
            } else {
                rd((in_p.buffer as *const f32).add(f))
            };
            wr((out_p.buffer as *mut f32).add(f * 2), v);
            wr((out_p.buffer as *mut f32).add(f * 2 + 1), v);
        }
        !in_silent
    } else {
        let mut src = vec![0.0f32; frames];
        if !in_silent {
            for (f, slot) in src.iter_mut().enumerate() {
                *slot = rd((in_p.buffer as *const f32).add(f));
            }
        }
        let mut dst = vec![0.0f32; frames * 2];
        let valid = {
            let mut st = (&*this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.process_frames(&src, &mut dst, frames, in_silent)
        };
        for (i, &v) in dst.iter().enumerate() {
            wr((out_p.buffer as *mut f32).add(i), v);
        }
        valid
    };

    out_p.valid_frame_count = in_p.valid_frame_count;
    out_p.buffer_flags = if out_valid { XAPO_BUFFER_VALID } else { XAPO_BUFFER_SILENT };
    wr(p_out, out_p);
}

unsafe extern "win64" fn hrtf_calc_input_frames(_this: *mut HrtfApoCom, output_frames: u32) -> u32 {
    output_frames
}

unsafe extern "win64" fn hrtf_calc_output_frames(_this: *mut HrtfApoCom, input_frames: u32) -> u32 {
    input_frames
}

// ============================================================================
// `IXAPOHrtfParameters` Vtable Methods
// ============================================================================

unsafe extern "win64" fn hrtf_params_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    hrtf_qi_common(hrtf_from_params(this), riid, ppv)
}

unsafe extern "win64" fn hrtf_params_add_ref(this: *mut c_void) -> u32 {
    hrtf_add_ref(hrtf_from_params(this))
}

unsafe extern "win64" fn hrtf_params_release(this: *mut c_void) -> u32 {
    hrtf_release(hrtf_from_params(this))
}

unsafe extern "win64" fn hrtf_set_source_position(
    this: *mut c_void,
    position: *const HrtfPosition,
) -> HRESULT {
    let base = hrtf_from_params(this);
    if base.is_null() || position.is_null() {
        return E_POINTER;
    }
    let pos = rd(position);
    if !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite() {
        return E_INVALIDARG;
    }
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).position = pos;
    S_OK
}

unsafe extern "win64" fn hrtf_set_source_orientation(
    this: *mut c_void,
    orientation: *const HrtfOrientation,
) -> HRESULT {
    let base = hrtf_from_params(this);
    if base.is_null() || orientation.is_null() {
        return E_POINTER;
    }
    let ori = rd(orientation);
    if ori.element.iter().any(|v| !v.is_finite()) {
        return E_INVALIDARG;
    }
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).orientation = ori;
    S_OK
}

unsafe extern "win64" fn hrtf_set_source_gain_impl(this: *mut c_void, gain: f32) -> HRESULT {
    let base = hrtf_from_params(this);
    if base.is_null() {
        return E_POINTER;
    }
    if !gain.is_finite() || !(HRTF_MIN_GAIN_LIMIT..=HRTF_MAX_GAIN_LIMIT).contains(&gain) {
        return E_INVALIDARG;
    }
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).source_gain_db = gain;
    S_OK
}
crate::win64_bridge!(fn hrtf_set_source_gain_impl(*mut c_void, f32) -> HRESULT);

unsafe extern "win64" fn hrtf_set_environment(this: *mut c_void, environment: u32) -> HRESULT {
    let base = hrtf_from_params(this);
    if base.is_null() {
        return E_POINTER;
    }
    if environment > HRTF_ENV_OUTDOORS {
        return E_INVALIDARG;
    }
    (&*base).state.lock().unwrap_or_else(|e| e.into_inner()).environment = environment;
    S_OK
}

// ============================================================================
// Public DLL Exports
// ============================================================================

unsafe fn create_hrtf_apo_inner(
    init: *const HrtfApoInit,
    dataset_type: u32,
    pp_xapo: *mut *mut c_void,
) -> HRESULT {
    if pp_xapo.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_xapo);
    if dataset_type > 2 {
        return E_INVALIDARG;
    }

    let mut decay = HrtfDistanceDecay::default();
    let mut directivity = DirectivityConfig::Omni;

    if !init.is_null() {
        let cfg = rd(init);
        if !cfg.distance_decay.is_null() {
            let d = rd(cfg.distance_decay);
            if d.r#type > HRTF_DECAY_CUSTOM
                || !d.max_gain.is_finite()
                || !d.min_gain.is_finite()
                || !d.unity_gain_distance.is_finite()
                || !d.cutoff_distance.is_finite()
                || d.min_gain > d.max_gain
                || d.max_gain > HRTF_MAX_GAIN_LIMIT
                || d.min_gain < HRTF_MIN_GAIN_LIMIT
                || d.unity_gain_distance < HRTF_MIN_UNITY_GAIN_DISTANCE
                || d.cutoff_distance < HRTF_MIN_UNITY_GAIN_DISTANCE
            {
                return E_INVALIDARG;
            }
            decay = d;
        }
        if !cfg.directivity.is_null() {
            let dir = rd(cfg.directivity);
            if !dir.scaling.is_finite() || !(0.0..=1.0).contains(&dir.scaling) {
                return E_INVALIDARG;
            }
            directivity = match dir.r#type {
                HRTF_DIRECTIVITY_OMNI => DirectivityConfig::Omni,
                HRTF_DIRECTIVITY_CARDIOID => {
                    let c = rd(cfg.directivity as *const HrtfDirectivityCardioid);
                    if !c.order.is_finite() || c.order <= 0.0 || c.order > 32.0 {
                        return E_INVALIDARG;
                    }
                    DirectivityConfig::Cardioid { scaling: dir.scaling, order: c.order }
                }
                HRTF_DIRECTIVITY_CONE => {
                    let c = rd(cfg.directivity as *const HrtfDirectivityCone);
                    if !c.inner_angle.is_finite()
                        || !c.outer_angle.is_finite()
                        || c.inner_angle < 0.0
                        || c.outer_angle < c.inner_angle
                        || c.outer_angle > std::f32::consts::TAU
                    {
                        return E_INVALIDARG;
                    }
                    DirectivityConfig::Cone {
                        scaling: dir.scaling,
                        inner_angle: c.inner_angle,
                        outer_angle: c.outer_angle,
                    }
                }
                _ => return E_INVALIDARG,
            };
        }
    }

    let obj = Box::into_raw(Box::new(HrtfApoCom {
        xapo_vtbl: hrtf_xapo_vtable().as_ptr(),
        params_vtbl: hrtf_params_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(HrtfState::new(decay, directivity, dataset_type)),
    }));
    wr(pp_xapo, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateHrtfApo(
    init: *const HrtfApoInit,
    xapo: *mut *mut c_void,
) -> HRESULT {
    create_hrtf_apo_inner(init, 0, xapo)
}

pub unsafe extern "win64" fn CreateHrtfApoWithDatasetType(
    init: *const HrtfApoInit,
    dataset_type: u32,
    xapo: *mut *mut c_void,
) -> HRESULT {
    create_hrtf_apo_inner(init, dataset_type, xapo)
}

pub unsafe extern "win64" fn GetHrtfEngineMinFrameCount() -> u32 {
    HRTF_MIN_FRAME_COUNT
}

pub unsafe extern "win64" fn IsHrtfApoAvailable() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn CreateHrtfEngineFactory(
    _riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree as co_free;

    #[test]
    fn hrtf_create_qi_and_spatial_panning() {
        unsafe {
            assert_eq!(GetHrtfEngineMinFrameCount(), 1024);
            assert_eq!(IsHrtfApoAvailable(), TRUE);

            let mut xapo: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateHrtfApo(std::ptr::null(), &mut xapo), S_OK);
            assert!(!xapo.is_null());

            // Query IXAPOHrtfParameters
            let mut params: *mut c_void = std::ptr::null_mut();
            assert_eq!(hrtf_qi(xapo as *mut HrtfApoCom, &IID_IXAPOHRTF_PARAMETERS, &mut params), S_OK);
            assert!(!params.is_null());

            // Format validation: 48kHz mono in -> 48kHz stereo out
            let mono = make_hrtf_wfx(1);
            let stereo = make_hrtf_wfx(2);
            let mut suggested: *mut WAVEFORMATEX = std::ptr::null_mut();
            assert_eq!(hrtf_is_input_supported(xapo as *mut HrtfApoCom, std::ptr::null(), &mono, &mut suggested), S_OK);
            assert_eq!(hrtf_is_input_supported(xapo as *mut HrtfApoCom, std::ptr::null(), &stereo, &mut suggested), XAPO_E_FORMAT_UNSUPPORTED);
            assert!(!suggested.is_null());
            assert_eq!(rd(suggested).nChannels, 1);
            co_free(suggested as *mut c_void);

            let in_lock = XapoLockForProcessBufferParameters { format: &mono, max_frame_count: 1024 };
            let out_lock = XapoLockForProcessBufferParameters { format: &stereo, max_frame_count: 1024 };
            assert_eq!(hrtf_lock_for_process(xapo as *mut HrtfApoCom, 1, &in_lock, 1, &out_lock), S_OK);

            // Place source to the right (+X) in outdoors environment (no room reflection)
            let right_pos = HrtfPosition { x: 1.0, y: 0.0, z: 0.0 };
            assert_eq!(hrtf_set_source_position(params, &right_pos), S_OK);
            assert_eq!(hrtf_set_environment(params, HRTF_ENV_OUTDOORS), S_OK);
            assert_eq!(hrtf_set_source_gain_impl(params, 0.0), S_OK);
            assert_eq!(hrtf_set_source_gain_impl(params, 20.0), E_INVALIDARG);

            let mut src = vec![0.5f32; 256];
            let mut dst = vec![0.0f32; 512];
            let in_buf = XapoProcessBufferParameters {
                buffer: src.as_mut_ptr() as *mut c_void,
                buffer_flags: XAPO_BUFFER_VALID,
                valid_frame_count: 256,
            };
            let mut out_buf = XapoProcessBufferParameters {
                buffer: dst.as_mut_ptr() as *mut c_void,
                buffer_flags: XAPO_BUFFER_SILENT,
                valid_frame_count: 0,
            };
            hrtf_process(xapo as *mut HrtfApoCom, 1, &in_buf, 1, &mut out_buf, 1);
            let out_flags = out_buf.buffer_flags;
            let out_frames = out_buf.valid_frame_count;
            assert_eq!(out_flags, XAPO_BUFFER_VALID);
            assert_eq!(out_frames, 256);

            let energy_l: f32 = (0..256).map(|i| dst[i * 2].abs()).sum();
            let energy_r: f32 = (0..256).map(|i| dst[i * 2 + 1].abs()).sum();
            assert!(energy_r > energy_l * 4.0, "right source should be louder in right ear: L={energy_l} R={energy_r}");

            assert_eq!(hrtf_params_release(params), 1);
            assert_eq!(hrtf_release(xapo as *mut HrtfApoCom), 0);
        }
    }

    #[test]
    fn hrtf_dataset_type_validation() {
        unsafe {
            let mut xapo: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateHrtfApoWithDatasetType(std::ptr::null(), 99, &mut xapo), E_INVALIDARG);
            assert!(xapo.is_null());
            assert_eq!(CreateHrtfApoWithDatasetType(std::ptr::null(), 1, &mut xapo), S_OK);
            assert!(!xapo.is_null());
            assert_eq!(hrtf_release(xapo as *mut HrtfApoCom), 0);
        }
    }
}
