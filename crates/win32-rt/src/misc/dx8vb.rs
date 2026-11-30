// Ported from Wine 11.23 dlls/dx8vb/ (LGPL-2.1-or-later)
//! `dx8vb.dll`: DirectX 8 for Visual Basic — full `VB_D3DX*` math library
//! (backed by `crate::misc::d3dx9_43::math` with exact Win64 XMM float bridges),
//! `VB_D3DColor*`, `VB_*Buffer`, `DXCopyMemory`, `DXLockArray8`/`DXUnlockArray8`,
//! vertex/index buffer transfer helpers, and COM server (`CLSID_DirectX8` /
//! `IDirectX8`, `CLSID_D3DX8` / `ID3DX8`).

#![allow(non_camel_case_types, non_snake_case)]

use crate::com::{
    com_add_ref, com_call_slot_raw, com_release, guid, name_iid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::misc::d3d8;
use crate::misc::d3dx9_43::math::{
    self, D3DVIEWPORT9, D3DXCOLOR, D3DXMATRIX, D3DXPLANE, D3DXQUATERNION, D3DXVECTOR2,
    D3DXVECTOR3, D3DXVECTOR4,
};
use crate::misc::oleaut32;
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HRESULT, S_FALSE, S_OK, TRUE,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// CLSIDs & IIDs (dx8vb.idl)
// ============================================================================

pub const CLSID_D3DX8: Guid = guid("58356c5d-0bfd-48ed-93c5-f4520b6233de");
pub const IID_ID3DX8: Guid = guid("3ac50043-cf82-4c44-862e-b206b4f03301");
pub const CLSID_DirectX8: Guid = guid("e7ff1300-96a5-11d3-ac85-00c04fc2c602");
pub const IID_IDirectX8: Guid = guid("e7ff1301-96a5-11d3-ac85-00c04fc2c602");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const D3D_SDK_VERSION_8: u32 = 220;
const MAX_VB_BUFFER_BYTES: usize = 64 * 1024 * 1024;

static ACTIVE_LOCKS: AtomicU32 = AtomicU32::new(0);
static NEXT_EVENT_ID: AtomicI32 = AtomicI32::new(1);
static NEXT_BUFFER_HANDLE: AtomicUsize = AtomicUsize::new(0x0D8B_0004);

fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(CLSID_D3DX8, "CLSID_D3DX8");
        name_iid(IID_ID3DX8, "ID3DX8");
        name_iid(CLSID_DirectX8, "CLSID_DirectX8");
        name_iid(IID_IDirectX8, "IDirectX8");
    });
}

// ============================================================================
// Internal Event & Byte-Buffer State
// ============================================================================

struct Dx8VbState {
    events: HashMap<i32, bool>,
    buffers: HashMap<usize, Vec<u8>>,
}

fn state() -> &'static Mutex<Dx8VbState> {
    static STATE: OnceLock<Mutex<Dx8VbState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(Dx8VbState {
            events: HashMap::new(),
            buffers: HashMap::new(),
        })
    })
}

// ============================================================================
// Float-Bridged Math & Color Exports (Win64 XMM ABI exact on aarch64)
// ============================================================================

#[inline]
fn clamp_u8_f32(v: f32) -> u8 {
    if v.is_nan() || v <= 0.0 {
        0
    } else if v >= 1.0 {
        255
    } else {
        (v * 255.0 + 0.5).floor().min(255.0) as u8
    }
}

unsafe extern "win64" fn vb_vec2_length_impl(v: *const D3DXVECTOR2) -> f32 {
    if v.is_null() {
        return 0.0;
    }
    let a = v.read_unaligned();
    (a.x * a.x + a.y * a.y).sqrt()
}
crate::win64_bridge!(fn vb_vec2_length_impl(*const D3DXVECTOR2) -> f32);

unsafe extern "win64" fn vb_vec2_length_sq_impl(v: *const D3DXVECTOR2) -> f32 {
    if v.is_null() {
        return 0.0;
    }
    let a = v.read_unaligned();
    a.x * a.x + a.y * a.y
}
crate::win64_bridge!(fn vb_vec2_length_sq_impl(*const D3DXVECTOR2) -> f32);

unsafe extern "win64" fn vb_vec2_dot_impl(v1: *const D3DXVECTOR2, v2: *const D3DXVECTOR2) -> f32 {
    if v1.is_null() || v2.is_null() {
        return 0.0;
    }
    let a = v1.read_unaligned();
    let b = v2.read_unaligned();
    a.x * b.x + a.y * b.y
}
crate::win64_bridge!(fn vb_vec2_dot_impl(*const D3DXVECTOR2, *const D3DXVECTOR2) -> f32);

unsafe extern "win64" fn vb_vec2_ccw_impl(v1: *const D3DXVECTOR2, v2: *const D3DXVECTOR2) -> f32 {
    if v1.is_null() || v2.is_null() {
        return 0.0;
    }
    let a = v1.read_unaligned();
    let b = v2.read_unaligned();
    a.x * b.y - a.y * b.x
}
crate::win64_bridge!(fn vb_vec2_ccw_impl(*const D3DXVECTOR2, *const D3DXVECTOR2) -> f32);

