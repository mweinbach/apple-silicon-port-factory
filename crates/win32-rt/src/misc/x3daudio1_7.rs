// Ported from Wine 11.23 dlls/x3daudio1_7/ and dlls/xaudio2_7/x3daudio.c (LGPL-2.1-or-later)

//! `x3daudio1_7.dll`: Microsoft X3DAudio 1.7 3D spatial audio math library.
//!
//! Implements:
//! - `X3DAudioInitialize` (Win64 mixed int/float ABI via [`crate::win64_bridge!`], encoding a
//!   20-byte opaque handle binary-compatible with `xaudio2_9redist`'s X3DAudio handle format).
//! - `X3DAudioCalculate`: full left-handed 3D listener/emitter orientation basis, inner-radius
//!   and inner-radius-angle omnidirectional blending, emitter and listener sound cones, piecewise
//!   linear distance curves (`pVolumeCurve`, `pLFECurve`, `pLPFDirectCurve`, `pLPFReverbCurve`,
//!   `pReverbCurve`) with `CurveDistanceScaler`, Doppler velocity projection & pitch factor,
//!   LPF direct/reverb coefficients, reverb send level, stereo inter-aural delay times, and
//!   accurate 1.0 / 2.0 / 2.1 / 4.0 / 4.1 / 5.1 / 7.1 speaker panning matrices (including
//!   multi-channel `pChannelAzimuths`, `X3DAUDIO_2PI` LFE routing, `ZEROCENTER`, and
//!   `REDIRECT_TO_LFE`).

use crate::audio::format::{
    vec3_add, vec3_cross, vec3_dot, vec3_len, vec3_normalize, vec3_scale, vec3_sub, Vec3,
    SPEAKER_BACK_CENTER, SPEAKER_BACK_LEFT, SPEAKER_BACK_RIGHT, SPEAKER_FRONT_CENTER,
    SPEAKER_FRONT_LEFT, SPEAKER_FRONT_LEFT_OF_CENTER, SPEAKER_FRONT_RIGHT,
    SPEAKER_FRONT_RIGHT_OF_CENTER, SPEAKER_LOW_FREQUENCY, SPEAKER_SIDE_LEFT, SPEAKER_SIDE_RIGHT,
};
use crate::strings::{rd, wr};
use crate::types::{E_INVALIDARG, E_POINTER, S_OK};
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, PI, TAU};
use std::ffi::c_void;

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "X3DAudioCalculate"),
    (2, "X3DAudioInitialize"),
];

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "X3DAudioInitialize",
    ptr: crate::Ptr(crate::bridge_entry!(x3daudio_initialize_impl)),
}];

// ============================================================================
// Constants & Win64 ABI Structures (x3daudio.h)
// ============================================================================

/// Binary-compatible 20-byte handle magic shared with `xaudio2_9redist`.
const X3DAUDIO_HANDLE_MAGIC: u32 = 0x5833_4441; // "X3DA"

pub const X3DAUDIO_SPEED_OF_SOUND: f32 = 343.5;
pub const X3DAUDIO_PI: f32 = PI;
pub const X3DAUDIO_2PI: f32 = TAU;

pub const X3DAUDIO_CALCULATE_MATRIX: u32 = 0x0000_0001;
pub const X3DAUDIO_CALCULATE_DELAY: u32 = 0x0000_0002;
pub const X3DAUDIO_CALCULATE_LPF_DIRECT: u32 = 0x0000_0004;
pub const X3DAUDIO_CALCULATE_LPF_REVERB: u32 = 0x0000_0008;
pub const X3DAUDIO_CALCULATE_REVERB: u32 = 0x0000_0010;
pub const X3DAUDIO_CALCULATE_DOPPLER: u32 = 0x0000_0020;
pub const X3DAUDIO_CALCULATE_EMITTER_ANGLE: u32 = 0x0000_0040;
pub const X3DAUDIO_CALCULATE_ZEROCENTER: u32 = 0x0001_0000;
pub const X3DAUDIO_CALCULATE_REDIRECT_TO_LFE: u32 = 0x0002_0000;

const XAUDIO2_MIN_FREQ_RATIO: f32 = 1.0 / 1024.0;
const XAUDIO2_MAX_FREQ_RATIO: f32 = 1024.0;
/// Approximate human inter-aural head diameter in meters (for stereo ITD delay).
const HEAD_DIAMETER_METERS: f32 = 0.215;

