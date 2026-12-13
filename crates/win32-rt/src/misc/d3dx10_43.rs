// Ported from Wine 11.23 dlls/d3dx10_43/ (LGPL-2.1-or-later)
//! `d3dx10_43.dll`: DirectX 10 D3DX math library, blob creation, HLSL shader
//! compilation & preprocessing, image info inspection, async data loaders &
//! `ID3DX10ThreadPump`, and D3D10 device helpers.

#![allow(non_camel_case_types, non_snake_case)]

pub(crate) mod async_io;
pub(super) mod shader;
pub use shader::{
    D3DX10CreateAsyncCompilerProcessor, D3DX10CreateAsyncShaderPreprocessProcessor,
    D3DX10CreateAsyncEffectCreateProcessor, D3DX10CreateAsyncEffectPoolCreateProcessor,
    D3DX10CreateEffectFromFileA, D3DX10CreateEffectFromFileW, D3DX10CreateEffectFromMemory,
    D3DX10CreateEffectFromResourceA, D3DX10CreateEffectFromResourceW,
    D3DX10CreateEffectPoolFromFileA, D3DX10CreateEffectPoolFromFileW, D3DX10CreateEffectPoolFromMemory,
    D3DX10CreateEffectPoolFromResourceA, D3DX10CreateEffectPoolFromResourceW,
};
// @exports D3DX10CreateAsyncCompilerProcessor D3DX10CreateAsyncShaderPreprocessProcessor
// @exports D3DX10CreateAsyncEffectCreateProcessor D3DX10CreateAsyncEffectPoolCreateProcessor
// @exports D3DX10CreateEffectFromFileA D3DX10CreateEffectFromFileW D3DX10CreateEffectFromMemory
// @exports D3DX10CreateEffectFromResourceA D3DX10CreateEffectFromResourceW
// @exports D3DX10CreateEffectPoolFromFileA D3DX10CreateEffectPoolFromFileW D3DX10CreateEffectPoolFromMemory
// @exports D3DX10CreateEffectPoolFromResourceA D3DX10CreateEffectPoolFromResourceW

mod font;
pub use font::{D3DX10CreateFontA, D3DX10CreateFontW, D3DX10CreateFontIndirectA, D3DX10CreateFontIndirectW};
// @exports D3DX10CreateFontA D3DX10CreateFontW D3DX10CreateFontIndirectA D3DX10CreateFontIndirectW
mod sprite;
pub use sprite::D3DX10CreateSprite;
// @exports D3DX10CreateSprite
mod device;
pub use device::{D3DX10CreateDevice, D3DX10CreateDeviceAndSwapChain};
// @exports D3DX10CreateDevice D3DX10CreateDeviceAndSwapChain
mod mesh;
pub use mesh::D3DX10CreateMesh;
// @exports D3DX10CreateMesh
mod skin;
pub use skin::D3DX10CreateSkinInfo;
// @exports D3DX10CreateSkinInfo
pub(super) mod save;
pub use save::{D3DX10SaveTextureToFileA, D3DX10SaveTextureToFileW, D3DX10SaveTextureToMemory};
// @exports D3DX10SaveTextureToFileA D3DX10SaveTextureToFileW
// @exports D3DX10SaveTextureToMemory
pub(super) mod normal_map;
mod copy;
pub(super) mod readback;
pub(super) mod filter;
pub(super) mod project;
pub use project::D3DX10SHProjectCubeMap;
// @exports D3DX10SHProjectCubeMap
pub(super) mod texture;
use texture::{Api, Input};
pub use texture::{
    D3DX10CreateAsyncShaderResourceViewProcessor, D3DX10CreateAsyncTextureProcessor,
    D3DX10CreateShaderResourceViewFromFileA, D3DX10CreateShaderResourceViewFromFileW,
    D3DX10CreateShaderResourceViewFromMemory, D3DX10CreateShaderResourceViewFromResourceA,
    D3DX10CreateShaderResourceViewFromResourceW, D3DX10CreateTextureFromFileA,
    D3DX10CreateTextureFromFileW, D3DX10CreateTextureFromMemory, D3DX10CreateTextureFromResourceA,
    D3DX10CreateTextureFromResourceW,
};
// @exports D3DX10CreateAsyncShaderResourceViewProcessor D3DX10CreateAsyncTextureProcessor
// @exports D3DX10CreateShaderResourceViewFromFileA D3DX10CreateShaderResourceViewFromFileW
// @exports D3DX10CreateShaderResourceViewFromMemory D3DX10CreateShaderResourceViewFromResourceA
// @exports D3DX10CreateShaderResourceViewFromResourceW D3DX10CreateTextureFromFileA
// @exports D3DX10CreateTextureFromFileW D3DX10CreateTextureFromMemory D3DX10CreateTextureFromResourceA
// @exports D3DX10CreateTextureFromResourceW
use crate::com::{com_call_qi, guid, write_null_out, Guid};
use crate::d3d12::blob;
use crate::misc::d3dcompiler_47::{D3DCompile, D3DPreprocess};
use crate::misc::d3dx9_43::sh_high;
use crate::misc::d3dx9_43::image::{
    read_resource_a, read_resource_w, read_win_file_a, read_win_file_w, D3DX10_IMAGE_INFO,
};
use crate::misc::d3dx9_43::math::{
    self, D3DVIEWPORT9, D3DXCOLOR, D3DXFLOAT16, D3DXMATRIX, D3DXPLANE, D3DXQUATERNION,
    D3DXVECTOR2, D3DXVECTOR3, D3DXVECTOR4,
};
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_NOTIMPL, FALSE, HRESULT, S_OK, TRUE};
use std::ffi::c_void;

const D3D10_ERROR_FILE_NOT_FOUND: HRESULT = 0x8879_0002u32 as i32;
const IID_ID3D10Device1: Guid = guid("9b7e4c8f-342c-4106-a19f-4f2704f689f0");


pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Float-Bridged Math Exports (Win64 XMM ABI exact on aarch64)
// ============================================================================

