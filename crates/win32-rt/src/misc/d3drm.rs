// Ported from Wine 11.23 dlls/d3drm/ (LGPL-2.1-or-later)
//! `d3drm.dll`: Direct3D Retained Mode math library (vector, quaternion, matrix,
//! and D3DCOLOR helpers) plus `Direct3DRMCreate` / `IClassFactory` COM runtime
//! (`IDirect3DRM` / `IDirect3DRM2` / `IDirect3DRM3`).

#![allow(non_camel_case_types, non_snake_case)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::strings::from_ansi;
use crate::types::{E_INVALIDARG, E_NOTIMPL, HRESULT, S_FALSE, S_OK};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub const CLSID_CDirect3DRM: Guid = guid("4516ec41-8f20-11d0-9b6d-0000c0781bc3");
pub const IID_IDirect3DRM: Guid = guid("2bc49361-8327-11cf-ac4a-0000c03825a1");
pub const IID_IDirect3DRM2: Guid = guid("4516ecc8-8f20-11d0-9b6d-0000c0781bc3");
pub const IID_IDirect3DRM3: Guid = guid("4516ec83-8f20-11d0-9b6d-0000c0781bc3");
pub const IID_IDirect3DRMObject: Guid = guid("eb16cb00-d271-11ce-ac48-0000c03825a1");
pub const IID_IDirect3DRMFrame: Guid = guid("eb16cb03-d271-11ce-ac48-0000c03825a1");
pub const IID_IDirect3DRMMesh: Guid = guid("a3a80d01-6e12-11cf-ac4a-0000c03825a1");
pub const IID_IDirect3DRMMeshBuilder: Guid = guid("a3a80d02-6e12-11cf-ac4a-0000c03825a1");
pub const IID_IDirect3DRMFace: Guid = guid("eb16cb07-d271-11ce-ac48-0000c03825a1");
pub const IID_IDirect3DRMLight: Guid = guid("eb16cb08-d271-11ce-ac48-0000c03825a1");
pub const IID_IDirect3DRMMaterial: Guid = guid("eb16cb09-d271-11ce-ac48-0000c03825a1");

const D3DRMERR_BADVALUE: HRESULT = 0x8876_02CEu32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static RNG_STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