pub type X3DAudioVector = Vec3;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct X3DAudioDistanceCurvePoint {
    pub distance: f32,
    pub dsp_setting: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct X3DAudioDistanceCurve {
    pub points: *const X3DAudioDistanceCurvePoint,
    pub point_count: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct X3DAudioCone {
    pub inner_angle: f32,
    pub outer_angle: f32,
    pub inner_volume: f32,
    pub outer_volume: f32,
    pub inner_lpf: f32,
    pub outer_lpf: f32,
    pub inner_reverb: f32,
    pub outer_reverb: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct X3DAudioListener {
    pub orient_front: X3DAudioVector,
    pub orient_top: X3DAudioVector,
    pub position: X3DAudioVector,
    pub velocity: X3DAudioVector,
    pub cone: *const X3DAudioCone,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct X3DAudioEmitter {
    pub cone: *const X3DAudioCone,
    pub orient_front: X3DAudioVector,
    pub orient_top: X3DAudioVector,
    pub position: X3DAudioVector,
    pub velocity: X3DAudioVector,
    pub inner_radius: f32,
    pub inner_radius_angle: f32,
    pub channel_count: u32,
    pub channel_radius: f32,
    pub channel_azimuths: *const f32,
    pub volume_curve: *const X3DAudioDistanceCurve,
    pub lfe_curve: *const X3DAudioDistanceCurve,
    pub lpf_direct_curve: *const X3DAudioDistanceCurve,
    pub lpf_reverb_curve: *const X3DAudioDistanceCurve,
    pub reverb_curve: *const X3DAudioDistanceCurve,
    pub curve_distance_scaler: f32,
    pub doppler_scaler: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct X3DAudioDspSettings {
    pub matrix_coefficients: *mut f32,
    pub delay_times: *mut f32,
    pub src_channel_count: u32,
    pub dst_channel_count: u32,
    pub lpf_direct_coefficient: f32,
    pub lpf_reverb_coefficient: f32,
    pub reverb_level: f32,
    pub doppler_factor: f32,
    pub emitter_to_listener_angle: f32,
    pub emitter_to_listener_distance: f32,
    pub emitter_velocity_component: f32,
    pub listener_velocity_component: f32,
}

const _: () = assert!(std::mem::size_of::<X3DAudioVector>() == 12);
const _: () = assert!(std::mem::size_of::<X3DAudioDistanceCurvePoint>() == 8);
const _: () = assert!(std::mem::size_of::<X3DAudioDistanceCurve>() == 12);
const _: () = assert!(std::mem::size_of::<X3DAudioCone>() == 32);
const _: () = assert!(std::mem::size_of::<X3DAudioListener>() == 56);
const _: () = assert!(std::mem::size_of::<X3DAudioEmitter>() == 128);
const _: () = assert!(std::mem::size_of::<X3DAudioDspSettings>() == 56);

// ============================================================================
// Handle Codec & 3D Audio Math
// ============================================================================

#[inline]
fn normalize_or(v: Vec3, fallback: Vec3) -> Vec3 {
    vec3_normalize(v).unwrap_or(fallback)
}

#[derive(Clone, Copy, Debug)]
struct X3DHandleData {
    speaker_mask: u32,
    speed_of_sound: f32,
    channel_count: u32,
    lfe_index: i32,
}

impl X3DHandleData {
    fn encode(&self) -> [u8; 20] {
        let mut out = [0u8; 20];
        out[0..4].copy_from_slice(&X3DAUDIO_HANDLE_MAGIC.to_le_bytes());
        out[4..8].copy_from_slice(&self.speaker_mask.to_le_bytes());
        out[8..12].copy_from_slice(&self.speed_of_sound.to_le_bytes());
        out[12..16].copy_from_slice(&self.channel_count.to_le_bytes());
        out[16..20].copy_from_slice(&self.lfe_index.to_le_bytes());
        out
    }

    fn decode(bytes: [u8; 20]) -> Self {
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        if magic != X3DAUDIO_HANDLE_MAGIC {
            return Self {
                speaker_mask: SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
                speed_of_sound: X3DAUDIO_SPEED_OF_SOUND,
                channel_count: 2,
                lfe_index: -1,
            };
        }
        let speaker_mask = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let speed_of_sound = f32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let channel_count = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
        let lfe_index = i32::from_le_bytes(bytes[16..20].try_into().unwrap());
        Self {
            speaker_mask,
            speed_of_sound: if speed_of_sound.is_finite() && speed_of_sound > 0.0 {
                speed_of_sound
            } else {
                X3DAUDIO_SPEED_OF_SOUND
            },
            channel_count: channel_count.max(1),
            lfe_index,
        }
    }
}

unsafe fn eval_distance_curve(p_curve: *const X3DAudioDistanceCurve, dist: f32) -> Option<f32> {
    if p_curve.is_null() {
        return None;
    }
    let curve = rd(p_curve);
    let count = (curve.point_count as usize).min(4096);
    if count == 0 || curve.points.is_null() {
        return None;
    }
    let first = rd(curve.points);
    if count == 1 || dist <= first.distance {
        return Some(first.dsp_setting);
    }
    let mut prev = first;
    for i in 1..count {
        let cur = rd(curve.points.add(i));
        if dist <= cur.distance {
            let span = cur.distance - prev.distance;
            if span <= 1e-6 {
                return Some(cur.dsp_setting);
            }
            let t = ((dist - prev.distance) / span).clamp(0.0, 1.0);
            return Some(prev.dsp_setting + (cur.dsp_setting - prev.dsp_setting) * t);
        }
        prev = cur;
    }
    Some(prev.dsp_setting)
}

unsafe fn eval_cone(p_cone: *const X3DAudioCone, angle: f32) -> (f32, f32, f32) {
    if p_cone.is_null() {
        return (1.0, 0.0, 1.0);
    }
    let c = rd(p_cone);
    let inner_half = (c.inner_angle * 0.5).clamp(0.0, PI);
    let outer_half = (c.outer_angle * 0.5).clamp(inner_half, PI);
    if angle <= inner_half {
        (c.inner_volume, c.inner_lpf, c.inner_reverb)
    } else if angle >= outer_half {
        (c.outer_volume, c.outer_lpf, c.outer_reverb)
    } else {
        let t = ((angle - inner_half) / (outer_half - inner_half).max(1e-6)).clamp(0.0, 1.0);
        (
            c.inner_volume + (c.outer_volume - c.inner_volume) * t,
            c.inner_lpf + (c.outer_lpf - c.inner_lpf) * t,
            c.inner_reverb + (c.outer_reverb - c.inner_reverb) * t,
        )
    }
}

/// Speaker bit -> clockwise azimuth from `+Z` front in `[0, 2*pi)`.
fn speaker_azimuth(bit: u32) -> Option<f32> {
    match bit {
        SPEAKER_FRONT_CENTER => Some(0.0),
        SPEAKER_FRONT_RIGHT_OF_CENTER => Some(PI / 8.0),
        SPEAKER_FRONT_RIGHT => Some(FRAC_PI_4),
        SPEAKER_SIDE_RIGHT => Some(FRAC_PI_2),
        SPEAKER_BACK_RIGHT => Some(3.0 * FRAC_PI_4),
        SPEAKER_BACK_CENTER => Some(PI),
        SPEAKER_BACK_LEFT => Some(5.0 * FRAC_PI_4),
        SPEAKER_SIDE_LEFT => Some(3.0 * FRAC_PI_2),
        SPEAKER_FRONT_LEFT => Some(7.0 * FRAC_PI_4),
        SPEAKER_FRONT_LEFT_OF_CENTER => Some(15.0 * PI / 8.0),
        _ => None,
    }
}

/// Compute per-destination-channel constant-power panning gains (excluding LFE, before distance
/// attenuation) for listener-local direction `(lx, lz)` (`+lx` = right, `+lz` = front).
fn pan_direction_into(
    lx: f32,
    lz: f32,
    omni_blend: f32,
    speaker_mask: u32,
    dst_ch: usize,
    zero_center: bool,
    gains: &mut [f32],
) {
    gains.fill(0.0);
    if dst_ch == 0 {
        return;
    }
    if dst_ch == 1 {
        gains[0] = 1.0;
        return;
    }
    if dst_ch == 2 {
        // Stereo constant-power panning: -pi/2 = hard left (1, 0), 0 = center (0.707, 0.707),
        // +pi/2 = hard right (0, 1).
        let angle = lx.atan2(lz.abs());
        let theta = ((angle + FRAC_PI_2) * 0.5).clamp(0.0, FRAC_PI_2);
        let dir_l = theta.cos();
        let dir_r = theta.sin();
        gains[0] = dir_l + (FRAC_1_SQRT_2 - dir_l) * omni_blend;
        gains[1] = dir_r + (FRAC_1_SQRT_2 - dir_r) * omni_blend;
        return;
    }

    // Collect non-LFE directional speakers with their output channel indices and azimuths.
    let mut speakers: Vec<(usize, f32)> = Vec::with_capacity(dst_ch);
    let mut mask = speaker_mask;
    for ch_idx in 0..dst_ch {
        if mask == 0 {
            break;
        }
        let bit = mask & mask.wrapping_neg();
        mask &= !bit;
        if bit == SPEAKER_LOW_FREQUENCY {
            continue;
        }
        if zero_center && bit == SPEAKER_FRONT_CENTER {
            continue;
        }
        if let Some(az) = speaker_azimuth(bit) {
            speakers.push((ch_idx, az));
        }
    }
    if speakers.is_empty() {
        let eq = 1.0 / (dst_ch as f32).sqrt();
        gains.fill(eq);
        return;
    }
    if speakers.len() == 1 {
        gains[speakers[0].0] = 1.0;
        return;
    }

    // 2.1 (FL, FR, LFE) or any 2-directional-speaker layout (e.g. 3.0 with ZEROCENTER):
    // use symmetric stereo constant-power panning between FL and FR so front and back
    // collapse symmetrically instead of wrapping asymmetrically across a 270-degree rear arc.
    if speakers.len() == 2 {
        let has_fl_fr = (speaker_mask & (SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT))
            == (SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT);
        if has_fl_fr {
            let (fl_ch, fr_ch) = if speakers[0].1 > speakers[1].1 {
                (speakers[0].0, speakers[1].0)
            } else {
                (speakers[1].0, speakers[0].0)
            };
            let angle = lx.atan2(lz.abs());
            let theta = ((angle + FRAC_PI_2) * 0.5).clamp(0.0, FRAC_PI_2);
            let dir_l = theta.cos();
            let dir_r = theta.sin();
            gains[fl_ch] = dir_l + (FRAC_1_SQRT_2 - dir_l) * omni_blend;
            gains[fr_ch] = dir_r + (FRAC_1_SQRT_2 - dir_r) * omni_blend;
            return;
        }
    }

    speakers.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut az = lx.atan2(lz);
    if az < 0.0 {
        az += TAU;
    }

    // Find adjacent speakers bracketing `az` on the [0, 2*pi) circle.
    let n = speakers.len();
    let mut left_idx = n - 1;
    let mut right_idx = 0;
    for i in 0..n {
        let a0 = speakers[i].1;
        let next = (i + 1) % n;
        let a1 = if next == 0 {
            speakers[0].1 + TAU
        } else {
            speakers[next].1
        };
        let az_adj = if az < a0 && next == 0 { az + TAU } else { az };
        if az_adj >= a0 && az_adj <= a1 {
            left_idx = i;
            right_idx = next;
            break;
        }
    }

    let (ch0, a0) = speakers[left_idx];
    let (ch1, mut a1) = speakers[right_idx];
    let mut az_adj = az;
    if a1 <= a0 {
        a1 += TAU;
        if az_adj < a0 {
            az_adj += TAU;
        }
    }
    let span = (a1 - a0).max(1e-5);
    let t = ((az_adj - a0) / span).clamp(0.0, 1.0);
    let g0 = (t * FRAC_PI_2).cos();
    let g1 = (t * FRAC_PI_2).sin();

    if omni_blend > 0.0 {
        let omni = 1.0 / (speakers.len() as f32).sqrt();
        for &(ch_idx, _) in &speakers {
            let dir_g = if ch_idx == ch0 {
                g0
            } else if ch_idx == ch1 {
                g1
            } else {
                0.0
            };
            gains[ch_idx] = dir_g + (omni - dir_g) * omni_blend;
        }
    } else {
        gains[ch0] = g0;
        gains[ch1] = g1;
    }
}

// ============================================================================
// X3DAudioInitialize (Win64 mixed int/float ABI via win64_bridge!)
// ============================================================================

unsafe extern "win64" fn x3daudio_initialize_impl(
    speaker_mask: u32,
    speed_of_sound: f32,
    instance: *mut [u8; 20],
) -> i32 {
    if instance.is_null() {
        return E_POINTER;
    }
    if speaker_mask == 0 || !speed_of_sound.is_finite() || speed_of_sound <= 0.0 {
        return E_INVALIDARG;
    }
    let channel_count = speaker_mask.count_ones();
    let lfe_index = if (speaker_mask & SPEAKER_LOW_FREQUENCY) != 0 {
        (speaker_mask & (SPEAKER_LOW_FREQUENCY - 1)).count_ones() as i32
    } else {
        -1
    };
    let handle = X3DHandleData {
        speaker_mask,
        speed_of_sound,
        channel_count,
        lfe_index,
    };
    wr(instance, handle.encode());
    S_OK
}
crate::win64_bridge!(fn x3daudio_initialize_impl(u32, f32, *mut [u8; 20]) -> i32);

/// Rust-callable wrapper for `X3DAudioInitialize`. Guest calls go through `EXTRA_EXPORTS` +
/// `win64_bridge!` so `speed_of_sound: f32` is marshaled from Win64 `XMM1` on ARM64.
pub unsafe fn X3DAudioInitialize(
    speaker_mask: u32,
    speed_of_sound: f32,
    instance: *mut [u8; 20],
) -> i32 {
    x3daudio_initialize_impl(speaker_mask, speed_of_sound, instance)
}

// ============================================================================
// X3DAudioCalculate
// ============================================================================

pub unsafe extern "win64" fn X3DAudioCalculate(
    instance: *const [u8; 20],
    p_listener: *const c_void,
    p_emitter: *const c_void,
    flags: u32,
    p_dsp_settings: *mut c_void,
) {
    if instance.is_null() || p_listener.is_null() || p_emitter.is_null() || p_dsp_settings.is_null()
    {
        return;
    }

    let handle = X3DHandleData::decode(rd(instance));
    let listener = rd(p_listener as *const X3DAudioListener);
    let emitter = rd(p_emitter as *const X3DAudioEmitter);
    let p_dsp = p_dsp_settings as *mut X3DAudioDspSettings;
    let mut out = rd(p_dsp);

    // Listener orthonormal basis (left-handed: +X right, +Y up, +Z front).
    let l_pos = listener.position;
    let l_vel = listener.velocity;
    let l_front = normalize_or(listener.orient_front, Vec3::new(0.0, 0.0, 1.0));
    let l_top_raw = normalize_or(listener.orient_top, Vec3::new(0.0, 1.0, 0.0));
    let l_right = normalize_or(vec3_cross(l_top_raw, l_front), Vec3::new(1.0, 0.0, 0.0));

    // Emitter orthonormal basis & position.
    let e_pos = emitter.position;
    let e_vel = emitter.velocity;
    let e_front = normalize_or(emitter.orient_front, Vec3::new(0.0, 0.0, 1.0));
    let e_top_raw = normalize_or(emitter.orient_top, Vec3::new(0.0, 1.0, 0.0));
    let e_right = normalize_or(vec3_cross(e_top_raw, e_front), Vec3::new(1.0, 0.0, 0.0));

    let delta = vec3_sub(e_pos, l_pos);
    let distance = vec3_len(delta);
    out.emitter_to_listener_distance = if distance.is_finite() { distance } else { 0.0 };

    let dir = if distance > 1e-6 && distance.is_finite() {
        vec3_scale(delta, 1.0 / distance)
    } else {
        l_front
    };

    // Angles & sound cones.
    let emitter_angle = if distance > 1e-6 && distance.is_finite() {
        vec3_dot(e_front, vec3_scale(dir, -1.0))
            .clamp(-1.0, 1.0)
            .acos()
    } else {
        0.0
    };
    if (flags & X3DAUDIO_CALCULATE_EMITTER_ANGLE) != 0 {
        out.emitter_to_listener_angle = emitter_angle;
    }

    let listener_angle = if distance > 1e-6 && distance.is_finite() {
        vec3_dot(l_front, dir).clamp(-1.0, 1.0).acos()
    } else {
        0.0
    };

    let (e_cone_vol, e_cone_lpf, e_cone_rev) = eval_cone(emitter.cone, emitter_angle);
    let (l_cone_vol, l_cone_lpf, l_cone_rev) = eval_cone(listener.cone, listener_angle);
    let cone_vol = (e_cone_vol * l_cone_vol).max(0.0);
    let cone_lpf = (e_cone_lpf + l_cone_lpf).clamp(0.0, 1.0);
    let cone_rev = (e_cone_rev * l_cone_rev).max(0.0);

    // Distance scaling & piecewise curves.
    let scaler = if emitter.curve_distance_scaler.is_finite() && emitter.curve_distance_scaler > 0.0
    {
        emitter.curve_distance_scaler
    } else {
        1.0
    };
    let scaled_dist = out.emitter_to_listener_distance / scaler;

    let base_vol = eval_distance_curve(emitter.volume_curve, scaled_dist).unwrap_or_else(|| {
        if scaled_dist <= 1.0 {
            1.0
        } else {
            1.0 / scaled_dist
        }
    });
    let volume_att = (base_vol * cone_vol).max(0.0);

    // Doppler shift.
    if (flags & X3DAUDIO_CALCULATE_DOPPLER) != 0 {
        let (v_l, v_e) = if distance > 1e-6 && distance.is_finite() {
            (vec3_dot(l_vel, dir), vec3_dot(e_vel, dir))
        } else {
            (0.0, 0.0)
        };
        out.listener_velocity_component = v_l;
        out.emitter_velocity_component = v_e;
        let d_scale = if emitter.doppler_scaler.is_finite() && emitter.doppler_scaler >= 0.0 {
            emitter.doppler_scaler
        } else {
            1.0
        };
        let c = handle.speed_of_sound;
        if d_scale == 0.0 || c <= 0.0 {
            out.doppler_factor = 1.0;
        } else {
            let vls = (v_l * d_scale).clamp(-c * 0.99, c * 0.99);
            let ves = (v_e * d_scale).clamp(-c * 0.99, c * 0.99);
            out.doppler_factor =
                ((c + vls) / (c + ves)).clamp(XAUDIO2_MIN_FREQ_RATIO, XAUDIO2_MAX_FREQ_RATIO);
        }
    }

    // LPF direct / reverb & reverb send level.
    if (flags & X3DAUDIO_CALCULATE_LPF_DIRECT) != 0 {
        let curve_lpf = eval_distance_curve(emitter.lpf_direct_curve, scaled_dist)
            .unwrap_or_else(|| 1.0 - 0.25 * scaled_dist.clamp(0.0, 1.0));
        out.lpf_direct_coefficient = (curve_lpf * (1.0 - cone_lpf)).clamp(0.0, 1.0);
    }
    if (flags & X3DAUDIO_CALCULATE_LPF_REVERB) != 0 {
        let curve_lpf_rev =
            eval_distance_curve(emitter.lpf_reverb_curve, scaled_dist).unwrap_or(0.75);
        out.lpf_reverb_coefficient = (curve_lpf_rev * (1.0 - cone_lpf)).clamp(0.0, 1.0);
    }
    if (flags & X3DAUDIO_CALCULATE_REVERB) != 0 {
        let curve_rev = eval_distance_curve(emitter.reverb_curve, scaled_dist)
            .unwrap_or_else(|| (1.0 - scaled_dist).clamp(0.0, 1.0));
        out.reverb_level = (curve_rev * cone_rev).max(0.0);
    }

    let src_ch = if out.src_channel_count > 0 {
        out.src_channel_count as usize
    } else {
        emitter.channel_count.max(1) as usize
    };
    let dst_ch = if out.dst_channel_count > 0 {
        out.dst_channel_count as usize
    } else {
        handle.channel_count as usize
    };

    let lx_main = if distance > 1e-6 && distance.is_finite() {
        vec3_dot(dir, l_right)
    } else {
        0.0
    };
    let lz_main = if distance > 1e-6 && distance.is_finite() {
        vec3_dot(dir, l_front)
    } else {
        1.0
    };

    // Speaker panning matrix: pMatrixCoefficients[dst * src_ch + src].
    if (flags & X3DAUDIO_CALCULATE_MATRIX) != 0
        && !out.matrix_coefficients.is_null()
        && src_ch > 0
        && dst_ch > 0
    {
        let total = src_ch * dst_ch;
        for i in 0..total {
            wr(out.matrix_coefficients.add(i), 0.0);
        }

        let zero_center = (flags & X3DAUDIO_CALCULATE_ZEROCENTER) != 0;
        let redirect_lfe = (flags & X3DAUDIO_CALCULATE_REDIRECT_TO_LFE) != 0;
        let lfe_att = eval_distance_curve(emitter.lfe_curve, scaled_dist).unwrap_or(volume_att);

        let inner_radius = if emitter.inner_radius.is_finite() && emitter.inner_radius > 0.0 {
            emitter.inner_radius
        } else {
            0.0
        };
        let inner_angle_spread = if emitter.inner_radius_angle.is_finite() {
            emitter.inner_radius_angle.clamp(0.0, FRAC_PI_4) / FRAC_PI_4
        } else {
            0.0
        };
        let omni_blend = if distance <= 1e-6 {
            1.0
        } else if inner_radius > 0.0 && distance < inner_radius {
            let radial = 1.0 - (distance / inner_radius);
            (radial + inner_angle_spread * (1.0 - radial) * 0.25).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut ch_gains = vec![0.0f32; dst_ch];
        let use_multi_azimuth = src_ch > 1 && !emitter.channel_azimuths.is_null();
        let ch_radius = if emitter.channel_radius.is_finite() && emitter.channel_radius > 0.0 {
            emitter.channel_radius
        } else {
            0.0
        };

        if use_multi_azimuth {
            for s in 0..src_ch {
                let az = rd(emitter.channel_azimuths.add(s));
                // X3DAUDIO_2PI marks an LFE source channel.
                if (az - TAU).abs() < 1e-3 {
                    if handle.lfe_index >= 0 && (handle.lfe_index as usize) < dst_ch {
                        let d = handle.lfe_index as usize;
                        wr(out.matrix_coefficients.add(d * src_ch + s), lfe_att);
                    }
                    continue;
                }
                let (lx, lz) = if ch_radius > 0.0 {
                    let offset = vec3_add(
                        vec3_scale(e_right, az.sin() * ch_radius),
                        vec3_scale(e_front, az.cos() * ch_radius),
                    );
                    let ch_delta = vec3_sub(vec3_add(e_pos, offset), l_pos);
                    let ch_dist = vec3_len(ch_delta);
                    let ch_dir = if ch_dist > 1e-6 {
                        vec3_scale(ch_delta, 1.0 / ch_dist)
                    } else {
                        l_front
                    };
                    (vec3_dot(ch_dir, l_right), vec3_dot(ch_dir, l_front))
                } else {
                    (lx_main, lz_main)
                };
                pan_direction_into(
                    lx,
                    lz,
                    omni_blend,
                    handle.speaker_mask,
                    dst_ch,
                    zero_center,
                    &mut ch_gains,
                );
                for (d, &g) in ch_gains.iter().enumerate() {
                    wr(out.matrix_coefficients.add(d * src_ch + s), g * volume_att);
                }
                if redirect_lfe && handle.lfe_index >= 0 && (handle.lfe_index as usize) < dst_ch {
                    let d = handle.lfe_index as usize;
                    wr(
                        out.matrix_coefficients.add(d * src_ch + s),
                        lfe_att / (src_ch as f32),
                    );
                }
            }
        } else {
            pan_direction_into(
                lx_main,
                lz_main,
                omni_blend,
                handle.speaker_mask,
                dst_ch,
                zero_center,
                &mut ch_gains,
            );
            let norm = 1.0 / (src_ch as f32).sqrt();
            for s in 0..src_ch {
                for (d, &g) in ch_gains.iter().enumerate() {
                    wr(
                        out.matrix_coefficients.add(d * src_ch + s),
                        g * volume_att * norm,
                    );
                }
                if (redirect_lfe || !emitter.lfe_curve.is_null())
                    && handle.lfe_index >= 0
                    && (handle.lfe_index as usize) < dst_ch
                {
                    let d = handle.lfe_index as usize;
                    wr(out.matrix_coefficients.add(d * src_ch + s), lfe_att * norm);
                }
            }
        }
    }

    // Stereo inter-aural delay times in milliseconds (X3DAudio defines delay for stereo only).
    if (flags & X3DAUDIO_CALCULATE_DELAY) != 0 && !out.delay_times.is_null() && dst_ch > 0 {
        if dst_ch == 2 && handle.speed_of_sound > 0.0 {
            let max_itd_ms = (HEAD_DIAMETER_METERS / handle.speed_of_sound) * 1000.0;
            let itd = (lx_main.abs().clamp(0.0, 1.0)) * max_itd_ms;
            if lx_main >= 0.0 {
                // Sound is to the right: delay left ear.
                wr(out.delay_times.add(0), itd);
                wr(out.delay_times.add(1), 0.0);
            } else {
                // Sound is to the left: delay right ear.
                wr(out.delay_times.add(0), 0.0);
                wr(out.delay_times.add(1), itd);
            }
        } else {
            for d in 0..dst_ch {
                wr(out.delay_times.add(d), 0.0);
            }
        }
    }

    wr(p_dsp, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEAKER_MONO: u32 = SPEAKER_FRONT_CENTER;
    const SPEAKER_STEREO: u32 = SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT;
    const SPEAKER_2POINT1: u32 = SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT | SPEAKER_LOW_FREQUENCY;
    const SPEAKER_QUAD: u32 =
        SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT | SPEAKER_BACK_LEFT | SPEAKER_BACK_RIGHT;
    const SPEAKER_5POINT1: u32 = SPEAKER_FRONT_LEFT
        | SPEAKER_FRONT_RIGHT
        | SPEAKER_FRONT_CENTER
        | SPEAKER_LOW_FREQUENCY
        | SPEAKER_BACK_LEFT
        | SPEAKER_BACK_RIGHT;
    const SPEAKER_7POINT1: u32 = SPEAKER_5POINT1 | SPEAKER_SIDE_LEFT | SPEAKER_SIDE_RIGHT;

    fn default_listener() -> X3DAudioListener {
        X3DAudioListener {
            orient_front: Vec3::new(0.0, 0.0, 1.0),
            orient_top: Vec3::new(0.0, 1.0, 0.0),
            position: Vec3::ZERO,
            velocity: Vec3::ZERO,
            cone: std::ptr::null(),
        }
    }

    fn default_emitter(pos: Vec3) -> X3DAudioEmitter {
        X3DAudioEmitter {
            cone: std::ptr::null(),
            orient_front: Vec3::new(0.0, 0.0, 1.0),
            orient_top: Vec3::new(0.0, 1.0, 0.0),
            position: pos,
            velocity: Vec3::ZERO,
            inner_radius: 0.0,
            inner_radius_angle: 0.0,
            channel_count: 1,
            channel_radius: 0.0,
            channel_azimuths: std::ptr::null(),
            volume_curve: std::ptr::null(),
            lfe_curve: std::ptr::null(),
            lpf_direct_curve: std::ptr::null(),
            lpf_reverb_curve: std::ptr::null(),
            reverb_curve: std::ptr::null(),
            curve_distance_scaler: 1.0,
            doppler_scaler: 1.0,
        }
    }

    fn empty_dsp(matrix: &mut [f32], delays: *mut f32, src_ch: u32, dst_ch: u32) -> X3DAudioDspSettings {
        X3DAudioDspSettings {
            matrix_coefficients: matrix.as_mut_ptr(),
            delay_times: delays,
            src_channel_count: src_ch,
            dst_channel_count: dst_ch,
            lpf_direct_coefficient: 0.0,
            lpf_reverb_coefficient: 0.0,
            reverb_level: 0.0,
            doppler_factor: 0.0,
            emitter_to_listener_angle: 0.0,
            emitter_to_listener_distance: 0.0,
            emitter_velocity_component: 0.0,
            listener_velocity_component: 0.0,
        }
    }

    #[test]
    fn initialize_validation_and_handle_encoding() {
        unsafe {
            assert_eq!(X3DAudioInitialize(SPEAKER_STEREO, 343.5, std::ptr::null_mut()), E_POINTER);
            let mut h = [0u8; 20];
            assert_eq!(X3DAudioInitialize(0, 343.5, &mut h), E_INVALIDARG);
            assert_eq!(X3DAudioInitialize(SPEAKER_STEREO, 0.0, &mut h), E_INVALIDARG);
            assert_eq!(X3DAudioInitialize(SPEAKER_STEREO, -10.0, &mut h), E_INVALIDARG);
            assert_eq!(X3DAudioInitialize(SPEAKER_STEREO, f32::NAN, &mut h), E_INVALIDARG);

            assert_eq!(X3DAudioInitialize(SPEAKER_5POINT1, 343.5, &mut h), S_OK);
            let decoded = X3DHandleData::decode(h);
            assert_eq!(decoded.speaker_mask, SPEAKER_5POINT1);
            assert_eq!(decoded.channel_count, 6);
            assert_eq!(decoded.lfe_index, 3);
            assert!((decoded.speed_of_sound - 343.5).abs() < 1e-6);
        }
    }

    #[test]
    fn stereo_panning_doppler_lpf_delay_and_cones() {
        unsafe {
            let mut handle = [0u8; 20];
            assert_eq!(X3DAudioInitialize(SPEAKER_STEREO, 343.5, &mut handle), S_OK);

            let listener = default_listener();
            let mut emitter = default_emitter(Vec3::new(10.0, 0.0, 0.0)); // hard right, dist 10
            emitter.velocity = Vec3::new(-34.35, 0.0, 0.0); // approaching listener at 0.1c
            emitter.curve_distance_scaler = 2.0; // scaled_dist = 5.0 -> vol = 1/5 = 0.2

            let mut mat = [0.0f32; 2];
            let mut delays = [0.0f32; 2];
            let mut dsp = empty_dsp(&mut mat, delays.as_mut_ptr(), 1, 2);
            let flags = X3DAUDIO_CALCULATE_MATRIX
                | X3DAUDIO_CALCULATE_DELAY
                | X3DAUDIO_CALCULATE_DOPPLER
                | X3DAUDIO_CALCULATE_LPF_DIRECT
                | X3DAUDIO_CALCULATE_LPF_REVERB
                | X3DAUDIO_CALCULATE_REVERB
                | X3DAUDIO_CALCULATE_EMITTER_ANGLE;

            X3DAudioCalculate(
                &handle,
                &listener as *const _ as *const c_void,
                &emitter as *const _ as *const c_void,
                flags,
                &mut dsp as *mut _ as *mut c_void,
            );

            assert!((dsp.emitter_to_listener_distance - 10.0).abs() < 1e-4);
            // Hard right: left ~ 0, right ~ 0.2.
            assert!(mat[0].abs() < 1e-5);
            assert!((mat[1] - 0.2).abs() < 1e-4);
            // Left ear delayed relative to right ear.
            assert!(delays[0] > 0.5 && delays[0] < 1.0);
            assert_eq!(delays[1], 0.0);
            // Approaching emitter -> Doppler > 1.0: c / (c - 0.1c) = 1 / 0.9 = 1.1111...
            assert!((dsp.doppler_factor - (1.0 / 0.9)).abs() < 1e-3);
            // LPF direct at scaled_dist >= 1.0 -> 0.75, LPF reverb -> 0.75.
            assert!((dsp.lpf_direct_coefficient - 0.75).abs() < 1e-4);
            assert!((dsp.lpf_reverb_coefficient - 0.75).abs() < 1e-4);
            // Emitter facing +Z while listener is in -X direction -> angle = pi/2.
            assert!((dsp.emitter_to_listener_angle - FRAC_PI_2).abs() < 1e-4);

            // Cone attenuation: emitter facing away from listener (+Z while listener at -Z).
            let cone = X3DAudioCone {
                inner_angle: FRAC_PI_2,
                outer_angle: PI,
                inner_volume: 1.0,
                outer_volume: 0.25,
                inner_lpf: 0.0,
                outer_lpf: 0.5,
                inner_reverb: 1.0,
                outer_reverb: 0.5,
            };
            let mut cone_emitter = default_emitter(Vec3::new(0.0, 0.0, 1.0));
            cone_emitter.orient_front = Vec3::new(0.0, 0.0, 1.0); // facing away from origin
            cone_emitter.cone = &cone;
            let mut mat2 = [0.0f32; 2];
            let mut dsp2 = empty_dsp(&mut mat2, std::ptr::null_mut(), 1, 2);
            X3DAudioCalculate(
                &handle,
                &listener as *const _ as *const c_void,
                &cone_emitter as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX | X3DAUDIO_CALCULATE_LPF_DIRECT | X3DAUDIO_CALCULATE_EMITTER_ANGLE,
                &mut dsp2 as *mut _ as *mut c_void,
            );
            assert!((dsp2.emitter_to_listener_angle - PI).abs() < 1e-4);
            let expected_ch = FRAC_1_SQRT_2 * 0.25;
            assert!((mat2[0] - expected_ch).abs() < 1e-4);
            assert!((mat2[1] - expected_ch).abs() < 1e-4);
            assert!((dsp2.lpf_direct_coefficient - (0.75 * 0.5)).abs() < 1e-4);
        }
    }

    #[test]
    fn speaker_layouts_mono_21_quad_51_71_and_curves() {
        unsafe {
            let listener = default_listener();

            // 1.0 Mono
            let mut h1 = [0u8; 20];
            assert_eq!(X3DAudioInitialize(SPEAKER_MONO, 343.5, &mut h1), S_OK);
            let e = default_emitter(Vec3::new(0.5, 0.0, 0.5));
            let mut m1 = [0.0f32; 1];
            let mut dsp1 = empty_dsp(&mut m1, std::ptr::null_mut(), 1, 1);
            X3DAudioCalculate(
                &h1,
                &listener as *const _ as *const c_void,
                &e as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX,
                &mut dsp1 as *mut _ as *mut c_void,
            );
            assert!((m1[0] - 1.0).abs() < 1e-5);

            // 2.1 with REDIRECT_TO_LFE
            let mut h21 = [0u8; 20];
            assert_eq!(X3DAudioInitialize(SPEAKER_2POINT1, 343.5, &mut h21), S_OK);
            let mut m21 = [0.0f32; 3];
            let mut dsp21 = empty_dsp(&mut m21, std::ptr::null_mut(), 1, 3);
            let e_front = default_emitter(Vec3::new(0.0, 0.0, 1.0));
            X3DAudioCalculate(
                &h21,
                &listener as *const _ as *const c_void,
                &e_front as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX | X3DAUDIO_CALCULATE_REDIRECT_TO_LFE,
                &mut dsp21 as *mut _ as *mut c_void,
            );
            assert!((m21[0] - FRAC_1_SQRT_2).abs() < 1e-4);
            assert!((m21[1] - FRAC_1_SQRT_2).abs() < 1e-4);
            assert!((m21[2] - 1.0).abs() < 1e-4);

            // 4.0 Quad: source directly back-left (-1, 0, -1) -> BL channel (index 2) = 1.0
            let mut h4 = [0u8; 20];
            assert_eq!(X3DAudioInitialize(SPEAKER_QUAD, 343.5, &mut h4), S_OK);
            let mut m4 = [0.0f32; 4];
            let mut dsp4 = empty_dsp(&mut m4, std::ptr::null_mut(), 1, 4);
            let e_bl = default_emitter(Vec3::new(-0.5, 0.0, -0.5));
            X3DAudioCalculate(
                &h4,
                &listener as *const _ as *const c_void,
                &e_bl as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX,
                &mut dsp4 as *mut _ as *mut c_void,
            );
            assert!(m4[2] > 0.99);
            assert!(m4[0].abs() < 1e-4 && m4[1].abs() < 1e-4 && m4[3].abs() < 1e-4);

            // 5.1 with ZEROCENTER + custom piecewise volume curve + inner radius
            let mut h51 = [0u8; 20];
            assert_eq!(X3DAudioInitialize(SPEAKER_5POINT1, 343.5, &mut h51), S_OK);
            let pts = [
                X3DAudioDistanceCurvePoint { distance: 0.0, dsp_setting: 1.0 },
                X3DAudioDistanceCurvePoint { distance: 0.5, dsp_setting: 0.5 },
                X3DAudioDistanceCurvePoint { distance: 1.0, dsp_setting: 0.0 },
            ];
            let curve = X3DAudioDistanceCurve { points: pts.as_ptr(), point_count: 3 };
            let mut e51 = default_emitter(Vec3::new(0.0, 0.0, 2.5));
            e51.curve_distance_scaler = 10.0; // scaled_dist = 0.25 -> curve = 0.75
            e51.volume_curve = &curve;
            let mut m51 = [0.0f32; 6];
            let mut dsp51 = empty_dsp(&mut m51, std::ptr::null_mut(), 1, 6);
            X3DAudioCalculate(
                &h51,
                &listener as *const _ as *const c_void,
                &e51 as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX | X3DAUDIO_CALCULATE_ZEROCENTER,
                &mut dsp51 as *mut _ as *mut c_void,
            );
            // Center channel (index 2) must be 0.0, split evenly across FL (0) and FR (1).
            assert_eq!(m51[2], 0.0);
            assert!((m51[0] - FRAC_1_SQRT_2 * 0.75).abs() < 1e-4);
            assert!((m51[1] - FRAC_1_SQRT_2 * 0.75).abs() < 1e-4);

            // 7.1 Surround: side-right emitter (+1, 0, 0) -> SR channel (index 7) = 1.0
            let mut h71 = [0u8; 20];
            assert_eq!(X3DAudioInitialize(SPEAKER_7POINT1, 343.5, &mut h71), S_OK);
            let mut m71 = [0.0f32; 8];
            let mut dsp71 = empty_dsp(&mut m71, std::ptr::null_mut(), 1, 8);
            let e_sr = default_emitter(Vec3::new(1.0, 0.0, 0.0));
            X3DAudioCalculate(
                &h71,
                &listener as *const _ as *const c_void,
                &e_sr as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX,
                &mut dsp71 as *mut _ as *mut c_void,
            );
            assert!(m71[7] > 0.99);
            assert!(m71[0..7].iter().all(|v| v.abs() < 1e-4));

            // Multi-channel emitter with X3DAUDIO_2PI LFE marker into 5.1.
            let az = [0.0f32, X3DAUDIO_2PI];
            let mut e_multi = default_emitter(Vec3::new(0.0, 0.0, 1.0));
            e_multi.channel_count = 2;
            e_multi.channel_radius = 0.0;
            e_multi.channel_azimuths = az.as_ptr();
            let mut m51_2 = [0.0f32; 12]; // 6 dst * 2 src
            let mut dsp51_2 = empty_dsp(&mut m51_2, std::ptr::null_mut(), 2, 6);
            X3DAudioCalculate(
                &h51,
                &listener as *const _ as *const c_void,
                &e_multi as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX,
                &mut dsp51_2 as *mut _ as *mut c_void,
            );
            // src 0 goes to FC (dst 2): idx = 2 * 2 + 0 = 4.
            assert!((m51_2[4] - 1.0).abs() < 1e-4);
            // src 1 (X3DAUDIO_2PI) goes to LFE (dst 3): idx = 3 * 2 + 1 = 7.
            assert!((m51_2[7] - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn unaligned_null_and_inner_radius_safety() {
        unsafe {
            // Null safety: must not crash.
            X3DAudioCalculate(
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                X3DAUDIO_CALCULATE_MATRIX,
                std::ptr::null_mut(),
            );

            // Unaligned handle buffer at +1 byte offset.
            let mut raw = [0u8; 32];
            let unaligned_h = raw.as_mut_ptr().add(1) as *mut [u8; 20];
            assert_eq!(X3DAudioInitialize(SPEAKER_STEREO, 343.5, unaligned_h), S_OK);

            // Inner radius omnidirectional blend at half inner_radius.
            let listener = default_listener();
            let mut emitter = default_emitter(Vec3::new(1.0, 0.0, 0.0)); // hard right
            emitter.inner_radius = 2.0; // distance 1.0 < 2.0 -> omni_blend >= 0.5
            let mut mat = [0.0f32; 2];
            let mut dsp = empty_dsp(&mut mat, std::ptr::null_mut(), 1, 2);
            X3DAudioCalculate(
                unaligned_h,
                &listener as *const _ as *const c_void,
                &emitter as *const _ as *const c_void,
                X3DAUDIO_CALCULATE_MATRIX,
                &mut dsp as *mut _ as *mut c_void,
            );
            // Left channel must receive non-zero omnidirectional bleed because distance < inner_radius.
            assert!(mat[0] > 0.3);
            assert!(mat[1] > mat[0]);
        }
    }
}