unsafe extern "win64" fn d3dx10_color_adjust_contrast_impl(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    math::color_adjust_contrast(out, c, s)
}
crate::win64_bridge!(fn d3dx10_color_adjust_contrast_impl(*mut D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn d3dx10_color_adjust_saturation_impl(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    math::color_adjust_saturation(out, c, s)
}
crate::win64_bridge!(fn d3dx10_color_adjust_saturation_impl(*mut D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn d3dx10_fresnel_term_impl(costheta: f32, refractionindex: f32) -> f32 {
    math::fresnel_term(costheta, refractionindex)
}
crate::win64_bridge!(fn d3dx10_fresnel_term_impl(f32, f32) -> f32);

unsafe extern "win64" fn d3dx10_matrix_affine_transformation_impl(
    out: *mut D3DXMATRIX,
    scaling: f32,
    rotationcenter: *const D3DXVECTOR3,
    rotation: *const D3DXQUATERNION,
    translation: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_affine_transformation(out, scaling, rotationcenter, rotation, translation)
}
crate::win64_bridge!(fn d3dx10_matrix_affine_transformation_impl(*mut D3DXMATRIX, f32, *const D3DXVECTOR3, *const D3DXQUATERNION, *const D3DXVECTOR3) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_affine_transformation_2d_impl(
    out: *mut D3DXMATRIX,
    scaling: f32,
    rotationcenter: *const D3DXVECTOR2,
    rotation: f32,
    translation: *const D3DXVECTOR2,
) -> *mut D3DXMATRIX {
    math::matrix_affine_transformation_2d(out, scaling, rotationcenter, rotation, translation)
}
crate::win64_bridge!(fn d3dx10_matrix_affine_transformation_2d_impl(*mut D3DXMATRIX, f32, *const D3DXVECTOR2, f32, *const D3DXVECTOR2) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_determinant_impl(pm: *const D3DXMATRIX) -> f32 {
    math::matrix_determinant(pm)
}
crate::win64_bridge!(fn d3dx10_matrix_determinant_impl(*const D3DXMATRIX) -> f32);

unsafe extern "win64" fn d3dx10_matrix_ortho_lh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_lh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx10_matrix_ortho_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_ortho_rh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_rh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx10_matrix_ortho_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_ortho_off_center_lh_impl(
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
crate::win64_bridge!(fn d3dx10_matrix_ortho_off_center_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_ortho_off_center_rh_impl(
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
crate::win64_bridge!(fn d3dx10_matrix_ortho_off_center_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_perspective_fov_lh_impl(
    out: *mut D3DXMATRIX,
    fovy: f32,
    aspect: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_fov_lh(out, fovy, aspect, zn, zf)
}
crate::win64_bridge!(fn d3dx10_matrix_perspective_fov_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_perspective_fov_rh_impl(
    out: *mut D3DXMATRIX,
    fovy: f32,
    aspect: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_fov_rh(out, fovy, aspect, zn, zf)
}
crate::win64_bridge!(fn d3dx10_matrix_perspective_fov_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_perspective_lh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_lh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx10_matrix_perspective_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_perspective_rh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_rh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx10_matrix_perspective_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_perspective_off_center_lh_impl(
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
crate::win64_bridge!(fn d3dx10_matrix_perspective_off_center_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_perspective_off_center_rh_impl(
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
crate::win64_bridge!(fn d3dx10_matrix_perspective_off_center_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_rotation_axis_impl(
    out: *mut D3DXMATRIX,
    v: *const D3DXVECTOR3,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_axis(out, v, angle)
}
crate::win64_bridge!(fn d3dx10_matrix_rotation_axis_impl(*mut D3DXMATRIX, *const D3DXVECTOR3, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_rotation_x_impl(
    out: *mut D3DXMATRIX,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_x(out, angle)
}
crate::win64_bridge!(fn d3dx10_matrix_rotation_x_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_rotation_y_impl(
    out: *mut D3DXMATRIX,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_y(out, angle)
}
crate::win64_bridge!(fn d3dx10_matrix_rotation_y_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_rotation_z_impl(
    out: *mut D3DXMATRIX,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_z(out, angle)
}
crate::win64_bridge!(fn d3dx10_matrix_rotation_z_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_rotation_yaw_pitch_roll_impl(
    out: *mut D3DXMATRIX,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_yaw_pitch_roll(out, yaw, pitch, roll)
}
crate::win64_bridge!(fn d3dx10_matrix_rotation_yaw_pitch_roll_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_scaling_impl(
    out: *mut D3DXMATRIX,
    sx: f32,
    sy: f32,
    sz: f32,
) -> *mut D3DXMATRIX {
    math::matrix_scaling(out, sx, sy, sz)
}
crate::win64_bridge!(fn d3dx10_matrix_scaling_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_transformation_2d_impl(
    out: *mut D3DXMATRIX,
    scalingcenter: *const D3DXVECTOR2,
    scalingrotation: f32,
    scaling: *const D3DXVECTOR2,
    rotationcenter: *const D3DXVECTOR2,
    rotation: f32,
    translation: *const D3DXVECTOR2,
) -> *mut D3DXMATRIX {
    math::matrix_transformation_2d(
        out,
        scalingcenter,
        scalingrotation,
        scaling,
        rotationcenter,
        rotation,
        translation,
    )
}
crate::win64_bridge!(fn d3dx10_matrix_transformation_2d_impl(*mut D3DXMATRIX, *const D3DXVECTOR2, f32, *const D3DXVECTOR2, *const D3DXVECTOR2, f32, *const D3DXVECTOR2) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_matrix_translation_impl(
    out: *mut D3DXMATRIX,
    x: f32,
    y: f32,
    z: f32,
) -> *mut D3DXMATRIX {
    math::matrix_translation(out, x, y, z)
}
crate::win64_bridge!(fn d3dx10_matrix_translation_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx10_quaternion_barycentric_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    q3: *const D3DXQUATERNION,
    f: f32,
    g: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_barycentric(out, q1, q2, q3, f, g)
}
crate::win64_bridge!(fn d3dx10_quaternion_barycentric_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx10_quaternion_rotation_axis_impl(
    out: *mut D3DXQUATERNION,
    v: *const D3DXVECTOR3,
    angle: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_axis(out, v, angle)
}
crate::win64_bridge!(fn d3dx10_quaternion_rotation_axis_impl(*mut D3DXQUATERNION, *const D3DXVECTOR3, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx10_quaternion_rotation_yaw_pitch_roll_impl(
    out: *mut D3DXQUATERNION,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_yaw_pitch_roll(out, yaw, pitch, roll)
}
crate::win64_bridge!(fn d3dx10_quaternion_rotation_yaw_pitch_roll_impl(*mut D3DXQUATERNION, f32, f32, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx10_quaternion_slerp_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_slerp(out, q1, q2, t)
}
crate::win64_bridge!(fn d3dx10_quaternion_slerp_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx10_quaternion_squad_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    a: *const D3DXQUATERNION,
    b: *const D3DXQUATERNION,
    c: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_squad(out, q1, a, b, c, t)
}
crate::win64_bridge!(fn d3dx10_quaternion_squad_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx10_vec2_barycentric_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    v3: *const D3DXVECTOR2,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn d3dx10_vec2_barycentric_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx10_vec2_catmull_rom_impl(
    out: *mut D3DXVECTOR2,
    v0: *const D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    v3: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn d3dx10_vec2_catmull_rom_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx10_vec2_hermite_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    t1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    t2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn d3dx10_vec2_hermite_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx10_vec2_lerp_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn d3dx10_vec2_lerp_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx10_vec3_barycentric_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn d3dx10_vec3_barycentric_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx10_vec3_catmull_rom_impl(
    out: *mut D3DXVECTOR3,
    v0: *const D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn d3dx10_vec3_catmull_rom_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx10_vec3_hermite_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    t1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    t2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn d3dx10_vec3_hermite_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx10_vec3_lerp_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn d3dx10_vec3_lerp_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx10_vec4_barycentric_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn d3dx10_vec4_barycentric_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx10_vec4_catmull_rom_impl(
    out: *mut D3DXVECTOR4,
    v0: *const D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn d3dx10_vec4_catmull_rom_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx10_vec4_hermite_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    t1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    t2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn d3dx10_vec4_hermite_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx10_vec4_lerp_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn d3dx10_vec4_lerp_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx10_sh_dot_impl(order: u32, a: *const f32, b: *const f32) -> f32 {
    math::sh_dot(order, a, b)
}
crate::win64_bridge!(fn d3dx10_sh_dot_impl(u32, *const f32, *const f32) -> f32);

unsafe extern "win64" fn d3dx10_sh_scale_impl(
    out: *mut f32,
    order: u32,
    a: *const f32,
    scale: f32,
) -> *mut f32 {
    math::sh_scale(out, order, a, scale)
}
crate::win64_bridge!(fn d3dx10_sh_scale_impl(*mut f32, u32, *const f32, f32) -> *mut f32);

unsafe extern "win64" fn d3dx10_sh_eval_directional_light_impl(
    order: u32,
    dir: *const D3DXVECTOR3,
    r: f32,
    g: f32,
    b: f32,
    rout: *mut f32,
    gout: *mut f32,
    bout: *mut f32,
) -> HRESULT {
    math::sh_eval_directional_light(order, dir, r, g, b, rout, gout, bout)
}
crate::win64_bridge!(fn d3dx10_sh_eval_directional_light_impl(u32, *const D3DXVECTOR3, f32, f32, f32, *mut f32, *mut f32, *mut f32) -> HRESULT);

unsafe extern "win64" fn d3dx10_sh_eval_cone_light_impl(
    order: u32,
    dir: *const D3DXVECTOR3,
    radius: f32,
    r: f32,
    g: f32,
    b: f32,
    rout: *mut f32,
    gout: *mut f32,
    bout: *mut f32,
) -> HRESULT {
    math::sh_eval_cone_light(order, dir, radius, r, g, b, rout, gout, bout)
}
crate::win64_bridge!(fn d3dx10_sh_eval_cone_light_impl(u32, *const D3DXVECTOR3, f32, f32, f32, f32, *mut f32, *mut f32, *mut f32) -> HRESULT);

unsafe extern "win64" fn d3dx10_sh_eval_spherical_light_impl(
    order: u32,
    dir: *const D3DXVECTOR3,
    radius: f32,
    r: f32,
    g: f32,
    b: f32,
    rout: *mut f32,
    gout: *mut f32,
    bout: *mut f32,
) -> HRESULT {
    math::sh_eval_spherical_light(order, dir, radius, r, g, b, rout, gout, bout)
}
crate::win64_bridge!(fn d3dx10_sh_eval_spherical_light_impl(u32, *const D3DXVECTOR3, f32, f32, f32, f32, *mut f32, *mut f32, *mut f32) -> HRESULT);

unsafe extern "win64" fn d3dx10_sh_rotate_z_impl(
    out: *mut f32,
    order: u32,
    angle: f32,
    inp: *const f32,
) -> *mut f32 {
    math::sh_rotate_z(out, order, angle, inp)
}
crate::win64_bridge!(fn d3dx10_sh_rotate_z_impl(*mut f32, u32, f32, *const f32) -> *mut f32);

unsafe extern "win64" fn d3dx10_sphere_bound_probe_impl(
    center: *const D3DXVECTOR3,
    radius: f32,
    ray_pos: *const D3DXVECTOR3,
    ray_dir: *const D3DXVECTOR3,
) -> BOOL {
    math::sphere_bound_probe(center, radius, ray_pos, ray_dir)
}
crate::win64_bridge!(fn d3dx10_sphere_bound_probe_impl(*const D3DXVECTOR3, f32, *const D3DXVECTOR3, *const D3DXVECTOR3) -> BOOL);

unsafe extern "win64" fn d3dx10_compute_normal_map_impl(
    source: *mut c_void,
    flags: u32,
    channel: u32,
    amplitude: f32,
    destination: *mut c_void,
) -> HRESULT {
    normal_map::compute10(source, flags, channel, amplitude, destination)
}
crate::win64_bridge!(fn d3dx10_compute_normal_map_impl(*mut c_void, u32, u32, f32, *mut c_void) -> HRESULT);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "D3DX10ComputeNormalMap", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_compute_normal_map_impl)) },
    crate::Export { name: "D3DXColorAdjustContrast", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_color_adjust_contrast_impl)) },
    crate::Export { name: "D3DXColorAdjustSaturation", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_color_adjust_saturation_impl)) },
    crate::Export { name: "D3DXFresnelTerm", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_fresnel_term_impl)) },
    crate::Export { name: "D3DXMatrixAffineTransformation", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_affine_transformation_impl)) },
    crate::Export { name: "D3DXMatrixAffineTransformation2D", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_affine_transformation_2d_impl)) },
    crate::Export { name: "D3DXMatrixDeterminant", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_determinant_impl)) },
    crate::Export { name: "D3DXMatrixOrthoLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_ortho_lh_impl)) },
    crate::Export { name: "D3DXMatrixOrthoRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_ortho_rh_impl)) },
    crate::Export { name: "D3DXMatrixOrthoOffCenterLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_ortho_off_center_lh_impl)) },
    crate::Export { name: "D3DXMatrixOrthoOffCenterRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_ortho_off_center_rh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveFovLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_perspective_fov_lh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveFovRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_perspective_fov_rh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_perspective_lh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_perspective_rh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveOffCenterLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_perspective_off_center_lh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveOffCenterRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_perspective_off_center_rh_impl)) },
    crate::Export { name: "D3DXMatrixRotationAxis", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_rotation_axis_impl)) },
    crate::Export { name: "D3DXMatrixRotationX", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_rotation_x_impl)) },
    crate::Export { name: "D3DXMatrixRotationY", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_rotation_y_impl)) },
    crate::Export { name: "D3DXMatrixRotationZ", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_rotation_z_impl)) },
    crate::Export { name: "D3DXMatrixRotationYawPitchRoll", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_rotation_yaw_pitch_roll_impl)) },
    crate::Export { name: "D3DXMatrixScaling", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_scaling_impl)) },
    crate::Export { name: "D3DXMatrixTransformation2D", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_transformation_2d_impl)) },
    crate::Export { name: "D3DXMatrixTranslation", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_matrix_translation_impl)) },
    crate::Export { name: "D3DXQuaternionBaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_quaternion_barycentric_impl)) },
    crate::Export { name: "D3DXQuaternionRotationAxis", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_quaternion_rotation_axis_impl)) },
    crate::Export { name: "D3DXQuaternionRotationYawPitchRoll", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_quaternion_rotation_yaw_pitch_roll_impl)) },
    crate::Export { name: "D3DXQuaternionSlerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_quaternion_slerp_impl)) },
    crate::Export { name: "D3DXQuaternionSquad", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_quaternion_squad_impl)) },
    crate::Export { name: "D3DXVec2BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec2_barycentric_impl)) },
    crate::Export { name: "D3DXVec2CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec2_catmull_rom_impl)) },
    crate::Export { name: "D3DXVec2Hermite", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec2_hermite_impl)) },
    crate::Export { name: "D3DXVec2Lerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec2_lerp_impl)) },
    crate::Export { name: "D3DXVec3BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec3_barycentric_impl)) },
    crate::Export { name: "D3DXVec3CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec3_catmull_rom_impl)) },
    crate::Export { name: "D3DXVec3Hermite", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec3_hermite_impl)) },
    crate::Export { name: "D3DXVec3Lerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec3_lerp_impl)) },
    crate::Export { name: "D3DXVec4BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec4_barycentric_impl)) },
    crate::Export { name: "D3DXVec4CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec4_catmull_rom_impl)) },
    crate::Export { name: "D3DXVec4Hermite", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec4_hermite_impl)) },
    crate::Export { name: "D3DXVec4Lerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_vec4_lerp_impl)) },
    crate::Export { name: "D3DXSHDot", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_sh_dot_impl)) },
    crate::Export { name: "D3DXSHScale", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_sh_scale_impl)) },
    crate::Export { name: "D3DXSHEvalDirectionalLight", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_sh_eval_directional_light_impl)) },
    crate::Export { name: "D3DXSHEvalConeLight", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_sh_eval_cone_light_impl)) },
    crate::Export { name: "D3DXSHEvalSphericalLight", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_sh_eval_spherical_light_impl)) },
    crate::Export { name: "D3DXSHRotateZ", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_sh_rotate_z_impl)) },
    crate::Export { name: "D3DXSphereBoundProbe", ptr: crate::Ptr(crate::bridge_entry!(d3dx10_sphere_bound_probe_impl)) },
];