unsafe extern "win64" fn vb_vec2_scale_impl(
    out: *mut D3DXVECTOR2,
    v: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    if out.is_null() || v.is_null() {
        return out;
    }
    let a = v.read_unaligned();
    out.write_unaligned(D3DXVECTOR2 { x: a.x * s, y: a.y * s });
    out
}
crate::win64_bridge!(fn vb_vec2_scale_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn vb_vec2_lerp_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn vb_vec2_lerp_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn vb_vec2_hermite_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    t1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    t2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn vb_vec2_hermite_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn vb_vec2_catmull_rom_impl(
    out: *mut D3DXVECTOR2,
    v0: *const D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    v3: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn vb_vec2_catmull_rom_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn vb_vec2_barycentric_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    v3: *const D3DXVECTOR2,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn vb_vec2_barycentric_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn vb_vec3_length_impl(v: *const D3DXVECTOR3) -> f32 {
    if v.is_null() {
        return 0.0;
    }
    let a = v.read_unaligned();
    (a.x * a.x + a.y * a.y + a.z * a.z).sqrt()
}
crate::win64_bridge!(fn vb_vec3_length_impl(*const D3DXVECTOR3) -> f32);

unsafe extern "win64" fn vb_vec3_length_sq_impl(v: *const D3DXVECTOR3) -> f32 {
    if v.is_null() {
        return 0.0;
    }
    let a = v.read_unaligned();
    a.x * a.x + a.y * a.y + a.z * a.z
}
crate::win64_bridge!(fn vb_vec3_length_sq_impl(*const D3DXVECTOR3) -> f32);

unsafe extern "win64" fn vb_vec3_dot_impl(v1: *const D3DXVECTOR3, v2: *const D3DXVECTOR3) -> f32 {
    if v1.is_null() || v2.is_null() {
        return 0.0;
    }
    let a = v1.read_unaligned();
    let b = v2.read_unaligned();
    a.x * b.x + a.y * b.y + a.z * b.z
}
crate::win64_bridge!(fn vb_vec3_dot_impl(*const D3DXVECTOR3, *const D3DXVECTOR3) -> f32);

unsafe extern "win64" fn vb_vec3_scale_impl(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    if out.is_null() || v.is_null() {
        return out;
    }
    let a = v.read_unaligned();
    out.write_unaligned(D3DXVECTOR3 { x: a.x * s, y: a.y * s, z: a.z * s });
    out
}
crate::win64_bridge!(fn vb_vec3_scale_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn vb_vec3_lerp_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn vb_vec3_lerp_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn vb_vec3_hermite_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    t1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    t2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn vb_vec3_hermite_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn vb_vec3_catmull_rom_impl(
    out: *mut D3DXVECTOR3,
    v0: *const D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn vb_vec3_catmull_rom_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn vb_vec3_barycentric_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn vb_vec3_barycentric_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn vb_vec4_length_impl(v: *const D3DXVECTOR4) -> f32 {
    if v.is_null() {
        return 0.0;
    }
    let a = v.read_unaligned();
    (a.x * a.x + a.y * a.y + a.z * a.z + a.w * a.w).sqrt()
}
crate::win64_bridge!(fn vb_vec4_length_impl(*const D3DXVECTOR4) -> f32);

unsafe extern "win64" fn vb_vec4_length_sq_impl(v: *const D3DXVECTOR4) -> f32 {
    if v.is_null() {
        return 0.0;
    }
    let a = v.read_unaligned();
    a.x * a.x + a.y * a.y + a.z * a.z + a.w * a.w
}
crate::win64_bridge!(fn vb_vec4_length_sq_impl(*const D3DXVECTOR4) -> f32);

unsafe extern "win64" fn vb_vec4_dot_impl(v1: *const D3DXVECTOR4, v2: *const D3DXVECTOR4) -> f32 {
    if v1.is_null() || v2.is_null() {
        return 0.0;
    }
    let a = v1.read_unaligned();
    let b = v2.read_unaligned();
    a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w
}
crate::win64_bridge!(fn vb_vec4_dot_impl(*const D3DXVECTOR4, *const D3DXVECTOR4) -> f32);

unsafe extern "win64" fn vb_vec4_scale_impl(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    if out.is_null() || v.is_null() {
        return out;
    }
    let a = v.read_unaligned();
    out.write_unaligned(D3DXVECTOR4 { x: a.x * s, y: a.y * s, z: a.z * s, w: a.w * s });
    out
}
crate::win64_bridge!(fn vb_vec4_scale_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn vb_vec4_lerp_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn vb_vec4_lerp_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn vb_vec4_hermite_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    t1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    t2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn vb_vec4_hermite_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn vb_vec4_catmull_rom_impl(
    out: *mut D3DXVECTOR4,
    v0: *const D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn vb_vec4_catmull_rom_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn vb_vec4_barycentric_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn vb_vec4_barycentric_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn vb_matrix_det_impl(pm: *const D3DXMATRIX) -> f32 {
    math::matrix_determinant(pm)
}
crate::win64_bridge!(fn vb_matrix_det_impl(*const D3DXMATRIX) -> f32);

unsafe extern "win64" fn vb_matrix_scaling_impl(
    out: *mut D3DXMATRIX,
    sx: f32,
    sy: f32,
    sz: f32,
) -> *mut D3DXMATRIX {
    math::matrix_scaling(out, sx, sy, sz)
}
crate::win64_bridge!(fn vb_matrix_scaling_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_translation_impl(
    out: *mut D3DXMATRIX,
    x: f32,
    y: f32,
    z: f32,
) -> *mut D3DXMATRIX {
    math::matrix_translation(out, x, y, z)
}
crate::win64_bridge!(fn vb_matrix_translation_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_rot_x_impl(out: *mut D3DXMATRIX, a: f32) -> *mut D3DXMATRIX {
    math::matrix_rotation_x(out, a)
}
crate::win64_bridge!(fn vb_matrix_rot_x_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_rot_y_impl(out: *mut D3DXMATRIX, a: f32) -> *mut D3DXMATRIX {
    math::matrix_rotation_y(out, a)
}
crate::win64_bridge!(fn vb_matrix_rot_y_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_rot_z_impl(out: *mut D3DXMATRIX, a: f32) -> *mut D3DXMATRIX {
    math::matrix_rotation_z(out, a)
}
crate::win64_bridge!(fn vb_matrix_rot_z_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_rot_axis_impl(
    out: *mut D3DXMATRIX,
    v: *const D3DXVECTOR3,
    a: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_axis(out, v, a)
}
crate::win64_bridge!(fn vb_matrix_rot_axis_impl(*mut D3DXMATRIX, *const D3DXVECTOR3, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_rot_ypr_impl(
    out: *mut D3DXMATRIX,
    y: f32,
    p: f32,
    r: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_yaw_pitch_roll(out, y, p, r)
}
crate::win64_bridge!(fn vb_matrix_rot_ypr_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_affine_impl(
    out: *mut D3DXMATRIX,
    s: f32,
    rc: *const D3DXVECTOR3,
    rot: *const D3DXQUATERNION,
    t: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_affine_transformation(out, s, rc, rot, t)
}
crate::win64_bridge!(fn vb_matrix_affine_impl(*mut D3DXMATRIX, f32, *const D3DXVECTOR3, *const D3DXQUATERNION, *const D3DXVECTOR3) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_persp_rh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_rh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_persp_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_persp_lh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_lh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_persp_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_persp_fov_rh_impl(
    out: *mut D3DXMATRIX,
    fov: f32,
    asp: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_fov_rh(out, fov, asp, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_persp_fov_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_persp_fov_lh_impl(
    out: *mut D3DXMATRIX,
    fov: f32,
    asp: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_fov_lh(out, fov, asp, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_persp_fov_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_persp_off_rh_impl(
    out: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_off_center_rh(out, l, r, b, t, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_persp_off_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_persp_off_lh_impl(
    out: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_off_center_lh(out, l, r, b, t, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_persp_off_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_ortho_rh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_rh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_ortho_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_ortho_lh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_lh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_ortho_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_ortho_off_rh_impl(
    out: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_off_center_rh(out, l, r, b, t, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_ortho_off_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_matrix_ortho_off_lh_impl(
    out: *mut D3DXMATRIX,
    l: f32,
    r: f32,
    b: f32,
    t: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_off_center_lh(out, l, r, b, t, zn, zf)
}
crate::win64_bridge!(fn vb_matrix_ortho_off_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn vb_quat_length_impl(q: *const D3DXQUATERNION) -> f32 {
    if q.is_null() {
        return 0.0;
    }
    let a = q.read_unaligned();
    (a.x * a.x + a.y * a.y + a.z * a.z + a.w * a.w).sqrt()
}
crate::win64_bridge!(fn vb_quat_length_impl(*const D3DXQUATERNION) -> f32);

unsafe extern "win64" fn vb_quat_length_sq_impl(q: *const D3DXQUATERNION) -> f32 {
    if q.is_null() {
        return 0.0;
    }
    let a = q.read_unaligned();
    a.x * a.x + a.y * a.y + a.z * a.z + a.w * a.w
}
crate::win64_bridge!(fn vb_quat_length_sq_impl(*const D3DXQUATERNION) -> f32);

unsafe extern "win64" fn vb_quat_dot_impl(
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
) -> f32 {
    if q1.is_null() || q2.is_null() {
        return 0.0;
    }
    let a = q1.read_unaligned();
    let b = q2.read_unaligned();
    a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w
}
crate::win64_bridge!(fn vb_quat_dot_impl(*const D3DXQUATERNION, *const D3DXQUATERNION) -> f32);

unsafe extern "win64" fn vb_quat_rot_axis_impl(
    out: *mut D3DXQUATERNION,
    v: *const D3DXVECTOR3,
    a: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_axis(out, v, a)
}
crate::win64_bridge!(fn vb_quat_rot_axis_impl(*mut D3DXQUATERNION, *const D3DXVECTOR3, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn vb_quat_rot_ypr_impl(
    out: *mut D3DXQUATERNION,
    y: f32,
    p: f32,
    r: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_yaw_pitch_roll(out, y, p, r)
}
crate::win64_bridge!(fn vb_quat_rot_ypr_impl(*mut D3DXQUATERNION, f32, f32, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn vb_quat_slerp_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_slerp(out, q1, q2, t)
}
crate::win64_bridge!(fn vb_quat_slerp_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn vb_quat_squad_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    a: *const D3DXQUATERNION,
    b: *const D3DXQUATERNION,
    c: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_squad(out, q1, a, b, c, t)
}
crate::win64_bridge!(fn vb_quat_squad_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn vb_quat_barycentric_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    q3: *const D3DXQUATERNION,
    f: f32,
    g: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_barycentric(out, q1, q2, q3, f, g)
}
crate::win64_bridge!(fn vb_quat_barycentric_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn vb_plane_dot_impl(p: *const D3DXPLANE, v: *const D3DXVECTOR4) -> f32 {
    if p.is_null() || v.is_null() {
        return 0.0;
    }
    let pl = p.read_unaligned();
    let ve = v.read_unaligned();
    pl.a * ve.x + pl.b * ve.y + pl.c * ve.z + pl.d * ve.w
}
crate::win64_bridge!(fn vb_plane_dot_impl(*const D3DXPLANE, *const D3DXVECTOR4) -> f32);

unsafe extern "win64" fn vb_plane_dot_coord_impl(
    p: *const D3DXPLANE,
    v: *const D3DXVECTOR3,
) -> f32 {
    if p.is_null() || v.is_null() {
        return 0.0;
    }
    let pl = p.read_unaligned();
    let ve = v.read_unaligned();
    pl.a * ve.x + pl.b * ve.y + pl.c * ve.z + pl.d
}
crate::win64_bridge!(fn vb_plane_dot_coord_impl(*const D3DXPLANE, *const D3DXVECTOR3) -> f32);

unsafe extern "win64" fn vb_plane_dot_normal_impl(
    p: *const D3DXPLANE,
    v: *const D3DXVECTOR3,
) -> f32 {
    if p.is_null() || v.is_null() {
        return 0.0;
    }
    let pl = p.read_unaligned();
    let ve = v.read_unaligned();
    pl.a * ve.x + pl.b * ve.y + pl.c * ve.z
}
crate::win64_bridge!(fn vb_plane_dot_normal_impl(*const D3DXPLANE, *const D3DXVECTOR3) -> f32);

unsafe extern "win64" fn vb_color_scale_impl(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    if out.is_null() || c.is_null() {
        return out;
    }
    let a = c.read_unaligned();
    out.write_unaligned(D3DXCOLOR { r: a.r * s, g: a.g * s, b: a.b * s, a: a.a * s });
    out
}
crate::win64_bridge!(fn vb_color_scale_impl(*mut D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn vb_color_lerp_impl(
    out: *mut D3DXCOLOR,
    c1: *const D3DXCOLOR,
    c2: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    if out.is_null() || c1.is_null() || c2.is_null() {
        return out;
    }
    let a = c1.read_unaligned();
    let b = c2.read_unaligned();
    out.write_unaligned(D3DXCOLOR {
        r: a.r + s * (b.r - a.r),
        g: a.g + s * (b.g - a.g),
        b: a.b + s * (b.b - a.b),
        a: a.a + s * (b.a - a.a),
    });
    out
}
crate::win64_bridge!(fn vb_color_lerp_impl(*mut D3DXCOLOR, *const D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn vb_color_adjust_sat_impl(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    math::color_adjust_saturation(out, c, s)
}
crate::win64_bridge!(fn vb_color_adjust_sat_impl(*mut D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn vb_color_adjust_con_impl(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    math::color_adjust_contrast(out, c, s)
}
crate::win64_bridge!(fn vb_color_adjust_con_impl(*mut D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn vb_d3d_color_make_impl(r: f32, g: f32, b: f32, a: f32) -> DWORD {
    ((clamp_u8_f32(a) as u32) << 24)
        | ((clamp_u8_f32(r) as u32) << 16)
        | ((clamp_u8_f32(g) as u32) << 8)
        | (clamp_u8_f32(b) as u32)
}
crate::win64_bridge!(fn vb_d3d_color_make_impl(f32, f32, f32, f32) -> DWORD);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "VB_D3DXVec2Length", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_length_impl)) },
    crate::Export { name: "VB_D3DXVec2LengthSq", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_length_sq_impl)) },
    crate::Export { name: "VB_D3DXVec2Dot", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_dot_impl)) },
    crate::Export { name: "VB_D3DXVec2CCW", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_ccw_impl)) },
    crate::Export { name: "VB_D3DXVec2Scale", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_scale_impl)) },
    crate::Export { name: "VB_D3DXVec2Lerp", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_lerp_impl)) },
    crate::Export { name: "VB_D3DXVec2Hermite", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_hermite_impl)) },
    crate::Export { name: "VB_D3DXVec2CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_catmull_rom_impl)) },
    crate::Export { name: "VB_D3DXVec2BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(vb_vec2_barycentric_impl)) },
    crate::Export { name: "VB_D3DXVec3Length", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_length_impl)) },
    crate::Export { name: "VB_D3DXVec3LengthSq", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_length_sq_impl)) },
    crate::Export { name: "VB_D3DXVec3Dot", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_dot_impl)) },
    crate::Export { name: "VB_D3DXVec3Scale", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_scale_impl)) },
    crate::Export { name: "VB_D3DXVec3Lerp", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_lerp_impl)) },
    crate::Export { name: "VB_D3DXVec3Hermite", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_hermite_impl)) },
    crate::Export { name: "VB_D3DXVec3CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_catmull_rom_impl)) },
    crate::Export { name: "VB_D3DXVec3BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(vb_vec3_barycentric_impl)) },
    crate::Export { name: "VB_D3DXVec4Length", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_length_impl)) },
    crate::Export { name: "VB_D3DXVec4LengthSq", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_length_sq_impl)) },
    crate::Export { name: "VB_D3DXVec4Dot", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_dot_impl)) },
    crate::Export { name: "VB_D3DXVec4Scale", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_scale_impl)) },
    crate::Export { name: "VB_D3DXVec4Lerp", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_lerp_impl)) },
    crate::Export { name: "VB_D3DXVec4Hermite", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_hermite_impl)) },
    crate::Export { name: "VB_D3DXVec4CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_catmull_rom_impl)) },
    crate::Export { name: "VB_D3DXVec4BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(vb_vec4_barycentric_impl)) },
    crate::Export { name: "VB_D3DXMatrixfDeterminant", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_det_impl)) },
    crate::Export { name: "VB_D3DXMatrixScaling", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_scaling_impl)) },
    crate::Export { name: "VB_D3DXMatrixTranslation", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_translation_impl)) },
    crate::Export { name: "VB_D3DXMatrixRotationX", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_rot_x_impl)) },
    crate::Export { name: "VB_D3DXMatrixRotationY", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_rot_y_impl)) },
    crate::Export { name: "VB_D3DXMatrixRotationZ", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_rot_z_impl)) },
    crate::Export { name: "VB_D3DXMatrixRotationAxis", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_rot_axis_impl)) },
    crate::Export { name: "VB_D3DXMatrixRotationYawPitchRoll", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_rot_ypr_impl)) },
    crate::Export { name: "VB_D3DXMatrixAffineTransformation", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_affine_impl)) },
    crate::Export { name: "VB_D3DXMatrixPerspectiveRH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_persp_rh_impl)) },
    crate::Export { name: "VB_D3DXMatrixPerspectiveLH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_persp_lh_impl)) },
    crate::Export { name: "VB_D3DXMatrixPerspectiveFovRH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_persp_fov_rh_impl)) },
    crate::Export { name: "VB_D3DXMatrixPerspectiveFovLH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_persp_fov_lh_impl)) },
    crate::Export { name: "VB_D3DXMatrixPerspectiveOffCenterRH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_persp_off_rh_impl)) },
    crate::Export { name: "VB_D3DXMatrixPerspectiveOffCenterLH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_persp_off_lh_impl)) },
    crate::Export { name: "VB_D3DXMatrixOrthoRH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_ortho_rh_impl)) },
    crate::Export { name: "VB_D3DXMatrixOrthoLH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_ortho_lh_impl)) },
    crate::Export { name: "VB_D3DXMatrixOrthoOffCenterRH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_ortho_off_rh_impl)) },
    crate::Export { name: "VB_D3DXMatrixOrthoOffCenterLH", ptr: crate::Ptr(crate::bridge_entry!(vb_matrix_ortho_off_lh_impl)) },
    crate::Export { name: "VB_D3DXQuaternionLength", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_length_impl)) },
    crate::Export { name: "VB_D3DXQuaternionLengthSq", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_length_sq_impl)) },
    crate::Export { name: "VB_D3DXQuaternionDot", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_dot_impl)) },
    crate::Export { name: "VB_D3DXQuaternionRotationAxis", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_rot_axis_impl)) },
    crate::Export { name: "VB_D3DXQuaternionRotationYawPitchRoll", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_rot_ypr_impl)) },
    crate::Export { name: "VB_D3DXQuaternionSlerp", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_slerp_impl)) },
    crate::Export { name: "VB_D3DXQuaternionSquad", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_squad_impl)) },
    crate::Export { name: "VB_D3DXQuaternionBaryCentric", ptr: crate::Ptr(crate::bridge_entry!(vb_quat_barycentric_impl)) },
    crate::Export { name: "VB_D3DXPlaneDot", ptr: crate::Ptr(crate::bridge_entry!(vb_plane_dot_impl)) },
    crate::Export { name: "VB_D3DXPlaneDotCoord", ptr: crate::Ptr(crate::bridge_entry!(vb_plane_dot_coord_impl)) },
    crate::Export { name: "VB_D3DXPlaneDotNormal", ptr: crate::Ptr(crate::bridge_entry!(vb_plane_dot_normal_impl)) },
    crate::Export { name: "VB_D3DXColorScale", ptr: crate::Ptr(crate::bridge_entry!(vb_color_scale_impl)) },
    crate::Export { name: "VB_D3DXColorLerp", ptr: crate::Ptr(crate::bridge_entry!(vb_color_lerp_impl)) },
    crate::Export { name: "VB_D3DXColorAdjustSaturation", ptr: crate::Ptr(crate::bridge_entry!(vb_color_adjust_sat_impl)) },
    crate::Export { name: "VB_D3DXColorAdjustContrast", ptr: crate::Ptr(crate::bridge_entry!(vb_color_adjust_con_impl)) },
    crate::Export { name: "VB_D3DColorMake", ptr: crate::Ptr(crate::bridge_entry!(vb_d3d_color_make_impl)) },
];