pub static ORDINALS: &[(u16, &str)] = &[];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DVECTOR {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DRMQUATERNION {
    pub s: f32,
    pub v: D3DVECTOR,
}

pub type D3DRMMATRIX4D = [[f32; 4]; 4];

#[inline]
fn color_comp(v: f32) -> u32 {
    if v <= 0.0 || v.is_nan() {
        0
    } else if v >= 1.0 {
        255
    } else {
        (v * 255.0) as u32
    }
}

#[inline]
fn pack_d3dcolor(r: f32, g: f32, b: f32, a: f32) -> u32 {
    (color_comp(a) << 24) | (color_comp(r) << 16) | (color_comp(g) << 8) | color_comp(b)
}

#[inline]
fn vec_dot(a: D3DVECTOR, b: D3DVECTOR) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

#[inline]
fn vec_cross(a: D3DVECTOR, b: D3DVECTOR) -> D3DVECTOR {
    D3DVECTOR {
        x: a.y * b.z - a.z * b.y,
        y: a.z * b.x - a.x * b.z,
        z: a.x * b.y - a.y * b.x,
    }
}

#[inline]
fn vec_mod(v: D3DVECTOR) -> f32 {
    ((v.x as f64) * (v.x as f64) + (v.y as f64) * (v.y as f64) + (v.z as f64) * (v.z as f64))
        .sqrt() as f32
}

#[inline]
fn vec_norm(v: D3DVECTOR) -> D3DVECTOR {
    let m = vec_mod(v);
    if m != 0.0 {
        let inv = 1.0 / m;
        D3DVECTOR {
            x: v.x * inv,
            y: v.y * inv,
            z: v.z * inv,
        }
    } else {
        D3DVECTOR {
            x: 1.0,
            y: 0.0,
            z: 0.0,
        }
    }
}

#[inline]
fn quat_mul(a: D3DRMQUATERNION, b: D3DRMQUATERNION) -> D3DRMQUATERNION {
    let cp = vec_cross(a.v, b.v);
    D3DRMQUATERNION {
        s: a.s * b.s - vec_dot(a.v, b.v),
        v: D3DVECTOR {
            x: a.s * b.v.x + b.s * a.v.x + cp.x,
            y: a.s * b.v.y + b.s * a.v.y + cp.y,
            z: a.s * b.v.z + b.s * a.v.z + cp.z,
        },
    }
}

// ============================================================================
// Float-Bridged Exports (Win64 XMM ABI exact on aarch64)
// ============================================================================

unsafe extern "win64" fn d3drm_color_get_alpha_impl(color: u32) -> f32 {
    (((color >> 24) & 0xFF) as f64 / 255.0) as f32
}
crate::win64_bridge!(fn d3drm_color_get_alpha_impl(u32) -> f32);

unsafe extern "win64" fn d3drm_color_get_red_impl(color: u32) -> f32 {
    (((color >> 16) & 0xFF) as f64 / 255.0) as f32
}
crate::win64_bridge!(fn d3drm_color_get_red_impl(u32) -> f32);

unsafe extern "win64" fn d3drm_color_get_green_impl(color: u32) -> f32 {
    (((color >> 8) & 0xFF) as f64 / 255.0) as f32
}
crate::win64_bridge!(fn d3drm_color_get_green_impl(u32) -> f32);

unsafe extern "win64" fn d3drm_color_get_blue_impl(color: u32) -> f32 {
    ((color & 0xFF) as f64 / 255.0) as f32
}
crate::win64_bridge!(fn d3drm_color_get_blue_impl(u32) -> f32);

unsafe extern "win64" fn d3drm_create_color_rgb_impl(r: f32, g: f32, b: f32) -> u32 {
    pack_d3dcolor(r, g, b, 1.0)
}
crate::win64_bridge!(fn d3drm_create_color_rgb_impl(f32, f32, f32) -> u32);

unsafe extern "win64" fn d3drm_create_color_rgba_impl(r: f32, g: f32, b: f32, a: f32) -> u32 {
    pack_d3dcolor(r, g, b, a)
}
crate::win64_bridge!(fn d3drm_create_color_rgba_impl(f32, f32, f32, f32) -> u32);

unsafe extern "win64" fn d3drm_quaternion_from_rotation_impl(
    q: *mut D3DRMQUATERNION,
    v: *mut D3DVECTOR,
    theta: f32,
) -> *mut D3DRMQUATERNION {
    if q.is_null() || v.is_null() {
        return q;
    }
    let half = (theta as f64) * 0.5;
    let nv = vec_norm(v.read_unaligned());
    v.write_unaligned(nv);
    let s = half.sin() as f32;
    q.write_unaligned(D3DRMQUATERNION {
        s: half.cos() as f32,
        v: D3DVECTOR {
            x: nv.x * s,
            y: nv.y * s,
            z: nv.z * s,
        },
    });
    q
}
crate::win64_bridge!(fn d3drm_quaternion_from_rotation_impl(*mut D3DRMQUATERNION, *mut D3DVECTOR, f32) -> *mut D3DRMQUATERNION);

unsafe extern "win64" fn d3drm_quaternion_slerp_impl(
    q: *mut D3DRMQUATERNION,
    a: *const D3DRMQUATERNION,
    b: *const D3DRMQUATERNION,
    alpha: f32,
) -> *mut D3DRMQUATERNION {
    if q.is_null() || a.is_null() || b.is_null() {
        return q;
    }
    let qa = a.read_unaligned();
    let qb = b.read_unaligned();
    let mut dot = qa.s * qb.s + vec_dot(qa.v, qb.v);
    let mut epsilon = 1.0f32;
    let mut temp = 1.0f32 - alpha;
    let mut u = alpha;
    if dot < 0.0 {
        epsilon = -1.0;
        dot = -dot;
    }
    if 1.0 - dot > 0.001 {
        let theta = (dot.clamp(-1.0, 1.0) as f64).acos();
        let sin_t = theta.sin();
        temp = ((theta * temp as f64).sin() / sin_t) as f32;
        u = ((theta * alpha as f64).sin() / sin_t) as f32;
    }
    let eu = epsilon * u;
    q.write_unaligned(D3DRMQUATERNION {
        s: temp * qa.s + eu * qb.s,
        v: D3DVECTOR {
            x: temp * qa.v.x + eu * qb.v.x,
            y: temp * qa.v.y + eu * qb.v.y,
            z: temp * qa.v.z + eu * qb.v.z,
        },
    });
    q
}
crate::win64_bridge!(fn d3drm_quaternion_slerp_impl(*mut D3DRMQUATERNION, *const D3DRMQUATERNION, *const D3DRMQUATERNION, f32) -> *mut D3DRMQUATERNION);

unsafe extern "win64" fn d3drm_vector_dot_product_impl(
    s1: *const D3DVECTOR,
    s2: *const D3DVECTOR,
) -> f32 {
    if s1.is_null() || s2.is_null() {
        return 0.0;
    }
    vec_dot(s1.read_unaligned(), s2.read_unaligned())
}
crate::win64_bridge!(fn d3drm_vector_dot_product_impl(*const D3DVECTOR, *const D3DVECTOR) -> f32);

unsafe extern "win64" fn d3drm_vector_modulus_impl(v: *const D3DVECTOR) -> f32 {
    if v.is_null() {
        return 0.0;
    }
    vec_mod(v.read_unaligned())
}
crate::win64_bridge!(fn d3drm_vector_modulus_impl(*const D3DVECTOR) -> f32);

unsafe extern "win64" fn d3drm_vector_rotate_impl(
    r: *mut D3DVECTOR,
    v: *const D3DVECTOR,
    axis: *mut D3DVECTOR,
    theta: f32,
) -> *mut D3DVECTOR {
    if r.is_null() || v.is_null() || axis.is_null() {
        return r;
    }
    let half = (theta as f64) * 0.5;
    let c = half.cos() as f32;
    let s = half.sin() as f32;
    let norm = vec_norm(axis.read_unaligned());
    axis.write_unaligned(norm);
    let q1 = D3DRMQUATERNION {
        s: c,
        v: D3DVECTOR {
            x: norm.x * s,
            y: norm.y * s,
            z: norm.z * s,
        },
    };
    let q2 = D3DRMQUATERNION {
        s: c,
        v: D3DVECTOR {
            x: -norm.x * s,
            y: -norm.y * s,
            z: -norm.z * s,
        },
    };
    let q3 = D3DRMQUATERNION {
        s: 0.0,
        v: v.read_unaligned(),
    };
    let res = quat_mul(quat_mul(q1, q3), q2);
    r.write_unaligned(vec_norm(res.v));
    r
}
crate::win64_bridge!(fn d3drm_vector_rotate_impl(*mut D3DVECTOR, *const D3DVECTOR, *mut D3DVECTOR, f32) -> *mut D3DVECTOR);

unsafe extern "win64" fn d3drm_vector_scale_impl(
    d: *mut D3DVECTOR,
    s: *const D3DVECTOR,
    factor: f32,
) -> *mut D3DVECTOR {
    if d.is_null() || s.is_null() {
        return d;
    }
    let sv = s.read_unaligned();
    d.write_unaligned(D3DVECTOR {
        x: factor * sv.x,
        y: factor * sv.y,
        z: factor * sv.z,
    });
    d
}
crate::win64_bridge!(fn d3drm_vector_scale_impl(*mut D3DVECTOR, *const D3DVECTOR, f32) -> *mut D3DVECTOR);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "D3DRMColorGetAlpha", ptr: crate::Ptr(crate::bridge_entry!(d3drm_color_get_alpha_impl)) },
    crate::Export { name: "D3DRMColorGetBlue", ptr: crate::Ptr(crate::bridge_entry!(d3drm_color_get_blue_impl)) },
    crate::Export { name: "D3DRMColorGetGreen", ptr: crate::Ptr(crate::bridge_entry!(d3drm_color_get_green_impl)) },
    crate::Export { name: "D3DRMColorGetRed", ptr: crate::Ptr(crate::bridge_entry!(d3drm_color_get_red_impl)) },
    crate::Export { name: "D3DRMCreateColorRGB", ptr: crate::Ptr(crate::bridge_entry!(d3drm_create_color_rgb_impl)) },
    crate::Export { name: "D3DRMCreateColorRGBA", ptr: crate::Ptr(crate::bridge_entry!(d3drm_create_color_rgba_impl)) },
    crate::Export { name: "D3DRMQuaternionFromRotation", ptr: crate::Ptr(crate::bridge_entry!(d3drm_quaternion_from_rotation_impl)) },
    crate::Export { name: "D3DRMQuaternionSlerp", ptr: crate::Ptr(crate::bridge_entry!(d3drm_quaternion_slerp_impl)) },
    crate::Export { name: "D3DRMVectorDotProduct", ptr: crate::Ptr(crate::bridge_entry!(d3drm_vector_dot_product_impl)) },
    crate::Export { name: "D3DRMVectorModulus", ptr: crate::Ptr(crate::bridge_entry!(d3drm_vector_modulus_impl)) },
    crate::Export { name: "D3DRMVectorRotate", ptr: crate::Ptr(crate::bridge_entry!(d3drm_vector_rotate_impl)) },
    crate::Export { name: "D3DRMVectorScale", ptr: crate::Ptr(crate::bridge_entry!(d3drm_vector_scale_impl)) },
];