// ============================================================================
// D3DX10 Core, Version, Blob & Device Helpers
// ============================================================================

pub unsafe extern "win64" fn D3DX10CheckVersion(d3d_sdk_ver: u32, d3dx_sdk_ver: u32) -> BOOL {
    if d3d_sdk_ver == 29 && d3dx_sdk_ver == 43 {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn D3DX10CreateBlob(
    num_bytes: usize,
    out_blob: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_blob);
    if out_blob.is_null() {
        return E_INVALIDARG;
    }
    let ptr = blob::new(vec![0u8; num_bytes]);
    out_blob.write_unaligned(ptr);
    S_OK
}

// The result is D3DX_CPU_OPTIMIZATION (d3dx10math.h). No selectable
// 3DNow, SSE2 or SSE implementation runs in the native ARM math paths.
pub unsafe extern "win64" fn D3DXCpuOptimizations(_enable: BOOL) -> u32 {
    const D3DX_NOT_OPTIMIZED: u32 = 0;
    D3DX_NOT_OPTIMIZED
}

pub unsafe extern "win64" fn D3DXCreateMatrixStack(
    flags: u32,
    out_stack: *mut *mut c_void,
) -> HRESULT {
    math::create_matrix_stack(flags, out_stack)
}

pub unsafe extern "win64" fn D3DX10GetFeatureLevel1(
    device: *mut c_void,
    out_device1: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_device1);
    if device.is_null() || out_device1.is_null() {
        return E_INVALIDARG;
    }
    com_call_qi(device, &IID_ID3D10Device1, out_device1)
}

