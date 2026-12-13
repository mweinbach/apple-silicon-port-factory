// Ported from Wine 11.23 dlls/d3dx9_36/math.c & d3dx_helpers.c (LGPL-2.1-or-later)
//! Full D3DX9 / D3DX10 math library: vectors (`D3DXVECTOR2/3/4`), 4x4 matrices (`D3DXMATRIX`),
//! quaternions (`D3DXQUATERNION`), planes (`D3DXPLANE`), colors (`D3DXCOLOR`), IEEE/D3DX
//! float16 conversions, Fresnel term, Spherical Harmonics (`D3DXSH*`), geometric intersection &
//! bounding helpers, and `ID3DXMatrixStack` COM implementation.
//!
//! All guest memory reads/writes use `ptr::read_unaligned` / `ptr::write_unaligned` so unaligned
//! x86-64 pointers never cause UB on ARM64 or debug builds.

use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, write_null_out,
    ComObj, Guid,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub const D3DX_PI: f32 = 3.141592654_f32;
pub const D3DXSH_MINORDER: u32 = 2;
pub const D3DXSH_MAXORDER: u32 = 6;

pub const D3DERR_INVALIDCALL: HRESULT = 0x8876_086Cu32 as i32;

pub const IID_ID3DXMatrixStack: Guid = guid("c7885ba7-f990-4fe7-922d-8515e477dd85");