// ============================================================================
// Non-Float Math Exports
// ============================================================================

pub unsafe extern "win64" fn D3DRMMatrixFromQuaternion(
    m: *mut D3DRMMATRIX4D,
    q: *const D3DRMQUATERNION,
) {
    if m.is_null() || q.is_null() {
        return;
    }
    let qq = q.read_unaligned();
    let w = qq.s as f64;
    let x = qq.v.x as f64;
    let y = qq.v.y as f64;
    let z = qq.v.z as f64;
    let out: D3DRMMATRIX4D = [
        [
            (1.0 - 2.0 * (y * y + z * z)) as f32,
            (2.0 * (x * y - z * w)) as f32,
            (2.0 * (x * z + y * w)) as f32,
            0.0,
        ],
        [
            (2.0 * (x * y + z * w)) as f32,
            (1.0 - 2.0 * (x * x + z * z)) as f32,
            (2.0 * (y * z - x * w)) as f32,
            0.0,
        ],
        [
            (2.0 * (x * z - y * w)) as f32,
            (2.0 * (y * z + x * w)) as f32,
            (1.0 - 2.0 * (x * x + y * y)) as f32,
            0.0,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ];
    m.write_unaligned(out);
}

pub unsafe extern "win64" fn D3DRMQuaternionMultiply(
    q: *mut D3DRMQUATERNION,
    a: *const D3DRMQUATERNION,
    b: *const D3DRMQUATERNION,
) -> *mut D3DRMQUATERNION {
    if q.is_null() || a.is_null() || b.is_null() {
        return q;
    }
    q.write_unaligned(quat_mul(a.read_unaligned(), b.read_unaligned()));
    q
}

pub unsafe extern "win64" fn D3DRMVectorAdd(
    d: *mut D3DVECTOR,
    s1: *const D3DVECTOR,
    s2: *const D3DVECTOR,
) -> *mut D3DVECTOR {
    if d.is_null() || s1.is_null() || s2.is_null() {
        return d;
    }
    let a = s1.read_unaligned();
    let b = s2.read_unaligned();
    d.write_unaligned(D3DVECTOR {
        x: a.x + b.x,
        y: a.y + b.y,
        z: a.z + b.z,
    });
    d
}

pub unsafe extern "win64" fn D3DRMVectorSubtract(
    d: *mut D3DVECTOR,
    s1: *const D3DVECTOR,
    s2: *const D3DVECTOR,
) -> *mut D3DVECTOR {
    if d.is_null() || s1.is_null() || s2.is_null() {
        return d;
    }
    let a = s1.read_unaligned();
    let b = s2.read_unaligned();
    d.write_unaligned(D3DVECTOR {
        x: a.x - b.x,
        y: a.y - b.y,
        z: a.z - b.z,
    });
    d
}

pub unsafe extern "win64" fn D3DRMVectorCrossProduct(
    d: *mut D3DVECTOR,
    s1: *const D3DVECTOR,
    s2: *const D3DVECTOR,
) -> *mut D3DVECTOR {
    if d.is_null() || s1.is_null() || s2.is_null() {
        return d;
    }
    d.write_unaligned(vec_cross(s1.read_unaligned(), s2.read_unaligned()));
    d
}

pub unsafe extern "win64" fn D3DRMVectorNormalize(u: *mut D3DVECTOR) -> *mut D3DVECTOR {
    if u.is_null() {
        return u;
    }
    u.write_unaligned(vec_norm(u.read_unaligned()));
    u
}

fn next_rand_f32() -> f32 {
    let mut x = RNG_STATE.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    RNG_STATE.store(x, Ordering::Relaxed);
    ((x & 0x7FFF) as f32) + 1.0
}

pub unsafe extern "win64" fn D3DRMVectorRandom(d: *mut D3DVECTOR) -> *mut D3DVECTOR {
    if d.is_null() {
        return d;
    }
    let raw = D3DVECTOR {
        x: next_rand_f32(),
        y: next_rand_f32(),
        z: next_rand_f32(),
    };
    d.write_unaligned(vec_norm(raw));
    d
}

pub unsafe extern "win64" fn D3DRMVectorReflect(
    r: *mut D3DVECTOR,
    ray: *const D3DVECTOR,
    norm: *const D3DVECTOR,
) -> *mut D3DVECTOR {
    if r.is_null() || ray.is_null() || norm.is_null() {
        return r;
    }
    let rv = ray.read_unaligned();
    let nv = norm.read_unaligned();
    let k = 2.0 * vec_dot(rv, nv);
    r.write_unaligned(D3DVECTOR {
        x: nv.x * k - rv.x,
        y: nv.y * k - rv.y,
        z: nv.z * k - rv.z,
    });
    r
}

// ============================================================================
// IDirect3DRM / IDirect3DRM2 / IDirect3DRM3 COM Object & ClassFactory
// ============================================================================

struct D3DRmState {
    search_path: String,
    default_texture_colors: u32,
    default_texture_shades: u32,
    options: u32,
}

struct Direct3DRMInner {
    state: Mutex<D3DRmState>,
}

impl Drop for Direct3DRMInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDirect3DRM = *mut ComObj<Direct3DRMInner>;

unsafe extern "win64" fn rm_qi(
    this: PDirect3DRM,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 3] = [IID_IDirect3DRM, IID_IDirect3DRM2, IID_IDirect3DRM3];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn rm_create_object(
    this: PDirect3DRM,
    rclsid: *const Guid,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid == CLSID_CDirect3DRM {
        return rm_qi(this, riid, ppv);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn rm_set_search_path(this: PDirect3DRM, path: *const u8) -> HRESULT {
    if this.is_null() || path.is_null() {
        return D3DRMERR_BADVALUE;
    }
    let s = from_ansi(path);
    let obj = ComObj::inner(this);
    if let Ok(mut st) = obj.state.lock() {
        st.search_path = s;
    }
    S_OK
}

unsafe extern "win64" fn rm_add_search_path(this: PDirect3DRM, path: *const u8) -> HRESULT {
    if this.is_null() || path.is_null() {
        return D3DRMERR_BADVALUE;
    }
    let s = from_ansi(path);
    let obj = ComObj::inner(this);
    if let Ok(mut st) = obj.state.lock() {
        if !st.search_path.is_empty() && !s.is_empty() {
            st.search_path.push(';');
        }
        st.search_path.push_str(&s);
    }
    S_OK
}

unsafe extern "win64" fn rm_get_search_path(
    this: PDirect3DRM,
    size_ptr: *mut u32,
    buf: *mut u8,
) -> HRESULT {
    if this.is_null() || size_ptr.is_null() {
        return D3DRMERR_BADVALUE;
    }
    let obj = ComObj::inner(this);
    let s = obj
        .state
        .lock()
        .map(|st| st.search_path.clone())
        .unwrap_or_default();
    let needed = (s.len() + 1) as u32;
    let cap = size_ptr.read_unaligned();
    if buf.is_null() {
        size_ptr.write_unaligned(needed);
        return S_OK;
    }
    if cap < needed {
        size_ptr.write_unaligned(needed);
        return D3DRMERR_BADVALUE;
    }
    let bytes = s.as_bytes();
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    buf.add(bytes.len()).write_unaligned(0);
    size_ptr.write_unaligned(needed);
    S_OK
}

unsafe extern "win64" fn rm_set_default_texture_colors(this: PDirect3DRM, colors: u32) -> HRESULT {
    if this.is_null() {
        return D3DRMERR_BADVALUE;
    }
    let obj = ComObj::inner(this);
    if let Ok(mut st) = obj.state.lock() {
        st.default_texture_colors = colors;
    }
    S_OK
}

unsafe extern "win64" fn rm_set_default_texture_shades(this: PDirect3DRM, shades: u32) -> HRESULT {
    if this.is_null() {
        return D3DRMERR_BADVALUE;
    }
    let obj = ComObj::inner(this);
    if let Ok(mut st) = obj.state.lock() {
        st.default_texture_shades = shades;
    }
    S_OK
}

unsafe extern "win64" fn rm_tick_impl(_this: *mut c_void, _tic: f32) -> HRESULT {
    S_OK
}
crate::win64_bridge!(fn rm_tick_impl(*mut c_void, f32) -> HRESULT);

unsafe extern "win64" fn rm_create_light_rgb_impl(
    _this: *mut c_void,
    _light_type: u32,
    _r: f32,
    _g: f32,
    _b: f32,
    out_light: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_light);
    E_NOTIMPL
}
crate::win64_bridge!(fn rm_create_light_rgb_impl(*mut c_void, u32, f32, f32, f32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn rm_create_material_impl(
    _this: *mut c_void,
    _power: f32,
    out_mat: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_mat);
    E_NOTIMPL
}
crate::win64_bridge!(fn rm_create_material_impl(*mut c_void, f32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn rm_create_shadow_impl(
    _this: *mut c_void,
    _visual: *mut c_void,
    _light: *mut c_void,
    _px: f32,
    _py: f32,
    _pz: f32,
    _nx: f32,
    _ny: f32,
    _nz: f32,
    out_shadow: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_shadow);
    E_NOTIMPL
}
crate::win64_bridge!(fn rm_create_shadow_impl(*mut c_void, *mut c_void, *mut c_void, f32, f32, f32, f32, f32, f32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn rm_set_options(this: PDirect3DRM, options: u32) -> HRESULT {
    if this.is_null() {
        return D3DRMERR_BADVALUE;
    }
    let obj = ComObj::inner(this);
    if let Ok(mut st) = obj.state.lock() {
        st.options = options;
    }
    S_OK
}

unsafe extern "win64" fn rm_get_options(this: PDirect3DRM, out_options: *mut u32) -> HRESULT {
    if this.is_null() || out_options.is_null() {
        return D3DRMERR_BADVALUE;
    }
    let obj = ComObj::inner(this);
    let val = obj.state.lock().map(|st| st.options).unwrap_or(0);
    out_options.write_unaligned(val);
    S_OK
}

unsafe extern "win64" fn rm_not_impl() -> HRESULT {
    E_NOTIMPL
}

fn d3drm_vtable() -> *const usize {
    // Full 41-slot vtable covering IDirect3DRM (0..34), IDirect3DRM2 (+slot 35),
    // and IDirect3DRM3 (+slots 36..40) so QI for all three IIDs is memory-safe.
    static VTBL: OnceLock<[usize; 41]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rm_qi as *const () as usize,                         // 0: QueryInterface
            com_add_ref::<Direct3DRMInner> as *const () as usize,// 1: AddRef
            com_release::<Direct3DRMInner> as *const () as usize,// 2: Release
            rm_create_object as *const () as usize,              // 3: CreateObject
            rm_not_impl as *const () as usize,                   // 4: CreateFrame
            rm_not_impl as *const () as usize,                   // 5: CreateMesh
            rm_not_impl as *const () as usize,                   // 6: CreateMeshBuilder
            rm_not_impl as *const () as usize,                   // 7: CreateFace
            rm_not_impl as *const () as usize,                   // 8: CreateAnimation
            rm_not_impl as *const () as usize,                   // 9: CreateAnimationSet
            rm_not_impl as *const () as usize,                   // 10: CreateTexture
            rm_not_impl as *const () as usize,                   // 11: CreateLight
            crate::bridge_entry!(rm_create_light_rgb_impl) as usize, // 12: CreateLightRGB
            crate::bridge_entry!(rm_create_material_impl) as usize,  // 13: CreateMaterial
            rm_not_impl as *const () as usize,                   // 14: CreateDevice
            rm_not_impl as *const () as usize,                   // 15: CreateDeviceFromSurface
            rm_not_impl as *const () as usize,                   // 16: CreateDeviceFromD3D
            rm_not_impl as *const () as usize,                   // 17: CreateDeviceFromClipper
            rm_not_impl as *const () as usize,                   // 18: CreateTextureFromSurface
            crate::bridge_entry!(rm_create_shadow_impl) as usize,// 19: CreateShadow
            rm_not_impl as *const () as usize,                   // 20: CreateViewport
            rm_not_impl as *const () as usize,                   // 21: CreateWrap
            rm_not_impl as *const () as usize,                   // 22: CreateUserVisual
            rm_not_impl as *const () as usize,                   // 23: LoadTexture
            rm_not_impl as *const () as usize,                   // 24: LoadTextureFromResource
            rm_set_search_path as *const () as usize,            // 25: SetSearchPath
            rm_add_search_path as *const () as usize,            // 26: AddSearchPath
            rm_get_search_path as *const () as usize,            // 27: GetSearchPath
            rm_set_default_texture_colors as *const () as usize, // 28: SetDefaultTextureColors
            rm_set_default_texture_shades as *const () as usize, // 29: SetDefaultTextureShades
            rm_not_impl as *const () as usize,                   // 30: GetDevices
            rm_not_impl as *const () as usize,                   // 31: GetNamedObject
            rm_not_impl as *const () as usize,                   // 32: EnumerateObjects
            rm_not_impl as *const () as usize,                   // 33: Load
            crate::bridge_entry!(rm_tick_impl) as usize,         // 34: Tick
            rm_not_impl as *const () as usize,                   // 35: CreateProgressiveMesh (RM2/RM3)
            rm_not_impl as *const () as usize,                   // 36: RegisterClient (RM3)
            rm_not_impl as *const () as usize,                   // 37: UnregisterClient (RM3)
            rm_not_impl as *const () as usize,                   // 38: CreateClippedVisual (RM3)
            rm_set_options as *const () as usize,                // 39: SetOptions (RM3)
            rm_get_options as *const () as usize,                // 40: GetOptions (RM3)
        ]
    })
}

fn create_d3drm_instance() -> PDirect3DRM {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(
        d3drm_vtable(),
        Direct3DRMInner {
            state: Mutex::new(D3DRmState {
                search_path: String::new(),
                default_texture_colors: 8,
                default_texture_shades: 16,
                options: 0,
            }),
        },
    )
}

pub unsafe extern "win64" fn Direct3DRMCreate(out_d3drm: *mut *mut c_void) -> HRESULT {
    write_null_out(out_d3drm);
    if out_d3drm.is_null() {
        return D3DRMERR_BADVALUE;
    }
    out_d3drm.write_unaligned(create_d3drm_instance() as *mut c_void);
    S_OK
}

struct RmClassFactoryInner;
type PRmClassFactory = *mut ComObj<RmClassFactoryInner>;

unsafe extern "win64" fn cf_qi(
    this: PRmClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_IClassFactory];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn cf_create_instance(
    _this: PRmClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let inst = create_d3drm_instance();
    let hr = rm_qi(inst, riid, ppv);
    ComObj::release(inst);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PRmClassFactory, _lock: i32) -> HRESULT {
    S_OK
}

fn cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<RmClassFactoryInner> as *const () as usize,
            com_release::<RmClassFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_CDirect3DRM {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), RmClassFactoryInner);
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

// ============================================================================
// Unit Tests (MUST remain at the VERY BOTTOM for build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use std::f32::consts::FRAC_PI_2;

    fn approx(a: f32, b: f32, eps: f32) {
        assert!((a - b).abs() <= eps, "expected {a} ≈ {b}");
    }

    #[test]
    fn color_pack_and_extract() {
        unsafe {
            let c = d3drm_create_color_rgba_impl(1.0, 0.5, 0.0, 1.0);
            approx(d3drm_color_get_red_impl(c), 1.0, 1e-2);
            approx(d3drm_color_get_green_impl(c), 0.5, 1e-2);
            approx(d3drm_color_get_blue_impl(c), 0.0, 1e-2);
            approx(d3drm_color_get_alpha_impl(c), 1.0, 1e-2);
        }
    }

    #[test]
    fn vector_and_quaternion_math() {
        unsafe {
            let a = D3DVECTOR { x: 1.0, y: 0.0, z: 0.0 };
            let b = D3DVECTOR { x: 0.0, y: 1.0, z: 0.0 };
            let mut c = D3DVECTOR::default();
            D3DRMVectorCrossProduct(&mut c, &a, &b);
            approx(c.x, 0.0, 1e-5);
            approx(c.y, 0.0, 1e-5);
            approx(c.z, 1.0, 1e-5);

            approx(d3drm_vector_dot_product_impl(&a, &b), 0.0, 1e-5);
            let v34 = D3DVECTOR { x: 3.0, y: 4.0, z: 0.0 };
            approx(d3drm_vector_modulus_impl(&v34), 5.0, 1e-5);

            // Normalize zero returns (1, 0, 0) per Direct3DRM spec
            let mut zero = D3DVECTOR::default();
            D3DRMVectorNormalize(&mut zero);
            approx(zero.x, 1.0, 1e-5);
            approx(zero.y, 0.0, 1e-5);
            approx(zero.z, 0.0, 1e-5);

            // Quaternion from 90 deg rotation around Z -> matrix
            let mut axis = D3DVECTOR { x: 0.0, y: 0.0, z: 1.0 };
            let mut q = D3DRMQUATERNION::default();
            d3drm_quaternion_from_rotation_impl(&mut q, &mut axis, FRAC_PI_2);
            let mut mat: D3DRMMATRIX4D = [[0.0; 4]; 4];
            D3DRMMatrixFromQuaternion(&mut mat, &q);
            approx(mat[0][0], 0.0, 1e-5);
            approx(mat[1][0], 1.0, 1e-5);
            approx(mat[0][1], -1.0, 1e-5);
            approx(mat[2][2], 1.0, 1e-5);
            approx(mat[3][3], 1.0, 1e-5);

            // Slerp halfway from identity to q
            let qi = D3DRMQUATERNION { s: 1.0, v: D3DVECTOR::default() };
            let mut qmid = D3DRMQUATERNION::default();
            d3drm_quaternion_slerp_impl(&mut qmid, &qi, &q, 0.5);
            approx(qmid.s, (FRAC_PI_2 * 0.25).cos(), 1e-4);

            // VectorRotate
            let mut z_axis = D3DVECTOR { x: 0.0, y: 0.0, z: 1.0 };
            let mut rot = D3DVECTOR::default();
            d3drm_vector_rotate_impl(&mut rot, &a, &mut z_axis, FRAC_PI_2);
            approx(rot.x, 0.0, 1e-4);
            approx(rot.y, 1.0, 1e-4);
            approx(rot.z, 0.0, 1e-4);
        }
    }

    #[test]
    fn direct3drm_create_and_search_path() {
        unsafe {
            let mut rm: *mut c_void = std::ptr::null_mut();
            assert_eq!(Direct3DRMCreate(&mut rm), S_OK);
            assert!(!rm.is_null());

            let vtbl = *(rm as *const *const *const c_void);
            let set_sp: unsafe extern "win64" fn(*mut c_void, *const u8) -> HRESULT =
                std::mem::transmute(*vtbl.add(25));
            let add_sp: unsafe extern "win64" fn(*mut c_void, *const u8) -> HRESULT =
                std::mem::transmute(*vtbl.add(26));
            let get_sp: unsafe extern "win64" fn(*mut c_void, *mut u32, *mut u8) -> HRESULT =
                std::mem::transmute(*vtbl.add(27));

            assert_eq!(set_sp(rm, b"C:\\Art\0".as_ptr()), S_OK);
            assert_eq!(add_sp(rm, b"C:\\Mesh\0".as_ptr()), S_OK);

            let mut sz = 0u32;
            assert_eq!(get_sp(rm, &mut sz, std::ptr::null_mut()), S_OK);
            assert_eq!(sz, 15);
            let mut buf = vec![0u8; sz as usize];
            assert_eq!(get_sp(rm, &mut sz, buf.as_mut_ptr()), S_OK);
            assert_eq!(&buf[..14], b"C:\\Art;C:\\Mesh");

            assert_eq!(com_call_release(rm), 0);
        }
    }

    #[test]
    fn direct3drm_qi_rm2_and_rm3_vtable_slots() {
        unsafe {
            let mut rm: *mut c_void = std::ptr::null_mut();
            assert_eq!(Direct3DRMCreate(&mut rm), S_OK);
            assert!(!rm.is_null());

            let vtbl = *(rm as *const *const *const c_void);
            let qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(0));

            let mut rm2: *mut c_void = std::ptr::null_mut();
            assert_eq!(qi(rm, &IID_IDirect3DRM2, &mut rm2), S_OK);
            assert!(!rm2.is_null());

            let mut rm3: *mut c_void = std::ptr::null_mut();
            assert_eq!(qi(rm, &IID_IDirect3DRM3, &mut rm3), S_OK);
            assert!(!rm3.is_null());

            // Invoke IDirect3DRM2 slot 35 (CreateProgressiveMesh) and
            // IDirect3DRM3 slots 36..40 (RegisterClient, UnregisterClient,
            // CreateClippedVisual, SetOptions, GetOptions) to confirm all
            // slots exist in the vtable and behave safely.
            let vtbl3 = *(rm3 as *const *const *const c_void);
            let create_pm: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl3.add(35));
            let reg_client: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
                std::mem::transmute(*vtbl3.add(36));
            let unreg_client: unsafe extern "win64" fn(*mut c_void, *const Guid) -> HRESULT =
                std::mem::transmute(*vtbl3.add(37));
            let create_cv: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vtbl3.add(38));
            let set_options: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(*vtbl3.add(39));
            let get_options: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(*vtbl3.add(40));

            let mut out_pm: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_pm(rm2, &mut out_pm), E_NOTIMPL);
            let mut client_id = 0u32;
            assert_eq!(reg_client(rm3, &IID_IDirect3DRM3, &mut client_id), E_NOTIMPL);
            assert_eq!(unreg_client(rm3, &IID_IDirect3DRM3), E_NOTIMPL);
            let mut out_cv: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_cv(rm3, std::ptr::null_mut(), &mut out_cv), E_NOTIMPL);

            assert_eq!(set_options(rm3, 0x1234_5678), S_OK);
            let mut opts = 0u32;
            assert_eq!(get_options(rm3, &mut opts), S_OK);
            assert_eq!(opts, 0x1234_5678);

            assert_eq!(com_call_release(rm3), 2);
            assert_eq!(com_call_release(rm2), 1);
            assert_eq!(com_call_release(rm), 0);
        }
    }

    #[test]
    fn exports_present_in_d3drm_table() {
        for sym in [
            "Direct3DRMCreate",
            "D3DRMColorGetAlpha",
            "D3DRMColorGetBlue",
            "D3DRMColorGetGreen",
            "D3DRMColorGetRed",
            "D3DRMCreateColorRGB",
            "D3DRMCreateColorRGBA",
            "D3DRMMatrixFromQuaternion",
            "D3DRMQuaternionFromRotation",
            "D3DRMQuaternionMultiply",
            "D3DRMQuaternionSlerp",
            "D3DRMVectorAdd",
            "D3DRMVectorCrossProduct",
            "D3DRMVectorDotProduct",
            "D3DRMVectorModulus",
            "D3DRMVectorNormalize",
            "D3DRMVectorRandom",
            "D3DRMVectorReflect",
            "D3DRMVectorRotate",
            "D3DRMVectorScale",
            "D3DRMVectorSubtract",
            "DllGetClassObject",
            "DllCanUnloadNow",
        ] {
            assert!(crate::lookup("d3drm.dll", sym).is_some(), "missing d3drm.dll!{sym}");
        }
    }
}