pub unsafe extern "win64" fn D3DX10UnsetAllDeviceObjects(device: *mut c_void) -> HRESULT {
    if device.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3DX10FilterTexture(
    texture: *mut c_void,
    src_level: u32,
    filter: u32,
) -> HRESULT {
    filter::filter10(texture, src_level, filter)
}

pub unsafe extern "win64" fn D3DX10LoadTextureFromTexture(
    src_texture: *mut c_void,
    load_info: *const c_void,
    dst_texture: *mut c_void,
) -> HRESULT {
    copy::load(src_texture, load_info, dst_texture)
}

// ============================================================================
// Shader Compile & Preprocess
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10CompileFromMemory(
    src_data: *const u8,
    src_data_len: usize,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    hlsl_flags: u32,
    fx_flags: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    if !pump.is_null() {
        return crate::misc::d3dx10_43::shader::async_shader(
            Api::D3D10, Input::Memory(src_data.cast(), src_data_len), filename, defines,
            include, entrypoint, profile, hlsl_flags, fx_flags, pump,
            out_shader, out_errors, out_hr, false,
        );
    }
    let hr = D3DCompile(
        src_data as *const c_void,
        src_data_len,
        filename,
        defines,
        include,
        entrypoint,
        profile,
        hlsl_flags,
        fx_flags,
        out_shader,
        out_errors,
    );
    if !out_hr.is_null() {
        out_hr.write_unaligned(hr);
    }
    hr
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10CompileFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    hlsl_flags: u32,
    fx_flags: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_a(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D10_ERROR_FILE_NOT_FOUND);
        }
        return D3D10_ERROR_FILE_NOT_FOUND;
    };
    D3DX10CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        entrypoint,
        profile,
        hlsl_flags,
        fx_flags,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10CompileFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    hlsl_flags: u32,
    fx_flags: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_w(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D10_ERROR_FILE_NOT_FOUND);
        }
        return D3D10_ERROR_FILE_NOT_FOUND;
    };
    D3DX10CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        entrypoint,
        profile,
        hlsl_flags,
        fx_flags,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10CompileFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    hlsl_flags: u32,
    fx_flags: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_a(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX10CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        entrypoint,
        profile,
        hlsl_flags,
        fx_flags,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10CompileFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    _filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    hlsl_flags: u32,
    fx_flags: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_w(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX10CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        entrypoint,
        profile,
        hlsl_flags,
        fx_flags,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10PreprocessShaderFromMemory(
    src_data: *const u8,
    src_data_len: usize,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    if !pump.is_null() {
        return crate::misc::d3dx10_43::shader::async_shader(
            Api::D3D10, Input::Memory(src_data.cast(), src_data_len), filename, defines,
            include, std::ptr::null(), std::ptr::null(), 0, 0, pump,
            out_text, out_errors, out_hr, true,
        );
    }
    let hr = D3DPreprocess(
        src_data as *const c_void,
        src_data_len,
        filename,
        defines,
        include,
        out_text,
        out_errors,
    );
    if !out_hr.is_null() {
        out_hr.write_unaligned(hr);
    }
    hr
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10PreprocessShaderFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_a(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D10_ERROR_FILE_NOT_FOUND);
        }
        return D3D10_ERROR_FILE_NOT_FOUND;
    };
    D3DX10PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10PreprocessShaderFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_w(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D10_ERROR_FILE_NOT_FOUND);
        }
        return D3D10_ERROR_FILE_NOT_FOUND;
    };
    D3DX10PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10PreprocessShaderFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_a(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX10PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX10PreprocessShaderFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    _filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_w(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX10PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

// ============================================================================
// Image Info Inspection
// ============================================================================

pub unsafe extern "win64" fn D3DX10GetImageInfoFromMemory(
    src_data: *const c_void,
    src_data_size: usize,
    pump: *mut c_void,
    info: *mut D3DX10_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    texture::get_info(
        Api::D3D10,
        Input::Memory(src_data, src_data_size),
        pump,
        info,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX10GetImageInfoFromFileA(
    filename: *const u8,
    pump: *mut c_void,
    info: *mut D3DX10_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    texture::get_info(Api::D3D10, Input::FileA(filename), pump, info, out_hr)
}

pub unsafe extern "win64" fn D3DX10GetImageInfoFromFileW(
    filename: *const u16,
    pump: *mut c_void,
    info: *mut D3DX10_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    texture::get_info(Api::D3D10, Input::FileW(filename), pump, info, out_hr)
}

pub unsafe extern "win64" fn D3DX10GetImageInfoFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    pump: *mut c_void,
    info: *mut D3DX10_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    texture::get_info(
        Api::D3D10,
        Input::Resource(module, resource as usize, false),
        pump,
        info,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX10GetImageInfoFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    pump: *mut c_void,
    info: *mut D3DX10_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    texture::get_info(
        Api::D3D10,
        Input::Resource(module, resource as usize, true),
        pump,
        info,
        out_hr,
    )
}

// ============================================================================
// Async Loaders, Processors & ThreadPump Exports
// ============================================================================

pub unsafe extern "win64" fn D3DX10CreateAsyncMemoryLoader(
    data: *const c_void,
    data_size: usize,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_memory_loader(data, data_size, out_loader)
}

pub unsafe extern "win64" fn D3DX10CreateAsyncFileLoaderA(
    filename: *const u8,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_file_loader_a(filename, out_loader)
}

pub unsafe extern "win64" fn D3DX10CreateAsyncFileLoaderW(
    filename: *const u16,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_file_loader_w(filename, out_loader)
}

pub unsafe extern "win64" fn D3DX10CreateAsyncResourceLoaderA(
    module: *mut c_void,
    resource: *const u8,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_resource_loader_a(module, resource, out_loader)
}

pub unsafe extern "win64" fn D3DX10CreateAsyncResourceLoaderW(
    module: *mut c_void,
    resource: *const u16,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_resource_loader_w(module, resource, out_loader)
}

pub unsafe extern "win64" fn D3DX10CreateAsyncTextureInfoProcessor(
    info: *mut D3DX10_IMAGE_INFO,
    out_proc: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_texture_info_processor(info, out_proc)
}

pub unsafe extern "win64" fn D3DX10CreateThreadPump(
    io_threads: u32,
    proc_threads: u32,
    out_pump: *mut *mut c_void,
) -> HRESULT {
    async_io::create_thread_pump(io_threads, proc_threads, out_pump)
}

// ============================================================================
// Non-Float Math Exports (mirroring d3dx10_43.spec)
// ============================================================================

pub unsafe extern "win64" fn D3DXFloat32To16Array(
    out: *mut D3DXFLOAT16,
    inp: *const f32,
    n: u32,
) -> *mut D3DXFLOAT16 {
    math::float32_to_16_array(out, inp, n)
}

pub unsafe extern "win64" fn D3DXFloat16To32Array(
    out: *mut f32,
    inp: *const D3DXFLOAT16,
    n: u32,
) -> *mut f32 {
    math::float16_to_32_array(out, inp, n)
}

pub unsafe extern "win64" fn D3DXMatrixDecompose(
    scale: *mut D3DXVECTOR3,
    rot: *mut D3DXQUATERNION,
    trans: *mut D3DXVECTOR3,
    m: *const D3DXMATRIX,
) -> HRESULT {
    math::matrix_decompose(scale, rot, trans, m)
}

pub unsafe extern "win64" fn D3DXMatrixInverse(
    out: *mut D3DXMATRIX,
    det: *mut f32,
    m: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    math::matrix_inverse(out, det, m)
}

pub unsafe extern "win64" fn D3DXMatrixLookAtLH(
    out: *mut D3DXMATRIX,
    eye: *const D3DXVECTOR3,
    at: *const D3DXVECTOR3,
    up: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_look_at_lh(out, eye, at, up)
}

pub unsafe extern "win64" fn D3DXMatrixLookAtRH(
    out: *mut D3DXMATRIX,
    eye: *const D3DXVECTOR3,
    at: *const D3DXVECTOR3,
    up: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_look_at_rh(out, eye, at, up)
}

pub unsafe extern "win64" fn D3DXMatrixMultiply(
    out: *mut D3DXMATRIX,
    m1: *const D3DXMATRIX,
    m2: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    math::matrix_multiply(out, m1, m2)
}

pub unsafe extern "win64" fn D3DXMatrixMultiplyTranspose(
    out: *mut D3DXMATRIX,
    m1: *const D3DXMATRIX,
    m2: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    math::matrix_multiply_transpose(out, m1, m2)
}

pub unsafe extern "win64" fn D3DXMatrixReflect(
    out: *mut D3DXMATRIX,
    plane: *const D3DXPLANE,
) -> *mut D3DXMATRIX {
    math::matrix_reflect(out, plane)
}

pub unsafe extern "win64" fn D3DXMatrixRotationQuaternion(
    out: *mut D3DXMATRIX,
    q: *const D3DXQUATERNION,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_quaternion(out, q)
}

pub unsafe extern "win64" fn D3DXMatrixShadow(
    out: *mut D3DXMATRIX,
    light: *const D3DXVECTOR4,
    plane: *const D3DXPLANE,
) -> *mut D3DXMATRIX {
    math::matrix_shadow(out, light, plane)
}

pub unsafe extern "win64" fn D3DXMatrixTransformation(
    out: *mut D3DXMATRIX,
    scalingcenter: *const D3DXVECTOR3,
    scalingrotation: *const D3DXQUATERNION,
    scaling: *const D3DXVECTOR3,
    rotationcenter: *const D3DXVECTOR3,
    rotation: *const D3DXQUATERNION,
    translation: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_transformation(
        out,
        scalingcenter,
        scalingrotation,
        scaling,
        rotationcenter,
        rotation,
        translation,
    )
}

pub unsafe extern "win64" fn D3DXMatrixTranspose(
    out: *mut D3DXMATRIX,
    m: *const D3DXMATRIX,
) -> *mut D3DXMATRIX {
    math::matrix_transpose(out, m)
}

pub unsafe extern "win64" fn D3DXPlaneFromPointNormal(
    out: *mut D3DXPLANE,
    pt: *const D3DXVECTOR3,
    normal: *const D3DXVECTOR3,
) -> *mut D3DXPLANE {
    math::plane_from_point_normal(out, pt, normal)
}

pub unsafe extern "win64" fn D3DXPlaneFromPoints(
    out: *mut D3DXPLANE,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
) -> *mut D3DXPLANE {
    math::plane_from_points(out, v1, v2, v3)
}

pub unsafe extern "win64" fn D3DXPlaneIntersectLine(
    out: *mut D3DXVECTOR3,
    p: *const D3DXPLANE,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    math::plane_intersect_line(out, p, v1, v2)
}

pub unsafe extern "win64" fn D3DXPlaneNormalize(
    out: *mut D3DXPLANE,
    p: *const D3DXPLANE,
) -> *mut D3DXPLANE {
    math::plane_normalize(out, p)
}

pub unsafe extern "win64" fn D3DXPlaneTransform(
    out: *mut D3DXPLANE,
    p: *const D3DXPLANE,
    m: *const D3DXMATRIX,
) -> *mut D3DXPLANE {
    math::plane_transform(out, p, m)
}

pub unsafe extern "win64" fn D3DXPlaneTransformArray(
    out: *mut D3DXPLANE,
    out_stride: u32,
    p: *const D3DXPLANE,
    p_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXPLANE {
    math::plane_transform_array(out, out_stride, p, p_stride, m, n)
}

pub unsafe extern "win64" fn D3DXQuaternionExp(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_exp(out, q)
}

pub unsafe extern "win64" fn D3DXQuaternionInverse(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_inverse(out, q)
}

pub unsafe extern "win64" fn D3DXQuaternionLn(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_ln(out, q)
}

pub unsafe extern "win64" fn D3DXQuaternionMultiply(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_multiply(out, q1, q2)
}

pub unsafe extern "win64" fn D3DXQuaternionNormalize(
    out: *mut D3DXQUATERNION,
    q: *const D3DXQUATERNION,
) -> *mut D3DXQUATERNION {
    math::quaternion_normalize(out, q)
}

pub unsafe extern "win64" fn D3DXQuaternionRotationMatrix(
    out: *mut D3DXQUATERNION,
    m: *const D3DXMATRIX,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_matrix(out, m)
}

pub unsafe extern "win64" fn D3DXQuaternionSquadSetup(
    aout: *mut D3DXQUATERNION,
    bout: *mut D3DXQUATERNION,
    cout: *mut D3DXQUATERNION,
    q0: *const D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    q3: *const D3DXQUATERNION,
) {
    math::quaternion_squad_setup(aout, bout, cout, q0, q1, q2, q3)
}

pub unsafe extern "win64" fn D3DXQuaternionToAxisAngle(
    q: *const D3DXQUATERNION,
    axis: *mut D3DXVECTOR3,
    angle: *mut f32,
) {
    math::quaternion_to_axis_angle(q, axis, angle)
}

pub unsafe extern "win64" fn D3DXVec2Normalize(
    out: *mut D3DXVECTOR2,
    v: *const D3DXVECTOR2,
) -> *mut D3DXVECTOR2 {
    math::vec2_normalize(out, v)
}

pub unsafe extern "win64" fn D3DXVec2Transform(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR2,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    math::vec2_transform(out, v, m)
}

pub unsafe extern "win64" fn D3DXVec2TransformArray(
    out: *mut D3DXVECTOR4,
    out_stride: u32,
    v: *const D3DXVECTOR2,
    v_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR4 {
    math::vec2_transform_array(out, out_stride, v, v_stride, m, n)
}

pub unsafe extern "win64" fn D3DXVec2TransformCoord(
    out: *mut D3DXVECTOR2,
    v: *const D3DXVECTOR2,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR2 {
    math::vec2_transform_coord(out, v, m)
}

pub unsafe extern "win64" fn D3DXVec2TransformCoordArray(
    out: *mut D3DXVECTOR2,
    out_stride: u32,
    v: *const D3DXVECTOR2,
    v_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR2 {
    math::vec2_transform_coord_array(out, out_stride, v, v_stride, m, n)
}

pub unsafe extern "win64" fn D3DXVec2TransformNormal(
    out: *mut D3DXVECTOR2,
    v: *const D3DXVECTOR2,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR2 {
    math::vec2_transform_normal(out, v, m)
}

pub unsafe extern "win64" fn D3DXVec2TransformNormalArray(
    out: *mut D3DXVECTOR2,
    out_stride: u32,
    v: *const D3DXVECTOR2,
    v_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR2 {
    math::vec2_transform_normal_array(out, out_stride, v, v_stride, m, n)
}

pub unsafe extern "win64" fn D3DXVec3Normalize(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
) -> *mut D3DXVECTOR3 {
    math::vec3_normalize(out, v)
}

pub unsafe extern "win64" fn D3DXVec3Transform(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR3,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    math::vec3_transform(out, v, m)
}

pub unsafe extern "win64" fn D3DXVec3TransformArray(
    out: *mut D3DXVECTOR4,
    out_stride: u32,
    v: *const D3DXVECTOR3,
    v_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR4 {
    math::vec3_transform_array(out, out_stride, v, v_stride, m, n)
}

pub unsafe extern "win64" fn D3DXVec3TransformCoord(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_transform_coord(out, v, m)
}

pub unsafe extern "win64" fn D3DXVec3TransformCoordArray(
    out: *mut D3DXVECTOR3,
    out_stride: u32,
    v: *const D3DXVECTOR3,
    v_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR3 {
    math::vec3_transform_coord_array(out, out_stride, v, v_stride, m, n)
}

pub unsafe extern "win64" fn D3DXVec3TransformNormal(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_transform_normal(out, v, m)
}

pub unsafe extern "win64" fn D3DXVec3TransformNormalArray(
    out: *mut D3DXVECTOR3,
    out_stride: u32,
    v: *const D3DXVECTOR3,
    v_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR3 {
    math::vec3_transform_normal_array(out, out_stride, v, v_stride, m, n)
}

pub unsafe extern "win64" fn D3DXVec3Project(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    vp: *const D3DVIEWPORT9,
    proj: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_project(out, v, vp, proj, view, world)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXVec3ProjectArray(
    out: *mut D3DXVECTOR3,
    out_stride: u32,
    v: *const D3DXVECTOR3,
    v_stride: u32,
    vp: *const D3DVIEWPORT9,
    proj: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR3 {
    math::vec3_project_array(out, out_stride, v, v_stride, vp, proj, view, world, n)
}

pub unsafe extern "win64" fn D3DXVec3Unproject(
    out: *mut D3DXVECTOR3,
    v: *const D3DXVECTOR3,
    vp: *const D3DVIEWPORT9,
    proj: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
) -> *mut D3DXVECTOR3 {
    math::vec3_unproject(out, v, vp, proj, view, world)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXVec3UnprojectArray(
    out: *mut D3DXVECTOR3,
    out_stride: u32,
    v: *const D3DXVECTOR3,
    v_stride: u32,
    vp: *const D3DVIEWPORT9,
    proj: *const D3DXMATRIX,
    view: *const D3DXMATRIX,
    world: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR3 {
    math::vec3_unproject_array(out, out_stride, v, v_stride, vp, proj, view, world, n)
}

pub unsafe extern "win64" fn D3DXVec4Cross(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    math::vec4_cross(out, v1, v2, v3)
}

pub unsafe extern "win64" fn D3DXVec4Normalize(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR4,
) -> *mut D3DXVECTOR4 {
    math::vec4_normalize(out, v)
}

pub unsafe extern "win64" fn D3DXVec4Transform(
    out: *mut D3DXVECTOR4,
    v: *const D3DXVECTOR4,
    m: *const D3DXMATRIX,
) -> *mut D3DXVECTOR4 {
    math::vec4_transform(out, v, m)
}

pub unsafe extern "win64" fn D3DXVec4TransformArray(
    out: *mut D3DXVECTOR4,
    out_stride: u32,
    v: *const D3DXVECTOR4,
    v_stride: u32,
    m: *const D3DXMATRIX,
    n: u32,
) -> *mut D3DXVECTOR4 {
    math::vec4_transform_array(out, out_stride, v, v_stride, m, n)
}

pub unsafe extern "win64" fn D3DXSHAdd(
    out: *mut f32,
    order: u32,
    a: *const f32,
    b: *const f32,
) -> *mut f32 {
    math::sh_add(out, order, a, b)
}

pub unsafe extern "win64" fn D3DXSHEvalDirection(
    out: *mut f32,
    order: u32,
    dir: *const D3DXVECTOR3,
) -> *mut f32 {
    math::sh_eval_direction(out, order, dir)
}

pub unsafe extern "win64" fn D3DXSHEvalHemisphereLight(
    order: u32,
    dir: *const D3DXVECTOR3,
    top: *const D3DXCOLOR,
    bottom: *const D3DXCOLOR,
    rout: *mut f32,
    gout: *mut f32,
    bout: *mut f32,
) -> HRESULT {
    math::sh_eval_hemisphere_light(order, dir, top, bottom, rout, gout, bout)
}

pub unsafe extern "win64" fn D3DXSHMultiply2(
    out: *mut f32,
    a: *const f32,
    b: *const f32,
) -> *mut f32 {
    math::sh_multiply2(out, a, b)
}

pub unsafe extern "win64" fn D3DXSHMultiply3(
    out: *mut f32,
    a: *const f32,
    b: *const f32,
) -> *mut f32 {
    math::sh_multiply3(out, a, b)
}

pub unsafe extern "win64" fn D3DXSHMultiply4(
    out: *mut f32,
    a: *const f32,
    b: *const f32,
) -> *mut f32 {
    math::sh_multiply4(out, a, b)
}

pub unsafe extern "win64" fn D3DXSHMultiply5(
    out: *mut f32,
    a: *const f32,
    b: *const f32,
) -> *mut f32 {
    sh_high::sh_multiply5(out, a, b)
}

pub unsafe extern "win64" fn D3DXSHMultiply6(
    out: *mut f32,
    a: *const f32,
    b: *const f32,
) -> *mut f32 {
    sh_high::sh_multiply6(out, a, b)
}

pub unsafe extern "win64" fn D3DXSHRotate(
    out: *mut f32,
    order: u32,
    matrix: *const D3DXMATRIX,
    inp: *const f32,
) -> *mut f32 {
    math::sh_rotate(out, order, matrix, inp)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXIntersectTri(
    p0: *const D3DXVECTOR3,
    p1: *const D3DXVECTOR3,
    p2: *const D3DXVECTOR3,
    ray_pos: *const D3DXVECTOR3,
    ray_dir: *const D3DXVECTOR3,
    pu: *mut f32,
    pv: *mut f32,
    pdist: *mut f32,
) -> BOOL {
    math::intersect_tri(p0, p1, p2, ray_pos, ray_dir, pu, pv, pdist)
}

pub unsafe extern "win64" fn D3DXBoxBoundProbe(
    min_v: *const D3DXVECTOR3,
    max_v: *const D3DXVECTOR3,
    ray_pos: *const D3DXVECTOR3,
    ray_dir: *const D3DXVECTOR3,
) -> BOOL {
    math::box_bound_probe(min_v, max_v, ray_pos, ray_dir)
}

pub unsafe extern "win64" fn D3DXComputeBoundingBox(
    first_pos: *const D3DXVECTOR3,
    num_vertices: u32,
    stride: u32,
    out_min: *mut D3DXVECTOR3,
    out_max: *mut D3DXVECTOR3,
) -> HRESULT {
    math::compute_bounding_box(first_pos, num_vertices, stride, out_min, out_max)
}

pub unsafe extern "win64" fn D3DXComputeBoundingSphere(
    first_pos: *const D3DXVECTOR3,
    num_vertices: u32,
    stride: u32,
    out_center: *mut D3DXVECTOR3,
    out_radius: *mut f32,
) -> HRESULT {
    math::compute_bounding_sphere(first_pos, num_vertices, stride, out_center, out_radius)
}

// ============================================================================
// Unit Tests (MUST remain at the VERY BOTTOM for build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::misc::d3dx9_43::image::{D3DX10_IFF_PNG, DXGI_FORMAT_R8G8B8A8_UNORM};

    #[test]
    fn check_version_and_blob() {
        unsafe {
            assert_eq!(D3DX10CheckVersion(29, 43), TRUE);
            assert_eq!(D3DX10CheckVersion(29, 42), FALSE);
            assert_eq!(D3DX10CheckVersion(32, 43), FALSE);

            let mut b: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DX10CreateBlob(128, &mut b), S_OK);
            assert!(!b.is_null());
            let obj = b as *mut crate::d3d12::com::Obj<blob::Blob>;
            assert_eq!((*obj).inner.0.len(), 128);
            assert_eq!(com_call_release(b), 0);
        }
    }

    #[test]
    fn image_info_invalid_ranges_preserve_caller_storage() {
        use std::ptr::{null, null_mut};
        let mut info = D3DX10_IMAGE_INFO::default();
        info.Width = 0x1234;
        let mut result = 12;
        unsafe {
            assert_eq!(
                D3DX10GetImageInfoFromMemory(null(), 8, null_mut(), &mut info, &mut result),
                E_FAIL
            );
            assert_eq!((result, info.Width), (12, 0x1234));
            for (bytes, size) in [
                (usize::MAX as *const c_void, 8),
                (b"test".as_ptr().cast(), 0),
            ] {
                result = 12;
                assert_eq!(
                    D3DX10GetImageInfoFromMemory(bytes, size, null_mut(), &mut info, &mut result),
                    E_FAIL
                );
                assert_eq!((result, info.Width), (E_FAIL, 0x1234));
            }
            result = 12;
            assert_eq!(
                D3DX10GetImageInfoFromMemory(
                    b"test".as_ptr().cast(),
                    4,
                    null_mut(),
                    usize::MAX as _,
                    &mut result
                ),
                E_INVALIDARG
            );
            assert_eq!(result, 12);
        }
    }

    #[test]
    fn async_memory_loader_and_thread_pump_image_info() {
        unsafe {
            let mut png = Vec::new();
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            png.extend_from_slice(&13u32.to_be_bytes());
            png.extend_from_slice(b"IHDR");
            png.extend_from_slice(&64u32.to_be_bytes());
            png.extend_from_slice(&48u32.to_be_bytes());
            png.extend_from_slice(&[8, 6, 0, 0, 0]);
            png.extend_from_slice(&0u32.to_be_bytes());

            let mut pump: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DX10CreateThreadPump(1, 1, &mut pump), S_OK);
            assert!(!pump.is_null());

            let mut info = D3DX10_IMAGE_INFO::default();
            let mut item_hr: HRESULT = E_FAIL;
            assert_eq!(
                D3DX10GetImageInfoFromMemory(
                    png.as_ptr() as *const c_void,
                    png.len(),
                    pump,
                    &mut info,
                    &mut item_hr
                ),
                S_OK
            );

            let vtbl = *(pump as *const *const *const c_void);
            let get_count: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtbl.add(4));
            let wait_all: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(5));
            assert_eq!(get_count(pump), 1);
            assert_eq!(wait_all(pump), S_OK);
            assert_eq!(get_count(pump), 0);
            assert_eq!(item_hr, S_OK);
            assert_eq!(info.Width, 64);
            assert_eq!(info.Height, 48);
            assert_eq!(info.ImageFileFormat, D3DX10_IFF_PNG);
            assert_eq!(info.Format, DXGI_FORMAT_R8G8B8A8_UNORM);
            assert_eq!(com_call_release(pump), 0);
        }
    }

    #[test]
    fn async_file_loader_roundtrip() {
        unsafe {
            let root = std::env::temp_dir().join(format!(
                "d3dx10_async_loader_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AsyncLoader", &root);
            let tmp = root.join("test.bin");
            let payload = b"hello d3dx10 async file loader";
            std::fs::write(&tmp, payload).unwrap();
            let path_z = b"Q:\\AsyncLoader\\test.bin\0";

            let mut loader: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DX10CreateAsyncFileLoaderA(path_z.as_ptr(), &mut loader), S_OK);
            assert!(!loader.is_null());

            let vtbl = *(loader as *const *const *const c_void);
            let load: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(0));
            let decomp: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut usize) -> HRESULT =
                std::mem::transmute(*vtbl.add(1));
            let destroy: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(2));

            assert_eq!(load(loader), S_OK);
            let mut ptr: *mut c_void = std::ptr::null_mut();
            let mut sz: usize = 0;
            assert_eq!(decomp(loader, &mut ptr, &mut sz), S_OK);
            assert_eq!(sz, payload.len());
            assert_eq!(std::slice::from_raw_parts(ptr as *const u8, sz), payload);
            assert_eq!(destroy(loader), S_OK);
            std::fs::remove_file(&tmp).unwrap();
            std::fs::remove_dir(&root).unwrap();
        }
    }

    #[test]
    fn preprocess_shader_from_memory() {
        unsafe {
            let src = b"#define VAL 42\nfloat f() { return VAL; }\n";
            let mut out: *mut c_void = std::ptr::null_mut();
            let mut err: *mut c_void = std::ptr::null_mut();
            let mut hr_out: HRESULT = E_FAIL;
            assert_eq!(
                D3DX10PreprocessShaderFromMemory(
                    src.as_ptr(),
                    src.len(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut out,
                    &mut err,
                    &mut hr_out
                ),
                S_OK
            );
            assert_eq!(hr_out, S_OK);
            assert!(!out.is_null());
            let obj = out as *mut crate::d3d12::com::Obj<blob::Blob>;
            let txt = String::from_utf8_lossy(&(*obj).inner.0);
            assert!(txt.contains("42"), "preprocessed text: {txt}");
            assert_eq!(com_call_release(out), 0);
        }
    }

    pub(super) fn make_synthetic_pe_with_rcdata(name: &str, payload: &[u8]) -> Vec<u8> {
        let mut pe = vec![0u8; 0x200 + payload.len()];
        // DOS header ("MZ") + e_lfanew = 0x40
        pe[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        pe[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        // PE signature ("PE\0\0")
        pe[0x40..0x44].copy_from_slice(&0x4550u32.to_le_bytes());
        // PE32+ with three data directories. Include the RCDATA payload
        // outside the directory itself in the validated image extent.
        let image_size = pe.len() as u32;
        pe[0x54..0x56].copy_from_slice(&136u16.to_le_bytes());
        pe[0x58..0x5A].copy_from_slice(&0x20Bu16.to_le_bytes());
        pe[0x90..0x94].copy_from_slice(&image_size.to_le_bytes());
        pe[0xC4..0xC8].copy_from_slice(&3u32.to_le_bytes());
        // Resource DataDirectory[2] at 0x58 + 112 + 16 = 0xD8: RVA = 0x100, Size = 0x100
        pe[0xD8..0xDC].copy_from_slice(&0x100u32.to_le_bytes());
        pe[0xDC..0xE0].copy_from_slice(&0x100u32.to_le_bytes());

        // Root resource dir at 0x100: 1 ID entry -> RT_RCDATA (10) -> subdir +0x18
        let root = 0x100usize;
        pe[root + 14..root + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[root + 16..root + 20].copy_from_slice(&10u32.to_le_bytes());
        pe[root + 20..root + 24].copy_from_slice(&(0x8000_0000u32 | 0x18).to_le_bytes());

        // Type subdir at root + 0x18: 1 named entry -> name at +0x58 -> lang subdir +0x30
        let tdir = root + 0x18;
        pe[tdir + 12..tdir + 14].copy_from_slice(&1u16.to_le_bytes());
        pe[tdir + 16..tdir + 20].copy_from_slice(&(0x8000_0000u32 | 0x58).to_le_bytes());
        pe[tdir + 20..tdir + 24].copy_from_slice(&(0x8000_0000u32 | 0x30).to_le_bytes());

        // Lang subdir at root + 0x30: 1 ID entry -> 0x0409 -> data entry at +0x48
        let ldir = root + 0x30;
        pe[ldir + 14..ldir + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[ldir + 16..ldir + 20].copy_from_slice(&0x0409u32.to_le_bytes());
        pe[ldir + 20..ldir + 24].copy_from_slice(&0x48u32.to_le_bytes());

        // Data entry at root + 0x48: data RVA = 0x200, size = payload.len()
        let dent = root + 0x48;
        pe[dent..dent + 4].copy_from_slice(&0x200u32.to_le_bytes());
        pe[dent + 4..dent + 8].copy_from_slice(&(payload.len() as u32).to_le_bytes());

        // Resource name UTF-16 string at root + 0x58
        let utf16: Vec<u16> = name.encode_utf16().collect();
        let npos = root + 0x58;
        pe[npos..npos + 2].copy_from_slice(&(utf16.len() as u16).to_le_bytes());
        for (i, ch) in utf16.iter().enumerate() {
            pe[npos + 2 + i * 2..npos + 4 + i * 2].copy_from_slice(&ch.to_le_bytes());
        }

        // Payload at 0x200
        pe[0x200..0x200 + payload.len()].copy_from_slice(payload);
        pe
    }

    #[test]
    fn async_resource_image_info_queues_safely_on_pump() {
        unsafe {
            let mut png = Vec::new();
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            png.extend_from_slice(&13u32.to_be_bytes());
            png.extend_from_slice(b"IHDR");
            png.extend_from_slice(&96u32.to_be_bytes());
            png.extend_from_slice(&48u32.to_be_bytes());
            png.extend_from_slice(&[8, 6, 0, 0, 0]);
            png.extend_from_slice(&0u32.to_be_bytes());

            let pe = make_synthetic_pe_with_rcdata("TEXIMG", &png);
            let hmod = pe.as_ptr() as *mut c_void;

            let mut pump: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DX10CreateThreadPump(1, 1, &mut pump), S_OK);
            assert!(!pump.is_null());

            let mut info_a = D3DX10_IMAGE_INFO::default();
            let mut hr_a: HRESULT = E_FAIL;
            let mut info_w = D3DX10_IMAGE_INFO::default();
            let mut hr_w: HRESULT = E_FAIL;

            // Submit both ANSI and wide resource info requests with a live thread pump;
            // the async path uses create_async_resource_loader_{a,w} (owning loader)
            // rather than borrowing a temporary Vec<u8> across return.
            assert_eq!(
                D3DX10GetImageInfoFromResourceA(
                    hmod,
                    b"TEXIMG\0".as_ptr(),
                    pump,
                    &mut info_a,
                    &mut hr_a,
                ),
                S_OK
            );
            let res_w: Vec<u16> = "TEXIMG\0".encode_utf16().collect();
            assert_eq!(
                D3DX10GetImageInfoFromResourceW(
                    hmod,
                    res_w.as_ptr(),
                    pump,
                    &mut info_w,
                    &mut hr_w,
                ),
                S_OK
            );

            let vtbl = *(pump as *const *const *const c_void);
            let get_count: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtbl.add(4));
            let wait_all: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(5));
            assert_eq!(get_count(pump), 2);
            assert_eq!(wait_all(pump), S_OK);
            assert_eq!(get_count(pump), 0);
            assert_eq!(hr_a, S_OK);
            assert_eq!(info_a.Width, 96);
            assert_eq!(info_a.Height, 48);
            assert_eq!(info_a.ImageFileFormat, D3DX10_IFF_PNG);
            assert_eq!(hr_w, S_OK);
            assert_eq!(info_w.Width, 96);
            assert_eq!(info_w.Height, 48);
            assert_eq!(info_w.ImageFileFormat, D3DX10_IFF_PNG);
            assert_eq!(com_call_release(pump), 0);
        }
    }

    #[test]
    fn exports_present_in_d3dx10_43_table() {
        let skin: unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT = D3DX10CreateSkinInfo;
        let save: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void, u32) -> HRESULT =
            D3DX10SaveTextureToMemory;
        assert_eq!(crate::lookup("d3dx10_43.dll", "D3DX10CreateSkinInfo"), Some(skin as *const ()));
        assert_eq!(crate::lookup("d3dx10_43.dll", "D3DX10SaveTextureToMemory"), Some(save as *const ()));
        for sym in [
            "D3DXSHMultiply5",
            "D3DXSHMultiply6",
            "D3DX10CheckVersion",
            "D3DX10CreateBlob",
            "D3DX10CompileFromMemory",
            "D3DX10CompileFromFileA",
            "D3DX10CompileFromFileW",
            "D3DX10GetImageInfoFromMemory",
            "D3DX10GetImageInfoFromFileA",
            "D3DX10GetImageInfoFromFileW",
            "D3DX10CreateAsyncMemoryLoader",
            "D3DX10CreateAsyncFileLoaderA",
            "D3DX10CreateAsyncFileLoaderW",
            "D3DX10CreateThreadPump",
            "D3DXMatrixMultiply",
            "D3DXMatrixDeterminant",
            "D3DXMatrixPerspectiveFovLH",
            "D3DXQuaternionSlerp",
            "D3DXFresnelTerm",
            "D3DXCreateMatrixStack",
        ] {
            assert!(crate::lookup("d3dx10_43.dll", sym).is_some(), "missing d3dx10_43.dll!{sym}");
        }
    }
}