// ---------------------------------------------------------------------------
// ABI-Exact Math Structures
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DXVECTOR2 {
    pub x: f32,
    pub y: f32,
}
const _: () = assert!(std::mem::size_of::<D3DXVECTOR2>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DXVECTOR3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
const _: () = assert!(std::mem::size_of::<D3DXVECTOR3>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DXVECTOR4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}
const _: () = assert!(std::mem::size_of::<D3DXVECTOR4>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DXMATRIX {
    pub m: [[f32; 4]; 4],
}
const _: () = assert!(std::mem::size_of::<D3DXMATRIX>() == 64);

impl D3DXMATRIX {
    #[inline]
    pub const fn identity() -> Self {
        Self {
            m: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DXQUATERNION {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}
const _: () = assert!(std::mem::size_of::<D3DXQUATERNION>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DXPLANE {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
}
const _: () = assert!(std::mem::size_of::<D3DXPLANE>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DXCOLOR {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}
const _: () = assert!(std::mem::size_of::<D3DXCOLOR>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3DXFLOAT16 {
    pub value: u16,
}
const _: () = assert!(std::mem::size_of::<D3DXFLOAT16>() == 2);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DVIEWPORT9 {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub min_z: f32,
    pub max_z: f32,
}
const _: () = assert!(std::mem::size_of::<D3DVIEWPORT9>() == 24);

// ---------------------------------------------------------------------------
// Internal Value-Level Helpers
// ---------------------------------------------------------------------------

#[inline]
fn vec2_len(v: D3DXVECTOR2) -> f32 {
    (v.x * v.x + v.y * v.y).sqrt()
}

#[inline]
pub(super) fn vec3_dot(a: D3DXVECTOR3, b: D3DXVECTOR3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

#[inline]
fn vec3_len_sq(v: D3DXVECTOR3) -> f32 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

#[inline]
pub(super) fn vec3_len(v: D3DXVECTOR3) -> f32 {
    vec3_len_sq(v).sqrt()
}

#[inline]
pub(super) fn vec3_sub(a: D3DXVECTOR3, b: D3DXVECTOR3) -> D3DXVECTOR3 {
    D3DXVECTOR3 { x: a.x - b.x, y: a.y - b.y, z: a.z - b.z }
}

#[inline]
pub(super) fn vec3_cross(a: D3DXVECTOR3, b: D3DXVECTOR3) -> D3DXVECTOR3 {
    D3DXVECTOR3 {
        x: a.y * b.z - a.z * b.y,
        y: a.z * b.x - a.x * b.z,
        z: a.x * b.y - a.y * b.x,
    }
}

#[inline]
pub(super) fn vec3_normalize_val(v: D3DXVECTOR3) -> D3DXVECTOR3 {
    let norm = vec3_len(v);
    if norm == 0.0 {
        D3DXVECTOR3 { x: 0.0, y: 0.0, z: 0.0 }
    } else {
        D3DXVECTOR3 { x: v.x / norm, y: v.y / norm, z: v.z / norm }
    }
}

#[inline]
fn vec4_len(v: D3DXVECTOR4) -> f32 {
    (v.x * v.x + v.y * v.y + v.z * v.z + v.w * v.w).sqrt()
}

#[inline]
fn quat_dot(a: D3DXQUATERNION, b: D3DXQUATERNION) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w
}

#[inline]
fn quat_len_sq(q: D3DXQUATERNION) -> f32 {
    quat_dot(q, q)
}

#[inline]
fn quat_mul_val(q1: D3DXQUATERNION, q2: D3DXQUATERNION) -> D3DXQUATERNION {
    D3DXQUATERNION {
        x: q2.w * q1.x + q2.x * q1.w + q2.y * q1.z - q2.z * q1.y,
        y: q2.w * q1.y - q2.x * q1.z + q2.y * q1.w + q2.z * q1.x,
        z: q2.w * q1.z + q2.x * q1.y - q2.y * q1.x + q2.z * q1.w,
        w: q2.w * q1.w - q2.x * q1.x - q2.y * q1.y - q2.z * q1.z,
    }
}

#[inline]
fn quat_inv_val(q: D3DXQUATERNION) -> D3DXQUATERNION {
    let norm = quat_len_sq(q);
    D3DXQUATERNION { x: -q.x / norm, y: -q.y / norm, z: -q.z / norm, w: q.w / norm }
}

#[inline]
fn quat_exp_val(q: D3DXQUATERNION) -> D3DXQUATERNION {
    let norm = (q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
    if norm != 0.0 {
        let s = norm.sin() / norm;
        D3DXQUATERNION { x: s * q.x, y: s * q.y, z: s * q.z, w: norm.cos() }
    } else {
        D3DXQUATERNION { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }
    }
}

#[inline]
fn quat_ln_val(q: D3DXQUATERNION) -> D3DXQUATERNION {
    let t = if q.w >= 1.0 || q.w == -1.0 {
        1.0
    } else {
        q.w.acos() / (1.0 - q.w * q.w).sqrt()
    };
    D3DXQUATERNION { x: t * q.x, y: t * q.y, z: t * q.z, w: 0.0 }
}

#[inline]
fn quat_slerp_val(q1: D3DXQUATERNION, q2: D3DXQUATERNION, mut t: f32) -> D3DXQUATERNION {
    let mut temp = 1.0 - t;
    let mut dot = quat_dot(q1, q2);
    if dot < 0.0 {
        t = -t;
        dot = -dot;
    }
    if 1.0 - dot > 0.001 {
        let theta = dot.clamp(-1.0, 1.0).acos();
        let sin_theta = theta.sin();
        temp = (theta * temp).sin() / sin_theta;
        t = (theta * t).sin() / sin_theta;
    }
    D3DXQUATERNION {
        x: temp * q1.x + t * q2.x,
        y: temp * q1.y + t * q2.y,
        z: temp * q1.z + t * q2.z,
        w: temp * q1.w + t * q2.w,
    }
}

#[inline]
fn quat_from_matrix_val(m: &D3DXMATRIX) -> D3DXQUATERNION {
    let trace = m.m[0][0] + m.m[1][1] + m.m[2][2] + 1.0;
    if trace > 1.0 {
        let s = 2.0 * trace.sqrt();
        D3DXQUATERNION {
            x: (m.m[1][2] - m.m[2][1]) / s,
            y: (m.m[2][0] - m.m[0][2]) / s,
            z: (m.m[0][1] - m.m[1][0]) / s,
            w: 0.25 * s,
        }
    } else {
        let mut maxi = 0usize;
        for i in 1..3 {
            if m.m[i][i] > m.m[maxi][maxi] {
                maxi = i;
            }
        }
        match maxi {
            0 => {
                let s = 2.0 * (1.0 + m.m[0][0] - m.m[1][1] - m.m[2][2]).sqrt();
                D3DXQUATERNION {
                    x: 0.25 * s,
                    y: (m.m[0][1] + m.m[1][0]) / s,
                    z: (m.m[0][2] + m.m[2][0]) / s,
                    w: (m.m[1][2] - m.m[2][1]) / s,
                }
            }
            1 => {
                let s = 2.0 * (1.0 + m.m[1][1] - m.m[0][0] - m.m[2][2]).sqrt();
                D3DXQUATERNION {
                    x: (m.m[0][1] + m.m[1][0]) / s,
                    y: 0.25 * s,
                    z: (m.m[1][2] + m.m[2][1]) / s,
                    w: (m.m[2][0] - m.m[0][2]) / s,
                }
            }
            _ => {
                let s = 2.0 * (1.0 + m.m[2][2] - m.m[0][0] - m.m[1][1]).sqrt();
                D3DXQUATERNION {
                    x: (m.m[0][2] + m.m[2][0]) / s,
                    y: (m.m[1][2] + m.m[2][1]) / s,
                    z: 0.25 * s,
                    w: (m.m[0][1] - m.m[1][0]) / s,
                }
            }
        }
    }
}

#[inline]
fn plane_normalize_val(p: D3DXPLANE) -> D3DXPLANE {
    let norm = (p.a * p.a + p.b * p.b + p.c * p.c).sqrt();
    if norm != 0.0 {
        D3DXPLANE { a: p.a / norm, b: p.b / norm, c: p.c / norm, d: p.d / norm }
    } else {
        D3DXPLANE { a: 0.0, b: 0.0, c: 0.0, d: 0.0 }
    }
}

#[inline]
pub fn mat_mul_val(m1: &D3DXMATRIX, m2: &D3DXMATRIX) -> D3DXMATRIX {
    let mut out = D3DXMATRIX::default();
    for i in 0..4 {
        for j in 0..4 {
            out.m[i][j] = m1.m[i][0] * m2.m[0][j]
                + m1.m[i][1] * m2.m[1][j]
                + m1.m[i][2] * m2.m[2][j]
                + m1.m[i][3] * m2.m[3][j];
        }
    }
    out
}

#[inline]
pub fn mat_det_val(pm: &D3DXMATRIX) -> f32 {
    let t0 = pm.m[2][2] * pm.m[3][3] - pm.m[2][3] * pm.m[3][2];
    let t1 = pm.m[1][2] * pm.m[3][3] - pm.m[1][3] * pm.m[3][2];
    let t2 = pm.m[1][2] * pm.m[2][3] - pm.m[1][3] * pm.m[2][2];
    let v0 = pm.m[1][1] * t0 - pm.m[2][1] * t1 + pm.m[3][1] * t2;
    let v1 = -pm.m[1][0] * t0 + pm.m[2][0] * t1 - pm.m[3][0] * t2;

    let t0 = pm.m[1][0] * pm.m[2][1] - pm.m[2][0] * pm.m[1][1];
    let t1 = pm.m[1][0] * pm.m[3][1] - pm.m[3][0] * pm.m[1][1];
    let t2 = pm.m[2][0] * pm.m[3][1] - pm.m[3][0] * pm.m[2][1];
    let v2 = pm.m[3][3] * t0 - pm.m[2][3] * t1 + pm.m[1][3] * t2;
    let v3 = -pm.m[3][2] * t0 + pm.m[2][2] * t1 - pm.m[1][2] * t2;

    pm.m[0][0] * v0 + pm.m[0][1] * v1 + pm.m[0][2] * v2 + pm.m[0][3] * v3
}

pub fn mat_inv_val(pm: &D3DXMATRIX) -> Option<(D3DXMATRIX, f32)> {
    let mut v = [0.0f32; 16];

    let t0 = pm.m[2][2] * pm.m[3][3] - pm.m[2][3] * pm.m[3][2];
    let t1 = pm.m[1][2] * pm.m[3][3] - pm.m[1][3] * pm.m[3][2];
    let t2 = pm.m[1][2] * pm.m[2][3] - pm.m[1][3] * pm.m[2][2];
    v[0] = pm.m[1][1] * t0 - pm.m[2][1] * t1 + pm.m[3][1] * t2;
    v[4] = -pm.m[1][0] * t0 + pm.m[2][0] * t1 - pm.m[3][0] * t2;

    let t0 = pm.m[1][0] * pm.m[2][1] - pm.m[2][0] * pm.m[1][1];
    let t1 = pm.m[1][0] * pm.m[3][1] - pm.m[3][0] * pm.m[1][1];
    let t2 = pm.m[2][0] * pm.m[3][1] - pm.m[3][0] * pm.m[2][1];
    v[8] = pm.m[3][3] * t0 - pm.m[2][3] * t1 + pm.m[1][3] * t2;
    v[12] = -pm.m[3][2] * t0 + pm.m[2][2] * t1 - pm.m[1][2] * t2;

    let det = pm.m[0][0] * v[0] + pm.m[0][1] * v[4] + pm.m[0][2] * v[8] + pm.m[0][3] * v[12];
    if det == 0.0 {
        return None;
    }

    let t0 = pm.m[2][2] * pm.m[3][3] - pm.m[2][3] * pm.m[3][2];
    let t1 = pm.m[0][2] * pm.m[3][3] - pm.m[0][3] * pm.m[3][2];
    let t2 = pm.m[0][2] * pm.m[2][3] - pm.m[0][3] * pm.m[2][2];
    v[1] = -pm.m[0][1] * t0 + pm.m[2][1] * t1 - pm.m[3][1] * t2;
    v[5] = pm.m[0][0] * t0 - pm.m[2][0] * t1 + pm.m[3][0] * t2;

    let t0 = pm.m[0][0] * pm.m[2][1] - pm.m[2][0] * pm.m[0][1];
    let t1 = pm.m[3][0] * pm.m[0][1] - pm.m[0][0] * pm.m[3][1];
    let t2 = pm.m[2][0] * pm.m[3][1] - pm.m[3][0] * pm.m[2][1];
    v[9] = -pm.m[3][3] * t0 - pm.m[2][3] * t1 - pm.m[0][3] * t2;
    v[13] = pm.m[3][2] * t0 + pm.m[2][2] * t1 + pm.m[0][2] * t2;

    let t0 = pm.m[1][2] * pm.m[3][3] - pm.m[1][3] * pm.m[3][2];
    let t1 = pm.m[0][2] * pm.m[3][3] - pm.m[0][3] * pm.m[3][2];
    let t2 = pm.m[0][2] * pm.m[1][3] - pm.m[0][3] * pm.m[1][2];
    v[2] = pm.m[0][1] * t0 - pm.m[1][1] * t1 + pm.m[3][1] * t2;
    v[6] = -pm.m[0][0] * t0 + pm.m[1][0] * t1 - pm.m[3][0] * t2;

    let t0 = pm.m[0][0] * pm.m[1][1] - pm.m[1][0] * pm.m[0][1];
    let t1 = pm.m[3][0] * pm.m[0][1] - pm.m[0][0] * pm.m[3][1];
    let t2 = pm.m[1][0] * pm.m[3][1] - pm.m[3][0] * pm.m[1][1];
    v[10] = pm.m[3][3] * t0 + pm.m[1][3] * t1 + pm.m[0][3] * t2;
    v[14] = -pm.m[3][2] * t0 - pm.m[1][2] * t1 - pm.m[0][2] * t2;

    let t0 = pm.m[1][2] * pm.m[2][3] - pm.m[1][3] * pm.m[2][2];
    let t1 = pm.m[0][2] * pm.m[2][3] - pm.m[0][3] * pm.m[2][2];
    let t2 = pm.m[0][2] * pm.m[1][3] - pm.m[0][3] * pm.m[1][2];
    v[3] = -pm.m[0][1] * t0 + pm.m[1][1] * t1 - pm.m[2][1] * t2;
    v[7] = pm.m[0][0] * t0 - pm.m[1][0] * t1 + pm.m[2][0] * t2;

    v[11] = -pm.m[0][0] * (pm.m[1][1] * pm.m[2][3] - pm.m[1][3] * pm.m[2][1])
        + pm.m[1][0] * (pm.m[0][1] * pm.m[2][3] - pm.m[0][3] * pm.m[2][1])
        - pm.m[2][0] * (pm.m[0][1] * pm.m[1][3] - pm.m[0][3] * pm.m[1][1]);

    v[15] = pm.m[0][0] * (pm.m[1][1] * pm.m[2][2] - pm.m[1][2] * pm.m[2][1])
        - pm.m[1][0] * (pm.m[0][1] * pm.m[2][2] - pm.m[0][2] * pm.m[2][1])
        + pm.m[2][0] * (pm.m[0][1] * pm.m[1][2] - pm.m[0][2] * pm.m[1][1]);

    let inv_det = 1.0 / det;
    let mut out = D3DXMATRIX::default();
    for i in 0..4 {
        for j in 0..4 {
            out.m[i][j] = v[4 * i + j] * inv_det;
        }
    }
    Some((out, det))
}

#[inline]
pub fn mat_rotation_axis_val(v: D3DXVECTOR3, angle: f32) -> D3DXMATRIX {
    let nv = vec3_normalize_val(v);
    let sangle = angle.sin();
    let cangle = angle.cos();
    let cdiff = 1.0 - cangle;
    D3DXMATRIX {
        m: [
            [
                cdiff * nv.x * nv.x + cangle,
                cdiff * nv.y * nv.x + sangle * nv.z,
                cdiff * nv.z * nv.x - sangle * nv.y,
                0.0,
            ],
            [
                cdiff * nv.x * nv.y - sangle * nv.z,
                cdiff * nv.y * nv.y + cangle,
                cdiff * nv.z * nv.y + sangle * nv.x,
                0.0,
            ],
            [
                cdiff * nv.x * nv.z + sangle * nv.y,
                cdiff * nv.y * nv.z - sangle * nv.x,
                cdiff * nv.z * nv.z + cangle,
                0.0,
            ],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

#[inline]
pub fn mat_rotation_quaternion_val(pq: D3DXQUATERNION) -> D3DXMATRIX {
    let mut out = D3DXMATRIX::identity();
    out.m[0][0] = 1.0 - 2.0 * (pq.y * pq.y + pq.z * pq.z);
    out.m[0][1] = 2.0 * (pq.x * pq.y + pq.z * pq.w);
    out.m[0][2] = 2.0 * (pq.x * pq.z - pq.y * pq.w);
    out.m[1][0] = 2.0 * (pq.x * pq.y - pq.z * pq.w);
    out.m[1][1] = 1.0 - 2.0 * (pq.x * pq.x + pq.z * pq.z);
    out.m[1][2] = 2.0 * (pq.y * pq.z + pq.x * pq.w);
    out.m[2][0] = 2.0 * (pq.x * pq.z + pq.y * pq.w);
    out.m[2][1] = 2.0 * (pq.y * pq.z - pq.x * pq.w);
    out.m[2][2] = 1.0 - 2.0 * (pq.x * pq.x + pq.y * pq.y);
    out
}

#[inline]
pub fn mat_rotation_ypr_val(yaw: f32, pitch: f32, roll: f32) -> D3DXMATRIX {
    let (sroll, croll) = roll.sin_cos();
    let (spitch, cpitch) = pitch.sin_cos();
    let (syaw, cyaw) = yaw.sin_cos();
    D3DXMATRIX {
        m: [
            [
                sroll * spitch * syaw + croll * cyaw,
                sroll * cpitch,
                sroll * spitch * cyaw - croll * syaw,
                0.0,
            ],
            [
                croll * spitch * syaw - sroll * cyaw,
                croll * cpitch,
                croll * spitch * cyaw + sroll * syaw,
                0.0,
            ],
            [cpitch * syaw, -spitch, cpitch * cyaw, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

#[inline]
pub fn mat_scaling_val(sx: f32, sy: f32, sz: f32) -> D3DXMATRIX {
    let mut out = D3DXMATRIX::identity();
    out.m[0][0] = sx;
    out.m[1][1] = sy;
    out.m[2][2] = sz;
    out
}

#[inline]
pub fn mat_translation_val(x: f32, y: f32, z: f32) -> D3DXMATRIX {
    let mut out = D3DXMATRIX::identity();
    out.m[3][0] = x;
    out.m[3][1] = y;
    out.m[3][2] = z;
    out
}

// ---------------------------------------------------------------------------
// Color & Misc Functions
// ---------------------------------------------------------------------------

pub unsafe fn color_adjust_contrast(
    pout: *mut D3DXCOLOR,
    pc: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    if pout.is_null() || pc.is_null() {
        return pout;
    }
    let c = std::ptr::read_unaligned(pc);
    let out = D3DXCOLOR {
        r: 0.5 + s * (c.r - 0.5),
        g: 0.5 + s * (c.g - 0.5),
        b: 0.5 + s * (c.b - 0.5),
        a: c.a,
    };
    std::ptr::write_unaligned(pout, out);
    pout
}

pub unsafe fn color_adjust_saturation(
    pout: *mut D3DXCOLOR,
    pc: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    if pout.is_null() || pc.is_null() {
        return pout;
    }
    let c = std::ptr::read_unaligned(pc);
    let grey = c.r * 0.2125 + c.g * 0.7154 + c.b * 0.0721;
    let out = D3DXCOLOR {
        r: grey + s * (c.r - grey),
        g: grey + s * (c.g - grey),
        b: grey + s * (c.b - grey),
        a: c.a,
    };
    std::ptr::write_unaligned(pout, out);
    pout
}

pub fn fresnel_term(costheta: f32, refractionindex: f32) -> f32 {
    let g = (refractionindex * refractionindex + costheta * costheta - 1.0).sqrt();
    let a = g + costheta;
    let d = g - costheta;
    let num = costheta * a - 1.0;
    let den = costheta * d + 1.0;
    let result = (num * num) / (den * den) + 1.0;
    result * (0.5 * d * d / (a * a))
}

// ---------------------------------------------------------------------------
// Float16 Conversions (Exact Native D3DX9 Semantics)
// ---------------------------------------------------------------------------

pub fn float_32_to_16(input: f32) -> u16 {
    let sign = input.is_sign_negative();
    if input.is_infinite() || input.is_nan() {
        return if sign { 0xFFFF } else { 0x7FFF };
    }
    if input == 0.0 {
        return if sign { 0x8000 } else { 0x0000 };
    }

    let mut tmp = input.abs();
    let mut exp: i32 = 0;

    if tmp < 1024.0 {
        while tmp < 1024.0 {
            tmp *= 2.0;
            exp -= 1;
        }
    } else if tmp >= 2048.0 {
        while tmp >= 2048.0 {
            tmp /= 2.0;
            exp += 1;
        }
    }

    exp += 10 + 15;
    let origexp = exp;

    let mut mantissa = tmp as u32;
    let frac = tmp - (mantissa as f32);
    if (frac == 0.5 && (mantissa & 1) == 1) || frac > 0.5 {
        mantissa += 1;
    }
    if mantissa == 2048 {
        mantissa = 1024;
        exp += 1;
    }

    let mut ret: u16 = if exp > 31 {
        0x7FFF
    } else if exp <= 0 {
        if exp < -11 {
            return if sign { 0x8000 } else { 0x0000 };
        }
        let mut m = (tmp * 8192.0) as u32;
        m >>= (1 - origexp) as u32;
        m = m.wrapping_sub(!(m >> 13) & 1);
        m >>= 12;
        let rounding = m & 1;
        m >>= 1;
        (m + rounding) as u16
    } else {
        (((exp as u32) << 10) | (mantissa & 0x3FF)) as u16
    };

    if sign {
        ret |= 0x8000;
    }
    ret
}

/// Native D3DX9 `D3DXFloat16To32Array` treats exponent `e = 31` as a regular
/// number (e.g. `0x7fff -> 131008.0`, `0xffff -> -131008.0`), matching Wine 11.23.
pub fn float_16_to_32(input: u16) -> f32 {
    let s = input & 0x8000;
    let e = ((input & 0x7C00) >> 10) as i32;
    let m = (input & 0x03FF) as f32;
    let sgn = if s != 0 { -1.0f32 } else { 1.0f32 };

    if e == 0 {
        if m == 0.0 {
            sgn * 0.0
        } else {
            sgn * 2.0f32.powi(-14) * (m / 1024.0)
        }
    } else {
        sgn * 2.0f32.powi(e - 15) * (1.0 + m / 1024.0)
    }
}

pub unsafe fn float32_to_16_array(
    pout: *mut D3DXFLOAT16,
    pin: *const f32,
    n: u32,
) -> *mut D3DXFLOAT16 {
    if pout.is_null() || pin.is_null() {
        return pout;
    }
    for i in 0..n as usize {
        let f = std::ptr::read_unaligned(pin.add(i));
        std::ptr::write_unaligned(pout.add(i), D3DXFLOAT16 { value: float_32_to_16(f) });
    }
    pout
}

pub unsafe fn float16_to_32_array(
    pout: *mut f32,
    pin: *const D3DXFLOAT16,
    n: u32,
) -> *mut f32 {
    if pout.is_null() || pin.is_null() {
        return pout;
    }
    for i in 0..n as usize {
        let h = std::ptr::read_unaligned(pin.add(i));
        std::ptr::write_unaligned(pout.add(i), float_16_to_32(h.value));
    }
    pout
}

// ---------------------------------------------------------------------------
// Matrix Functions
// ---------------------------------------------------------------------------

pub unsafe fn matrix_affine_transformation(
    out: *mut D3DXMATRIX,
    scaling: f32,
    rotationcenter: *const D3DXVECTOR3,
    rotation: *const D3DXQUATERNION,
    translation: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    if out.is_null() {
        return out;
    }
    let mut m = D3DXMATRIX::identity();
    if !rotation.is_null() {
        let r = std::ptr::read_unaligned(rotation);
        let t00 = 1.0 - 2.0 * (r.y * r.y + r.z * r.z);
        let t01 = 2.0 * (r.x * r.y + r.z * r.w);
        let t02 = 2.0 * (r.x * r.z - r.y * r.w);
        let t10 = 2.0 * (r.x * r.y - r.z * r.w);
        let t11 = 1.0 - 2.0 * (r.x * r.x + r.z * r.z);
        let t12 = 2.0 * (r.y * r.z + r.x * r.w);
        let t20 = 2.0 * (r.x * r.z + r.y * r.w);
        let t21 = 2.0 * (r.y * r.z - r.x * r.w);
        let t22 = 1.0 - 2.0 * (r.x * r.x + r.y * r.y);

        m.m[0][0] = scaling * t00;
        m.m[0][1] = scaling * t01;
        m.m[0][2] = scaling * t02;
        m.m[1][0] = scaling * t10;
        m.m[1][1] = scaling * t11;
        m.m[1][2] = scaling * t12;
        m.m[2][0] = scaling * t20;
        m.m[2][1] = scaling * t21;
        m.m[2][2] = scaling * t22;

        if !rotationcenter.is_null() {
            let rc = std::ptr::read_unaligned(rotationcenter);
            m.m[3][0] = rc.x * (1.0 - t00) - rc.y * t10 - rc.z * t20;
            m.m[3][1] = rc.y * (1.0 - t11) - rc.x * t01 - rc.z * t21;
            m.m[3][2] = rc.z * (1.0 - t22) - rc.x * t02 - rc.y * t12;
        }
    } else {
        m.m[0][0] = scaling;
        m.m[1][1] = scaling;
        m.m[2][2] = scaling;
    }

    if !translation.is_null() {
        let tr = std::ptr::read_unaligned(translation);
        m.m[3][0] += tr.x;
        m.m[3][1] += tr.y;
        m.m[3][2] += tr.z;
    }

    std::ptr::write_unaligned(out, m);
    out
}

pub unsafe fn matrix_affine_transformation_2d(
    out: *mut D3DXMATRIX,
    scaling: f32,
    rotationcenter: *const D3DXVECTOR2,
    rotation: f32,
    translation: *const D3DXVECTOR2,
) -> *mut D3DXMATRIX {
    if out.is_null() {
        return out;
    }
    let s = (rotation * 0.5).sin();
    let tmp1 = 1.0 - 2.0 * s * s;
    let tmp2 = 2.0 * s * (rotation * 0.5).cos();

    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = scaling * tmp1;
    m.m[0][1] = scaling * tmp2;
    m.m[1][0] = -scaling * tmp2;
    m.m[1][1] = scaling * tmp1;

    if !rotationcenter.is_null() {
        let rc = std::ptr::read_unaligned(rotationcenter);
        m.m[3][0] = rc.y * tmp2 - rc.x * tmp1 + rc.x;
        m.m[3][1] = -rc.x * tmp2 - rc.y * tmp1 + rc.y;
    }
    if !translation.is_null() {
        let tr = std::ptr::read_unaligned(translation);
        m.m[3][0] += tr.x;
        m.m[3][1] += tr.y;
    }

    std::ptr::write_unaligned(out, m);
    out
}

pub unsafe fn matrix_decompose(
    poutscale: *mut D3DXVECTOR3,
    poutrotation: *mut D3DXQUATERNION,
    pouttranslation: *mut D3DXVECTOR3,
    pm: *const D3DXMATRIX,
) -> HRESULT {
    if poutscale.is_null() || poutrotation.is_null() || pouttranslation.is_null() || pm.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = std::ptr::read_unaligned(pm);
    let sx = vec3_len(D3DXVECTOR3 { x: m.m[0][0], y: m.m[0][1], z: m.m[0][2] });
    let sy = vec3_len(D3DXVECTOR3 { x: m.m[1][0], y: m.m[1][1], z: m.m[1][2] });
    let sz = vec3_len(D3DXVECTOR3 { x: m.m[2][0], y: m.m[2][1], z: m.m[2][2] });

    std::ptr::write_unaligned(poutscale, D3DXVECTOR3 { x: sx, y: sy, z: sz });
    std::ptr::write_unaligned(
        pouttranslation,
        D3DXVECTOR3 { x: m.m[3][0], y: m.m[3][1], z: m.m[3][2] },
    );

    if sx == 0.0 || sy == 0.0 || sz == 0.0 {
        return D3DERR_INVALIDCALL;
    }

    let mut normalized = D3DXMATRIX::identity();
    normalized.m[0][0] = m.m[0][0] / sx;
    normalized.m[0][1] = m.m[0][1] / sx;
    normalized.m[0][2] = m.m[0][2] / sx;
    normalized.m[1][0] = m.m[1][0] / sy;
    normalized.m[1][1] = m.m[1][1] / sy;
    normalized.m[1][2] = m.m[1][2] / sy;
    normalized.m[2][0] = m.m[2][0] / sz;
    normalized.m[2][1] = m.m[2][1] / sz;
    normalized.m[2][2] = m.m[2][2] / sz;

    std::ptr::write_unaligned(poutrotation, quat_from_matrix_val(&normalized));
    S_OK
}

pub unsafe fn matrix_determinant(pm: *const D3DXMATRIX) -> f32 {
    if pm.is_null() {
        return 0.0;
    }
    mat_det_val(&std::ptr::read_unaligned(pm))
}

pub unsafe fn matrix_inverse(
    pout: *mut D3DXMATRIX,
    pdeterminant: *mut f32,
    pm: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    if pout.is_null() || pm.is_null() {
        return std::ptr::null_mut();
    }
    let m = std::ptr::read_unaligned(pm);
    let Some((inv, det)) = mat_inv_val(&m) else {
        return std::ptr::null_mut();
    };
    if !pdeterminant.is_null() {
        std::ptr::write_unaligned(pdeterminant, det);
    }
    std::ptr::write_unaligned(pout, inv);
    pout
}

pub unsafe fn matrix_look_at_lh(
    out: *mut D3DXMATRIX,
    eye: *const D3DXVECTOR3,
    at: *const D3DXVECTOR3,
    up: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    if out.is_null() || eye.is_null() || at.is_null() || up.is_null() {
        return out;
    }
    let eye = std::ptr::read_unaligned(eye);
    let at = std::ptr::read_unaligned(at);
    let up = std::ptr::read_unaligned(up);

    let vec = vec3_normalize_val(vec3_sub(at, eye));
    let right = vec3_normalize_val(vec3_cross(up, vec));
    let upn = vec3_normalize_val(vec3_cross(vec, right));

    let m = D3DXMATRIX {
        m: [
            [right.x, upn.x, vec.x, 0.0],
            [right.y, upn.y, vec.y, 0.0],
            [right.z, upn.z, vec.z, 0.0],
            [-vec3_dot(right, eye), -vec3_dot(upn, eye), -vec3_dot(vec, eye), 1.0],
        ],
    };
    std::ptr::write_unaligned(out, m);
    out
}

pub unsafe fn matrix_look_at_rh(
    out: *mut D3DXMATRIX,
    eye: *const D3DXVECTOR3,
    at: *const D3DXVECTOR3,
    up: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    if out.is_null() || eye.is_null() || at.is_null() || up.is_null() {
        return out;
    }
    let eye = std::ptr::read_unaligned(eye);
    let at = std::ptr::read_unaligned(at);
    let up = std::ptr::read_unaligned(up);

    let vec = vec3_normalize_val(vec3_sub(at, eye));
    let right = vec3_normalize_val(vec3_cross(up, vec));
    let upn = vec3_normalize_val(vec3_cross(vec, right));

    let m = D3DXMATRIX {
        m: [
            [-right.x, upn.x, -vec.x, 0.0],
            [-right.y, upn.y, -vec.y, 0.0],
            [-right.z, upn.z, -vec.z, 0.0],
            [vec3_dot(right, eye), -vec3_dot(upn, eye), vec3_dot(vec, eye), 1.0],
        ],
    };
    std::ptr::write_unaligned(out, m);
    out
}

pub unsafe fn matrix_multiply(
    pout: *mut D3DXMATRIX,
    pm1: *const D3DXMATRIX,
    pm2: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    if pout.is_null() || pm1.is_null() || pm2.is_null() {
        return pout;
    }
    let m1 = std::ptr::read_unaligned(pm1);
    let m2 = std::ptr::read_unaligned(pm2);
    std::ptr::write_unaligned(pout, mat_mul_val(&m1, &m2));
    pout
}

pub unsafe fn matrix_multiply_transpose(
    pout: *mut D3DXMATRIX,
    pm1: *const D3DXMATRIX,
    pm2: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    if pout.is_null() || pm1.is_null() || pm2.is_null() {
        return pout;
    }
    let m1 = std::ptr::read_unaligned(pm1);
    let m2 = std::ptr::read_unaligned(pm2);
    let mut temp = D3DXMATRIX::default();
    for i in 0..4 {
        for j in 0..4 {
            temp.m[j][i] = m1.m[i][0] * m2.m[0][j]
                + m1.m[i][1] * m2.m[1][j]
                + m1.m[i][2] * m2.m[2][j]
                + m1.m[i][3] * m2.m[3][j];
        }
    }
    std::ptr::write_unaligned(pout, temp);
    pout
}

pub unsafe fn matrix_ortho_lh(
    pout: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 / w;
    m.m[1][1] = 2.0 / h;
    m.m[2][2] = 1.0 / (zf - zn);
    m.m[3][2] = zn / (zn - zf);
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_ortho_rh(
    pout: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 / w;
    m.m[1][1] = 2.0 / h;
    m.m[2][2] = 1.0 / (zn - zf);
    m.m[3][2] = zn / (zn - zf);
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_ortho_off_center_lh(
    pout: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 / (r - l);
    m.m[1][1] = 2.0 / (t - b);
    m.m[2][2] = 1.0 / (zf - zn);
    m.m[3][0] = -1.0 - 2.0 * l / (r - l);
    m.m[3][1] = 1.0 + 2.0 * t / (b - t);
    m.m[3][2] = zn / (zn - zf);
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_ortho_off_center_rh(
    pout: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 / (r - l);
    m.m[1][1] = 2.0 / (t - b);
    m.m[2][2] = 1.0 / (zn - zf);
    m.m[3][0] = -1.0 - 2.0 * l / (r - l);
    m.m[3][1] = 1.0 + 2.0 * t / (b - t);
    m.m[3][2] = zn / (zn - zf);
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_perspective_fov_lh(
    pout: *mut D3DXMATRIX,
    fovy: f32,
    aspect: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    let tan_half = (fovy * 0.5).tan();
    m.m[0][0] = 1.0 / (aspect * tan_half);
    m.m[1][1] = 1.0 / tan_half;
    m.m[2][2] = zf / (zf - zn);
    m.m[2][3] = 1.0;
    m.m[3][2] = (zf * zn) / (zn - zf);
    m.m[3][3] = 0.0;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_perspective_fov_rh(
    pout: *mut D3DXMATRIX,
    fovy: f32,
    aspect: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    let tan_half = (fovy * 0.5).tan();
    m.m[0][0] = 1.0 / (aspect * tan_half);
    m.m[1][1] = 1.0 / tan_half;
    m.m[2][2] = zf / (zn - zf);
    m.m[2][3] = -1.0;
    m.m[3][2] = (zf * zn) / (zn - zf);
    m.m[3][3] = 0.0;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_perspective_lh(
    pout: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 * zn / w;
    m.m[1][1] = 2.0 * zn / h;
    m.m[2][2] = zf / (zf - zn);
    m.m[3][2] = (zn * zf) / (zn - zf);
    m.m[2][3] = 1.0;
    m.m[3][3] = 0.0;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_perspective_rh(
    pout: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 * zn / w;
    m.m[1][1] = 2.0 * zn / h;
    m.m[2][2] = zf / (zn - zf);
    m.m[3][2] = (zn * zf) / (zn - zf);
    m.m[2][3] = -1.0;
    m.m[3][3] = 0.0;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_perspective_off_center_lh(
    pout: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 * zn / (r - l);
    m.m[1][1] = -2.0 * zn / (b - t);
    m.m[2][0] = -1.0 - 2.0 * l / (r - l);
    m.m[2][1] = 1.0 + 2.0 * t / (b - t);
    m.m[2][2] = -zf / (zn - zf);
    m.m[3][2] = (zn * zf) / (zn - zf);
    m.m[2][3] = 1.0;
    m.m[3][3] = 0.0;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_perspective_off_center_rh(
    pout: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 2.0 * zn / (r - l);
    m.m[1][1] = -2.0 * zn / (b - t);
    m.m[2][0] = 1.0 + 2.0 * l / (r - l);
    m.m[2][1] = -1.0 - 2.0 * t / (b - t);
    m.m[2][2] = zf / (zn - zf);
    m.m[3][2] = (zn * zf) / (zn - zf);
    m.m[2][3] = -1.0;
    m.m[3][3] = 0.0;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_reflect(
    pout: *mut D3DXMATRIX,
    pplane: *const D3DXPLANE,
) -> *mut D3DXMATRIX {
    if pout.is_null() || pplane.is_null() {
        return pout;
    }
    let np = plane_normalize_val(std::ptr::read_unaligned(pplane));
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = 1.0 - 2.0 * np.a * np.a;
    m.m[0][1] = -2.0 * np.a * np.b;
    m.m[0][2] = -2.0 * np.a * np.c;
    m.m[1][0] = -2.0 * np.a * np.b;
    m.m[1][1] = 1.0 - 2.0 * np.b * np.b;
    m.m[1][2] = -2.0 * np.b * np.c;
    m.m[2][0] = -2.0 * np.c * np.a;
    m.m[2][1] = -2.0 * np.c * np.b;
    m.m[2][2] = 1.0 - 2.0 * np.c * np.c;
    m.m[3][0] = -2.0 * np.d * np.a;
    m.m[3][1] = -2.0 * np.d * np.b;
    m.m[3][2] = -2.0 * np.d * np.c;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_rotation_axis(
    out: *mut D3DXMATRIX,
    v: *const D3DXVECTOR3,
    angle: f32,
) -> *mut D3DXMATRIX {
    if out.is_null() || v.is_null() {
        return out;
    }
    let m = mat_rotation_axis_val(std::ptr::read_unaligned(v), angle);
    std::ptr::write_unaligned(out, m);
    out
}

pub unsafe fn matrix_rotation_quaternion(
    pout: *mut D3DXMATRIX,
    pq: *const D3DXQUATERNION,
) -> *mut D3DXMATRIX {
    if pout.is_null() || pq.is_null() {
        return pout;
    }
    let m = mat_rotation_quaternion_val(std::ptr::read_unaligned(pq));
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_rotation_x(pout: *mut D3DXMATRIX, angle: f32) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let (s, c) = angle.sin_cos();
    let mut m = D3DXMATRIX::identity();
    m.m[1][1] = c;
    m.m[2][2] = c;
    m.m[1][2] = s;
    m.m[2][1] = -s;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_rotation_y(pout: *mut D3DXMATRIX, angle: f32) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let (s, c) = angle.sin_cos();
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = c;
    m.m[2][2] = c;
    m.m[0][2] = -s;
    m.m[2][0] = s;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_rotation_z(pout: *mut D3DXMATRIX, angle: f32) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    let (s, c) = angle.sin_cos();
    let mut m = D3DXMATRIX::identity();
    m.m[0][0] = c;
    m.m[1][1] = c;
    m.m[0][1] = s;
    m.m[1][0] = -s;
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_rotation_yaw_pitch_roll(
    out: *mut D3DXMATRIX,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> *mut D3DXMATRIX {
    if out.is_null() {
        return out;
    }
    std::ptr::write_unaligned(out, mat_rotation_ypr_val(yaw, pitch, roll));
    out
}

pub unsafe fn matrix_scaling(
    pout: *mut D3DXMATRIX,
    sx: f32,
    sy: f32,
    sz: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    std::ptr::write_unaligned(pout, mat_scaling_val(sx, sy, sz));
    pout
}

pub unsafe fn matrix_shadow(
    pout: *mut D3DXMATRIX,
    plight: *const D3DXVECTOR4,
    pplane: *const D3DXPLANE,
) -> *mut D3DXMATRIX {
    if pout.is_null() || plight.is_null() || pplane.is_null() {
        return pout;
    }
    let light = std::ptr::read_unaligned(plight);
    let np = plane_normalize_val(std::ptr::read_unaligned(pplane));
    let dot = np.a * light.x + np.b * light.y + np.c * light.z + np.d * light.w;
    let m = D3DXMATRIX {
        m: [
            [
                dot - np.a * light.x,
                -np.a * light.y,
                -np.a * light.z,
                -np.a * light.w,
            ],
            [
                -np.b * light.x,
                dot - np.b * light.y,
                -np.b * light.z,
                -np.b * light.w,
            ],
            [
                -np.c * light.x,
                -np.c * light.y,
                dot - np.c * light.z,
                -np.c * light.w,
            ],
            [
                -np.d * light.x,
                -np.d * light.y,
                -np.d * light.z,
                dot - np.d * light.w,
            ],
        ],
    };
    std::ptr::write_unaligned(pout, m);
    pout
}

pub unsafe fn matrix_transformation(
    out: *mut D3DXMATRIX,
    scaling_center: *const D3DXVECTOR3,
    scaling_rotation: *const D3DXQUATERNION,
    scaling: *const D3DXVECTOR3,
    rotation_center: *const D3DXVECTOR3,
    rotation: *const D3DXQUATERNION,
    translation: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    if out.is_null() {
        return out;
    }
    let mut m1 = if !scaling.is_null() {
        let s = std::ptr::read_unaligned(scaling);
        let sc = if scaling_center.is_null() {
            D3DXVECTOR3::default()
        } else {
            std::ptr::read_unaligned(scaling_center)
        };
        let mut acc = mat_translation_val(-sc.x, -sc.y, -sc.z);
        if !scaling_rotation.is_null() {
            let sr = std::ptr::read_unaligned(scaling_rotation);
            let inv_sr = D3DXQUATERNION { x: -sr.x, y: -sr.y, z: -sr.z, w: sr.w };
            acc = mat_mul_val(&acc, &mat_rotation_quaternion_val(inv_sr));
            acc = mat_mul_val(&acc, &mat_scaling_val(s.x, s.y, s.z));
            acc = mat_mul_val(&acc, &mat_rotation_quaternion_val(sr));
        } else {
            acc = mat_mul_val(&acc, &mat_scaling_val(s.x, s.y, s.z));
        }
        mat_mul_val(&acc, &mat_translation_val(sc.x, sc.y, sc.z))
    } else {
        D3DXMATRIX::identity()
    };

    if !rotation.is_null() {
        let r = std::ptr::read_unaligned(rotation);
        let rc = if rotation_center.is_null() {
            D3DXVECTOR3::default()
        } else {
            std::ptr::read_unaligned(rotation_center)
        };
        m1 = mat_mul_val(&m1, &mat_translation_val(-rc.x, -rc.y, -rc.z));
        m1 = mat_mul_val(&m1, &mat_rotation_quaternion_val(r));
        m1 = mat_mul_val(&m1, &mat_translation_val(rc.x, rc.y, rc.z));
    }

    if !translation.is_null() {
        let t = std::ptr::read_unaligned(translation);
        m1 = mat_mul_val(&m1, &mat_translation_val(t.x, t.y, t.z));
    }

    std::ptr::write_unaligned(out, m1);
    out
}

pub unsafe fn matrix_transformation_2d(
    out: *mut D3DXMATRIX,
    scaling_center: *const D3DXVECTOR2,
    scaling_rotation: f32,
    scaling: *const D3DXVECTOR2,
    rotation_center: *const D3DXVECTOR2,
    rotation: f32,
    translation: *const D3DXVECTOR2,
) -> *mut D3DXMATRIX {
    let sc = if scaling_center.is_null() {
        None
    } else {
        let v = std::ptr::read_unaligned(scaling_center);
        Some(D3DXVECTOR3 { x: v.x, y: v.y, z: 0.0 })
    };
    let s = if scaling.is_null() {
        None
    } else {
        let v = std::ptr::read_unaligned(scaling);
        Some(D3DXVECTOR3 { x: v.x, y: v.y, z: 1.0 })
    };
    let rc = if rotation_center.is_null() {
        None
    } else {
        let v = std::ptr::read_unaligned(rotation_center);
        Some(D3DXVECTOR3 { x: v.x, y: v.y, z: 0.0 })
    };
    let t = if translation.is_null() {
        None
    } else {
        let v = std::ptr::read_unaligned(translation);
        Some(D3DXVECTOR3 { x: v.x, y: v.y, z: 0.0 })
    };
    let r = if rotation != 0.0 {
        Some(D3DXQUATERNION {
            x: 0.0,
            y: 0.0,
            z: (rotation * 0.5).sin(),
            w: (rotation * 0.5).cos(),
        })
    } else {
        None
    };
    let sr = if scaling_rotation != 0.0 {
        Some(D3DXQUATERNION {
            x: 0.0,
            y: 0.0,
            z: (scaling_rotation * 0.5).sin(),
            w: (scaling_rotation * 0.5).cos(),
        })
    } else {
        None
    };
    matrix_transformation(
        out,
        sc.as_ref().map_or(std::ptr::null(), |v| v as *const _),
        sr.as_ref().map_or(std::ptr::null(), |v| v as *const _),
        s.as_ref().map_or(std::ptr::null(), |v| v as *const _),
        rc.as_ref().map_or(std::ptr::null(), |v| v as *const _),
        r.as_ref().map_or(std::ptr::null(), |v| v as *const _),
        t.as_ref().map_or(std::ptr::null(), |v| v as *const _),
    )
}

pub unsafe fn matrix_translation(
    pout: *mut D3DXMATRIX,
    x: f32,
    y: f32,
    z: f32,
) -> *mut D3DXMATRIX {
    if pout.is_null() {
        return pout;
    }
    std::ptr::write_unaligned(pout, mat_translation_val(x, y, z));
    pout
}

pub unsafe fn matrix_transpose(
    out: *mut D3DXMATRIX,
    input: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    if out.is_null() || input.is_null() {
        return out;
    }
    let m = std::ptr::read_unaligned(input);
    let mut res = D3DXMATRIX::default();
    for i in 0..4 {
        for j in 0..4 {
            res.m[i][j] = m.m[j][i];
        }
    }
    std::ptr::write_unaligned(out, res);
    out
}

// ---------------------------------------------------------------------------
// Plane Functions
// ---------------------------------------------------------------------------

pub unsafe fn plane_from_point_normal(
    pout: *mut D3DXPLANE,
    pvpoint: *const D3DXVECTOR3,
    pvnormal: *const D3DXVECTOR3,
) -> *mut D3DXPLANE {
    if pout.is_null() || pvpoint.is_null() || pvnormal.is_null() {
        return pout;
    }
    let pt = std::ptr::read_unaligned(pvpoint);
    let n = std::ptr::read_unaligned(pvnormal);
    std::ptr::write_unaligned(
        pout,
        D3DXPLANE { a: n.x, b: n.y, c: n.z, d: -vec3_dot(pt, n) },
    );
    pout
}

pub unsafe fn plane_from_points(
    pout: *mut D3DXPLANE,
    pv1: *const D3DXVECTOR3,
    pv2: *const D3DXVECTOR3,
    pv3: *const D3DXVECTOR3,
) -> *mut D3DXPLANE {
    if pout.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let edge1 = vec3_sub(v2, v1);
    let edge2 = vec3_sub(v3, v1);
    let normal = vec3_normalize_val(vec3_cross(edge1, edge2));
    std::ptr::write_unaligned(
        pout,
        D3DXPLANE { a: normal.x, b: normal.y, c: normal.z, d: -vec3_dot(v1, normal) },
    );
    pout
}

pub unsafe fn plane_intersect_line(
    pout: *mut D3DXVECTOR3,
    pp: *const D3DXPLANE,
    pv1: *const D3DXVECTOR3,
    pv2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pp.is_null() || pv1.is_null() || pv2.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(pp);
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let normal = D3DXVECTOR3 { x: p.a, y: p.b, z: p.c };
    let dir = vec3_sub(v2, v1);
    let dot = vec3_dot(normal, dir);
    if dot == 0.0 {
        return std::ptr::null_mut();
    }
    let temp = (p.d + vec3_dot(normal, v1)) / dot;
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR3 {
            x: v1.x - temp * dir.x,
            y: v1.y - temp * dir.y,
            z: v1.z - temp * dir.z,
        },
    );
    pout
}

pub unsafe fn plane_normalize(out: *mut D3DXPLANE, p: *const D3DXPLANE) -> *mut D3DXPLANE {
    if out.is_null() || p.is_null() {
        return out;
    }
    let res = plane_normalize_val(std::ptr::read_unaligned(p));
    std::ptr::write_unaligned(out, res);
    out
}

pub unsafe fn plane_transform(
    pout: *mut D3DXPLANE,
    pplane: *const D3DXPLANE,
    pm: *const D3DXMATRIX,
) -> *mut D3DXPLANE {
    if pout.is_null() || pplane.is_null() || pm.is_null() {
        return pout;
    }
    let pl = std::ptr::read_unaligned(pplane);
    let m = std::ptr::read_unaligned(pm);
    let out = D3DXPLANE {
        a: m.m[0][0] * pl.a + m.m[1][0] * pl.b + m.m[2][0] * pl.c + m.m[3][0] * pl.d,
        b: m.m[0][1] * pl.a + m.m[1][1] * pl.b + m.m[2][1] * pl.c + m.m[3][1] * pl.d,
        c: m.m[0][2] * pl.a + m.m[1][2] * pl.b + m.m[2][2] * pl.c + m.m[3][2] * pl.d,
        d: m.m[0][3] * pl.a + m.m[1][3] * pl.b + m.m[2][3] * pl.c + m.m[3][3] * pl.d,
    };
    std::ptr::write_unaligned(pout, out);
    pout
}

pub unsafe fn plane_transform_array(
    out: *mut D3DXPLANE,
    outstride: u32,
    input: *const D3DXPLANE,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXPLANE {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXPLANE;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXPLANE;
        plane_transform(o, inp, matrix);
    }
    out
}

// ---------------------------------------------------------------------------
// Quaternion Functions
// ---------------------------------------------------------------------------

pub unsafe fn quaternion_barycentric(
    pout: *mut D3DXQUATERNION,
    pq1: *const D3DXQUATERNION,
    pq2: *const D3DXQUATERNION,
    pq3: *const D3DXQUATERNION,
    f: f32,
    g: f32,
) -> *mut D3DXQUATERNION {
    if pout.is_null() || pq1.is_null() || pq2.is_null() || pq3.is_null() {
        return pout;
    }
    let q1 = std::ptr::read_unaligned(pq1);
    let q2 = std::ptr::read_unaligned(pq2);
    let q3 = std::ptr::read_unaligned(pq3);
    let s = f + g;
    let t1 = quat_slerp_val(q1, q2, s);
    let t2 = quat_slerp_val(q1, q3, s);
    let res = quat_slerp_val(t1, t2, g / s);
    std::ptr::write_unaligned(pout, res);
    pout
}

pub unsafe fn quaternion_exp(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    if out.is_null() || q.is_null() {
        return out;
    }
    std::ptr::write_unaligned(out, quat_exp_val(std::ptr::read_unaligned(q)));
    out
}

pub unsafe fn quaternion_inverse(
    pout: *mut D3DXQUATERNION,
    pq: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    if pout.is_null() || pq.is_null() {
        return pout;
    }
    std::ptr::write_unaligned(pout, quat_inv_val(std::ptr::read_unaligned(pq)));
    pout
}

pub unsafe fn quaternion_ln(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    if out.is_null() || q.is_null() {
        return out;
    }
    std::ptr::write_unaligned(out, quat_ln_val(std::ptr::read_unaligned(q)));
    out
}

pub unsafe fn quaternion_multiply(
    pout: *mut D3DXQUATERNION,
    pq1: *const D3DXQUATERNION,
    pq2: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    if pout.is_null() || pq1.is_null() || pq2.is_null() {
        return pout;
    }
    let q1 = std::ptr::read_unaligned(pq1);
    let q2 = std::ptr::read_unaligned(pq2);
    std::ptr::write_unaligned(pout, quat_mul_val(q1, q2));
    pout
}

pub unsafe fn quaternion_normalize(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    if out.is_null() || q.is_null() {
        return out;
    }
    let qv = std::ptr::read_unaligned(q);
    let norm = quat_len_sq(qv).sqrt();
    if norm == 0.0 {
        std::ptr::write_unaligned(out, D3DXQUATERNION { x: 0.0, y: 0.0, z: 0.0, w: 0.0 });
    } else {
        std::ptr::write_unaligned(
            out,
            D3DXQUATERNION { x: qv.x / norm, y: qv.y / norm, z: qv.z / norm, w: qv.w / norm },
        );
    }
    out
}

pub unsafe fn quaternion_rotation_axis(
    out: *mut D3DXQUATERNION,
    v: *const D3DXVECTOR3,
    angle: f32,
) -> *mut D3DXQUATERNION {
    if out.is_null() || v.is_null() {
        return out;
    }
    let nv = vec3_normalize_val(std::ptr::read_unaligned(v));
    let (s, c) = (angle * 0.5).sin_cos();
    std::ptr::write_unaligned(
        out,
        D3DXQUATERNION { x: s * nv.x, y: s * nv.y, z: s * nv.z, w: c },
    );
    out
}

pub unsafe fn quaternion_rotation_matrix(
    out: *mut D3DXQUATERNION,
    m: *const D3DXMATRIX,
) -> *mut D3DXQUATERNION {
    if out.is_null() || m.is_null() {
        return out;
    }
    let mv = std::ptr::read_unaligned(m);
    std::ptr::write_unaligned(out, quat_from_matrix_val(&mv));
    out
}

pub unsafe fn quaternion_rotation_yaw_pitch_roll(
    out: *mut D3DXQUATERNION,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> *mut D3DXQUATERNION {
    if out.is_null() {
        return out;
    }
    let (syaw, cyaw) = (yaw * 0.5).sin_cos();
    let (spitch, cpitch) = (pitch * 0.5).sin_cos();
    let (sroll, croll) = (roll * 0.5).sin_cos();
    std::ptr::write_unaligned(
        out,
        D3DXQUATERNION {
            x: syaw * cpitch * sroll + cyaw * spitch * croll,
            y: syaw * cpitch * croll - cyaw * spitch * sroll,
            z: cyaw * cpitch * sroll - syaw * spitch * croll,
            w: cyaw * cpitch * croll + syaw * spitch * sroll,
        },
    );
    out
}

pub unsafe fn quaternion_slerp(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    if out.is_null() || q1.is_null() || q2.is_null() {
        return out;
    }
    let a = std::ptr::read_unaligned(q1);
    let b = std::ptr::read_unaligned(q2);
    std::ptr::write_unaligned(out, quat_slerp_val(a, b, t));
    out
}

pub unsafe fn quaternion_squad(
    pout: *mut D3DXQUATERNION,
    pq1: *const D3DXQUATERNION,
    pq2: *const D3DXQUATERNION,
    pq3: *const D3DXQUATERNION,
    pq4: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    if pout.is_null() || pq1.is_null() || pq2.is_null() || pq3.is_null() || pq4.is_null() {
        return pout;
    }
    let q1 = std::ptr::read_unaligned(pq1);
    let q2 = std::ptr::read_unaligned(pq2);
    let q3 = std::ptr::read_unaligned(pq3);
    let q4 = std::ptr::read_unaligned(pq4);
    let t1 = quat_slerp_val(q1, q4, t);
    let t2 = quat_slerp_val(q2, q3, t);
    std::ptr::write_unaligned(pout, quat_slerp_val(t1, t2, 2.0 * t * (1.0 - t)));
    pout
}

pub unsafe fn quaternion_squad_setup(
    paout: *mut D3DXQUATERNION,
    pbout: *mut D3DXQUATERNION,
    pcout: *mut D3DXQUATERNION,
    pq0: *const D3DXQUATERNION,
    pq1: *const D3DXQUATERNION,
    pq2: *const D3DXQUATERNION,
    pq3: *const D3DXQUATERNION,
) {
    if paout.is_null()
        || pbout.is_null()
        || pcout.is_null()
        || pq0.is_null()
        || pq1.is_null()
        || pq2.is_null()
        || pq3.is_null()
    {
        return;
    }
    let q0 = std::ptr::read_unaligned(pq0);
    let q1 = std::ptr::read_unaligned(pq1);
    let q2 = std::ptr::read_unaligned(pq2);
    let q3 = std::ptr::read_unaligned(pq3);

    let neg = |q: D3DXQUATERNION| D3DXQUATERNION { x: -q.x, y: -q.y, z: -q.z, w: -q.w };
    let add = |a: D3DXQUATERNION, b: D3DXQUATERNION| D3DXQUATERNION {
        x: a.x + b.x,
        y: a.y + b.y,
        z: a.z + b.z,
        w: a.w + b.w,
    };
    let scale = |q: D3DXQUATERNION, s: f32| D3DXQUATERNION {
        x: q.x * s,
        y: q.y * s,
        z: q.z * s,
        w: q.w * s,
    };

    let temp2 = if quat_dot(q0, q1) < 0.0 { neg(q0) } else { q0 };
    let cout = if quat_dot(q1, q2) < 0.0 { neg(q2) } else { q2 };
    let temp3 = if quat_dot(cout, q3) < 0.0 { neg(q3) } else { q3 };

    let inv1 = quat_inv_val(q1);
    let l1 = quat_ln_val(quat_mul_val(inv1, temp2));
    let l2 = quat_ln_val(quat_mul_val(inv1, cout));
    let aout = quat_mul_val(q1, quat_exp_val(scale(add(l1, l2), -0.25)));

    let invc = quat_inv_val(cout);
    let l3 = quat_ln_val(quat_mul_val(invc, q1));
    let l4 = quat_ln_val(quat_mul_val(invc, temp3));
    let bout = quat_mul_val(cout, quat_exp_val(scale(add(l3, l4), -0.25)));

    std::ptr::write_unaligned(paout, aout);
    std::ptr::write_unaligned(pbout, bout);
    std::ptr::write_unaligned(pcout, cout);
}

pub unsafe fn quaternion_to_axis_angle(
    pq: *const D3DXQUATERNION,
    paxis: *mut D3DXVECTOR3,
    pangle: *mut f32,
) {
    if pq.is_null() {
        return;
    }
    let q = std::ptr::read_unaligned(pq);
    if !paxis.is_null() {
        std::ptr::write_unaligned(paxis, D3DXVECTOR3 { x: q.x, y: q.y, z: q.z });
    }
    if !pangle.is_null() {
        std::ptr::write_unaligned(pangle, 2.0 * q.w.clamp(-1.0, 1.0).acos());
    }
}

// ---------------------------------------------------------------------------
// D3DXVec2 Functions
// ---------------------------------------------------------------------------

pub unsafe fn vec2_barycentric(
    pout: *mut D3DXVECTOR2,
    pv1: *const D3DXVECTOR2,
    pv2: *const D3DXVECTOR2,
    pv3: *const D3DXVECTOR2,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR2 {
    if pout.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let w = 1.0 - f - g;
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR2 { x: w * v1.x + f * v2.x + g * v3.x, y: w * v1.y + f * v2.y + g * v3.y },
    );
    pout
}

pub unsafe fn vec2_catmull_rom(
    pout: *mut D3DXVECTOR2,
    pv0: *const D3DXVECTOR2,
    pv1: *const D3DXVECTOR2,
    pv2: *const D3DXVECTOR2,
    pv3: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    if pout.is_null() || pv0.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v0 = std::ptr::read_unaligned(pv0);
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let s2 = s * s;
    let s3 = s2 * s;
    let eval = |a: f32, b: f32, c: f32, d: f32| {
        0.5 * (2.0 * b
            + (c - a) * s
            + (2.0 * a - 5.0 * b + 4.0 * c - d) * s2
            + (d - 3.0 * c + 3.0 * b - a) * s3)
    };
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR2 { x: eval(v0.x, v1.x, v2.x, v3.x), y: eval(v0.y, v1.y, v2.y, v3.y) },
    );
    pout
}

pub unsafe fn vec2_hermite(
    pout: *mut D3DXVECTOR2,
    pv1: *const D3DXVECTOR2,
    pt1: *const D3DXVECTOR2,
    pv2: *const D3DXVECTOR2,
    pt2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    if pout.is_null() || pv1.is_null() || pt1.is_null() || pv2.is_null() || pt2.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let t1 = std::ptr::read_unaligned(pt1);
    let v2 = std::ptr::read_unaligned(pv2);
    let t2 = std::ptr::read_unaligned(pt2);
    let s2 = s * s;
    let s3 = s2 * s;
    let h1 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h2 = s3 - 2.0 * s2 + s;
    let h3 = -2.0 * s3 + 3.0 * s2;
    let h4 = s3 - s2;
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR2 {
            x: h1 * v1.x + h2 * t1.x + h3 * v2.x + h4 * t2.x,
            y: h1 * v1.y + h2 * t1.y + h3 * v2.y + h4 * t2.y,
        },
    );
    pout
}

pub unsafe fn vec2_lerp(
    pout: *mut D3DXVECTOR2,
    pv1: *const D3DXVECTOR2,
    pv2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    if pout.is_null() || pv1.is_null() || pv2.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR2 { x: v1.x + s * (v2.x - v1.x), y: v1.y + s * (v2.y - v1.y) },
    );
    pout
}

pub unsafe fn vec2_normalize(
    pout: *mut D3DXVECTOR2,
    pv: *const D3DXVECTOR2,
) -> *mut D3DXVECTOR2 {
    if pout.is_null() || pv.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let norm = vec2_len(v);
    let out = if norm == 0.0 {
        D3DXVECTOR2 { x: 0.0, y: 0.0 }
    } else {
        D3DXVECTOR2 { x: v.x / norm, y: v.y / norm }
    };
    std::ptr::write_unaligned(pout, out);
    pout
}

pub unsafe fn vec2_transform(
    pout: *mut D3DXVECTOR4,
    pv: *const D3DXVECTOR2,
    pm: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv.is_null() || pm.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let m = std::ptr::read_unaligned(pm);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR4 {
            x: m.m[0][0] * v.x + m.m[1][0] * v.y + m.m[3][0],
            y: m.m[0][1] * v.x + m.m[1][1] * v.y + m.m[3][1],
            z: m.m[0][2] * v.x + m.m[1][2] * v.y + m.m[3][2],
            w: m.m[0][3] * v.x + m.m[1][3] * v.y + m.m[3][3],
        },
    );
    pout
}

pub unsafe fn vec2_transform_array(
    out: *mut D3DXVECTOR4,
    outstride: u32,
    input: *const D3DXVECTOR2,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR4 {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR4;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR2;
        vec2_transform(o, inp, matrix);
    }
    out
}

pub unsafe fn vec2_transform_coord(
    pout: *mut D3DXVECTOR2,
    pv: *const D3DXVECTOR2,
    pm: *const D3DXMATRIX,
) -> *mut D3DXVECTOR2 {
    if pout.is_null() || pv.is_null() || pm.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let m = std::ptr::read_unaligned(pm);
    let norm = m.m[0][3] * v.x + m.m[1][3] * v.y + m.m[3][3];
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR2 {
            x: (m.m[0][0] * v.x + m.m[1][0] * v.y + m.m[3][0]) / norm,
            y: (m.m[0][1] * v.x + m.m[1][1] * v.y + m.m[3][1]) / norm,
        },
    );
    pout
}

pub unsafe fn vec2_transform_coord_array(
    out: *mut D3DXVECTOR2,
    outstride: u32,
    input: *const D3DXVECTOR2,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR2 {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR2;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR2;
        vec2_transform_coord(o, inp, matrix);
    }
    out
}

pub unsafe fn vec2_transform_normal(
    pout: *mut D3DXVECTOR2,
    pv: *const D3DXVECTOR2,
    pm: *const D3DXMATRIX,
) -> *mut D3DXVECTOR2 {
    if pout.is_null() || pv.is_null() || pm.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let m = std::ptr::read_unaligned(pm);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR2 {
            x: m.m[0][0] * v.x + m.m[1][0] * v.y,
            y: m.m[0][1] * v.x + m.m[1][1] * v.y,
        },
    );
    pout
}

pub unsafe fn vec2_transform_normal_array(
    out: *mut D3DXVECTOR2,
    outstride: u32,
    input: *const D3DXVECTOR2,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR2 {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR2;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR2;
        vec2_transform_normal(o, inp, matrix);
    }
    out
}

// ---------------------------------------------------------------------------
// D3DXVec3 Functions
// ---------------------------------------------------------------------------

pub unsafe fn vec3_barycentric(
    pout: *mut D3DXVECTOR3,
    pv1: *const D3DXVECTOR3,
    pv2: *const D3DXVECTOR3,
    pv3: *const D3DXVECTOR3,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let w = 1.0 - f - g;
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR3 {
            x: w * v1.x + f * v2.x + g * v3.x,
            y: w * v1.y + f * v2.y + g * v3.y,
            z: w * v1.z + f * v2.z + g * v3.z,
        },
    );
    pout
}

pub unsafe fn vec3_catmull_rom(
    pout: *mut D3DXVECTOR3,
    pv0: *const D3DXVECTOR3,
    pv1: *const D3DXVECTOR3,
    pv2: *const D3DXVECTOR3,
    pv3: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv0.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v0 = std::ptr::read_unaligned(pv0);
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let s2 = s * s;
    let s3 = s2 * s;
    let eval = |a: f32, b: f32, c: f32, d: f32| {
        0.5 * (2.0 * b
            + (c - a) * s
            + (2.0 * a - 5.0 * b + 4.0 * c - d) * s2
            + (d - 3.0 * c + 3.0 * b - a) * s3)
    };
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR3 {
            x: eval(v0.x, v1.x, v2.x, v3.x),
            y: eval(v0.y, v1.y, v2.y, v3.y),
            z: eval(v0.z, v1.z, v2.z, v3.z),
        },
    );
    pout
}

pub unsafe fn vec3_hermite(
    pout: *mut D3DXVECTOR3,
    pv1: *const D3DXVECTOR3,
    pt1: *const D3DXVECTOR3,
    pv2: *const D3DXVECTOR3,
    pt2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv1.is_null() || pt1.is_null() || pv2.is_null() || pt2.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let t1 = std::ptr::read_unaligned(pt1);
    let v2 = std::ptr::read_unaligned(pv2);
    let t2 = std::ptr::read_unaligned(pt2);
    let s2 = s * s;
    let s3 = s2 * s;
    let h1 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h2 = s3 - 2.0 * s2 + s;
    let h3 = -2.0 * s3 + 3.0 * s2;
    let h4 = s3 - s2;
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR3 {
            x: h1 * v1.x + h2 * t1.x + h3 * v2.x + h4 * t2.x,
            y: h1 * v1.y + h2 * t1.y + h3 * v2.y + h4 * t2.y,
            z: h1 * v1.z + h2 * t1.z + h3 * v2.z + h4 * t2.z,
        },
    );
    pout
}

pub unsafe fn vec3_lerp(
    pout: *mut D3DXVECTOR3,
    pv1: *const D3DXVECTOR3,
    pv2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv1.is_null() || pv2.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR3 {
            x: v1.x + s * (v2.x - v1.x),
            y: v1.y + s * (v2.y - v1.y),
            z: v1.z + s * (v2.z - v1.z),
        },
    );
    pout
}

pub unsafe fn vec3_normalize(
    pout: *mut D3DXVECTOR3,
    pv: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv.is_null() {
        return pout;
    }
    std::ptr::write_unaligned(pout, vec3_normalize_val(std::ptr::read_unaligned(pv)));
    pout
}

pub unsafe fn vec3_transform(
    pout: *mut D3DXVECTOR4,
    pv: *const D3DXVECTOR3,
    pm: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv.is_null() || pm.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let m = std::ptr::read_unaligned(pm);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR4 {
            x: m.m[0][0] * v.x + m.m[1][0] * v.y + m.m[2][0] * v.z + m.m[3][0],
            y: m.m[0][1] * v.x + m.m[1][1] * v.y + m.m[2][1] * v.z + m.m[3][1],
            z: m.m[0][2] * v.x + m.m[1][2] * v.y + m.m[2][2] * v.z + m.m[3][2],
            w: m.m[0][3] * v.x + m.m[1][3] * v.y + m.m[2][3] * v.z + m.m[3][3],
        },
    );
    pout
}

pub unsafe fn vec3_transform_array(
    out: *mut D3DXVECTOR4,
    outstride: u32,
    input: *const D3DXVECTOR3,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR4 {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR4;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR3;
        vec3_transform(o, inp, matrix);
    }
    out
}

pub unsafe fn vec3_transform_coord(
    pout: *mut D3DXVECTOR3,
    pv: *const D3DXVECTOR3,
    pm: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv.is_null() || pm.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let m = std::ptr::read_unaligned(pm);
    let norm = m.m[0][3] * v.x + m.m[1][3] * v.y + m.m[2][3] * v.z + m.m[3][3];
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR3 {
            x: (m.m[0][0] * v.x + m.m[1][0] * v.y + m.m[2][0] * v.z + m.m[3][0]) / norm,
            y: (m.m[0][1] * v.x + m.m[1][1] * v.y + m.m[2][1] * v.z + m.m[3][1]) / norm,
            z: (m.m[0][2] * v.x + m.m[1][2] * v.y + m.m[2][2] * v.z + m.m[3][2]) / norm,
        },
    );
    pout
}

pub unsafe fn vec3_transform_coord_array(
    out: *mut D3DXVECTOR3,
    outstride: u32,
    input: *const D3DXVECTOR3,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR3 {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR3;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR3;
        vec3_transform_coord(o, inp, matrix);
    }
    out
}

pub unsafe fn vec3_transform_normal(
    pout: *mut D3DXVECTOR3,
    pv: *const D3DXVECTOR3,
    pm: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv.is_null() || pm.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let m = std::ptr::read_unaligned(pm);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR3 {
            x: m.m[0][0] * v.x + m.m[1][0] * v.y + m.m[2][0] * v.z,
            y: m.m[0][1] * v.x + m.m[1][1] * v.y + m.m[2][1] * v.z,
            z: m.m[0][2] * v.x + m.m[1][2] * v.y + m.m[2][2] * v.z,
        },
    );
    pout
}

pub unsafe fn vec3_transform_normal_array(
    out: *mut D3DXVECTOR3,
    outstride: u32,
    input: *const D3DXVECTOR3,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR3 {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR3;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR3;
        vec3_transform_normal(o, inp, matrix);
    }
    out
}

pub unsafe fn vec3_project(
    pout: *mut D3DXVECTOR3,
    pv: *const D3DXVECTOR3,
    pviewport: *const D3DVIEWPORT9,
    pprojection: *const D3DXMATRIX,
    pview: *const D3DXMATRIX,
    pworld: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    if pout.is_null() || pv.is_null() {
        return pout;
    }
    let mut m = D3DXMATRIX::identity();
    if !pworld.is_null() {
        m = mat_mul_val(&m, &std::ptr::read_unaligned(pworld));
    }
    if !pview.is_null() {
        m = mat_mul_val(&m, &std::ptr::read_unaligned(pview));
    }
    if !pprojection.is_null() {
        m = mat_mul_val(&m, &std::ptr::read_unaligned(pprojection));
    }
    let mut out = D3DXVECTOR3::default();
    vec3_transform_coord(&mut out, pv, &m);
    if !pviewport.is_null() {
        let vp = std::ptr::read_unaligned(pviewport);
        out.x = vp.x as f32 + (1.0 + out.x) * (vp.width as f32) * 0.5;
        out.y = vp.y as f32 + (1.0 - out.y) * (vp.height as f32) * 0.5;
        out.z = vp.min_z + out.z * (vp.max_z - vp.min_z);
    }
    std::ptr::write_unaligned(pout, out);
    pout
}

pub unsafe fn vec3_project_array(
    out: *mut D3DXVECTOR3,
    outstride: u32,
    input: *const D3DXVECTOR3,
    instride: u32,
    viewport: *const D3DVIEWPORT9,
    projection: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR3 {
    if out.is_null() || input.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR3;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR3;
        vec3_project(o, inp, viewport, projection, view, world);
    }
    out
}

pub unsafe fn vec3_unproject(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    viewport: *const D3DVIEWPORT9,
    projection: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    if out.is_null() || v.is_null() {
        return out;
    }
    let mut m = D3DXMATRIX::identity();
    if !world.is_null() {
        m = mat_mul_val(&m, &std::ptr::read_unaligned(world));
    }
    if !view.is_null() {
        m = mat_mul_val(&m, &std::ptr::read_unaligned(view));
    }
    if !projection.is_null() {
        m = mat_mul_val(&m, &std::ptr::read_unaligned(projection));
    }
    if let Some((inv, _)) = mat_inv_val(&m) {
        m = inv;
    }
    let mut cur = std::ptr::read_unaligned(v);
    if !viewport.is_null() {
        let vp = std::ptr::read_unaligned(viewport);
        cur.x = 2.0 * (cur.x - vp.x as f32) / (vp.width as f32) - 1.0;
        cur.y = 1.0 - 2.0 * (cur.y - vp.y as f32) / (vp.height as f32);
        cur.z = (cur.z - vp.min_z) / (vp.max_z - vp.min_z);
    }
    let mut res = D3DXVECTOR3::default();
    vec3_transform_coord(&mut res, &cur, &m);
    std::ptr::write_unaligned(out, res);
    out
}

pub unsafe fn vec3_unproject_array(
    out: *mut D3DXVECTOR3,
    outstride: u32,
    input: *const D3DXVECTOR3,
    instride: u32,
    viewport: *const D3DVIEWPORT9,
    projection: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR3 {
    if out.is_null() || input.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR3;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR3;
        vec3_unproject(o, inp, viewport, projection, view, world);
    }
    out
}

// ---------------------------------------------------------------------------
// D3DXVec4 Functions
// ---------------------------------------------------------------------------

pub unsafe fn vec4_barycentric(
    pout: *mut D3DXVECTOR4,
    pv1: *const D3DXVECTOR4,
    pv2: *const D3DXVECTOR4,
    pv3: *const D3DXVECTOR4,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let w = 1.0 - f - g;
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR4 {
            x: w * v1.x + f * v2.x + g * v3.x,
            y: w * v1.y + f * v2.y + g * v3.y,
            z: w * v1.z + f * v2.z + g * v3.z,
            w: w * v1.w + f * v2.w + g * v3.w,
        },
    );
    pout
}

pub unsafe fn vec4_catmull_rom(
    pout: *mut D3DXVECTOR4,
    pv0: *const D3DXVECTOR4,
    pv1: *const D3DXVECTOR4,
    pv2: *const D3DXVECTOR4,
    pv3: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv0.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v0 = std::ptr::read_unaligned(pv0);
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let s2 = s * s;
    let s3 = s2 * s;
    let eval = |a: f32, b: f32, c: f32, d: f32| {
        0.5 * (2.0 * b
            + (c - a) * s
            + (2.0 * a - 5.0 * b + 4.0 * c - d) * s2
            + (d - 3.0 * c + 3.0 * b - a) * s3)
    };
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR4 {
            x: eval(v0.x, v1.x, v2.x, v3.x),
            y: eval(v0.y, v1.y, v2.y, v3.y),
            z: eval(v0.z, v1.z, v2.z, v3.z),
            w: eval(v0.w, v1.w, v2.w, v3.w),
        },
    );
    pout
}

pub unsafe fn vec4_cross(
    pout: *mut D3DXVECTOR4,
    pv1: *const D3DXVECTOR4,
    pv2: *const D3DXVECTOR4,
    pv3: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv1.is_null() || pv2.is_null() || pv3.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    let v3 = std::ptr::read_unaligned(pv3);
    let out = D3DXVECTOR4 {
        x: v1.y * (v2.z * v3.w - v3.z * v2.w)
            - v1.z * (v2.y * v3.w - v3.y * v2.w)
            + v1.w * (v2.y * v3.z - v2.z * v3.y),
        y: -(v1.x * (v2.z * v3.w - v3.z * v2.w)
            - v1.z * (v2.x * v3.w - v3.x * v2.w)
            + v1.w * (v2.x * v3.z - v3.x * v2.z)),
        z: v1.x * (v2.y * v3.w - v3.y * v2.w)
            - v1.y * (v2.x * v3.w - v3.x * v2.w)
            + v1.w * (v2.x * v3.y - v3.x * v2.y),
        w: -(v1.x * (v2.y * v3.z - v3.y * v2.z)
            - v1.y * (v2.x * v3.z - v3.x * v2.z)
            + v1.z * (v2.x * v3.y - v3.x * v2.y)),
    };
    std::ptr::write_unaligned(pout, out);
    pout
}

pub unsafe fn vec4_hermite(
    pout: *mut D3DXVECTOR4,
    pv1: *const D3DXVECTOR4,
    pt1: *const D3DXVECTOR4,
    pv2: *const D3DXVECTOR4,
    pt2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv1.is_null() || pt1.is_null() || pv2.is_null() || pt2.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let t1 = std::ptr::read_unaligned(pt1);
    let v2 = std::ptr::read_unaligned(pv2);
    let t2 = std::ptr::read_unaligned(pt2);
    let s2 = s * s;
    let s3 = s2 * s;
    let h1 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h2 = s3 - 2.0 * s2 + s;
    let h3 = -2.0 * s3 + 3.0 * s2;
    let h4 = s3 - s2;
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR4 {
            x: h1 * v1.x + h2 * t1.x + h3 * v2.x + h4 * t2.x,
            y: h1 * v1.y + h2 * t1.y + h3 * v2.y + h4 * t2.y,
            z: h1 * v1.z + h2 * t1.z + h3 * v2.z + h4 * t2.z,
            w: h1 * v1.w + h2 * t1.w + h3 * v2.w + h4 * t2.w,
        },
    );
    pout
}

pub unsafe fn vec4_lerp(
    pout: *mut D3DXVECTOR4,
    pv1: *const D3DXVECTOR4,
    pv2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv1.is_null() || pv2.is_null() {
        return pout;
    }
    let v1 = std::ptr::read_unaligned(pv1);
    let v2 = std::ptr::read_unaligned(pv2);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR4 {
            x: v1.x + s * (v2.x - v1.x),
            y: v1.y + s * (v2.y - v1.y),
            z: v1.z + s * (v2.z - v1.z),
            w: v1.w + s * (v2.w - v1.w),
        },
    );
    pout
}

pub unsafe fn vec4_normalize(
    pout: *mut D3DXVECTOR4,
    pv: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let norm = vec4_len(v);
    let out = if norm == 0.0 {
        D3DXVECTOR4 { x: 0.0, y: 0.0, z: 0.0, w: 0.0 }
    } else {
        D3DXVECTOR4 { x: v.x / norm, y: v.y / norm, z: v.z / norm, w: v.w / norm }
    };
    std::ptr::write_unaligned(pout, out);
    pout
}

pub unsafe fn vec4_transform(
    pout: *mut D3DXVECTOR4,
    pv: *const D3DXVECTOR4,
    pm: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    if pout.is_null() || pv.is_null() || pm.is_null() {
        return pout;
    }
    let v = std::ptr::read_unaligned(pv);
    let m = std::ptr::read_unaligned(pm);
    std::ptr::write_unaligned(
        pout,
        D3DXVECTOR4 {
            x: m.m[0][0] * v.x + m.m[1][0] * v.y + m.m[2][0] * v.z + m.m[3][0] * v.w,
            y: m.m[0][1] * v.x + m.m[1][1] * v.y + m.m[2][1] * v.z + m.m[3][1] * v.w,
            z: m.m[0][2] * v.x + m.m[1][2] * v.y + m.m[2][2] * v.z + m.m[3][2] * v.w,
            w: m.m[0][3] * v.x + m.m[1][3] * v.y + m.m[2][3] * v.z + m.m[3][3] * v.w,
        },
    );
    pout
}

pub unsafe fn vec4_transform_array(
    out: *mut D3DXVECTOR4,
    outstride: u32,
    input: *const D3DXVECTOR4,
    instride: u32,
    matrix: *const D3DXMATRIX,
    elements: u32,
) -> *mut D3DXVECTOR4 {
    if out.is_null() || input.is_null() || matrix.is_null() {
        return out;
    }
    for i in 0..elements as usize {
        let o = (out as *mut u8).add(i * outstride as usize) as *mut D3DXVECTOR4;
        let inp = (input as *const u8).add(i * instride as usize) as *const D3DXVECTOR4;
        vec4_transform(o, inp, matrix);
    }
    out
}

// ---------------------------------------------------------------------------
// Spherical Harmonics (D3DXSH*)
// ---------------------------------------------------------------------------

pub unsafe fn sh_add(out: *mut f32, order: u32, a: *const f32, b: *const f32) -> *mut f32 {
    if out.is_null() || a.is_null() || b.is_null() {
        return out;
    }
    let n = (order as usize).saturating_mul(order as usize);
    for i in 0..n {
        let av = std::ptr::read_unaligned(a.add(i));
        let bv = std::ptr::read_unaligned(b.add(i));
        std::ptr::write_unaligned(out.add(i), av + bv);
    }
    out
}

pub unsafe fn sh_dot(order: u32, a: *const f32, b: *const f32) -> f32 {
    if a.is_null() || b.is_null() || order == 0 {
        return 0.0;
    }
    let n = (order as usize).saturating_mul(order as usize);
    let mut s = std::ptr::read_unaligned(a) * std::ptr::read_unaligned(b);
    for i in 1..n {
        s += std::ptr::read_unaligned(a.add(i)) * std::ptr::read_unaligned(b.add(i));
    }
    s
}

pub unsafe fn sh_scale(out: *mut f32, order: u32, a: *const f32, scale: f32) -> *mut f32 {
    if out.is_null() || a.is_null() {
        return out;
    }
    let n = (order as usize).saturating_mul(order as usize);
    for i in 0..n {
        let av = std::ptr::read_unaligned(a.add(i));
        std::ptr::write_unaligned(out.add(i), av * scale);
    }
    out
}

fn sh_eval_direction_arr(order: u32, dir: D3DXVECTOR3) -> [f32; 36] {
    let mut out = [0.0f32; 36];
    if !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&order) {
        return out;
    }
    let dirxx = dir.x * dir.x;
    let dirxy = dir.x * dir.y;
    let dirxz = dir.x * dir.z;
    let diryy = dir.y * dir.y;
    let diryz = dir.y * dir.z;
    let dirzz = dir.z * dir.z;
    let dirxxxx = dirxx * dirxx;
    let diryyyy = diryy * diryy;
    let dirzzzz = dirzz * dirzz;
    let dirxyxy = dirxy * dirxy;

    out[0] = 0.5 / D3DX_PI.sqrt();
    out[1] = -0.5 / (D3DX_PI / 3.0).sqrt() * dir.y;
    out[2] = 0.5 / (D3DX_PI / 3.0).sqrt() * dir.z;
    out[3] = -0.5 / (D3DX_PI / 3.0).sqrt() * dir.x;
    if order == 2 {
        return out;
    }

    out[4] = 0.5 / (D3DX_PI / 15.0).sqrt() * dirxy;
    out[5] = -0.5 / (D3DX_PI / 15.0).sqrt() * diryz;
    out[6] = 0.25 / (D3DX_PI / 5.0).sqrt() * (3.0 * dirzz - 1.0);
    out[7] = -0.5 / (D3DX_PI / 15.0).sqrt() * dirxz;
    out[8] = 0.25 / (D3DX_PI / 15.0).sqrt() * (dirxx - diryy);
    if order == 3 {
        return out;
    }

    out[9] = -(70.0 / D3DX_PI).sqrt() / 8.0 * dir.y * (3.0 * dirxx - diryy);
    out[10] = (105.0 / D3DX_PI).sqrt() / 2.0 * dirxy * dir.z;
    out[11] = -(42.0 / D3DX_PI).sqrt() / 8.0 * dir.y * (-1.0 + 5.0 * dirzz);
    out[12] = (7.0 / D3DX_PI).sqrt() / 4.0 * dir.z * (5.0 * dirzz - 3.0);
    out[13] = (42.0 / D3DX_PI).sqrt() / 8.0 * dir.x * (1.0 - 5.0 * dirzz);
    out[14] = (105.0 / D3DX_PI).sqrt() / 4.0 * dir.z * (dirxx - diryy);
    out[15] = -(70.0 / D3DX_PI).sqrt() / 8.0 * dir.x * (dirxx - 3.0 * diryy);
    if order == 4 {
        return out;
    }

    out[16] = 0.75 * (35.0 / D3DX_PI).sqrt() * dirxy * (dirxx - diryy);
    out[17] = 3.0 * dir.z * out[9];
    out[18] = 0.75 * (5.0 / D3DX_PI).sqrt() * dirxy * (7.0 * dirzz - 1.0);
    out[19] = 0.375 * (10.0 / D3DX_PI).sqrt() * diryz * (3.0 - 7.0 * dirzz);
    out[20] = 3.0 / (16.0 * D3DX_PI.sqrt()) * (35.0 * dirzzzz - 30.0 * dirzz + 3.0);
    out[21] = 0.375 * (10.0 / D3DX_PI).sqrt() * dirxz * (3.0 - 7.0 * dirzz);
    out[22] = 0.375 * (5.0 / D3DX_PI).sqrt() * (dirxx - diryy) * (7.0 * dirzz - 1.0);
    out[23] = 3.0 * dir.z * out[15];
    out[24] = 3.0 / 16.0 * (35.0 / D3DX_PI).sqrt() * (dirxxxx - 6.0 * dirxyxy + diryyyy);
    if order == 5 {
        return out;
    }

    out[25] = -3.0 / 32.0 * (154.0 / D3DX_PI).sqrt() * dir.y * (5.0 * dirxxxx - 10.0 * dirxyxy + diryyyy);
    out[26] = 0.75 * (385.0 / D3DX_PI).sqrt() * dirxy * dir.z * (dirxx - diryy);
    out[27] = (770.0 / D3DX_PI).sqrt() / 32.0 * dir.y * (3.0 * dirxx - diryy) * (1.0 - 9.0 * dirzz);
    out[28] = (1155.0 / D3DX_PI).sqrt() / 4.0 * dirxy * dir.z * (3.0 * dirzz - 1.0);
    out[29] = (165.0 / D3DX_PI).sqrt() / 16.0 * dir.y * (14.0 * dirzz - 21.0 * dirzzzz - 1.0);
    out[30] = (11.0 / D3DX_PI).sqrt() / 16.0 * dir.z * (63.0 * dirzzzz - 70.0 * dirzz + 15.0);
    out[31] = (165.0 / D3DX_PI).sqrt() / 16.0 * dir.x * (14.0 * dirzz - 21.0 * dirzzzz - 1.0);
    out[32] = (1155.0 / D3DX_PI).sqrt() / 8.0 * dir.z * (dirxx - diryy) * (3.0 * dirzz - 1.0);
    out[33] = (770.0 / D3DX_PI).sqrt() / 32.0 * dir.x * (dirxx - 3.0 * diryy) * (1.0 - 9.0 * dirzz);
    out[34] = 3.0 / 16.0 * (385.0 / D3DX_PI).sqrt() * dir.z * (dirxxxx - 6.0 * dirxyxy + diryyyy);
    out[35] = -3.0 / 32.0 * (154.0 / D3DX_PI).sqrt() * dir.x * (dirxxxx - 10.0 * dirxyxy + 5.0 * diryyyy);
    out
}

pub unsafe fn sh_eval_direction(
    out: *mut f32,
    order: u32,
    dir: *const D3DXVECTOR3,
) -> *mut f32 {
    if out.is_null() || dir.is_null() || !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&order) {
        return out;
    }
    let vals = sh_eval_direction_arr(order, std::ptr::read_unaligned(dir));
    let n = (order * order) as usize;
    for (i, &val) in vals.iter().take(n).enumerate() {
        std::ptr::write_unaligned(out.add(i), val);
    }
    out
}

fn weighted_cap_integral(order: u32, angle: f32) -> [f32; 6] {
    let mut out = [0.0f32; 6];
    let c0 = angle.cos();
    let s = angle.sin();
    out[0] = 2.0 * D3DX_PI * (1.0 - c0);
    out[1] = D3DX_PI * s * s;
    if order <= 2 {
        return out;
    }
    out[2] = c0 * out[1];
    if order == 3 {
        return out;
    }
    let c1 = c0 * c0;
    let c2 = c1 * c1;
    out[3] = D3DX_PI * (-1.25 * c2 + 1.5 * c1 - 0.25);
    if order == 4 {
        return out;
    }
    out[4] = -0.25 * D3DX_PI * c0 * (7.0 * c2 - 10.0 * c1 + 3.0);
    if order == 5 {
        return out;
    }
    out[5] = D3DX_PI * (-2.625 * c2 * c1 + 4.375 * c2 - 1.875 * c1 + 0.125);
    out
}

pub unsafe fn sh_eval_directional_light(
    order: u32,
    dir: *const D3DXVECTOR3,
    r_int: f32,
    g_int: f32,
    b_int: f32,
    r_out: *mut f32,
    g_out: *mut f32,
    b_out: *mut f32,
) -> HRESULT {
    if dir.is_null() || r_out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let ord = order.clamp(D3DXSH_MINORDER, D3DXSH_MAXORDER);
    let mut s = 0.75f32;
    if ord > 2 {
        s += 5.0 / 16.0;
    }
    if ord > 4 {
        s -= 3.0 / 32.0;
    }
    s /= D3DX_PI;
    let basis = sh_eval_direction_arr(ord, std::ptr::read_unaligned(dir));
    let n = (ord * ord) as usize;
    for (j, &bv) in basis.iter().take(n).enumerate() {
        let temp = bv / s;
        std::ptr::write_unaligned(r_out.add(j), r_int * temp);
        if !g_out.is_null() {
            std::ptr::write_unaligned(g_out.add(j), g_int * temp);
        }
        if !b_out.is_null() {
            std::ptr::write_unaligned(b_out.add(j), b_int * temp);
        }
    }
    S_OK
}

pub unsafe fn sh_eval_cone_light(
    order: u32,
    dir: *const D3DXVECTOR3,
    radius: f32,
    r_int: f32,
    g_int: f32,
    b_int: f32,
    r_out: *mut f32,
    g_out: *mut f32,
    b_out: *mut f32,
) -> HRESULT {
    if dir.is_null() || r_out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if radius <= 0.0 {
        return sh_eval_directional_light(order, dir, r_int, g_int, b_int, r_out, g_out, b_out);
    }
    let ord = order.clamp(D3DXSH_MINORDER, D3DXSH_MAXORDER);
    let clamped = radius.min(D3DX_PI * 0.5);
    let norm = clamped.sin() * clamped.sin();
    let cap = weighted_cap_integral(ord, radius);
    let basis = sh_eval_direction_arr(ord, std::ptr::read_unaligned(dir));

    for i in 0..ord as usize {
        let scale = cap[i] / norm;
        for j in 0..(2 * i + 1) {
            let idx = i * i + j;
            let temp = basis[idx] * scale;
            std::ptr::write_unaligned(r_out.add(idx), temp * r_int);
            if !g_out.is_null() {
                std::ptr::write_unaligned(g_out.add(idx), temp * g_int);
            }
            if !b_out.is_null() {
                std::ptr::write_unaligned(b_out.add(idx), temp * b_int);
            }
        }
    }
    S_OK
}

pub unsafe fn sh_eval_spherical_light(
    order: u32,
    dir: *const D3DXVECTOR3,
    mut radius: f32,
    r_int: f32,
    g_int: f32,
    b_int: f32,
    r_out: *mut f32,
    g_out: *mut f32,
    b_out: *mut f32,
) -> HRESULT {
    if dir.is_null() || r_out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let ord = order.clamp(D3DXSH_MINORDER, D3DXSH_MAXORDER);
    if radius < 0.0 {
        radius = -radius;
    }
    let dv = std::ptr::read_unaligned(dir);
    let dist = vec3_len(dv);
    let clamped = if dist <= radius { D3DX_PI * 0.5 } else { (radius / dist).asin() };
    let cap = weighted_cap_integral(ord, clamped);
    let normal = vec3_normalize_val(dv);
    let basis = sh_eval_direction_arr(ord, normal);

    for i in 0..ord as usize {
        for j in 0..(2 * i + 1) {
            let idx = i * i + j;
            let temp = basis[idx] * cap[i];
            std::ptr::write_unaligned(r_out.add(idx), temp * r_int);
            if !g_out.is_null() {
                std::ptr::write_unaligned(g_out.add(idx), temp * g_int);
            }
            if !b_out.is_null() {
                std::ptr::write_unaligned(b_out.add(idx), temp * b_int);
            }
        }
    }
    S_OK
}

pub unsafe fn sh_eval_hemisphere_light(
    order: u32,
    dir: *const D3DXVECTOR3,
    top: *const D3DXCOLOR,
    bottom: *const D3DXCOLOR,
    r_out: *mut f32,
    g_out: *mut f32,
    b_out: *mut f32,
) -> HRESULT {
    if dir.is_null() || top.is_null() || bottom.is_null() || r_out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let ord = order.clamp(D3DXSH_MINORDER, D3DXSH_MAXORDER) as usize;
    let t = std::ptr::read_unaligned(top);
    let b = std::ptr::read_unaligned(bottom);
    let temp = sh_eval_direction_arr(2, std::ptr::read_unaligned(dir));

    let fill_chan = |dst: *mut f32, tc: f32, bc: f32| {
        let a = [(tc + bc) * 3.0 * D3DX_PI, (tc - bc) * D3DX_PI];
        for i in 0..ord {
            for j in 0..(2 * i + 1) {
                let idx = i * i + j;
                let v = if i < 2 { temp[idx] * a[i] } else { 0.0 };
                std::ptr::write_unaligned(dst.add(idx), v);
            }
        }
    };
    fill_chan(r_out, t.r, b.r);
    if !g_out.is_null() {
        fill_chan(g_out, t.g, b.g);
    }
    if !b_out.is_null() {
        fill_chan(b_out, t.b, b.b);
    }
    S_OK
}

pub unsafe fn sh_multiply2(out: *mut f32, a: *const f32, b: *const f32) -> *mut f32 {
    if out.is_null() || a.is_null() || b.is_null() {
        return out;
    }
    let mut av = [0.0f32; 4];
    let mut bv = [0.0f32; 4];
    for i in 0..4 {
        av[i] = std::ptr::read_unaligned(a.add(i));
        bv[i] = std::ptr::read_unaligned(b.add(i));
    }
    let ta = 0.28209479f32 * av[0];
    let tb = 0.28209479f32 * bv[0];
    let dot = av[0] * bv[0] + av[1] * bv[1] + av[2] * bv[2] + av[3] * bv[3];
    let res = [
        0.28209479f32 * dot,
        ta * bv[1] + tb * av[1],
        ta * bv[2] + tb * av[2],
        ta * bv[3] + tb * av[3],
    ];
    for (i, &val) in res.iter().enumerate() {
        std::ptr::write_unaligned(out.add(i), val);
    }
    out
}

pub unsafe fn sh_multiply3(out: *mut f32, a: *const f32, b: *const f32) -> *mut f32 {
    if out.is_null() || a.is_null() || b.is_null() {
        return out;
    }
    let mut av = [0.0f32; 9];
    let mut bv = [0.0f32; 9];
    for i in 0..9 {
        av[i] = std::ptr::read_unaligned(a.add(i));
        bv[i] = std::ptr::read_unaligned(b.add(i));
    }
    let mut r = [0.0f32; 9];

    r[0] = 0.28209479 * av[0] * bv[0];

    let ta = 0.28209479 * av[0] - 0.12615663 * av[6] - 0.21850969 * av[8];
    let tb = 0.28209479 * bv[0] - 0.12615663 * bv[6] - 0.21850969 * bv[8];
    r[1] = ta * bv[1] + tb * av[1];
    let t = av[1] * bv[1];
    r[0] += 0.28209479 * t;
    r[6] = -0.12615663 * t;
    r[8] = -0.21850969 * t;

    let ta = 0.21850969 * av[5];
    let tb = 0.21850969 * bv[5];
    r[1] += ta * bv[2] + tb * av[2];
    r[2] = ta * bv[1] + tb * av[1];
    let t = av[1] * bv[2] + av[2] * bv[1];
    r[5] = 0.21850969 * t;

    let ta = 0.21850969 * av[4];
    let tb = 0.21850969 * bv[4];
    r[1] += ta * bv[3] + tb * av[3];
    r[3] = ta * bv[1] + tb * av[1];
    let t = av[1] * bv[3] + av[3] * bv[1];
    r[4] = 0.21850969 * t;

    let ta = 0.28209480 * av[0] + 0.25231326 * av[6];
    let tb = 0.28209480 * bv[0] + 0.25231326 * bv[6];
    r[2] += ta * bv[2] + tb * av[2];
    let t = av[2] * bv[2];
    r[0] += 0.28209480 * t;
    r[6] += 0.25231326 * t;

    let ta = 0.21850969 * av[7];
    let tb = 0.21850969 * bv[7];
    r[2] += ta * bv[3] + tb * av[3];
    r[3] += ta * bv[2] + tb * av[2];
    let t = av[2] * bv[3] + av[3] * bv[2];
    r[7] = 0.21850969 * t;

    let ta = 0.28209479 * av[0] - 0.12615663 * av[6] + 0.21850969 * av[8];
    let tb = 0.28209479 * bv[0] - 0.12615663 * bv[6] + 0.21850969 * bv[8];
    r[3] += ta * bv[3] + tb * av[3];
    let t = av[3] * bv[3];
    r[0] += 0.28209479 * t;
    r[6] -= 0.12615663 * t;
    r[8] += 0.21850969 * t;

    let ta = 0.28209479 * av[0] - 0.18022375 * av[6];
    let tb = 0.28209479 * bv[0] - 0.18022375 * bv[6];
    r[4] += ta * bv[4] + tb * av[4];
    let t = av[4] * bv[4];
    r[0] += 0.28209479 * t;
    r[6] -= 0.18022375 * t;

    let ta = 0.15607835 * av[7];
    let tb = 0.15607835 * bv[7];
    r[4] += ta * bv[5] + tb * av[5];
    r[5] += ta * bv[4] + tb * av[4];
    let t = av[4] * bv[5] + av[5] * bv[4];
    r[7] += 0.15607835 * t;

    let ta = 0.28209479 * av[0] + 0.09011188 * av[6] - 0.15607835 * av[8];
    let tb = 0.28209479 * bv[0] + 0.09011188 * bv[6] - 0.15607835 * bv[8];
    r[5] += ta * bv[5] + tb * av[5];
    let t = av[5] * bv[5];
    r[0] += 0.28209479 * t;
    r[6] += 0.09011188 * t;
    r[8] -= 0.15607835 * t;

    let ta = 0.28209480 * av[0];
    let tb = 0.28209480 * bv[0];
    r[6] += ta * bv[6] + tb * av[6];
    let t = av[6] * bv[6];
    r[0] += 0.28209480 * t;
    r[6] += 0.18022376 * t;

    let ta = 0.28209479 * av[0] + 0.09011188 * av[6] + 0.15607835 * av[8];
    let tb = 0.28209479 * bv[0] + 0.09011188 * bv[6] + 0.15607835 * bv[8];
    r[7] += ta * bv[7] + tb * av[7];
    let t = av[7] * bv[7];
    r[0] += 0.28209479 * t;
    r[6] += 0.09011188 * t;
    r[8] += 0.15607835 * t;

    let ta = 0.28209479 * av[0] - 0.18022375 * av[6];
    let tb = 0.28209479 * bv[0] - 0.18022375 * bv[6];
    r[8] += ta * bv[8] + tb * av[8];
    let t = av[8] * bv[8];
    r[0] += 0.28209479 * t;
    r[6] -= 0.18022375 * t;

    for (i, &val) in r.iter().enumerate() {
        std::ptr::write_unaligned(out.add(i), val);
    }
    out
}

pub unsafe fn sh_multiply4(out: *mut f32, a: *const f32, b: *const f32) -> *mut f32 {
    if out.is_null() || a.is_null() || b.is_null() {
        return out;
    }
    let mut av = [0.0f32; 16];
    let mut bv = [0.0f32; 16];
    for i in 0..16 {
        av[i] = std::ptr::read_unaligned(a.add(i));
        bv[i] = std::ptr::read_unaligned(b.add(i));
    }
    let mut r = [0.0f32; 16];

    r[0] = 0.28209479 * av[0] * bv[0];

    let ta = 0.28209479 * av[0] - 0.12615663 * av[6] - 0.21850969 * av[8];
    let tb = 0.28209479 * bv[0] - 0.12615663 * bv[6] - 0.21850969 * bv[8];
    r[1] = ta * bv[1] + tb * av[1];
    let t = av[1] * bv[1];
    r[0] += 0.28209479 * t;
    r[6] = -0.12615663 * t;
    r[8] = -0.21850969 * t;

    let ta = 0.21850969 * av[3] - 0.05839917 * av[13] - 0.22617901 * av[15];
    let tb = 0.21850969 * bv[3] - 0.05839917 * bv[13] - 0.22617901 * bv[15];
    r[1] += ta * bv[4] + tb * av[4];
    r[4] = ta * bv[1] + tb * av[1];
    let t = av[1] * bv[4] + av[4] * bv[1];
    r[3] = 0.21850969 * t;
    r[13] = -0.05839917 * t;
    r[15] = -0.22617901 * t;

    let ta = 0.21850969 * av[2] - 0.14304817 * av[12] - 0.18467439 * av[14];
    let tb = 0.21850969 * bv[2] - 0.14304817 * bv[12] - 0.18467439 * bv[14];
    r[1] += ta * bv[5] + tb * av[5];
    r[5] = ta * bv[1] + tb * av[1];
    let t = av[1] * bv[5] + av[5] * bv[1];
    r[2] = 0.21850969 * t;
    r[12] = -0.14304817 * t;
    r[14] = -0.18467439 * t;

    let ta = 0.20230066 * av[11];
    let tb = 0.20230066 * bv[11];
    r[1] += ta * bv[6] + tb * av[6];
    r[6] += ta * bv[1] + tb * av[1];
    let t = av[1] * bv[6] + av[6] * bv[1];
    r[11] = 0.20230066 * t;

    let ta = 0.22617901 * av[9] + 0.05839917 * av[11];
    let tb = 0.22617901 * bv[9] + 0.05839917 * bv[11];
    r[1] += ta * bv[8] + tb * av[8];
    r[8] += ta * bv[1] + tb * av[1];
    let t = av[1] * bv[8] + av[8] * bv[1];
    r[9] = 0.22617901 * t;
    r[11] += 0.05839917 * t;

    let ta = 0.28209480 * av[0] + 0.25231326 * av[6];
    let tb = 0.28209480 * bv[0] + 0.25231326 * bv[6];
    r[2] += ta * bv[2] + tb * av[2];
    let t = av[2] * bv[2];
    r[0] += 0.28209480 * t;
    r[6] += 0.25231326 * t;

    let ta = 0.24776671 * av[12];
    let tb = 0.24776671 * bv[12];
    r[2] += ta * bv[6] + tb * av[6];
    r[6] += ta * bv[2] + tb * av[2];
    let t = av[2] * bv[6] + av[6] * bv[2];
    r[12] += 0.24776671 * t;

    let ta = 0.28209480 * av[0] - 0.12615663 * av[6] + 0.21850969 * av[8];
    let tb = 0.28209480 * bv[0] - 0.12615663 * bv[6] + 0.21850969 * bv[8];
    r[3] += ta * bv[3] + tb * av[3];
    let t = av[3] * bv[3];
    r[0] += 0.28209480 * t;
    r[6] -= 0.12615663 * t;
    r[8] += 0.21850969 * t;

    let ta = 0.20230066 * av[13];
    let tb = 0.20230066 * bv[13];
    r[3] += ta * bv[6] + tb * av[6];
    r[6] += ta * bv[3] + tb * av[3];
    let t = av[3] * bv[6] + av[6] * bv[3];
    r[13] += 0.20230066 * t;

    let ta = 0.21850969 * av[2] - 0.14304817 * av[12] + 0.18467439 * av[14];
    let tb = 0.21850969 * bv[2] - 0.14304817 * bv[12] + 0.18467439 * bv[14];
    r[3] += ta * bv[7] + tb * av[7];
    r[7] = ta * bv[3] + tb * av[3];
    let t = av[3] * bv[7] + av[7] * bv[3];
    r[2] += 0.21850969 * t;
    r[12] -= 0.14304817 * t;
    r[14] += 0.18467439 * t;

    let ta = -0.05839917 * av[13] + 0.22617901 * av[15];
    let tb = -0.05839917 * bv[13] + 0.22617901 * bv[15];
    r[3] += ta * bv[8] + tb * av[8];
    r[8] += ta * bv[3] + tb * av[3];
    let t = av[3] * bv[8] + av[8] * bv[3];
    r[13] -= 0.05839917 * t;
    r[15] += 0.22617901 * t;

    let ta = 0.28209479 * av[0] - 0.18022375 * av[6];
    let tb = 0.28209479 * bv[0] - 0.18022375 * bv[6];
    r[4] += ta * bv[4] + tb * av[4];
    let t = av[4] * bv[4];
    r[0] += 0.28209479 * t;
    r[6] -= 0.18022375 * t;

    let ta = 0.15607835 * av[7];
    let tb = 0.15607835 * bv[7];
    r[4] += ta * bv[5] + tb * av[5];
    r[5] += ta * bv[4] + tb * av[4];
    let t = av[4] * bv[5] + av[5] * bv[4];
    r[7] += 0.15607835 * t;

    let ta = 0.22617901 * av[3] - 0.09403160 * av[13];
    let tb = 0.22617901 * bv[3] - 0.09403160 * bv[13];
    r[4] += ta * bv[9] + tb * av[9];
    r[9] += ta * bv[4] + tb * av[4];
    let t = av[4] * bv[9] + av[9] * bv[4];
    r[3] += 0.22617901 * t;
    r[13] -= 0.09403160 * t;

    let ta = 0.18467439 * av[2] - 0.18806319 * av[12];
    let tb = 0.18467439 * bv[2] - 0.18806319 * bv[12];
    r[4] += ta * bv[10] + tb * av[10];
    r[10] = ta * bv[4] + tb * av[4];
    let t = av[4] * bv[10] + av[10] * bv[4];
    r[2] += 0.18467439 * t;
    r[12] -= 0.18806319 * t;

    let ta = -0.05839917 * av[3] + 0.14567312 * av[13] + 0.09403160 * av[15];
    let tb = -0.05839917 * bv[3] + 0.14567312 * bv[13] + 0.09403160 * bv[15];
    r[4] += ta * bv[11] + tb * av[11];
    r[11] += ta * bv[4] + tb * av[4];
    let t = av[4] * bv[11] + av[11] * bv[4];
    r[3] -= 0.05839917 * t;
    r[13] += 0.14567312 * t;
    r[15] += 0.09403160 * t;

    let ta = 0.28209479 * av[0] + 0.09011186 * av[6] - 0.15607835 * av[8];
    let tb = 0.28209479 * bv[0] + 0.09011186 * bv[6] - 0.15607835 * bv[8];
    r[5] += ta * bv[5] + tb * av[5];
    let t = av[5] * bv[5];
    r[0] += 0.28209479 * t;
    r[6] += 0.09011186 * t;
    r[8] -= 0.15607835 * t;

    let ta = 0.14867701 * av[14];
    let tb = 0.14867701 * bv[14];
    r[5] += ta * bv[9] + tb * av[9];
    r[9] += ta * bv[5] + tb * av[5];
    let t = av[5] * bv[9] + av[9] * bv[5];
    r[14] += 0.14867701 * t;

    let ta = 0.18467439 * av[3] + 0.11516472 * av[13] - 0.14867701 * av[15];
    let tb = 0.18467439 * bv[3] + 0.11516472 * bv[13] - 0.14867701 * bv[15];
    r[5] += ta * bv[10] + tb * av[10];
    r[10] += ta * bv[5] + tb * av[5];
    let t = av[5] * bv[10] + av[10] * bv[5];
    r[3] += 0.18467439 * t;
    r[13] += 0.11516472 * t;
    r[15] -= 0.14867701 * t;

    let ta = 0.23359668 * av[2] + 0.05947080 * av[12] - 0.11516472 * av[14];
    let tb = 0.23359668 * bv[2] + 0.05947080 * bv[12] - 0.11516472 * bv[14];
    r[5] += ta * bv[11] + tb * av[11];
    r[11] += ta * bv[5] + tb * av[5];
    let t = av[5] * bv[11] + av[11] * bv[5];
    r[2] += 0.23359668 * t;
    r[12] += 0.05947080 * t;
    r[14] -= 0.11516472 * t;

    let ta = 0.28209479 * av[0];
    let tb = 0.28209479 * bv[0];
    r[6] += ta * bv[6] + tb * av[6];
    let t = av[6] * bv[6];
    r[0] += 0.28209479 * t;
    r[6] += 0.18022376 * t;

    let ta = 0.09011186 * av[6] + 0.28209479 * av[0] + 0.15607835 * av[8];
    let tb = 0.09011186 * bv[6] + 0.28209479 * bv[0] + 0.15607835 * bv[8];
    r[7] += ta * bv[7] + tb * av[7];
    let t = av[7] * bv[7];
    r[6] += 0.09011186 * t;
    r[0] += 0.28209479 * t;
    r[8] += 0.15607835 * t;

    let ta = 0.14867701 * av[9] + 0.18467439 * av[1] + 0.11516472 * av[11];
    let tb = 0.14867701 * bv[9] + 0.18467439 * bv[1] + 0.11516472 * bv[11];
    r[7] += ta * bv[10] + tb * av[10];
    r[10] += ta * bv[7] + tb * av[7];
    let t = av[7] * bv[10] + av[10] * bv[7];
    r[9] += 0.14867701 * t;
    r[1] += 0.18467439 * t;
    r[11] += 0.11516472 * t;

    let ta = 0.05947080 * av[12] + 0.23359668 * av[2] + 0.11516472 * av[14];
    let tb = 0.05947080 * bv[12] + 0.23359668 * bv[2] + 0.11516472 * bv[14];
    r[7] += ta * bv[13] + tb * av[13];
    r[13] += ta * bv[7] + tb * av[7];
    let t = av[7] * bv[13] + av[13] * bv[7];
    r[12] += 0.05947080 * t;
    r[2] += 0.23359668 * t;
    r[14] += 0.11516472 * t;

    let ta = 0.14867701 * av[15];
    let tb = 0.14867701 * bv[15];
    r[7] += ta * bv[14] + tb * av[14];
    r[14] += ta * bv[7] + tb * av[7];
    let t = av[7] * bv[14] + av[14] * bv[7];
    r[15] += 0.14867701 * t;

    let ta = 0.28209479 * av[0] - 0.18022375 * av[6];
    let tb = 0.28209479 * bv[0] - 0.18022375 * bv[6];
    r[8] += ta * bv[8] + tb * av[8];
    let t = av[8] * bv[8];
    r[0] += 0.28209479 * t;
    r[6] -= 0.18022375 * t;

    let ta = -0.09403160 * av[11];
    let tb = -0.09403160 * bv[11];
    r[8] += ta * bv[9] + tb * av[9];
    r[9] += ta * bv[8] + tb * av[8];
    let t = av[8] * bv[9] + av[9] * bv[8];
    r[11] -= 0.09403160 * t;

    let ta = -0.09403160 * av[15];
    let tb = -0.09403160 * bv[15];
    r[8] += ta * bv[13] + tb * av[13];
    r[13] += ta * bv[8] + tb * av[8];
    let t = av[8] * bv[13] + av[13] * bv[8];
    r[15] -= 0.09403160 * t;

    let ta = 0.18467439 * av[2] - 0.18806319 * av[12];
    let tb = 0.18467439 * bv[2] - 0.18806319 * bv[12];
    r[8] += ta * bv[14] + tb * av[14];
    r[14] += ta * bv[8] + tb * av[8];
    let t = av[8] * bv[14] + av[14] * bv[8];
    r[2] += 0.18467439 * t;
    r[12] -= 0.18806319 * t;

    let ta = -0.21026104 * av[6] + 0.28209479 * av[0];
    let tb = -0.21026104 * bv[6] + 0.28209479 * bv[0];
    r[9] += ta * bv[9] + tb * av[9];
    let t = av[9] * bv[9];
    r[6] -= 0.21026104 * t;
    r[0] += 0.28209479 * t;

    let ta = 0.28209479 * av[0];
    let tb = 0.28209479 * bv[0];
    r[10] += ta * bv[10] + tb * av[10];
    r[0] += 0.28209479 * av[10] * bv[10];

    let ta = 0.28209479 * av[0] + 0.12615663 * av[6] - 0.14567312 * av[8];
    let tb = 0.28209479 * bv[0] + 0.12615663 * bv[6] - 0.14567312 * bv[8];
    r[11] += ta * bv[11] + tb * av[11];
    let t = av[11] * bv[11];
    r[0] += 0.28209479 * t;
    r[6] += 0.12615663 * t;
    r[8] -= 0.14567312 * t;

    let ta = 0.28209479 * av[0] + 0.16820885 * av[6];
    let tb = 0.28209479 * bv[0] + 0.16820885 * bv[6];
    r[12] += ta * bv[12] + tb * av[12];
    let t = av[12] * bv[12];
    r[0] += 0.28209479 * t;
    r[6] += 0.16820885 * t;

    let ta = 0.28209479 * av[0] + 0.14567312 * av[8] + 0.12615663 * av[6];
    let tb = 0.28209479 * bv[0] + 0.14567312 * bv[8] + 0.12615663 * bv[6];
    r[13] += ta * bv[13] + tb * av[13];
    let t = av[13] * bv[13];
    r[0] += 0.28209479 * t;
    r[8] += 0.14567312 * t;
    r[6] += 0.12615663 * t;

    let ta = 0.28209479 * av[0];
    let tb = 0.28209479 * bv[0];
    r[14] += ta * bv[14] + tb * av[14];
    r[0] += 0.28209479 * av[14] * bv[14];

    let ta = 0.28209479 * av[0] - 0.21026104 * av[6];
    let tb = 0.28209479 * bv[0] - 0.21026104 * bv[6];
    r[15] += ta * bv[15] + tb * av[15];
    let t = av[15] * bv[15];
    r[0] += 0.28209479 * t;
    r[6] -= 0.21026104 * t;

    for (i, &val) in r.iter().enumerate() {
        std::ptr::write_unaligned(out.add(i), val);
    }
    out
}

fn sh_rotate_x_arr(order: u32, a: f32, inp: &[f32; 36]) -> [f32; 36] {
    let mut out = [0.0f32; 36];
    out[0] = inp[0];
    out[1] = a * inp[2];
    out[2] = -a * inp[1];
    out[3] = inp[3];

    out[4] = a * inp[7];
    out[5] = -inp[5];
    out[6] = -0.5 * inp[6] - 0.8660253882 * inp[8];
    out[7] = -a * inp[4];
    out[8] = -0.8660253882 * inp[6] + 0.5 * inp[8];

    out[9] = -a * 0.7905694842 * inp[12] + a * 0.6123724580 * inp[14];
    out[10] = -inp[10];
    out[11] = -a * 0.6123724580 * inp[12] - a * 0.7905694842 * inp[14];
    out[12] = a * 0.7905694842 * inp[9] + a * 0.6123724580 * inp[11];
    out[13] = -0.25 * inp[13] - 0.9682458639 * inp[15];
    out[14] = -a * 0.6123724580 * inp[9] + a * 0.7905694842 * inp[11];
    out[15] = -0.9682458639 * inp[13] + 0.25 * inp[15];
    if order == 4 {
        return out;
    }

    out[16] = -a * 0.9354143739 * inp[21] + a * 0.3535533845 * inp[23];
    out[17] = -0.75 * inp[17] + 0.6614378095 * inp[19];
    out[18] = -a * 0.3535533845 * inp[21] - a * 0.9354143739 * inp[23];
    out[19] = 0.6614378095 * inp[17] + 0.75 * inp[19];
    out[20] = 0.375 * inp[20] + 0.5590170026 * inp[22] + 0.7395099998 * inp[24];
    out[21] = a * 0.9354143739 * inp[16] + a * 0.3535533845 * inp[18];
    out[22] = 0.5590170026 * inp[20] + 0.5 * inp[22] - 0.6614378691 * inp[24];
    out[23] = -a * 0.3535533845 * inp[16] + a * 0.9354143739 * inp[18];
    out[24] = 0.7395099998 * inp[20] - 0.6614378691 * inp[22] + 0.125 * inp[24];
    if order == 5 {
        return out;
    }

    out[25] = a * 0.7015607357 * inp[30] - a * 0.6846531630 * inp[32] + a * 0.1976423711 * inp[34];
    out[26] = -0.5 * inp[26] + 0.8660253882 * inp[28];
    out[27] = a * 0.5229125023 * inp[30] + a * 0.3061861992 * inp[32] - a * 0.7954951525 * inp[34];
    out[28] = 0.8660253882 * inp[26] + 0.5 * inp[28];
    out[29] = a * 0.4841229022 * inp[30] + a * 0.6614378691 * inp[32] + a * 0.5728219748 * inp[34];
    out[30] = -a * 0.7015607357 * inp[25] - a * 0.5229125023 * inp[27] - a * 0.4841229022 * inp[29];
    out[31] = 0.125 * inp[31] + 0.4050463140 * inp[33] + 0.9057110548 * inp[35];
    out[32] = a * 0.6846531630 * inp[25] - a * 0.3061861992 * inp[27] - a * 0.6614378691 * inp[29];
    out[33] = 0.4050463140 * inp[31] + 0.8125 * inp[33] - 0.4192627370 * inp[35];
    out[34] = -a * 0.1976423711 * inp[25] + a * 0.7954951525 * inp[27] - a * 0.5728219748 * inp[29];
    out[35] = 0.9057110548 * inp[31] - 0.4192627370 * inp[33] + 0.0624999329 * inp[35];
    out
}

fn sh_rotate_z_arr(order: u32, angle: f32, inp: &[f32; 36]) -> [f32; 36] {
    let ord = order.clamp(D3DXSH_MINORDER, D3DXSH_MAXORDER) as usize;
    let mut out = [0.0f32; 36];
    let mut c = [0.0f32; 5];
    let mut s = [0.0f32; 5];
    let mut sum = 0usize;
    out[0] = inp[0];
    for i in 1..ord {
        let (si, ci) = ((i as f32) * angle).sin_cos();
        c[i - 1] = ci;
        s[i - 1] = si;
        sum += i * 2;

        out[sum - i] = ci * inp[sum - i] + si * inp[sum + i];
        for j in (1..i).rev() {
            out[sum - j] = c[j - 1] * inp[sum - j] + s[j - 1] * inp[sum + j];
        }
        out[sum] = inp[sum];
        for j in 1..i {
            out[sum + j] = -s[j - 1] * inp[sum - j] + c[j - 1] * inp[sum + j];
        }
        out[sum + i] = -si * inp[sum - i] + ci * inp[sum + i];
    }
    out
}

pub unsafe fn sh_rotate_z(out: *mut f32, order: u32, angle: f32, input: *const f32) -> *mut f32 {
    if out.is_null() || input.is_null() {
        return out;
    }
    let ord = order.clamp(D3DXSH_MINORDER, D3DXSH_MAXORDER);
    let n = (ord * ord) as usize;
    let mut inp = [0.0f32; 36];
    for (i, slot) in inp.iter_mut().take(n).enumerate() {
        *slot = std::ptr::read_unaligned(input.add(i));
    }
    let res = sh_rotate_z_arr(ord, angle, &inp);
    for (i, &val) in res.iter().take(n).enumerate() {
        std::ptr::write_unaligned(out.add(i), val);
    }
    out
}

pub unsafe fn sh_rotate(
    out: *mut f32,
    order: u32,
    matrix: *const D3DXMATRIX,
    input: *const f32,
) -> *mut f32 {
    if out.is_null() || matrix.is_null() || input.is_null() {
        return out;
    }
    let m = std::ptr::read_unaligned(matrix);
    if !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&order) {
        std::ptr::write_unaligned(out, std::ptr::read_unaligned(input));
        return out;
    }
    let n = (order * order) as usize;
    let mut inp = [0.0f32; 36];
    for (i, slot) in inp.iter_mut().take(n).enumerate() {
        *slot = std::ptr::read_unaligned(input.add(i));
    }
    if order <= 3 {
        let mut r = [0.0f32; 9];
        r[0] = inp[0];
        r[1] = m.m[1][1] * inp[1] - m.m[2][1] * inp[2] + m.m[0][1] * inp[3];
        r[2] = -m.m[1][2] * inp[1] + m.m[2][2] * inp[2] - m.m[0][2] * inp[3];
        r[3] = m.m[1][0] * inp[1] - m.m[2][0] * inp[2] + m.m[0][0] * inp[3];
        if order == 3 {
            let c = [
                m.m[1][0] * m.m[0][0],
                m.m[1][1] * m.m[0][1],
                m.m[1][1] * m.m[2][1],
                m.m[1][0] * m.m[2][0],
                m.m[2][0] * m.m[2][0],
                m.m[2][1] * m.m[2][1],
                m.m[0][0] * m.m[2][0],
                m.m[0][1] * m.m[2][1],
                m.m[0][1] * m.m[0][1],
                m.m[1][0] * m.m[1][0],
                m.m[1][1] * m.m[1][1],
                m.m[0][0] * m.m[0][0],
            ];
            r[4] = (m.m[1][1] * m.m[0][0] + m.m[0][1] * m.m[1][0]) * inp[4]
                - (m.m[1][0] * m.m[2][1] + m.m[1][1] * m.m[2][0]) * inp[5]
                + 1.7320508076 * m.m[2][0] * m.m[2][1] * inp[6]
                - (m.m[0][1] * m.m[2][0] + m.m[0][0] * m.m[2][1]) * inp[7]
                + (m.m[0][0] * m.m[0][1] - m.m[1][0] * m.m[1][1]) * inp[8];
            r[5] = (m.m[1][1] * m.m[2][2] + m.m[1][2] * m.m[2][1]) * inp[5]
                - (m.m[1][1] * m.m[0][2] + m.m[1][2] * m.m[0][1]) * inp[4]
                - 1.7320508076 * m.m[2][2] * m.m[2][1] * inp[6]
                + (m.m[0][2] * m.m[2][1] + m.m[0][1] * m.m[2][2]) * inp[7]
                - (m.m[0][1] * m.m[0][2] - m.m[1][1] * m.m[1][2]) * inp[8];
            r[6] = (m.m[2][2] * m.m[2][2] - 0.5 * (c[4] + c[5])) * inp[6]
                - (0.5773502692 * (c[0] + c[1]) - 1.1547005384 * m.m[1][2] * m.m[0][2]) * inp[4]
                + (0.5773502692 * (c[2] + c[3]) - 1.1547005384 * m.m[1][2] * m.m[2][2]) * inp[5]
                + (0.5773502692 * (c[6] + c[7]) - 1.1547005384 * m.m[0][2] * m.m[2][2]) * inp[7]
                + (0.2886751347 * (c[9] - c[8] + c[10] - c[11])
                    - 0.5773502692 * (m.m[1][2] * m.m[1][2] - m.m[0][2] * m.m[0][2]))
                    * inp[8];
            r[7] = (m.m[0][0] * m.m[2][2] + m.m[0][2] * m.m[2][0]) * inp[7]
                - (m.m[1][0] * m.m[0][2] + m.m[1][2] * m.m[0][0]) * inp[4]
                + (m.m[1][0] * m.m[2][2] + m.m[1][2] * m.m[2][0]) * inp[5]
                - 1.7320508076 * m.m[2][2] * m.m[2][0] * inp[6]
                - (m.m[0][0] * m.m[0][2] - m.m[1][0] * m.m[1][2]) * inp[8];
            r[8] = 0.5 * (c[11] - c[8] - c[9] + c[10]) * inp[8]
                + (c[0] - c[1]) * inp[4]
                + (c[2] - c[3]) * inp[5]
                + 0.86602540 * (c[4] - c[5]) * inp[6]
                + (c[7] - c[6]) * inp[7];
        }
        for (i, &val) in r.iter().take(n).enumerate() {
            std::ptr::write_unaligned(out.add(i), val);
        }
        return out;
    }

    let (alpha, beta, gamma) = if m.m[2][2].abs() != 1.0 {
        let sinb = (1.0 - m.m[2][2] * m.m[2][2]).max(0.0).sqrt();
        (
            (m.m[2][1] / sinb).atan2(m.m[2][0] / sinb),
            sinb.atan2(m.m[2][2]),
            (m.m[1][2] / sinb).atan2(-m.m[0][2] / sinb),
        )
    } else {
        (m.m[0][1].atan2(m.m[0][0]), 0.0, 0.0)
    };

    let t1 = sh_rotate_z_arr(order, gamma, &inp);
    let t2 = sh_rotate_x_arr(order, 1.0, &t1);
    let t3 = sh_rotate_z_arr(order, beta, &t2);
    let t4 = sh_rotate_x_arr(order, -1.0, &t3);
    let res = sh_rotate_z_arr(order, alpha, &t4);
    for (i, &val) in res.iter().take(n).enumerate() {
        std::ptr::write_unaligned(out.add(i), val);
    }
    out
}

// ---------------------------------------------------------------------------
// Geometric Intersection & Bounding Helpers
// ---------------------------------------------------------------------------

pub unsafe fn intersect_tri(
    p0: *const D3DXVECTOR3,
    p1: *const D3DXVECTOR3,
    p2: *const D3DXVECTOR3,
    praypos: *const D3DXVECTOR3,
    praydir: *const D3DXVECTOR3,
    pu: *mut f32,
    pv: *mut f32,
    pdist: *mut f32,
) -> BOOL {
    if p0.is_null() || p1.is_null() || p2.is_null() || praypos.is_null() || praydir.is_null() {
        return FALSE;
    }
    let v0 = std::ptr::read_unaligned(p0);
    let v1 = std::ptr::read_unaligned(p1);
    let v2 = std::ptr::read_unaligned(p2);
    let pos = std::ptr::read_unaligned(praypos);
    let dir = std::ptr::read_unaligned(praydir);

    let m = D3DXMATRIX {
        m: [
            [v1.x - v0.x, v1.y - v0.y, v1.z - v0.z, 0.0],
            [v2.x - v0.x, v2.y - v0.y, v2.z - v0.z, 0.0],
            [-dir.x, -dir.y, -dir.z, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
    if let Some((inv, _)) = mat_inv_val(&m) {
        let mut vec = D3DXVECTOR4 { x: pos.x - v0.x, y: pos.y - v0.y, z: pos.z - v0.z, w: 0.0 };
        vec4_transform(&mut vec, &vec, &inv);
        if vec.x >= 0.0 && vec.y >= 0.0 && vec.x + vec.y <= 1.0 && vec.z >= 0.0 {
            if !pu.is_null() {
                std::ptr::write_unaligned(pu, vec.x);
            }
            if !pv.is_null() {
                std::ptr::write_unaligned(pv, vec.y);
            }
            if !pdist.is_null() {
                std::ptr::write_unaligned(pdist, vec.z.abs());
            }
            return TRUE;
        }
    }
    FALSE
}

pub unsafe fn sphere_bound_probe(
    center: *const D3DXVECTOR3,
    radius: f32,
    ray_position: *const D3DXVECTOR3,
    ray_direction: *const D3DXVECTOR3,
) -> BOOL {
    if center.is_null() || ray_position.is_null() || ray_direction.is_null() {
        return FALSE;
    }
    let c_pt = std::ptr::read_unaligned(center);
    let pos = std::ptr::read_unaligned(ray_position);
    let dir = std::ptr::read_unaligned(ray_direction);
    let diff = vec3_sub(pos, c_pt);
    let c = vec3_len_sq(diff) - radius * radius;
    if c < 0.0 {
        return TRUE;
    }
    let a = vec3_len_sq(dir);
    let b = vec3_dot(diff, dir);
    let d = b * b - a * c;
    if d >= 0.0 && (b <= 0.0 || d > b * b) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe fn box_bound_probe(
    pmin: *const D3DXVECTOR3,
    pmax: *const D3DXVECTOR3,
    prayposition: *const D3DXVECTOR3,
    praydirection: *const D3DXVECTOR3,
) -> BOOL {
    if pmin.is_null() || pmax.is_null() || prayposition.is_null() || praydirection.is_null() {
        return FALSE;
    }
    let bmin = std::ptr::read_unaligned(pmin);
    let bmax = std::ptr::read_unaligned(pmax);
    let pos = std::ptr::read_unaligned(prayposition);
    let dir = std::ptr::read_unaligned(praydirection);

    let div = 1.0 / dir.x;
    let (mut tmin, mut tmax) = if div >= 0.0 {
        ((bmin.x - pos.x) * div, (bmax.x - pos.x) * div)
    } else {
        ((bmax.x - pos.x) * div, (bmin.x - pos.x) * div)
    };
    if tmax < 0.0 {
        return FALSE;
    }

    let div = 1.0 / dir.y;
    let (tymin, tymax) = if div >= 0.0 {
        ((bmin.y - pos.y) * div, (bmax.y - pos.y) * div)
    } else {
        ((bmax.y - pos.y) * div, (bmin.y - pos.y) * div)
    };
    if tymax < 0.0 || tmin > tymax || tymin > tmax {
        return FALSE;
    }
    if tymin > tmin {
        tmin = tymin;
    }
    if tymax < tmax {
        tmax = tymax;
    }

    let div = 1.0 / dir.z;
    let (tzmin, tzmax) = if div >= 0.0 {
        ((bmin.z - pos.z) * div, (bmax.z - pos.z) * div)
    } else {
        ((bmax.z - pos.z) * div, (bmin.z - pos.z) * div)
    };
    if tzmax < 0.0 || tmin > tzmax || tzmin > tmax {
        return FALSE;
    }
    TRUE
}

pub unsafe fn compute_bounding_box(
    pfirstposition: *const D3DXVECTOR3,
    numvertices: u32,
    dwstride: u32,
    pmin: *mut D3DXVECTOR3,
    pmax: *mut D3DXVECTOR3,
) -> HRESULT {
    if pfirstposition.is_null() || pmin.is_null() || pmax.is_null() || numvertices == 0 {
        return D3DERR_INVALIDCALL;
    }
    let first = std::ptr::read_unaligned(pfirstposition);
    let mut vmin = first;
    let mut vmax = first;
    for i in 1..numvertices as usize {
        let p = (pfirstposition as *const u8).add(i * dwstride as usize) as *const D3DXVECTOR3;
        let v = std::ptr::read_unaligned(p);
        if v.x < vmin.x {
            vmin.x = v.x;
        }
        if v.x > vmax.x {
            vmax.x = v.x;
        }
        if v.y < vmin.y {
            vmin.y = v.y;
        }
        if v.y > vmax.y {
            vmax.y = v.y;
        }
        if v.z < vmin.z {
            vmin.z = v.z;
        }
        if v.z > vmax.z {
            vmax.z = v.z;
        }
    }
    std::ptr::write_unaligned(pmin, vmin);
    std::ptr::write_unaligned(pmax, vmax);
    S_OK
}

pub unsafe fn compute_bounding_sphere(
    pfirstposition: *const D3DXVECTOR3,
    numvertices: u32,
    dwstride: u32,
    pcenter: *mut D3DXVECTOR3,
    pradius: *mut f32,
) -> HRESULT {
    if pfirstposition.is_null() || pcenter.is_null() || pradius.is_null() || numvertices == 0 {
        return D3DERR_INVALIDCALL;
    }
    let mut sum = D3DXVECTOR3::default();
    for i in 0..numvertices as usize {
        let p = (pfirstposition as *const u8).add(i * dwstride as usize) as *const D3DXVECTOR3;
        let v = std::ptr::read_unaligned(p);
        sum.x += v.x;
        sum.y += v.y;
        sum.z += v.z;
    }
    let inv_n = 1.0 / (numvertices as f32);
    let center = D3DXVECTOR3 { x: sum.x * inv_n, y: sum.y * inv_n, z: sum.z * inv_n };
    let mut radius = 0.0f32;
    for i in 0..numvertices as usize {
        let p = (pfirstposition as *const u8).add(i * dwstride as usize) as *const D3DXVECTOR3;
        let v = std::ptr::read_unaligned(p);
        let d = vec3_len(vec3_sub(v, center));
        if d > radius {
            radius = d;
        }
    }
    std::ptr::write_unaligned(pcenter, center);
    std::ptr::write_unaligned(pradius, radius);
    S_OK
}

// ---------------------------------------------------------------------------
// ID3DXMatrixStack COM Object (18 vtable slots)
// ---------------------------------------------------------------------------

const INITIAL_STACK_CAP: usize = 32;

struct MatrixStackInner {
    stack: Mutex<Vec<D3DXMATRIX>>,
}

type PMatrixStack = *mut ComObj<MatrixStackInner>;

unsafe extern "win64" fn ms_qi(
    this: PMatrixStack,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3DXMatrixStack])
}

unsafe extern "win64" fn ms_pop(this: PMatrixStack) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if st.len() > 1 {
        st.pop();
    }
    S_OK
}

unsafe extern "win64" fn ms_push(this: PMatrixStack) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    let top = *st.last().unwrap_or(&D3DXMATRIX::identity());
    st.push(top);
    S_OK
}

unsafe extern "win64" fn ms_load_identity(this: PMatrixStack) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = D3DXMATRIX::identity();
    }
    S_OK
}

unsafe extern "win64" fn ms_load_matrix(this: PMatrixStack, pm: *const D3DXMATRIX) -> HRESULT {
    if this.is_null() || pm.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = std::ptr::read_unaligned(pm);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = m;
    }
    S_OK
}

unsafe extern "win64" fn ms_mult_matrix(this: PMatrixStack, pm: *const D3DXMATRIX) -> HRESULT {
    if this.is_null() || pm.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = std::ptr::read_unaligned(pm);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(top, &m);
    }
    S_OK
}

unsafe extern "win64" fn ms_mult_matrix_local(
    this: PMatrixStack,
    pm: *const D3DXMATRIX,
) -> HRESULT {
    if this.is_null() || pm.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = std::ptr::read_unaligned(pm);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(&m, top);
    }
    S_OK
}

unsafe extern "win64" fn ms_rotate_axis_impl(
    this: PMatrixStack,
    pv: *const D3DXVECTOR3,
    angle: f32,
) -> HRESULT {
    if this.is_null() || pv.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let rot = mat_rotation_axis_val(std::ptr::read_unaligned(pv), angle);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(top, &rot);
    }
    S_OK
}
crate::win64_bridge!(fn ms_rotate_axis_impl(PMatrixStack, *const D3DXVECTOR3, f32) -> HRESULT);

unsafe extern "win64" fn ms_rotate_axis_local_impl(
    this: PMatrixStack,
    pv: *const D3DXVECTOR3,
    angle: f32,
) -> HRESULT {
    if this.is_null() || pv.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let rot = mat_rotation_axis_val(std::ptr::read_unaligned(pv), angle);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(&rot, top);
    }
    S_OK
}
crate::win64_bridge!(fn ms_rotate_axis_local_impl(PMatrixStack, *const D3DXVECTOR3, f32) -> HRESULT);

unsafe extern "win64" fn ms_rotate_ypr_impl(
    this: PMatrixStack,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let rot = mat_rotation_ypr_val(yaw, pitch, roll);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(top, &rot);
    }
    S_OK
}
crate::win64_bridge!(fn ms_rotate_ypr_impl(PMatrixStack, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn ms_rotate_ypr_local_impl(
    this: PMatrixStack,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let rot = mat_rotation_ypr_val(yaw, pitch, roll);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(&rot, top);
    }
    S_OK
}
crate::win64_bridge!(fn ms_rotate_ypr_local_impl(PMatrixStack, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn ms_scale_impl(
    this: PMatrixStack,
    x: f32,
    y: f32,
    z: f32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let sc = mat_scaling_val(x, y, z);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(top, &sc);
    }
    S_OK
}
crate::win64_bridge!(fn ms_scale_impl(PMatrixStack, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn ms_scale_local_impl(
    this: PMatrixStack,
    x: f32,
    y: f32,
    z: f32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let sc = mat_scaling_val(x, y, z);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(&sc, top);
    }
    S_OK
}
crate::win64_bridge!(fn ms_scale_local_impl(PMatrixStack, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn ms_translate_impl(
    this: PMatrixStack,
    x: f32,
    y: f32,
    z: f32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let tr = mat_translation_val(x, y, z);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(top, &tr);
    }
    S_OK
}
crate::win64_bridge!(fn ms_translate_impl(PMatrixStack, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn ms_translate_local_impl(
    this: PMatrixStack,
    x: f32,
    y: f32,
    z: f32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let tr = mat_translation_val(x, y, z);
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(top) = st.last_mut() {
        *top = mat_mul_val(&tr, top);
    }
    S_OK
}
crate::win64_bridge!(fn ms_translate_local_impl(PMatrixStack, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn ms_get_top(this: PMatrixStack) -> *mut D3DXMATRIX {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let mut st = (*this).inner.stack.lock().unwrap_or_else(|e| e.into_inner());
    let len = st.len();
    if len == 0 {
        std::ptr::null_mut()
    } else {
        st.as_mut_ptr().add(len - 1)
    }
}

fn matrix_stack_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    name_iid(IID_ID3DXMatrixStack, "ID3DXMatrixStack");
    register_vtable_once(&VTBL, || {
        [
            ms_qi as *const () as usize,
            com_add_ref::<MatrixStackInner> as *const () as usize,
            com_release::<MatrixStackInner> as *const () as usize,
            ms_pop as *const () as usize,
            ms_push as *const () as usize,
            ms_load_identity as *const () as usize,
            ms_load_matrix as *const () as usize,
            ms_mult_matrix as *const () as usize,
            ms_mult_matrix_local as *const () as usize,
            crate::bridge_entry!(ms_rotate_axis_impl) as usize,
            crate::bridge_entry!(ms_rotate_axis_local_impl) as usize,
            crate::bridge_entry!(ms_rotate_ypr_impl) as usize,
            crate::bridge_entry!(ms_rotate_ypr_local_impl) as usize,
            crate::bridge_entry!(ms_scale_impl) as usize,
            crate::bridge_entry!(ms_scale_local_impl) as usize,
            crate::bridge_entry!(ms_translate_impl) as usize,
            crate::bridge_entry!(ms_translate_local_impl) as usize,
            ms_get_top as *const () as usize,
        ]
    })
}

pub unsafe fn create_matrix_stack(_flags: u32, out_stack: *mut *mut c_void) -> HRESULT {
    if out_stack.is_null() {
        return D3DERR_INVALIDCALL;
    }
    write_null_out(out_stack);
    let mut v = Vec::with_capacity(INITIAL_STACK_CAP);
    v.push(D3DXMATRIX::identity());
    let obj = ComObj::new(matrix_stack_vtbl(), MatrixStackInner { stack: Mutex::new(v) });
    std::ptr::write_unaligned(out_stack, obj as *mut c_void);
    S_OK
}