// ============================================================================
// Non-Float Math Exports (Pointer / Integer ABI)
// ============================================================================

pub unsafe extern "win64" fn VB_D3DXVec2Add(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
) -> *mut D3DXVECTOR2 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR2 { x: a.x + b.x, y: a.y + b.y });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec2Subtract(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
) -> *mut D3DXVECTOR2 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR2 { x: a.x - b.x, y: a.y - b.y });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec2Minimize(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
) -> *mut D3DXVECTOR2 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR2 { x: a.x.min(b.x), y: a.y.min(b.y) });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec2Maximize(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
) -> *mut D3DXVECTOR2 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR2 { x: a.x.max(b.x), y: a.y.max(b.y) });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec2Normalize(
    out: *mut D3DXVECTOR2,
    v: *const D3DXVECTOR2,
) -> *mut D3DXVECTOR2 {
    math::vec2_normalize(out, v)
}

pub unsafe extern "win64" fn VB_D3DXVec2Transform(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR2,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    math::vec2_transform(out, v, m)
}

pub unsafe extern "win64" fn VB_D3DXVec2TransformCoord(
    out: *mut D3DXVECTOR2,
    v: *const D3DXVECTOR2,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR2 {
    math::vec2_transform_coord(out, v, m)
}

pub unsafe extern "win64" fn VB_D3DXVec2TransformNormal(
    out: *mut D3DXVECTOR2,
    v: *const D3DXVECTOR2,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR2 {
    math::vec2_transform_normal(out, v, m)
}

pub unsafe extern "win64" fn VB_D3DXVec3Cross(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR3 {
            x: a.y * b.z - a.z * b.y,
            y: a.z * b.x - a.x * b.z,
            z: a.x * b.y - a.y * b.x,
        });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec3Add(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR3 { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec3Subtract(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR3 { x: a.x - b.x, y: a.y - b.y, z: a.z - b.z });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec3Minimize(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR3 { x: a.x.min(b.x), y: a.y.min(b.y), z: a.z.min(b.z) });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec3Maximize(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR3 { x: a.x.max(b.x), y: a.y.max(b.y), z: a.z.max(b.z) });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec3Normalize(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    math::vec3_normalize(out, v)
}

pub unsafe extern "win64" fn VB_D3DXVec3Transform(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR3,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    math::vec3_transform(out, v, m)
}

pub unsafe extern "win64" fn VB_D3DXVec3TransformCoord(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_transform_coord(out, v, m)
}

pub unsafe extern "win64" fn VB_D3DXVec3TransformNormal(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_transform_normal(out, v, m)
}

pub unsafe extern "win64" fn VB_D3DXVec3Project(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    vp: *const D3DVIEWPORT9,
    proj: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_project(out, v, vp, proj, view, world)
}

pub unsafe extern "win64" fn VB_D3DXVec3Unproject(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    vp: *const D3DVIEWPORT9,
    proj: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_unproject(out, v, vp, proj, view, world)
}

pub unsafe extern "win64" fn VB_D3DXVec4Add(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR4 {
            x: a.x + b.x,
            y: a.y + b.y,
            z: a.z + b.z,
            w: a.w + b.w,
        });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec4Subtract(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR4 {
            x: a.x - b.x,
            y: a.y - b.y,
            z: a.z - b.z,
            w: a.w - b.w,
        });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec4Minimize(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR4 {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            z: a.z.min(b.z),
            w: a.w.min(b.w),
        });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec4Maximize(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    if !out.is_null() && !v1.is_null() && !v2.is_null() {
        let (a, b) = (v1.read_unaligned(), v2.read_unaligned());
        out.write_unaligned(D3DXVECTOR4 {
            x: a.x.max(b.x),
            y: a.y.max(b.y),
            z: a.z.max(b.z),
            w: a.w.max(b.w),
        });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXVec4Cross(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    math::vec4_cross(out, v1, v2, v3)
}

pub unsafe extern "win64" fn VB_D3DXVec4Normalize(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    math::vec4_normalize(out, v)
}

pub unsafe extern "win64" fn VB_D3DXVec4Transform(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR4,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    math::vec4_transform(out, v, m)
}

pub unsafe extern "win64" fn VB_D3DXMatrixIdentity(out: *mut D3DXMATRIX) -> *mut D3DXMATRIX {
    if !out.is_null() {
        out.write_unaligned(D3DXMATRIX::identity());
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXMatrixIsIdentity(m: *const D3DXMATRIX) -> BOOL {
    if m.is_null() {
        return FALSE;
    }
    if m.read_unaligned() == D3DXMATRIX::identity() {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn VB_D3DXMatrixMultiply(
    out: *mut D3DXMATRIX,
    m1: *const D3DXMATRIX,
    m2: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    math::matrix_multiply(out, m1, m2)
}

pub unsafe extern "win64" fn VB_D3DXMatrixTranspose(
    out: *mut D3DXMATRIX,
    m: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    math::matrix_transpose(out, m)
}

pub unsafe extern "win64" fn VB_D3DXMatrixInverse(
    out: *mut D3DXMATRIX,
    det: *mut f32,
    m: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    math::matrix_inverse(out, det, m)
}

pub unsafe extern "win64" fn VB_D3DXMatrixRotationQuaternion(
    out: *mut D3DXMATRIX,
    q: *const D3DXQUATERNION,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_quaternion(out, q)
}

pub unsafe extern "win64" fn VB_D3DXMatrixTransformation(
    out: *mut D3DXMATRIX,
    sc: *const D3DXVECTOR3,
    sr: *const D3DXQUATERNION,
    s: *const D3DXVECTOR3,
    rc: *const D3DXVECTOR3,
    r: *const D3DXQUATERNION,
    t: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_transformation(out, sc, sr, s, rc, r, t)
}

pub unsafe extern "win64" fn VB_D3DXMatrixLookAtRH(
    out: *mut D3DXMATRIX,
    eye: *const D3DXVECTOR3,
    at: *const D3DXVECTOR3,
    up: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_look_at_rh(out, eye, at, up)
}

pub unsafe extern "win64" fn VB_D3DXMatrixLookAtLH(
    out: *mut D3DXMATRIX,
    eye: *const D3DXVECTOR3,
    at: *const D3DXVECTOR3,
    up: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_look_at_lh(out, eye, at, up)
}

pub unsafe extern "win64" fn VB_D3DXMatrixShadow(
    out: *mut D3DXMATRIX,
    light: *const D3DXVECTOR4,
    plane: *const D3DXPLANE,
) -> *mut D3DXMATRIX {
    math::matrix_shadow(out, light, plane)
}

pub unsafe extern "win64" fn VB_D3DXMatrixReflect(
    out: *mut D3DXMATRIX,
    plane: *const D3DXPLANE,
) -> *mut D3DXMATRIX {
    math::matrix_reflect(out, plane)
}

pub unsafe extern "win64" fn VB_D3DXQuaternionIdentity(
    out: *mut D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    if !out.is_null() {
        out.write_unaligned(D3DXQUATERNION { x: 0.0, y: 0.0, z: 0.0, w: 1.0 });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXQuaternionIsIdentity(q: *const D3DXQUATERNION) -> BOOL {
    if q.is_null() {
        return FALSE;
    }
    let a = q.read_unaligned();
    if a.x == 0.0 && a.y == 0.0 && a.z == 0.0 && a.w == 1.0 {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn VB_D3DXQuaternionConjugate(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    if !out.is_null() && !q.is_null() {
        let a = q.read_unaligned();
        out.write_unaligned(D3DXQUATERNION { x: -a.x, y: -a.y, z: -a.z, w: a.w });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXQuaternionToAxisAngle(
    q: *const D3DXQUATERNION,
    axis: *mut D3DXVECTOR3,
    angle: *mut f32,
) {
    math::quaternion_to_axis_angle(q, axis, angle);
}

pub unsafe extern "win64" fn VB_D3DXQuaternionRotationMatrix(
    out: *mut D3DXQUATERNION,
    m: *const D3DXMATRIX,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_matrix(out, m)
}

pub unsafe extern "win64" fn VB_D3DXQuaternionMultiply(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_multiply(out, q1, q2)
}

pub unsafe extern "win64" fn VB_D3DXQuaternionNormalize(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_normalize(out, q)
}

pub unsafe extern "win64" fn VB_D3DXQuaternionInverse(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_inverse(out, q)
}

pub unsafe extern "win64" fn VB_D3DXQuaternionLn(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_ln(out, q)
}

pub unsafe extern "win64" fn VB_D3DXQuaternionExp(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_exp(out, q)
}

pub unsafe extern "win64" fn VB_D3DXPlaneNormalize(
    out: *mut D3DXPLANE,
    p: *const D3DXPLANE,
) -> *mut D3DXPLANE {
    math::plane_normalize(out, p)
}

pub unsafe extern "win64" fn VB_D3DXPlaneIntersectLine(
    out: *mut D3DXVECTOR3,
    p: *const D3DXPLANE,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    math::plane_intersect_line(out, p, v1, v2)
}

pub unsafe extern "win64" fn VB_D3DXPlaneFromPointNormal(
    out: *mut D3DXPLANE,
    pt: *const D3DXVECTOR3,
    n: *const D3DXVECTOR3,
) -> *mut D3DXPLANE {
    math::plane_from_point_normal(out, pt, n)
}

pub unsafe extern "win64" fn VB_D3DXPlaneFromPoints(
    out: *mut D3DXPLANE,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
) -> *mut D3DXPLANE {
    math::plane_from_points(out, v1, v2, v3)
}

pub unsafe extern "win64" fn VB_D3DXPlaneTransform(
    out: *mut D3DXPLANE,
    p: *const D3DXPLANE,
    m: *const D3DXMATRIX,
) -> *mut D3DXPLANE {
    math::plane_transform(out, p, m)
}

pub unsafe extern "win64" fn VB_D3DXColorNegative(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
) -> *mut D3DXCOLOR {
    if !out.is_null() && !c.is_null() {
        let a = c.read_unaligned();
        out.write_unaligned(D3DXCOLOR {
            r: 1.0 - a.r,
            g: 1.0 - a.g,
            b: 1.0 - a.b,
            a: a.a,
        });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXColorAdd(
    out: *mut D3DXCOLOR,
    c1: *const D3DXCOLOR,
    c2: *const D3DXCOLOR,
) -> *mut D3DXCOLOR {
    if !out.is_null() && !c1.is_null() && !c2.is_null() {
        let (a, b) = (c1.read_unaligned(), c2.read_unaligned());
        out.write_unaligned(D3DXCOLOR { r: a.r + b.r, g: a.g + b.g, b: a.b + b.b, a: a.a + b.a });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXColorSubtract(
    out: *mut D3DXCOLOR,
    c1: *const D3DXCOLOR,
    c2: *const D3DXCOLOR,
) -> *mut D3DXCOLOR {
    if !out.is_null() && !c1.is_null() && !c2.is_null() {
        let (a, b) = (c1.read_unaligned(), c2.read_unaligned());
        out.write_unaligned(D3DXCOLOR { r: a.r - b.r, g: a.g - b.g, b: a.b - b.b, a: a.a - b.a });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DXColorModulate(
    out: *mut D3DXCOLOR,
    c1: *const D3DXCOLOR,
    c2: *const D3DXCOLOR,
) -> *mut D3DXCOLOR {
    if !out.is_null() && !c1.is_null() && !c2.is_null() {
        let (a, b) = (c1.read_unaligned(), c2.read_unaligned());
        out.write_unaligned(D3DXCOLOR { r: a.r * b.r, g: a.g * b.g, b: a.b * b.b, a: a.a * b.a });
    }
    out
}

pub unsafe extern "win64" fn VB_D3DColorRGBA(r: i32, g: i32, b: i32, a: i32) -> DWORD {
    (((a & 0xFF) as u32) << 24)
        | (((r & 0xFF) as u32) << 16)
        | (((g & 0xFF) as u32) << 8)
        | ((b & 0xFF) as u32)
}

pub unsafe extern "win64" fn VB_D3DColorARGB(a: i32, r: i32, g: i32, b: i32) -> DWORD {
    VB_D3DColorRGBA(r, g, b, a)
}

pub unsafe extern "win64" fn VB_D3DColorXRGB(r: i32, g: i32, b: i32) -> DWORD {
    VB_D3DColorRGBA(r, g, b, 0xFF)
}

// ============================================================================
// Memory, SafeArray, Buffer Serialization, and D3D8 Buffer Helpers
// ============================================================================

pub unsafe extern "win64" fn DXCopyMemory(
    dst: *mut c_void,
    src: *const c_void,
    byte_len: DWORD,
) -> HRESULT {
    if byte_len == 0 {
        return S_OK;
    }
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::copy(src as *const u8, dst as *mut u8, byte_len as usize);
    S_OK
}

pub unsafe extern "win64" fn DXLockArray8(
    psa: *mut *mut u8,
    pp_data: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_data);
    if psa.is_null() || pp_data.is_null() {
        return E_INVALIDARG;
    }
    let arr = psa.read_unaligned();
    if arr.is_null() {
        return E_INVALIDARG;
    }
    oleaut32::SafeArrayAccessData(arr, pp_data)
}

pub unsafe extern "win64" fn DXUnlockArray8(psa: *mut *mut u8) -> HRESULT {
    if psa.is_null() {
        return E_INVALIDARG;
    }
    let arr = psa.read_unaligned();
    if arr.is_null() {
        return E_INVALIDARG;
    }
    oleaut32::SafeArrayUnlock(arr)
}

unsafe fn buffer_transfer_lock_copy(
    obj: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
    is_set: bool,
) -> HRESULT {
    if obj.is_null() || data.is_null() {
        return E_INVALIDARG;
    }
    if size == 0 {
        return S_OK;
    }
    // IDirect3DVertexBuffer8 / IDirect3DIndexBuffer8: Lock is vtable slot 11, Unlock is slot 12.
    let mut locked_ptr: *mut c_void = std::ptr::null_mut();
    let Some(hr_lock) = com_call_slot_raw(
        obj,
        11,
        &[
            offset as u64,
            size as u64,
            (&mut locked_ptr as *mut *mut c_void) as usize as u64,
            flags as u64,
        ],
    ) else {
        return E_FAIL;
    };
    if (hr_lock as HRESULT) < 0 {
        return hr_lock as HRESULT;
    }
    if !locked_ptr.is_null() {
        if is_set {
            std::ptr::copy_nonoverlapping(data as *const u8, locked_ptr as *mut u8, size as usize);
        } else {
            std::ptr::copy_nonoverlapping(locked_ptr as *const u8, data as *mut u8, size as usize);
        }
    }
    let _ = com_call_slot_raw(obj, 12, &[]);
    S_OK
}

pub unsafe extern "win64" fn D3DVertexBuffer8SetData(
    vb: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    buffer_transfer_lock_copy(vb, offset, size, flags, data, true)
}

pub unsafe extern "win64" fn D3DVertexBuffer8GetData(
    vb: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    buffer_transfer_lock_copy(vb, offset, size, flags, data, false)
}

pub unsafe extern "win64" fn D3DIndexBuffer8SetData(
    ib: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    buffer_transfer_lock_copy(ib, offset, size, flags, data, true)
}

pub unsafe extern "win64" fn D3DIndexBuffer8GetData(
    ib: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    buffer_transfer_lock_copy(ib, offset, size, flags, data, false)
}

pub unsafe extern "win64" fn D3DXMeshVertexBuffer8SetData(
    mesh: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    if mesh.is_null() || data.is_null() {
        return E_INVALIDARG;
    }
    let _ = (offset, size, flags);
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3DXMeshVertexBuffer8GetData(
    mesh: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    if mesh.is_null() || data.is_null() {
        return E_INVALIDARG;
    }
    let _ = (offset, size, flags);
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3DXMeshIndexBuffer8SetData(
    mesh: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    if mesh.is_null() || data.is_null() {
        return E_INVALIDARG;
    }
    let _ = (offset, size, flags);
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3DXMeshIndexBuffer8GetData(
    mesh: *mut c_void,
    offset: DWORD,
    size: DWORD,
    flags: DWORD,
    data: *mut c_void,
) -> HRESULT {
    if mesh.is_null() || data.is_null() {
        return E_INVALIDARG;
    }
    let _ = (offset, size, flags);
    E_NOTIMPL
}

pub unsafe extern "win64" fn VB_NewBuffer(
    pp_buf: *mut *mut c_void,
    offset: *mut i32,
) -> HRESULT {
    write_null_out(pp_buf);
    if pp_buf.is_null() {
        return E_INVALIDARG;
    }
    let handle = NEXT_BUFFER_HANDLE.fetch_add(4, Ordering::Relaxed);
    state().lock().unwrap().buffers.insert(handle, Vec::new());
    pp_buf.write_unaligned(handle as *mut c_void);
    if !offset.is_null() {
        offset.write_unaligned(0);
    }
    S_OK
}

pub unsafe extern "win64" fn VB_AddDataToBuffer(
    pp_buf: *mut *mut c_void,
    data: *const c_void,
    len: DWORD,
    offset: *mut i32,
) -> HRESULT {
    if pp_buf.is_null() || offset.is_null() || (len > 0 && data.is_null()) {
        return E_INVALIDARG;
    }
    let cur_i32 = offset.read_unaligned();
    if cur_i32 < 0 {
        return E_INVALIDARG;
    }
    let cur = cur_i32 as usize;
    let Some(end) = cur.checked_add(len as usize) else {
        return E_INVALIDARG;
    };
    if end > MAX_VB_BUFFER_BYTES {
        return E_INVALIDARG;
    }

    let raw_handle = pp_buf.read_unaligned() as usize;
    let mut st = state().lock().unwrap();
    let (handle, created) = if raw_handle == 0 {
        let h = NEXT_BUFFER_HANDLE.fetch_add(4, Ordering::Relaxed);
        st.buffers.insert(h, Vec::new());
        (h, true)
    } else {
        (raw_handle, false)
    };
    let Some(buf) = st.buffers.get_mut(&handle) else {
        return E_INVALIDARG;
    };
    if end > buf.len() {
        buf.resize(end, 0);
    }
    if len > 0 {
        std::ptr::copy_nonoverlapping(data as *const u8, buf.as_mut_ptr().add(cur), len as usize);
    }
    drop(st);
    if created {
        pp_buf.write_unaligned(handle as *mut c_void);
    }
    offset.write_unaligned(end as i32);
    S_OK
}

pub unsafe extern "win64" fn VB_AddStringToBuffer(
    pp_buf: *mut *mut c_void,
    bstr: *const u16,
    offset: *mut i32,
) -> HRESULT {
    if pp_buf.is_null() || offset.is_null() {
        return E_INVALIDARG;
    }
    let cur_i32 = offset.read_unaligned();
    if cur_i32 < 0 {
        return E_INVALIDARG;
    }
    let char_len = if bstr.is_null() {
        0u32
    } else {
        oleaut32::SysStringLen(bstr)
    };
    let Some(byte_len) = char_len.checked_mul(2) else {
        return E_INVALIDARG;
    };
    let Some(total_add) = (byte_len as usize).checked_add(4) else {
        return E_INVALIDARG;
    };
    let Some(final_end) = (cur_i32 as usize).checked_add(total_add) else {
        return E_INVALIDARG;
    };
    if final_end > MAX_VB_BUFFER_BYTES {
        return E_INVALIDARG;
    }

    let len_bytes = char_len.to_le_bytes();
    let hr = VB_AddDataToBuffer(pp_buf, len_bytes.as_ptr().cast(), 4, offset);
    if hr < 0 {
        return hr;
    }
    if char_len > 0 {
        VB_AddDataToBuffer(pp_buf, bstr.cast(), byte_len, offset)
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn VB_GetDataFromBuffer(
    pp_buf: *mut *mut c_void,
    data: *mut c_void,
    len: DWORD,
    offset: *mut i32,
) -> HRESULT {
    if pp_buf.is_null() || offset.is_null() || (len > 0 && data.is_null()) {
        return E_INVALIDARG;
    }
    let handle = pp_buf.read_unaligned() as usize;
    if handle == 0 {
        return E_INVALIDARG;
    }
    let cur_i32 = offset.read_unaligned();
    if cur_i32 < 0 {
        return E_INVALIDARG;
    }
    let cur = cur_i32 as usize;
    let Some(end) = cur.checked_add(len as usize) else {
        return E_INVALIDARG;
    };
    let st = state().lock().unwrap();
    let Some(buf) = st.buffers.get(&handle) else {
        return E_INVALIDARG;
    };
    if end > buf.len() {
        return E_INVALIDARG;
    }
    if len > 0 {
        std::ptr::copy_nonoverlapping(buf.as_ptr().add(cur), data as *mut u8, len as usize);
    }
    drop(st);
    offset.write_unaligned(end as i32);
    S_OK
}

pub unsafe extern "win64" fn VB_GetStringFromBuffer(
    pp_buf: *mut *mut c_void,
    offset: *mut i32,
    out_bstr: *mut *mut u16,
) -> HRESULT {
    if out_bstr.is_null() {
        return E_POINTER;
    }
    out_bstr.write_unaligned(std::ptr::null_mut());
    if pp_buf.is_null() || offset.is_null() {
        return E_INVALIDARG;
    }
    let handle = pp_buf.read_unaligned() as usize;
    if handle == 0 {
        return E_INVALIDARG;
    }
    let cur_i32 = offset.read_unaligned();
    if cur_i32 < 0 {
        return E_INVALIDARG;
    }
    let cur = cur_i32 as usize;

    let (u16s, char_len, final_end) = {
        let st = state().lock().unwrap();
        let Some(buf) = st.buffers.get(&handle) else {
            return E_INVALIDARG;
        };
        let Some(hdr_end) = cur.checked_add(4) else {
            return E_INVALIDARG;
        };
        if hdr_end > buf.len() {
            return E_INVALIDARG;
        }
        let char_len = u32::from_le_bytes(buf[cur..hdr_end].try_into().unwrap());
        let Some(byte_len) = char_len.checked_mul(2) else {
            return E_INVALIDARG;
        };
        let Some(end) = hdr_end.checked_add(byte_len as usize) else {
            return E_INVALIDARG;
        };
        if end > buf.len() || end > MAX_VB_BUFFER_BYTES {
            return E_INVALIDARG;
        }
        let u16s: Vec<u16> = buf[hdr_end..end]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        (u16s, char_len, end)
    };
    let bstr = oleaut32::SysAllocStringLen(u16s.as_ptr(), char_len);
    out_bstr.write_unaligned(bstr);
    offset.write_unaligned(final_end as i32);
    S_OK
}

// ============================================================================
// COM Object: IDirectX8 (26 vtable slots)
// ============================================================================

struct DirectX8Obj;

impl Drop for DirectX8Obj {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDirectX8 = *mut ComObj<DirectX8Obj>;

unsafe extern "win64" fn dx8_qi(
    this: PDirectX8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectX8])
}

unsafe extern "win64" fn dx8_not_impl_1(_this: PDirectX8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn dx8_not_impl_2(
    _this: PDirectX8,
    _a: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn dx8_create_event(
    this: PDirectX8,
    _event: *mut c_void,
    ret_h: *mut i32,
) -> HRESULT {
    if this.is_null() || ret_h.is_null() {
        return E_INVALIDARG;
    }
    let id = NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed);
    state().lock().unwrap().events.insert(id, false);
    ret_h.write_unaligned(id);
    S_OK
}

unsafe extern "win64" fn dx8_set_event(this: PDirectX8, event_id: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if let Some(flag) = state().lock().unwrap().events.get_mut(&event_id) {
        *flag = true;
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn dx8_destroy_event(this: PDirectX8, event_id: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if state().lock().unwrap().events.remove(&event_id).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn dx8_create_new_guid(
    this: PDirectX8,
    ret_guid: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || ret_guid.is_null() {
        return E_POINTER;
    }
    let bytes = crate::misc::new_guid();
    let s = crate::misc::guid_string(bytes.as_ptr());
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    let bstr = oleaut32::SysAllocString(wide.as_ptr());
    ret_guid.write_unaligned(bstr);
    S_OK
}

unsafe extern "win64" fn dx8_direct3d_create(
    this: PDirectX8,
    ret: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ret);
    if this.is_null() || ret.is_null() {
        return E_POINTER;
    }
    let d3d = d3d8::Direct3DCreate8(D3D_SDK_VERSION_8);
    if d3d.is_null() {
        return E_FAIL;
    }
    ret.write_unaligned(d3d);
    S_OK
}

fn directx8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni1 = dx8_not_impl_1 as *const () as usize;
        let ni2 = dx8_not_impl_2 as *const () as usize;
        [
            dx8_qi as *const () as usize,                         // 0: QueryInterface
            com_add_ref::<DirectX8Obj> as *const () as usize,     // 1: AddRef
            com_release::<DirectX8Obj> as *const () as usize,     // 2: Release
            ni2,                                                  // 3: DirectSoundCreate
            ni2,                                                  // 4: DirectSoundCaptureCreate
            ni1,                                                  // 5: GetDSEnum
            ni1,                                                  // 6: GetDSCaptureEnum
            ni1,                                                  // 7: DirectInputCreate
            ni1,                                                  // 8: DirectMusicLoaderCreate
            ni1,                                                  // 9: DirectMusicComposerCreate
            ni1,                                                  // 10: DirectMusicPerformanceCreate
            dx8_create_event as *const () as usize,               // 11: CreateEvent
            dx8_set_event as *const () as usize,                  // 12: SetEvent
            dx8_destroy_event as *const () as usize,              // 13: DestroyEvent
            dx8_create_new_guid as *const () as usize,            // 14: CreateNewGuid
            ni1,                                                  // 15: DirectPlayVoiceClientCreate
            ni1,                                                  // 16: DirectPlayVoiceServerCreate
            ni1,                                                  // 17: DirectPlayVoiceTestCreate
            ni1,                                                  // 18: DirectXFileCreate
            ni1,                                                  // 19: DirectPlayPeerCreate
            ni1,                                                  // 20: DirectPlayServerCreate
            ni1,                                                  // 21: DirectPlayClientCreate
            ni1,                                                  // 22: DirectPlayAddressCreate
            dx8_direct3d_create as *const () as usize,            // 23: Direct3DCreate
            ni1,                                                  // 24: DirectPlayLobbyClientCreate
            ni1,                                                  // 25: DirectPlayLobbiedApplicationCreate
        ]
    })
}

// ============================================================================
// COM Object: ID3DX8 (partial utility subset + honest E_NOTIMPL on remaining slots)
// ============================================================================

struct D3DX8Obj;

impl Drop for D3DX8Obj {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PD3DX8 = *mut ComObj<D3DX8Obj>;

unsafe extern "win64" fn d3dx8_qi(
    this: PD3DX8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3DX8])
}

unsafe extern "win64" fn d3dx8_get_fvf_vertex_size(
    this: PD3DX8,
    fvf: i32,
    out_size: *mut i32,
) -> HRESULT {
    if this.is_null() || out_size.is_null() {
        return E_INVALIDARG;
    }
    let f = fvf as u32;
    let mut size = 0u32;
    match f & 0x000E {
        0x0002 => size += 12, // D3DFVF_XYZ
        0x0004 => size += 16, // D3DFVF_XYZRHW
        0x0006 => size += 16, // D3DFVF_XYZB1
        0x0008 => size += 20, // D3DFVF_XYZB2
        0x000A => size += 24, // D3DFVF_XYZB3
        0x000C => size += 28, // D3DFVF_XYZB4
        0x000E => size += 32, // D3DFVF_XYZB5
        _ => {}
    }
    if (f & 0x0010) != 0 { size += 12; } // D3DFVF_NORMAL
    if (f & 0x0020) != 0 { size += 4; }  // D3DFVF_PSIZE
    if (f & 0x0040) != 0 { size += 4; }  // D3DFVF_DIFFUSE
    if (f & 0x0080) != 0 { size += 4; }  // D3DFVF_SPECULAR
    let tex_count = (f & 0x0F00) >> 8;
    // D3D8 supports at most 8 texture coordinate sets (D3DDP_MAXTEXCOORD = 8).
    if tex_count > 8 {
        out_size.write_unaligned(0);
        return E_INVALIDARG;
    }
    for i in 0..tex_count {
        let coord_bits = (f >> (16 + i * 2)) & 3;
        size += match coord_bits {
            0 => 8,  // 2 floats
            1 => 12, // 3 floats
            2 => 16, // 4 floats
            _ => 4,  // 1 float
        };
    }
    out_size.write_unaligned(size as i32);
    S_OK
}

unsafe extern "win64" fn d3dx8_get_error_string(
    this: PD3DX8,
    hr: i32,
    ret_str: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || ret_str.is_null() {
        return E_POINTER;
    }
    let msg = format!("HRESULT 0x{:08X}", hr as u32);
    let mut wide: Vec<u16> = msg.encode_utf16().collect();
    wide.push(0);
    ret_str.write_unaligned(oleaut32::SysAllocString(wide.as_ptr()));
    S_OK
}

unsafe extern "win64" fn d3dx8_not_impl(_this: PD3DX8) -> HRESULT {
    E_NOTIMPL
}

fn d3dx8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 76]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let mut tbl = [d3dx8_not_impl as *const () as usize; 76];
        tbl[0] = d3dx8_qi as *const () as usize;
        tbl[1] = com_add_ref::<D3DX8Obj> as *const () as usize;
        tbl[2] = com_release::<D3DX8Obj> as *const () as usize;
        tbl[5] = d3dx8_get_fvf_vertex_size as *const () as usize; // GetFVFVertexSize
        tbl[8] = d3dx8_get_error_string as *const () as usize;    // GetErrorString
        tbl
    })
}

// ============================================================================
// IClassFactory (5 vtable slots) & DLL COM Exports
// ============================================================================

#[derive(Clone, Copy)]
enum Dx8VbClass {
    DirectX8,
    D3DX8,
}

struct Dx8VbClassFactory {
    kind: Dx8VbClass,
}

impl Drop for Dx8VbClassFactory {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFactory = *mut ComObj<Dx8VbClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let kind = (*this).inner.kind;
    match kind {
        Dx8VbClass::DirectX8 => {
            ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(directx8_vtbl(), DirectX8Obj);
            let hr = dx8_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        Dx8VbClass::D3DX8 => {
            ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(d3dx8_vtbl(), D3DX8Obj);
            let hr = d3dx8_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(this: PClassFactory, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = ACTIVE_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<Dx8VbClassFactory> as *const () as usize,
            com_release::<Dx8VbClassFactory> as *const () as usize,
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
    register_names();
    write_null_out(ppv);
    if ppv.is_null() {
        return E_POINTER;
    }
    let Some(clsid) = read_guid(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let kind = if clsid == CLSID_DirectX8 {
        Dx8VbClass::DirectX8
    } else if clsid == CLSID_D3DX8 {
        Dx8VbClass::D3DX8
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtbl(), Dx8VbClassFactory { kind });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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

    #[test]
    fn all_139_exports_present_in_dx8vb_table() {
        for sym in [
            "VB_D3DXVec2Dot", "VB_D3DXVec2CCW", "VB_D3DXVec2Add", "VB_D3DXVec2Subtract",
            "VB_D3DXVec2Minimize", "VB_D3DXVec2Maximize", "VB_D3DXVec2Scale", "VB_D3DXVec2Lerp",
            "VB_D3DXVec2Normalize", "VB_D3DXVec2Hermite", "VB_D3DXVec2BaryCentric",
            "VB_D3DXVec2Transform", "VB_D3DXVec2TransformCoord", "VB_D3DXVec2TransformNormal",
            "VB_D3DXVec3Length", "VB_D3DXVec3LengthSq", "VB_D3DXVec3Dot", "VB_D3DXVec3Cross",
            "VB_D3DXVec3Add", "VB_D3DXVec3Subtract", "VB_D3DXVec3Minimize", "VB_D3DXVec3Maximize",
            "VB_D3DXVec3Scale", "VB_D3DXVec3Lerp", "VB_D3DXVec3Normalize", "VB_D3DXVec3Hermite",
            "VB_D3DXVec3BaryCentric", "VB_D3DXVec3Transform", "VB_D3DXVec3TransformCoord",
            "VB_D3DXVec3TransformNormal", "VB_D3DXVec4Length", "VB_D3DXVec4LengthSq",
            "VB_D3DXVec4Dot", "VB_D3DXVec4Add", "VB_D3DXVec4Subtract", "VB_D3DXVec4Minimize",
            "VB_D3DXVec4Maximize", "VB_D3DXVec4Scale", "VB_D3DXVec4Lerp", "VB_D3DXVec4Cross",
            "VB_D3DXVec4Normalize", "VB_D3DXVec4Hermite", "VB_D3DXVec4BaryCentric",
            "VB_D3DXVec4Transform", "VB_D3DXMatrixIdentity", "VB_D3DXMatrixIsIdentity",
            "VB_D3DXMatrixfDeterminant", "VB_D3DXMatrixMultiply", "VB_D3DXMatrixTranspose",
            "VB_D3DXMatrixInverse", "VB_D3DXMatrixScaling", "VB_D3DXMatrixTranslation",
            "VB_D3DXMatrixRotationX", "VB_D3DXMatrixRotationY", "VB_D3DXMatrixRotationZ",
            "VB_D3DXMatrixRotationAxis", "VB_D3DXMatrixRotationQuaternion",
            "VB_D3DXMatrixRotationYawPitchRoll", "VB_D3DXMatrixTransformation",
            "VB_D3DXMatrixAffineTransformation", "VB_D3DXMatrixLookAtRH", "VB_D3DXMatrixLookAtLH",
            "VB_D3DXMatrixPerspectiveRH", "VB_D3DXMatrixPerspectiveLH",
            "VB_D3DXMatrixPerspectiveFovRH", "VB_D3DXMatrixPerspectiveFovLH",
            "VB_D3DXMatrixPerspectiveOffCenterRH", "VB_D3DXMatrixPerspectiveOffCenterLH",
            "VB_D3DXMatrixOrthoRH", "VB_D3DXMatrixOrthoLH", "VB_D3DXMatrixOrthoOffCenterRH",
            "VB_D3DXMatrixOrthoOffCenterLH", "VB_D3DXMatrixShadow", "VB_D3DXMatrixReflect",
            "VB_D3DXQuaternionLength", "VB_D3DXQuaternionLengthSq", "VB_D3DXQuaternionIdentity",
            "VB_D3DXQuaternionIsIdentity", "VB_D3DXQuaternionConjugate",
            "VB_D3DXQuaternionToAxisAngle", "VB_D3DXQuaternionRotationMatrix",
            "VB_D3DXQuaternionRotationAxis", "VB_D3DXQuaternionRotationYawPitchRoll",
            "VB_D3DXQuaternionMultiply", "VB_D3DXQuaternionNormalize", "VB_D3DXQuaternionInverse",
            "VB_D3DXQuaternionLn", "VB_D3DXQuaternionExp", "VB_D3DXQuaternionSlerp",
            "VB_D3DXQuaternionSquad", "VB_D3DXQuaternionBaryCentric", "VB_D3DXPlaneDot",
            "VB_D3DXPlaneDotCoord", "VB_D3DXPlaneDotNormal", "VB_D3DXPlaneNormalize",
            "VB_D3DXPlaneIntersectLine", "VB_D3DXPlaneFromPointNormal", "VB_D3DXPlaneFromPoints",
            "VB_D3DXPlaneTransform", "VB_D3DXColorNegative", "VB_D3DXColorAdd",
            "VB_D3DXColorSubtract", "VB_D3DXColorScale", "VB_D3DXColorModulate",
            "VB_D3DXColorLerp", "VB_D3DXColorAdjustSaturation", "VB_D3DXColorAdjustContrast",
            "VB_D3DXVec2Length", "VB_D3DXVec2LengthSq", "D3DVertexBuffer8SetData",
            "D3DVertexBuffer8GetData", "D3DIndexBuffer8SetData", "D3DIndexBuffer8GetData",
            "DXLockArray8", "DXUnlockArray8", "VB_NewBuffer", "VB_AddDataToBuffer",
            "VB_AddStringToBuffer", "VB_GetDataFromBuffer", "VB_GetStringFromBuffer",
            "VB_D3DXVec2CatmullRom", "VB_D3DXVec3CatmullRom", "VB_D3DXVec4CatmullRom",
            "VB_D3DXVec3Project", "VB_D3DXVec3Unproject", "VB_D3DColorRGBA", "VB_D3DColorARGB",
            "VB_D3DColorXRGB", "VB_D3DColorMake", "VB_D3DXQuaternionDot",
            "D3DXMeshVertexBuffer8SetData", "D3DXMeshVertexBuffer8GetData",
            "D3DXMeshIndexBuffer8SetData", "D3DXMeshIndexBuffer8GetData", "DXCopyMemory",
            "DllCanUnloadNow", "DllGetClassObject", "DllRegisterServer", "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("dx8vb.dll", sym).is_some(),
                "missing dx8vb.dll!{sym}"
            );
        }
    }

    #[test]
    fn math_colors_buffers_and_com_factory() {
        unsafe {
            // Vector / matrix / color helpers
            let a = D3DXVECTOR3 { x: 1.0, y: 0.0, z: 0.0 };
            let b = D3DXVECTOR3 { x: 0.0, y: 1.0, z: 0.0 };
            let mut c = D3DXVECTOR3::default();
            VB_D3DXVec3Cross(&mut c, &a, &b);
            assert_eq!(c, D3DXVECTOR3 { x: 0.0, y: 0.0, z: 1.0 });

            let mut m = D3DXMATRIX::default();
            VB_D3DXMatrixIdentity(&mut m);
            assert_eq!(VB_D3DXMatrixIsIdentity(&m), TRUE);
            assert!((vb_matrix_det_impl(&m) - 1.0).abs() < 1e-6);

            assert_eq!(VB_D3DColorRGBA(0x11, 0x22, 0x33, 0x44), 0x4411_2233);
            assert_eq!(VB_D3DColorARGB(0x44, 0x11, 0x22, 0x33), 0x4411_2233);
            assert_eq!(VB_D3DColorXRGB(0x11, 0x22, 0x33), 0xFF11_2233);
            assert_eq!(vb_d3d_color_make_impl(1.0, 0.0, 0.0, 1.0), 0xFFFF_0000);

            // VB buffer serialization roundtrip
            let mut buf: *mut c_void = std::ptr::null_mut();
            let mut off = 0i32;
            assert_eq!(VB_NewBuffer(&mut buf, &mut off), S_OK);
            let payload: [u8; 4] = [1, 2, 3, 4];
            assert_eq!(VB_AddDataToBuffer(&mut buf, payload.as_ptr().cast(), 4, &mut off), S_OK);
            assert_eq!(off, 4);

            let hello: [u16; 6] = [b'H' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'o' as u16, 0];
            let bstr = oleaut32::SysAllocString(hello.as_ptr());
            assert_eq!(VB_AddStringToBuffer(&mut buf, bstr, &mut off), S_OK);
            oleaut32::SysFreeString(bstr);

            let mut roff = 0i32;
            let mut read_payload = [0u8; 4];
            assert_eq!(VB_GetDataFromBuffer(&mut buf, read_payload.as_mut_ptr().cast(), 4, &mut roff), S_OK);
            assert_eq!(read_payload, payload);
            let mut out_bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(VB_GetStringFromBuffer(&mut buf, &mut roff, &mut out_bstr), S_OK);
            assert!(!out_bstr.is_null());
            assert_eq!(oleaut32::SysStringLen(out_bstr), 5);
            oleaut32::SysFreeString(out_bstr);

            // Reject forged/unknown buffer handles, negative offsets, and unbounded lengths cleanly
            let mut bogus: *mut c_void = 0xDEAD_BEEFusize as *mut c_void;
            let mut zero_off = 0i32;
            assert_eq!(VB_AddDataToBuffer(&mut bogus, payload.as_ptr().cast(), 4, &mut zero_off), E_INVALIDARG);
            assert_eq!(VB_GetDataFromBuffer(&mut bogus, read_payload.as_mut_ptr().cast(), 4, &mut zero_off), E_INVALIDARG);
            let mut neg_off = -1i32;
            assert_eq!(VB_AddDataToBuffer(&mut buf, payload.as_ptr().cast(), 4, &mut neg_off), E_INVALIDARG);
            assert_eq!(VB_AddDataToBuffer(&mut buf, payload.as_ptr().cast(), u32::MAX, &mut zero_off), E_INVALIDARG);

            // Clean up test buffer from handle table
            state().lock().unwrap().buffers.remove(&(buf as usize));

            // COM activation of CLSID_DirectX8 & CLSID_D3DX8
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectX8, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());
            let mut dx8: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf as PClassFactory, std::ptr::null_mut(), &IID_IDirectX8, &mut dx8), S_OK);
            assert!(!dx8.is_null());

            let mut ev_id = 0i32;
            assert_eq!(dx8_create_event(dx8 as PDirectX8, std::ptr::null_mut(), &mut ev_id), S_OK);
            assert_eq!(dx8_set_event(dx8 as PDirectX8, ev_id), S_OK);
            assert_eq!(dx8_destroy_event(dx8 as PDirectX8, ev_id), S_OK);

            let mut guid_bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(dx8_create_new_guid(dx8 as PDirectX8, &mut guid_bstr), S_OK);
            assert_eq!(oleaut32::SysStringLen(guid_bstr), 38);
            oleaut32::SysFreeString(guid_bstr);

            ComObj::release(dx8 as PDirectX8);
            ComObj::release(cf as PClassFactory);

            let mut cf2: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_D3DX8, &IID_IClassFactory, &mut cf2), S_OK);
            let mut d3dx: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf2 as PClassFactory, std::ptr::null_mut(), &IID_ID3DX8, &mut d3dx), S_OK);
            let mut vsize = 0i32;
            // D3DFVF_XYZ (0x02) | D3DFVF_NORMAL (0x10) | D3DFVF_TEX1 (0x100) => 12 + 12 + 8 = 32
            assert_eq!(d3dx8_get_fvf_vertex_size(d3dx as PD3DX8, 0x0112, &mut vsize), S_OK);
            assert_eq!(vsize, 32);
            // Invalid tex_count > 8 (e.g. 9 and 15) must reject cleanly without shift overflow
            assert_eq!(d3dx8_get_fvf_vertex_size(d3dx as PD3DX8, 0x0902, &mut vsize), E_INVALIDARG);
            assert_eq!(vsize, 0);
            assert_eq!(d3dx8_get_fvf_vertex_size(d3dx as PD3DX8, 0x0F02, &mut vsize), E_INVALIDARG);
            assert_eq!(vsize, 0);
            ComObj::release(d3dx as PD3DX8);
            ComObj::release(cf2 as PClassFactory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
