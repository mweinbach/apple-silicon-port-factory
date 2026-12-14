// Ported from Wine 11.23 dlls/d3dx9_43/ & dlls/d3dx9_36/ (LGPL-2.1-or-later)
//! `d3dx9_43.dll`: DirectX 9 D3DX math library (vectors, matrices, quaternions,
//! planes, colors, half-float conversion, Fresnel, spherical harmonics, bounds,
//! `ID3DXMatrixStack`), image header inspection, buffer creation, and SM 1/2/3
//! shader assembly, disassembly, compilation, preprocessing, and `ID3DXConstantTable`.

#![allow(non_camel_case_types, non_snake_case)]

pub(super) mod adjacency;
mod animation_controller;
pub(crate) mod dxt;
mod children;
mod draw_state;
mod render;
pub use render::{D3DXCreateRenderToEnvMap, D3DXCreateRenderToSurface};
// @exports D3DXCreateRenderToEnvMap D3DXCreateRenderToSurface
mod font;
pub use font::{D3DXCreateFontA, D3DXCreateFontW, D3DXCreateFontIndirectA, D3DXCreateFontIndirectW};
// @exports D3DXCreateFontA D3DXCreateFontW D3DXCreateFontIndirectA D3DXCreateFontIndirectW
mod sprite;
pub use sprite::D3DXCreateSprite;
// @exports D3DXCreateSprite
mod line;
pub use line::D3DXCreateLine;
// @exports D3DXCreateLine
pub(super) mod fragments;
pub(super) mod effects;
pub use effects::{
    D3DXCreateEffectCompiler,
    D3DXCreateEffectCompilerFromFileA,
    D3DXCreateEffectCompilerFromFileW,
    D3DXCreateEffectCompilerFromResourceA,
    D3DXCreateEffectCompilerFromResourceW,
    D3DXCreateEffectPool,
    D3DXDisassembleEffect,
};
// @exports D3DXCreateEffectCompiler D3DXCreateEffectCompilerFromFileA D3DXCreateEffectCompilerFromFileW
// @exports D3DXCreateEffectCompilerFromResourceA D3DXCreateEffectCompilerFromResourceW D3DXCreateEffectPool
// @exports D3DXDisassembleEffect
pub use effects::sdk43::{
    D3DXCreateEffect,
    D3DXCreateEffectEx,
    D3DXCreateEffectFromFileA,
    D3DXCreateEffectFromFileExA,
    D3DXCreateEffectFromFileExW,
    D3DXCreateEffectFromFileW,
    D3DXCreateEffectFromResourceA,
    D3DXCreateEffectFromResourceExA,
    D3DXCreateEffectFromResourceExW,
    D3DXCreateEffectFromResourceW,
};
// @exports D3DXCreateEffect D3DXCreateEffectEx D3DXCreateEffectFromFileA
// @exports D3DXCreateEffectFromFileExA D3DXCreateEffectFromFileExW D3DXCreateEffectFromFileW
// @exports D3DXCreateEffectFromResourceA D3DXCreateEffectFromResourceExA D3DXCreateEffectFromResourceExW
// @exports D3DXCreateEffectFromResourceW
mod tx;
pub use tx::{D3DXCreateTextureShader, D3DXFillTextureTX, D3DXFillCubeTextureTX, D3DXFillVolumeTextureTX};
// @exports D3DXCreateTextureShader D3DXFillTextureTX D3DXFillCubeTextureTX D3DXFillVolumeTextureTX
mod fill;
pub use animation_controller::D3DXCreateAnimationController;
// @exports D3DXCreateAnimationController
mod filter;
pub use filter::D3DXFilterTexture;
// @exports D3DXFilterTexture
mod frame;
pub use frame::{
    D3DXFrameAppendChild, D3DXFrameCalculateBoundingSphere, D3DXFrameDestroy, D3DXFrameFind,
    D3DXFrameNumNamedMatrices, D3DXFrameRegisterNamedMatrices,
};
// @exports D3DXFrameAppendChild D3DXFrameCalculateBoundingSphere D3DXFrameDestroy
// @exports D3DXFrameFind D3DXFrameNumNamedMatrices D3DXFrameRegisterNamedMatrices
pub(crate) mod image;
mod compressed_animation;
use compressed_animation::create_compressed;
mod keyframes;
use keyframes::create_keyframes;
mod prt;
pub use prt::{D3DXSHPRTCompSplitMeshSC, D3DXSHPRTCompSuperCluster};
// @exports D3DXSHPRTCompSplitMeshSC D3DXSHPRTCompSuperCluster
pub use prt::{
    D3DXCreatePRTCompBuffer, D3DXCreatePRTEngine, D3DXSavePRTBufferToFileA,
    D3DXSavePRTBufferToFileW, D3DXLoadPRTBufferFromFileA, D3DXLoadPRTBufferFromFileW,
    D3DXSavePRTCompBufferToFileA, D3DXSavePRTCompBufferToFileW, D3DXLoadPRTCompBufferFromFileA,
    D3DXLoadPRTCompBufferFromFileW,
};
// @exports D3DXCreatePRTCompBuffer D3DXCreatePRTEngine D3DXSavePRTBufferToFileA D3DXSavePRTBufferToFileW D3DXLoadPRTBufferFromFileA D3DXLoadPRTBufferFromFileW D3DXSavePRTCompBufferToFileA D3DXSavePRTCompBufferToFileW D3DXLoadPRTCompBufferFromFileA D3DXLoadPRTCompBufferFromFileW
mod requirements;
pub(crate) mod math;
mod mesh;
mod gutter;
mod xfile;
pub use xfile::D3DXFileCreate;
// @exports D3DXFileCreate
mod xmesh;
mod xsave;
pub use xsave::{D3DXSaveMeshToXA, D3DXSaveMeshToXW, D3DXSaveMeshHierarchyToFileA, D3DXSaveMeshHierarchyToFileW};
// @exports D3DXSaveMeshToXA D3DXSaveMeshToXW D3DXSaveMeshHierarchyToFileA D3DXSaveMeshHierarchyToFileW
pub use xmesh::{
    D3DXLoadMeshFromXA, D3DXLoadMeshFromXInMemory, D3DXLoadMeshFromXResource, D3DXLoadMeshFromXW,
    D3DXLoadMeshFromXof, D3DXLoadPatchMeshFromXof, D3DXLoadSkinMeshFromXof,
};
// @exports D3DXLoadMeshFromXA D3DXLoadMeshFromXInMemory D3DXLoadMeshFromXResource D3DXLoadMeshFromXW
// @exports D3DXLoadMeshFromXof D3DXLoadPatchMeshFromXof D3DXLoadSkinMeshFromXof
mod xanimation;
mod xhierarchy;
pub use xhierarchy::{
    D3DXLoadMeshHierarchyFromXA, D3DXLoadMeshHierarchyFromXInMemory, D3DXLoadMeshHierarchyFromXW,
};
// @exports D3DXLoadMeshHierarchyFromXA D3DXLoadMeshHierarchyFromXInMemory D3DXLoadMeshHierarchyFromXW
mod mesh_cpu;
pub use mesh_cpu::D3DXValidPatchMesh;
// @exports D3DXValidPatchMesh
mod mesh_clean;
pub use mesh_clean::D3DXCleanMesh;
// @exports D3DXCleanMesh
mod mesh_parts;
pub use mesh_parts::{D3DXConcatenateMeshes, D3DXSplitMesh};
// @exports D3DXConcatenateMeshes D3DXSplitMesh
pub(super) mod mesh_object;
pub use mesh_object::{D3DXCreateMesh, D3DXCreateMeshFVF};
// @exports D3DXCreateMesh D3DXCreateMeshFVF
mod primitives;
pub use primitives::D3DXCreateTeapot;
// @exports D3DXCreateTeapot
pub(crate) mod sh_high;
pub(super) mod sh_project;
pub use sh_project::D3DXSHProjectCubeMap;
// @exports D3DXSHProjectCubeMap
mod atlas_pack;
use atlas_pack::{create_atlas, pack, partition_atlas};
mod imt;
pub use imt::{
    D3DXComputeIMTFromPerTexelSignal, D3DXComputeIMTFromPerVertexSignal, D3DXComputeIMTFromTexture,
};
// @exports D3DXComputeIMTFromPerTexelSignal D3DXComputeIMTFromPerVertexSignal D3DXComputeIMTFromTexture
use imt::compute_imt_from_signal;
mod simplify;
pub use simplify::{D3DXCreatePMeshFromStream, D3DXCreateSPMesh, D3DXGeneratePMesh, D3DXSimplifyMesh};
// @exports D3DXCreatePMeshFromStream D3DXCreateSPMesh D3DXGeneratePMesh D3DXSimplifyMesh
mod patch_object;
pub use patch_object::{
    D3DXCreateNPatchMesh, D3DXCreatePatchMesh,
};
// @exports D3DXCreateNPatchMesh D3DXCreatePatchMesh
mod tessellate;
use tessellate::tessellate_npatches;
pub use tessellate::{
    D3DXTessellateRectPatch, D3DXTessellateTriPatch,
};
// @exports D3DXTessellateRectPatch D3DXTessellateTriPatch
mod tangent;
pub use tangent::{
    D3DXComputeTangent, D3DXComputeTangentFrame, D3DXComputeTangentFrameEx,
};
// @exports D3DXComputeTangent D3DXComputeTangentFrame D3DXComputeTangentFrameEx
pub(super) mod normal_map;
mod radiance;
mod mesh_weld;
pub use mesh_weld::D3DXWeldVertices;
// @exports D3DXWeldVertices
mod mesh_strip;
pub use mesh_strip::{
    D3DXConvertMeshSubsetToSingleStrip, D3DXConvertMeshSubsetToStrips,
};
// @exports D3DXConvertMeshSubsetToSingleStrip D3DXConvertMeshSubsetToStrips
pub(super) mod skin;
pub use skin::{D3DXCreateSkinInfo, D3DXCreateSkinInfoFVF, D3DXCreateSkinInfoFromBlendedMesh};
// @exports D3DXCreateSkinInfo D3DXCreateSkinInfoFVF D3DXCreateSkinInfoFromBlendedMesh
pub(super) mod surface_load;
pub use surface_load::{
    D3DXLoadSurfaceFromFileA, D3DXLoadSurfaceFromFileInMemory, D3DXLoadSurfaceFromFileW,
    D3DXLoadSurfaceFromMemory, D3DXLoadSurfaceFromResourceA, D3DXLoadSurfaceFromResourceW,
    D3DXLoadSurfaceFromSurface,
};
// @exports D3DXLoadSurfaceFromFileA D3DXLoadSurfaceFromFileInMemory D3DXLoadSurfaceFromFileW
// @exports D3DXLoadSurfaceFromMemory D3DXLoadSurfaceFromResourceA D3DXLoadSurfaceFromResourceW
// @exports D3DXLoadSurfaceFromSurface
mod file_save;
pub use file_save::{
    D3DXSaveSurfaceToFileA, D3DXSaveSurfaceToFileW, D3DXSaveTextureToFileA, D3DXSaveTextureToFileW,
    D3DXSaveVolumeToFileA, D3DXSaveVolumeToFileW,
};
// @exports D3DXSaveSurfaceToFileA D3DXSaveSurfaceToFileW D3DXSaveTextureToFileA D3DXSaveTextureToFileW
// @exports D3DXSaveVolumeToFileA D3DXSaveVolumeToFileW
mod surface_save;
pub use surface_save::{D3DXSaveSurfaceToFileInMemory, D3DXSaveTextureToFileInMemory};
// @exports D3DXSaveSurfaceToFileInMemory D3DXSaveTextureToFileInMemory
mod texture_load;
pub use texture_load::{
    D3DXCreateCubeTextureFromFileA, D3DXCreateCubeTextureFromFileExA,
    D3DXCreateCubeTextureFromFileExW, D3DXCreateCubeTextureFromFileInMemory,
    D3DXCreateCubeTextureFromFileInMemoryEx, D3DXCreateCubeTextureFromFileW,
    D3DXCreateCubeTextureFromResourceA, D3DXCreateCubeTextureFromResourceExA,
    D3DXCreateCubeTextureFromResourceExW, D3DXCreateCubeTextureFromResourceW,
    D3DXCreateTextureFromFileA, D3DXCreateTextureFromFileExA, D3DXCreateTextureFromFileExW,
    D3DXCreateTextureFromFileInMemory, D3DXCreateTextureFromFileInMemoryEx,
    D3DXCreateTextureFromFileW, D3DXCreateTextureFromResourceA, D3DXCreateTextureFromResourceExA,
    D3DXCreateTextureFromResourceExW, D3DXCreateTextureFromResourceW,
    D3DXCreateVolumeTextureFromFileA, D3DXCreateVolumeTextureFromFileExA,
    D3DXCreateVolumeTextureFromFileExW, D3DXCreateVolumeTextureFromFileInMemory,
    D3DXCreateVolumeTextureFromFileInMemoryEx, D3DXCreateVolumeTextureFromFileW,
    D3DXCreateVolumeTextureFromResourceA, D3DXCreateVolumeTextureFromResourceExA,
    D3DXCreateVolumeTextureFromResourceExW, D3DXCreateVolumeTextureFromResourceW,
};
// @exports D3DXCreateCubeTextureFromFileA D3DXCreateCubeTextureFromFileExA D3DXCreateCubeTextureFromFileExW
// @exports D3DXCreateCubeTextureFromFileInMemory D3DXCreateCubeTextureFromFileInMemoryEx
// @exports D3DXCreateCubeTextureFromFileW D3DXCreateCubeTextureFromResourceA
// @exports D3DXCreateCubeTextureFromResourceExA D3DXCreateCubeTextureFromResourceExW
// @exports D3DXCreateCubeTextureFromResourceW D3DXCreateTextureFromFileA D3DXCreateTextureFromFileExA
// @exports D3DXCreateTextureFromFileExW D3DXCreateTextureFromFileInMemory
// @exports D3DXCreateTextureFromFileInMemoryEx D3DXCreateTextureFromFileW D3DXCreateTextureFromResourceA
// @exports D3DXCreateTextureFromResourceExA D3DXCreateTextureFromResourceExW D3DXCreateTextureFromResourceW
// @exports D3DXCreateVolumeTextureFromFileA D3DXCreateVolumeTextureFromFileExA
// @exports D3DXCreateVolumeTextureFromFileExW D3DXCreateVolumeTextureFromFileInMemory
// @exports D3DXCreateVolumeTextureFromFileInMemoryEx D3DXCreateVolumeTextureFromFileW
// @exports D3DXCreateVolumeTextureFromResourceA D3DXCreateVolumeTextureFromResourceExA
// @exports D3DXCreateVolumeTextureFromResourceExW D3DXCreateVolumeTextureFromResourceW
pub(super) mod volume_load;
pub use volume_load::{
    D3DBOX, D3DXLoadVolumeFromFileA, D3DXLoadVolumeFromFileInMemory, D3DXLoadVolumeFromFileW,
    D3DXLoadVolumeFromMemory, D3DXLoadVolumeFromResourceA, D3DXLoadVolumeFromResourceW,
    D3DXLoadVolumeFromVolume, D3DXSaveVolumeToFileInMemory,
};
// @exports D3DXLoadVolumeFromFileA D3DXLoadVolumeFromFileInMemory D3DXLoadVolumeFromFileW
// @exports D3DXLoadVolumeFromMemory D3DXLoadVolumeFromResourceA D3DXLoadVolumeFromResourceW
// @exports D3DXLoadVolumeFromVolume D3DXSaveVolumeToFileInMemory
pub(crate) mod shader;

use crate::com::write_null_out;
use crate::d3d12::blob;
use crate::misc::d3d9::D3DVERTEXELEMENT9;
use crate::types::{BOOL, FALSE, HRESULT, S_OK, TRUE};
use image::{D3DERR_INVALIDCALL, D3DXIMAGE_INFO};
use surface_load::{FileSource, Name};
use math::{D3DVIEWPORT9, D3DXCOLOR, D3DXFLOAT16, D3DXMATRIX, D3DXPLANE, D3DXQUATERNION, D3DXVECTOR2, D3DXVECTOR3, D3DXVECTOR4};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

static DEBUG_MUTE: AtomicBool = AtomicBool::new(false);

pub static ORDINALS: &[(u16, &str)] = &[];

/// Check the entire guest array before a read or write. A null base is
/// accepted only for a zero-length range. Callers may require stricter rules.
pub(super) fn checked_range<T>(ptr: *const T, count: usize, write: bool) -> Result<(), HRESULT> {
    let bytes = count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or(D3DERR_INVALIDCALL)?;
    if bytes != 0 && (ptr.is_null() || crate::kernel32::memory::inaccessible(ptr as usize, bytes, write).is_some()) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(())
}

/// Look up a method of a caller-owned COM object. No vtable or object
/// references escape into the guest callback. The address must still be
/// invoked through the Win64 dispatcher for the specific method signature.
pub(super) unsafe fn checked_method(object: *mut c_void, slot: usize) -> Result<usize, HRESULT> {
    use crate::kernel32::memory::inaccessible;
    use std::mem::size_of;
    if object.is_null() || inaccessible(object as usize, size_of::<usize>(), false).is_some() {
        return Err(D3DERR_INVALIDCALL);
    }
    let table = object.cast::<*const usize>().read_unaligned();
    let bytes = slot.checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<usize>()))
        .ok_or(D3DERR_INVALIDCALL)?;
    if table.is_null() || inaccessible(table as usize, bytes, false).is_some() {
        return Err(D3DERR_INVALIDCALL);
    }
    let entry = table.add(slot).read_unaligned();
    if entry == 0 || inaccessible(entry, 1, false).is_some() || crate::is_unregistered_host_text(entry) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(entry)
}

// ============================================================================
// Float-Bridged Exports (Win64 XMM ABI exact on aarch64)
// ============================================================================

unsafe extern "win64" fn d3dx_compute_normal_map_impl(
    dst: *mut c_void,
    src: *mut c_void,
    palette: *const [u8; 4],
    flags: u32,
    channel: u32,
    amplitude: f32,
) -> HRESULT {
    normal_map::compute(dst, src, palette, flags, channel, amplitude)
}
crate::win64_bridge!(fn d3dx_compute_normal_map_impl(*mut c_void, *mut c_void, *const [u8; 4], u32, u32, f32) -> HRESULT);

unsafe extern "win64" fn d3dx_create_texture_gutter_helper_impl(
    width: u32,
    height: u32,
    mesh: *mut c_void,
    gutter_size: f32,
    out: *mut *mut c_void,
) -> HRESULT {
    gutter::create(width, height, mesh, gutter_size, out)
}
crate::win64_bridge!(fn d3dx_create_texture_gutter_helper_impl(u32, u32, *mut c_void, f32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn d3dx_create_box_impl(
    device: *mut c_void,
    width: f32,
    height: f32,
    depth: f32,
    out: *mut *mut c_void,
    adjacency: *mut *mut c_void,
) -> HRESULT {
    primitives::create_box(device, width, height, depth, out, adjacency)
}
crate::win64_bridge!(fn d3dx_create_box_impl(*mut c_void, f32, f32, f32, *mut *mut c_void, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn d3dx_create_cylinder_impl(
    device: *mut c_void,
    radius1: f32,
    radius2: f32,
    length: f32,
    slices: u32,
    stacks: u32,
    out: *mut *mut c_void,
    adjacency: *mut *mut c_void,
) -> HRESULT {
    primitives::create_cylinder(device, radius1, radius2, length, slices, stacks, out, adjacency)
}
crate::win64_bridge!(fn d3dx_create_cylinder_impl(*mut c_void, f32, f32, f32, u32, u32, *mut *mut c_void, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn d3dx_create_polygon_impl(
    device: *mut c_void,
    length: f32,
    sides: u32,
    out: *mut *mut c_void,
    adjacency: *mut *mut c_void,
) -> HRESULT {
    primitives::create_polygon(device, length, sides, out, adjacency)
}
crate::win64_bridge!(fn d3dx_create_polygon_impl(*mut c_void, f32, u32, *mut *mut c_void, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn d3dx_create_sphere_impl(
    device: *mut c_void,
    radius: f32,
    slices: u32,
    stacks: u32,
    out: *mut *mut c_void,
    adjacency: *mut *mut c_void,
) -> HRESULT {
    primitives::create_sphere(device, radius, slices, stacks, out, adjacency)
}
crate::win64_bridge!(fn d3dx_create_sphere_impl(*mut c_void, f32, u32, u32, *mut *mut c_void, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn d3dx_create_text_a_impl(
    device: *mut c_void,
    dc: usize,
    text: *const u8,
    deviation: f32,
    extrusion: f32,
    out: *mut *mut c_void,
    adjacency: *mut *mut c_void,
    metrics: *mut [f32; 6],
) -> HRESULT {
    primitives::create_text::<false>(device, dc, text.cast(), deviation, extrusion, out, adjacency, metrics)
}
crate::win64_bridge!(fn d3dx_create_text_a_impl(*mut c_void, usize, *const u8, f32, f32, *mut *mut c_void, *mut *mut c_void, *mut [f32; 6]) -> HRESULT);

unsafe extern "win64" fn d3dx_create_text_w_impl(
    device: *mut c_void,
    dc: usize,
    text: *const u16,
    deviation: f32,
    extrusion: f32,
    out: *mut *mut c_void,
    adjacency: *mut *mut c_void,
    metrics: *mut [f32; 6],
) -> HRESULT {
    primitives::create_text::<true>(device, dc, text.cast(), deviation, extrusion, out, adjacency, metrics)
}
crate::win64_bridge!(fn d3dx_create_text_w_impl(*mut c_void, usize, *const u16, f32, f32, *mut *mut c_void, *mut *mut c_void, *mut [f32; 6]) -> HRESULT);

unsafe extern "win64" fn d3dx_create_torus_impl(
    device: *mut c_void,
    inner: f32,
    outer: f32,
    sides: u32,
    rings: u32,
    out: *mut *mut c_void,
    adjacency: *mut *mut c_void,
) -> HRESULT {
    primitives::create_torus(device, inner, outer, sides, rings, out, adjacency)
}
crate::win64_bridge!(fn d3dx_create_torus_impl(*mut c_void, f32, f32, u32, u32, *mut *mut c_void, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn d3dx_color_adjust_contrast_impl(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    math::color_adjust_contrast(out, c, s)
}
crate::win64_bridge!(fn d3dx_color_adjust_contrast_impl(*mut D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn d3dx_color_adjust_saturation_impl(
    out: *mut D3DXCOLOR,
    c: *const D3DXCOLOR,
    s: f32,
) -> *mut D3DXCOLOR {
    math::color_adjust_saturation(out, c, s)
}
crate::win64_bridge!(fn d3dx_color_adjust_saturation_impl(*mut D3DXCOLOR, *const D3DXCOLOR, f32) -> *mut D3DXCOLOR);

unsafe extern "win64" fn d3dx_fresnel_term_impl(costheta: f32, refractionindex: f32) -> f32 {
    math::fresnel_term(costheta, refractionindex)
}
crate::win64_bridge!(fn d3dx_fresnel_term_impl(f32, f32) -> f32);

unsafe extern "win64" fn d3dx_matrix_affine_transformation_impl(
    out: *mut D3DXMATRIX,
    scaling: f32,
    rotationcenter: *const D3DXVECTOR3,
    rotation: *const D3DXQUATERNION,
    translation: *const D3DXVECTOR3,
) -> *mut D3DXMATRIX {
    math::matrix_affine_transformation(out, scaling, rotationcenter, rotation, translation)
}
crate::win64_bridge!(fn d3dx_matrix_affine_transformation_impl(*mut D3DXMATRIX, f32, *const D3DXVECTOR3, *const D3DXQUATERNION, *const D3DXVECTOR3) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_affine_transformation_2d_impl(
    out: *mut D3DXMATRIX,
    scaling: f32,
    rotationcenter: *const D3DXVECTOR2,
    rotation: f32,
    translation: *const D3DXVECTOR2,
) -> *mut D3DXMATRIX {
    math::matrix_affine_transformation_2d(out, scaling, rotationcenter, rotation, translation)
}
crate::win64_bridge!(fn d3dx_matrix_affine_transformation_2d_impl(*mut D3DXMATRIX, f32, *const D3DXVECTOR2, f32, *const D3DXVECTOR2) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_determinant_impl(pm: *const D3DXMATRIX) -> f32 {
    math::matrix_determinant(pm)
}
crate::win64_bridge!(fn d3dx_matrix_determinant_impl(*const D3DXMATRIX) -> f32);

unsafe extern "win64" fn d3dx_matrix_ortho_lh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_lh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx_matrix_ortho_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_ortho_rh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_ortho_rh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx_matrix_ortho_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_ortho_off_center_lh_impl(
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
crate::win64_bridge!(fn d3dx_matrix_ortho_off_center_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_ortho_off_center_rh_impl(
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
crate::win64_bridge!(fn d3dx_matrix_ortho_off_center_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_perspective_fov_lh_impl(
    out: *mut D3DXMATRIX,
    fovy: f32,
    aspect: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_fov_lh(out, fovy, aspect, zn, zf)
}
crate::win64_bridge!(fn d3dx_matrix_perspective_fov_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_perspective_fov_rh_impl(
    out: *mut D3DXMATRIX,
    fovy: f32,
    aspect: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_fov_rh(out, fovy, aspect, zn, zf)
}
crate::win64_bridge!(fn d3dx_matrix_perspective_fov_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_perspective_lh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_lh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx_matrix_perspective_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_perspective_rh_impl(
    out: *mut D3DXMATRIX,
    w: f32,
    h: f32,
    zn: f32,
    zf: f32,
) -> *mut D3DXMATRIX {
    math::matrix_perspective_rh(out, w, h, zn, zf)
}
crate::win64_bridge!(fn d3dx_matrix_perspective_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_perspective_off_center_lh_impl(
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
crate::win64_bridge!(fn d3dx_matrix_perspective_off_center_lh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_perspective_off_center_rh_impl(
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
crate::win64_bridge!(fn d3dx_matrix_perspective_off_center_rh_impl(*mut D3DXMATRIX, f32, f32, f32, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_rotation_axis_impl(
    out: *mut D3DXMATRIX,
    v: *const D3DXVECTOR3,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_axis(out, v, angle)
}
crate::win64_bridge!(fn d3dx_matrix_rotation_axis_impl(*mut D3DXMATRIX, *const D3DXVECTOR3, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_rotation_x_impl(
    out: *mut D3DXMATRIX,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_x(out, angle)
}
crate::win64_bridge!(fn d3dx_matrix_rotation_x_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_rotation_y_impl(
    out: *mut D3DXMATRIX,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_y(out, angle)
}
crate::win64_bridge!(fn d3dx_matrix_rotation_y_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_rotation_z_impl(
    out: *mut D3DXMATRIX,
    angle: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_z(out, angle)
}
crate::win64_bridge!(fn d3dx_matrix_rotation_z_impl(*mut D3DXMATRIX, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_rotation_yaw_pitch_roll_impl(
    out: *mut D3DXMATRIX,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> *mut D3DXMATRIX {
    math::matrix_rotation_yaw_pitch_roll(out, yaw, pitch, roll)
}
crate::win64_bridge!(fn d3dx_matrix_rotation_yaw_pitch_roll_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_scaling_impl(
    out: *mut D3DXMATRIX,
    sx: f32,
    sy: f32,
    sz: f32,
) -> *mut D3DXMATRIX {
    math::matrix_scaling(out, sx, sy, sz)
}
crate::win64_bridge!(fn d3dx_matrix_scaling_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_transformation_2d_impl(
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
crate::win64_bridge!(fn d3dx_matrix_transformation_2d_impl(*mut D3DXMATRIX, *const D3DXVECTOR2, f32, *const D3DXVECTOR2, *const D3DXVECTOR2, f32, *const D3DXVECTOR2) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_matrix_translation_impl(
    out: *mut D3DXMATRIX,
    x: f32,
    y: f32,
    z: f32,
) -> *mut D3DXMATRIX {
    math::matrix_translation(out, x, y, z)
}
crate::win64_bridge!(fn d3dx_matrix_translation_impl(*mut D3DXMATRIX, f32, f32, f32) -> *mut D3DXMATRIX);

unsafe extern "win64" fn d3dx_quaternion_barycentric_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    q3: *const D3DXQUATERNION,
    f: f32,
    g: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_barycentric(out, q1, q2, q3, f, g)
}
crate::win64_bridge!(fn d3dx_quaternion_barycentric_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx_quaternion_rotation_axis_impl(
    out: *mut D3DXQUATERNION,
    v: *const D3DXVECTOR3,
    angle: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_axis(out, v, angle)
}
crate::win64_bridge!(fn d3dx_quaternion_rotation_axis_impl(*mut D3DXQUATERNION, *const D3DXVECTOR3, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx_quaternion_rotation_yaw_pitch_roll_impl(
    out: *mut D3DXQUATERNION,
    yaw: f32,
    pitch: f32,
    roll: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_rotation_yaw_pitch_roll(out, yaw, pitch, roll)
}
crate::win64_bridge!(fn d3dx_quaternion_rotation_yaw_pitch_roll_impl(*mut D3DXQUATERNION, f32, f32, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx_quaternion_slerp_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    q2: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_slerp(out, q1, q2, t)
}
crate::win64_bridge!(fn d3dx_quaternion_slerp_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx_quaternion_squad_impl(
    out: *mut D3DXQUATERNION,
    q1: *const D3DXQUATERNION,
    a: *const D3DXQUATERNION,
    b: *const D3DXQUATERNION,
    c: *const D3DXQUATERNION,
    t: f32,
) -> *mut D3DXQUATERNION {
    math::quaternion_squad(out, q1, a, b, c, t)
}
crate::win64_bridge!(fn d3dx_quaternion_squad_impl(*mut D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, *const D3DXQUATERNION, f32) -> *mut D3DXQUATERNION);

unsafe extern "win64" fn d3dx_vec2_barycentric_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    v3: *const D3DXVECTOR2,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn d3dx_vec2_barycentric_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx_vec2_catmull_rom_impl(
    out: *mut D3DXVECTOR2,
    v0: *const D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    v3: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn d3dx_vec2_catmull_rom_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx_vec2_hermite_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    t1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    t2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn d3dx_vec2_hermite_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx_vec2_lerp_impl(
    out: *mut D3DXVECTOR2,
    v1: *const D3DXVECTOR2,
    v2: *const D3DXVECTOR2,
    s: f32,
) -> *mut D3DXVECTOR2 {
    math::vec2_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn d3dx_vec2_lerp_impl(*mut D3DXVECTOR2, *const D3DXVECTOR2, *const D3DXVECTOR2, f32) -> *mut D3DXVECTOR2);

unsafe extern "win64" fn d3dx_vec3_barycentric_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn d3dx_vec3_barycentric_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx_vec3_catmull_rom_impl(
    out: *mut D3DXVECTOR3,
    v0: *const D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    v3: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn d3dx_vec3_catmull_rom_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx_vec3_hermite_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    t1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    t2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn d3dx_vec3_hermite_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx_vec3_lerp_impl(
    out: *mut D3DXVECTOR3,
    v1: *const D3DXVECTOR3,
    v2: *const D3DXVECTOR3,
    s: f32,
) -> *mut D3DXVECTOR3 {
    math::vec3_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn d3dx_vec3_lerp_impl(*mut D3DXVECTOR3, *const D3DXVECTOR3, *const D3DXVECTOR3, f32) -> *mut D3DXVECTOR3);

unsafe extern "win64" fn d3dx_vec4_barycentric_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
    f: f32,
    g: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_barycentric(out, v1, v2, v3, f, g)
}
crate::win64_bridge!(fn d3dx_vec4_barycentric_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx_vec4_catmull_rom_impl(
    out: *mut D3DXVECTOR4,
    v0: *const D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    v3: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_catmull_rom(out, v0, v1, v2, v3, s)
}
crate::win64_bridge!(fn d3dx_vec4_catmull_rom_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx_vec4_hermite_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    t1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    t2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_hermite(out, v1, t1, v2, t2, s)
}
crate::win64_bridge!(fn d3dx_vec4_hermite_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx_vec4_lerp_impl(
    out: *mut D3DXVECTOR4,
    v1: *const D3DXVECTOR4,
    v2: *const D3DXVECTOR4,
    s: f32,
) -> *mut D3DXVECTOR4 {
    math::vec4_lerp(out, v1, v2, s)
}
crate::win64_bridge!(fn d3dx_vec4_lerp_impl(*mut D3DXVECTOR4, *const D3DXVECTOR4, *const D3DXVECTOR4, f32) -> *mut D3DXVECTOR4);

unsafe extern "win64" fn d3dx_sh_dot_impl(order: u32, a: *const f32, b: *const f32) -> f32 {
    math::sh_dot(order, a, b)
}
crate::win64_bridge!(fn d3dx_sh_dot_impl(u32, *const f32, *const f32) -> f32);

unsafe extern "win64" fn d3dx_sh_scale_impl(
    out: *mut f32,
    order: u32,
    a: *const f32,
    scale: f32,
) -> *mut f32 {
    math::sh_scale(out, order, a, scale)
}
crate::win64_bridge!(fn d3dx_sh_scale_impl(*mut f32, u32, *const f32, f32) -> *mut f32);

unsafe extern "win64" fn d3dx_sh_eval_directional_light_impl(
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
crate::win64_bridge!(fn d3dx_sh_eval_directional_light_impl(u32, *const D3DXVECTOR3, f32, f32, f32, *mut f32, *mut f32, *mut f32) -> HRESULT);

unsafe extern "win64" fn d3dx_sh_eval_cone_light_impl(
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
crate::win64_bridge!(fn d3dx_sh_eval_cone_light_impl(u32, *const D3DXVECTOR3, f32, f32, f32, f32, *mut f32, *mut f32, *mut f32) -> HRESULT);

unsafe extern "win64" fn d3dx_sh_eval_spherical_light_impl(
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
crate::win64_bridge!(fn d3dx_sh_eval_spherical_light_impl(u32, *const D3DXVECTOR3, f32, f32, f32, f32, *mut f32, *mut f32, *mut f32) -> HRESULT);

unsafe extern "win64" fn d3dx_sh_rotate_z_impl(
    out: *mut f32,
    order: u32,
    angle: f32,
    inp: *const f32,
) -> *mut f32 {
    math::sh_rotate_z(out, order, angle, inp)
}
crate::win64_bridge!(fn d3dx_sh_rotate_z_impl(*mut f32, u32, f32, *const f32) -> *mut f32);

unsafe extern "win64" fn d3dx_sphere_bound_probe_impl(
    center: *const D3DXVECTOR3,
    radius: f32,
    ray_pos: *const D3DXVECTOR3,
    ray_dir: *const D3DXVECTOR3,
) -> BOOL {
    math::sphere_bound_probe(center, radius, ray_pos, ray_dir)
}
crate::win64_bridge!(fn d3dx_sphere_bound_probe_impl(*const D3DXVECTOR3, f32, *const D3DXVECTOR3, *const D3DXVECTOR3) -> BOOL);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "D3DXComputeIMTFromSignal", ptr: crate::Ptr(crate::bridge_entry!(compute_imt_from_signal)) },
    crate::Export { name: "D3DXComputeNormalMap", ptr: crate::Ptr(crate::bridge_entry!(d3dx_compute_normal_map_impl)) },
    crate::Export { name: "D3DXTessellateNPatches", ptr: crate::Ptr(crate::bridge_entry!(tessellate_npatches)) },
    crate::Export { name: "D3DXCreateTextureGutterHelper", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_texture_gutter_helper_impl)) },
    crate::Export { name: "D3DXUVAtlasCreate", ptr: crate::Ptr(crate::bridge_entry!(create_atlas)) },
    crate::Export { name: "D3DXUVAtlasPartition", ptr: crate::Ptr(crate::bridge_entry!(partition_atlas)) },
    crate::Export { name: "D3DXUVAtlasPack", ptr: crate::Ptr(crate::bridge_entry!(pack)) },
    crate::Export { name: "D3DXCreateBox", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_box_impl)) },
    crate::Export { name: "D3DXCreateCylinder", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_cylinder_impl)) },
    crate::Export { name: "D3DXCreatePolygon", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_polygon_impl)) },
    crate::Export { name: "D3DXCreateSphere", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_sphere_impl)) },
    crate::Export { name: "D3DXCreateTextA", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_text_a_impl)) },
    crate::Export { name: "D3DXCreateTextW", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_text_w_impl)) },
    crate::Export { name: "D3DXCreateTorus", ptr: crate::Ptr(crate::bridge_entry!(d3dx_create_torus_impl)) },
    crate::Export { name: "D3DXCreateCompressedAnimationSet", ptr: crate::Ptr(crate::bridge_entry!(create_compressed)) },
    crate::Export { name: "D3DXCreateKeyframedAnimationSet", ptr: crate::Ptr(crate::bridge_entry!(create_keyframes)) },
    crate::Export { name: "D3DXColorAdjustContrast", ptr: crate::Ptr(crate::bridge_entry!(d3dx_color_adjust_contrast_impl)) },
    crate::Export { name: "D3DXColorAdjustSaturation", ptr: crate::Ptr(crate::bridge_entry!(d3dx_color_adjust_saturation_impl)) },
    crate::Export { name: "D3DXFresnelTerm", ptr: crate::Ptr(crate::bridge_entry!(d3dx_fresnel_term_impl)) },
    crate::Export { name: "D3DXMatrixAffineTransformation", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_affine_transformation_impl)) },
    crate::Export { name: "D3DXMatrixAffineTransformation2D", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_affine_transformation_2d_impl)) },
    crate::Export { name: "D3DXMatrixDeterminant", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_determinant_impl)) },
    crate::Export { name: "D3DXMatrixOrthoLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_ortho_lh_impl)) },
    crate::Export { name: "D3DXMatrixOrthoRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_ortho_rh_impl)) },
    crate::Export { name: "D3DXMatrixOrthoOffCenterLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_ortho_off_center_lh_impl)) },
    crate::Export { name: "D3DXMatrixOrthoOffCenterRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_ortho_off_center_rh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveFovLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_perspective_fov_lh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveFovRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_perspective_fov_rh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_perspective_lh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_perspective_rh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveOffCenterLH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_perspective_off_center_lh_impl)) },
    crate::Export { name: "D3DXMatrixPerspectiveOffCenterRH", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_perspective_off_center_rh_impl)) },
    crate::Export { name: "D3DXMatrixRotationAxis", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_rotation_axis_impl)) },
    crate::Export { name: "D3DXMatrixRotationX", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_rotation_x_impl)) },
    crate::Export { name: "D3DXMatrixRotationY", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_rotation_y_impl)) },
    crate::Export { name: "D3DXMatrixRotationZ", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_rotation_z_impl)) },
    crate::Export { name: "D3DXMatrixRotationYawPitchRoll", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_rotation_yaw_pitch_roll_impl)) },
    crate::Export { name: "D3DXMatrixScaling", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_scaling_impl)) },
    crate::Export { name: "D3DXMatrixTransformation2D", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_transformation_2d_impl)) },
    crate::Export { name: "D3DXMatrixTranslation", ptr: crate::Ptr(crate::bridge_entry!(d3dx_matrix_translation_impl)) },
    crate::Export { name: "D3DXQuaternionBaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx_quaternion_barycentric_impl)) },
    crate::Export { name: "D3DXQuaternionRotationAxis", ptr: crate::Ptr(crate::bridge_entry!(d3dx_quaternion_rotation_axis_impl)) },
    crate::Export { name: "D3DXQuaternionRotationYawPitchRoll", ptr: crate::Ptr(crate::bridge_entry!(d3dx_quaternion_rotation_yaw_pitch_roll_impl)) },
    crate::Export { name: "D3DXQuaternionSlerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx_quaternion_slerp_impl)) },
    crate::Export { name: "D3DXQuaternionSquad", ptr: crate::Ptr(crate::bridge_entry!(d3dx_quaternion_squad_impl)) },
    crate::Export { name: "D3DXVec2BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec2_barycentric_impl)) },
    crate::Export { name: "D3DXVec2CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec2_catmull_rom_impl)) },
    crate::Export { name: "D3DXVec2Hermite", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec2_hermite_impl)) },
    crate::Export { name: "D3DXVec2Lerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec2_lerp_impl)) },
    crate::Export { name: "D3DXVec3BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec3_barycentric_impl)) },
    crate::Export { name: "D3DXVec3CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec3_catmull_rom_impl)) },
    crate::Export { name: "D3DXVec3Hermite", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec3_hermite_impl)) },
    crate::Export { name: "D3DXVec3Lerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec3_lerp_impl)) },
    crate::Export { name: "D3DXVec4BaryCentric", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec4_barycentric_impl)) },
    crate::Export { name: "D3DXVec4CatmullRom", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec4_catmull_rom_impl)) },
    crate::Export { name: "D3DXVec4Hermite", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec4_hermite_impl)) },
    crate::Export { name: "D3DXVec4Lerp", ptr: crate::Ptr(crate::bridge_entry!(d3dx_vec4_lerp_impl)) },
    crate::Export { name: "D3DXSHDot", ptr: crate::Ptr(crate::bridge_entry!(d3dx_sh_dot_impl)) },
    crate::Export { name: "D3DXSHScale", ptr: crate::Ptr(crate::bridge_entry!(d3dx_sh_scale_impl)) },
    crate::Export { name: "D3DXSHEvalDirectionalLight", ptr: crate::Ptr(crate::bridge_entry!(d3dx_sh_eval_directional_light_impl)) },
    crate::Export { name: "D3DXSHEvalConeLight", ptr: crate::Ptr(crate::bridge_entry!(d3dx_sh_eval_cone_light_impl)) },
    crate::Export { name: "D3DXSHEvalSphericalLight", ptr: crate::Ptr(crate::bridge_entry!(d3dx_sh_eval_spherical_light_impl)) },
    crate::Export { name: "D3DXSHRotateZ", ptr: crate::Ptr(crate::bridge_entry!(d3dx_sh_rotate_z_impl)) },
    crate::Export { name: "D3DXSphereBoundProbe", ptr: crate::Ptr(crate::bridge_entry!(d3dx_sphere_bound_probe_impl)) },
];

// ============================================================================
// Non-Float Math Exports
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

// Vertex declarations and flexible vertex formats (Wine 12.0-rc2 mesh.c).
pub unsafe extern "win64" fn D3DXDeclaratorFromFVF(
    fvf: u32,
    decl: *mut D3DVERTEXELEMENT9,
) -> HRESULT {
    mesh::from_fvf(fvf, decl)
}

pub unsafe extern "win64" fn D3DXFVFFromDeclarator(
    decl: *const D3DVERTEXELEMENT9,
    fvf: *mut u32,
) -> HRESULT {
    mesh::to_fvf(decl, fvf)
}

pub unsafe extern "win64" fn D3DXFillTexture(
    texture: *mut c_void,
    function: *const c_void,
    data: *mut c_void,
) -> HRESULT {
    fill::fill_texture(texture, function, data)
}

pub unsafe extern "win64" fn D3DXFillCubeTexture(
    texture: *mut c_void,
    function: *const c_void,
    data: *mut c_void,
) -> HRESULT {
    fill::fill_cube(texture, function, data)
}

pub unsafe extern "win64" fn D3DXFillVolumeTexture(
    texture: *mut c_void,
    function: *const c_void,
    data: *mut c_void,
) -> HRESULT {
    fill::fill_volume(texture, function, data)
}

pub unsafe extern "win64" fn D3DXGetDriverLevel(device: *mut c_void) -> u32 {
    requirements::driver_level(device)
}

pub unsafe extern "win64" fn D3DXCheckTextureRequirements(
    device: *mut c_void,
    width: *mut u32,
    height: *mut u32,
    levels: *mut u32,
    usage: u32,
    format: *mut u32,
    pool: u32,
) -> HRESULT {
    requirements::check_texture(device, width, height, levels, usage, format, pool)
}

pub unsafe extern "win64" fn D3DXCheckCubeTextureRequirements(
    device: *mut c_void,
    size: *mut u32,
    levels: *mut u32,
    usage: u32,
    format: *mut u32,
    pool: u32,
) -> HRESULT {
    requirements::check_cube(device, size, levels, usage, format, pool)
}

pub unsafe extern "win64" fn D3DXCheckVolumeTextureRequirements(
    device: *mut c_void,
    width: *mut u32,
    height: *mut u32,
    depth: *mut u32,
    levels: *mut u32,
    usage: u32,
    format: *mut u32,
    pool: u32,
) -> HRESULT {
    requirements::check_volume(device, width, height, depth, levels, usage, format, pool)
}

pub unsafe extern "win64" fn D3DXCreateTexture(
    device: *mut c_void,
    width: u32,
    height: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    requirements::create_texture(device, width, height, levels, usage, format, pool, out)
}

pub unsafe extern "win64" fn D3DXCreateCubeTexture(
    device: *mut c_void,
    size: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    requirements::create_cube(device, size, levels, usage, format, pool, out)
}

pub unsafe extern "win64" fn D3DXCreateVolumeTexture(
    device: *mut c_void,
    width: u32,
    height: u32,
    depth: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    requirements::create_volume(device, width, height, depth, levels, usage, format, pool, out)
}

pub unsafe extern "win64" fn D3DXCreatePRTBuffer(
    samples: u32,
    coefficients: u32,
    channels: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    prt::create_buffer(samples, coefficients, channels, out)
}

pub unsafe extern "win64" fn D3DXCreatePRTBufferTex(
    width: u32,
    height: u32,
    coefficients: u32,
    channels: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    prt::create_buffer_tex(width, height, coefficients, channels, out)
}

pub unsafe extern "win64" fn D3DXValidMesh(
    mesh: *mut c_void,
    adjacency: *const u32,
    errors: *mut *mut c_void,
) -> HRESULT {
    mesh_cpu::valid_mesh(mesh, adjacency, errors)
}

pub unsafe extern "win64" fn D3DXComputeNormals(
    mesh: *mut c_void,
    adjacency: *const u32,
) -> HRESULT {
    mesh_cpu::compute_normals(mesh, adjacency)
}

pub unsafe extern "win64" fn D3DXIntersect(
    mesh: *mut c_void,
    position: *const D3DXVECTOR3,
    direction: *const D3DXVECTOR3,
    hit: *mut BOOL,
    face: *mut u32,
    u: *mut f32,
    v: *mut f32,
    distance: *mut f32,
    all_hits: *mut *mut c_void,
    count: *mut u32,
) -> HRESULT {
    mesh_cpu::intersect(mesh, None, position, direction, hit, face, u, v, distance, all_hits, count)
}

pub unsafe extern "win64" fn D3DXIntersectSubset(
    mesh: *mut c_void,
    attribute_id: u32,
    position: *const D3DXVECTOR3,
    direction: *const D3DXVECTOR3,
    hit: *mut BOOL,
    face: *mut u32,
    u: *mut f32,
    v: *mut f32,
    distance: *mut f32,
    all_hits: *mut *mut c_void,
    count: *mut u32,
) -> HRESULT {
    mesh_cpu::intersect(
        mesh, Some(attribute_id), position, direction, hit, face, u, v, distance, all_hits, count,
    )
}

pub unsafe extern "win64" fn D3DXOptimizeFaces(
    indices: *const c_void,
    face_count: u32,
    vertex_count: u32,
    indices32: BOOL,
    remap: *mut u32,
) -> HRESULT {
    mesh_cpu::optimize_faces(indices, face_count, vertex_count, indices32, remap)
}

pub unsafe extern "win64" fn D3DXOptimizeVertices(
    indices: *const c_void,
    face_count: u32,
    vertex_count: u32,
    indices32: BOOL,
    remap: *mut u32,
) -> HRESULT {
    mesh_cpu::optimize_vertices(indices, face_count, vertex_count, indices32, remap)
}

pub unsafe extern "win64" fn D3DXGenerateOutputDecl(
    out: *mut D3DVERTEXELEMENT9,
    input: *const D3DVERTEXELEMENT9,
) -> HRESULT {
    mesh_cpu::generate_output_decl(out, input)
}

pub unsafe extern "win64" fn D3DXRectPatchSize(
    segments: *const f32,
    triangles: *mut u32,
    vertices: *mut u32,
) -> HRESULT {
    mesh_cpu::rect_patch_size(segments, triangles, vertices)
}

pub unsafe extern "win64" fn D3DXTriPatchSize(
    segments: *const f32,
    triangles: *mut u32,
    vertices: *mut u32,
) -> HRESULT {
    mesh_cpu::tri_patch_size(segments, triangles, vertices)
}

pub unsafe extern "win64" fn D3DXGetFVFVertexSize(fvf: u32) -> u32 {
    mesh::fvf_size(fvf)
}

pub unsafe extern "win64" fn D3DXGetDeclLength(decl: *const D3DVERTEXELEMENT9) -> u32 {
    mesh::decl_stats(decl, u32::MAX).0
}

pub unsafe extern "win64" fn D3DXGetDeclVertexSize(
    decl: *const D3DVERTEXELEMENT9,
    stream: u32,
) -> u32 {
    mesh::decl_stats(decl, stream).1
}

// ============================================================================
// Core, Version, Buffer & Matrix Stack Exports
// ============================================================================

pub unsafe extern "win64" fn D3DXCheckVersion(d3d_sdk_ver: u32, d3dx_sdk_ver: u32) -> BOOL {
    if d3d_sdk_ver == 32 && d3dx_sdk_ver == 43 {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn D3DXDebugMute(mute: BOOL) -> BOOL {
    let prev = DEBUG_MUTE.swap(mute != 0, Ordering::Relaxed);
    if prev { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn D3DXCreateBuffer(
    num_bytes: u32,
    out_buf: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_buf);
    if out_buf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let ptr = blob::new(vec![0u8; num_bytes as usize]);
    out_buf.write_unaligned(ptr);
    S_OK
}

pub unsafe extern "win64" fn D3DXCreateMatrixStack(
    flags: u32,
    out_stack: *mut *mut c_void,
) -> HRESULT {
    math::create_matrix_stack(flags, out_stack)
}

// ============================================================================
// Image Info Exports
// ============================================================================

pub unsafe extern "win64" fn D3DXGetImageInfoFromFileInMemory(
    data: *const c_void,
    data_size: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    surface_load::image_info(FileSource::Memory(data, data_size), info)
}

pub unsafe extern "win64" fn D3DXGetImageInfoFromFileA(
    filename: *const u8,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    surface_load::image_info(FileSource::File(Name::Ansi(filename)), info)
}

pub unsafe extern "win64" fn D3DXGetImageInfoFromFileW(
    filename: *const u16,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    surface_load::image_info(FileSource::File(Name::Wide(filename)), info)
}

pub unsafe extern "win64" fn D3DXGetImageInfoFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    surface_load::image_info(FileSource::Resource(module, Name::Ansi(resource)), info)
}

pub unsafe extern "win64" fn D3DXGetImageInfoFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    surface_load::image_info(FileSource::Resource(module, Name::Wide(resource)), info)
}

// ============================================================================
// Shader Exports
// ============================================================================

pub unsafe extern "win64" fn D3DXGetShaderSize(byte_code: *const u32) -> u32 {
    shader::get_shader_size(byte_code)
}

pub unsafe extern "win64" fn D3DXGetShaderVersion(byte_code: *const u32) -> u32 {
    shader::get_shader_version(byte_code)
}

pub unsafe extern "win64" fn D3DXFindShaderComment(
    byte_code: *const u32,
    fourcc: u32,
    out_data: *mut *const c_void,
    out_size: *mut u32,
) -> HRESULT {
    shader::find_shader_comment(byte_code, fourcc, out_data, out_size)
}

pub unsafe extern "win64" fn D3DXGetShaderConstantTable(
    byte_code: *const u32,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    shader::get_shader_constant_table_ex(byte_code, 0, out_ctab)
}

pub unsafe extern "win64" fn D3DXGetShaderConstantTableEx(
    byte_code: *const u32,
    flags: u32,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    shader::get_shader_constant_table_ex(byte_code, flags, out_ctab)
}

pub unsafe extern "win64" fn D3DXGetShaderSamplers(
    byte_code: *const u32,
    out_samplers: *mut *const u8,
    out_count: *mut u32,
) -> HRESULT {
    shader::get_shader_samplers(byte_code, out_samplers, out_count)
}

pub unsafe extern "win64" fn D3DXGetShaderInputSemantics(
    byte_code: *const u32,
    out_sem: *mut [u32; 2],
    out_count: *mut u32,
) -> HRESULT {
    shader::get_shader_semantics(byte_code, out_sem, out_count, false)
}

pub unsafe extern "win64" fn D3DXGetShaderOutputSemantics(
    byte_code: *const u32,
    out_sem: *mut [u32; 2],
    out_count: *mut u32,
) -> HRESULT {
    shader::get_shader_semantics(byte_code, out_sem, out_count, true)
}

pub unsafe extern "win64" fn D3DXGetVertexShaderProfile(device: *mut c_void) -> *const u8 {
    shader::get_vertex_shader_profile(device)
}

pub unsafe extern "win64" fn D3DXGetPixelShaderProfile(device: *mut c_void) -> *const u8 {
    shader::get_pixel_shader_profile(device)
}

pub unsafe extern "win64" fn D3DXAssembleShader(
    data: *const u8,
    data_len: u32,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::assemble_shader(data, data_len, defines, include, flags, out_shader, out_errors)
}

pub unsafe extern "win64" fn D3DXAssembleShaderFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::assemble_shader_from_file_a(filename, defines, include, flags, out_shader, out_errors)
}

pub unsafe extern "win64" fn D3DXAssembleShaderFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::assemble_shader_from_file_w(filename, defines, include, flags, out_shader, out_errors)
}

pub unsafe extern "win64" fn D3DXAssembleShaderFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::assemble_shader_from_resource_a(
        module, resource, defines, include, flags, out_shader, out_errors,
    )
}

pub unsafe extern "win64" fn D3DXAssembleShaderFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::assemble_shader_from_resource_w(
        module, resource, defines, include, flags, out_shader, out_errors,
    )
}

pub unsafe extern "win64" fn D3DXDisassembleShader(
    byte_code: *const u32,
    enable_color: BOOL,
    comments: *const u8,
    out_disasm: *mut *mut c_void,
) -> HRESULT {
    shader::disassemble_shader(byte_code, enable_color, comments, out_disasm)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXCompileShader(
    src_data: *const u8,
    data_len: u32,
    defines: *const c_void,
    include: *mut c_void,
    function_name: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    shader::compile_shader(
        src_data,
        data_len,
        defines,
        include,
        function_name,
        profile,
        flags,
        out_shader,
        out_errors,
        out_ctab,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXCompileShaderFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    shader::compile_shader_from_file_a(
        filename, entrypoint_passthrough(defines), include, entrypoint, profile, flags, out_shader,
        out_errors, out_ctab,
    )
}

#[inline(always)]
fn entrypoint_passthrough(p: *const c_void) -> *const c_void {
    p
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXCompileShaderFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    shader::compile_shader_from_file_w(
        filename, defines, include, entrypoint, profile, flags, out_shader, out_errors, out_ctab,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXCompileShaderFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    shader::compile_shader_from_resource_a(
        module, resource, defines, include, entrypoint, profile, flags, out_shader, out_errors,
        out_ctab,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DXCompileShaderFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags: u32,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_ctab: *mut *mut c_void,
) -> HRESULT {
    shader::compile_shader_from_resource_w(
        module, resource, defines, include, entrypoint, profile, flags, out_shader, out_errors,
        out_ctab,
    )
}

pub unsafe extern "win64" fn D3DXPreprocessShader(
    data: *const u8,
    data_len: u32,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::preprocess_shader(data, data_len, defines, include, out_text, out_errors)
}

pub unsafe extern "win64" fn D3DXPreprocessShaderFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::preprocess_shader_from_file_a(filename, defines, include, out_text, out_errors)
}

pub unsafe extern "win64" fn D3DXPreprocessShaderFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::preprocess_shader_from_file_w(filename, defines, include, out_text, out_errors)
}

pub unsafe extern "win64" fn D3DXPreprocessShaderFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::preprocess_shader_from_resource_a(module, resource, defines, include, out_text, out_errors)
}

pub unsafe extern "win64" fn D3DXPreprocessShaderFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
) -> HRESULT {
    shader::preprocess_shader_from_resource_w(module, resource, defines, include, out_text, out_errors)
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
        assert!(
            (a - b).abs() <= eps,
            "expected {a} ≈ {b} (diff={}, eps={eps})",
            (a - b).abs()
        );
    }

    #[test]
    fn check_version_and_create_buffer() {
        unsafe {
            assert_eq!(D3DXCheckVersion(32, 43), TRUE);
            assert_eq!(D3DXCheckVersion(32, 42), FALSE);
            assert_eq!(D3DXCheckVersion(31, 43), FALSE);

            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DXCreateBuffer(64, &mut buf), S_OK);
            assert!(!buf.is_null());
            let obj = buf as *mut crate::d3d12::com::Obj<blob::Blob>;
            assert_eq!((*obj).inner.0.len(), 64);
            assert_eq!(com_call_release(buf), 0);
        }
    }

    #[test]
    fn vec_math_normalize_lerp_splines_and_transform() {
        unsafe {
            let v3 = D3DXVECTOR3 { x: 3.0, y: 4.0, z: 0.0 };
            let mut n3 = D3DXVECTOR3::default();
            D3DXVec3Normalize(&mut n3, &v3);
            approx(n3.x, 0.6, 1e-5);
            approx(n3.y, 0.8, 1e-5);
            approx(n3.z, 0.0, 1e-5);

            let a = D3DXVECTOR3 { x: 1.0, y: 2.0, z: 3.0 };
            let b = D3DXVECTOR3 { x: 5.0, y: 6.0, z: 7.0 };
            let mut lerped = D3DXVECTOR3::default();
            d3dx_vec3_lerp_impl(&mut lerped, &a, &b, 0.25);
            approx(lerped.x, 2.0, 1e-5);
            approx(lerped.y, 3.0, 1e-5);
            approx(lerped.z, 4.0, 1e-5);

            let p0 = D3DXVECTOR2 { x: 0.0, y: 0.0 };
            let p1 = D3DXVECTOR2 { x: 1.0, y: 0.0 };
            let p2 = D3DXVECTOR2 { x: 0.0, y: 1.0 };
            let mut bary = D3DXVECTOR2::default();
            d3dx_vec2_barycentric_impl(&mut bary, &p0, &p1, &p2, 0.25, 0.5);
            approx(bary.x, 0.25, 1e-5);
            approx(bary.y, 0.5, 1e-5);

            let mut m = D3DXMATRIX::default();
            d3dx_matrix_translation_impl(&mut m, 10.0, 20.0, 30.0);
            let mut out_c = D3DXVECTOR3::default();
            D3DXVec3TransformCoord(&mut out_c, &a, &m);
            approx(out_c.x, 11.0, 1e-5);
            approx(out_c.y, 22.0, 1e-5);
            approx(out_c.z, 33.0, 1e-5);

            let mut out_n = D3DXVECTOR3::default();
            D3DXVec3TransformNormal(&mut out_n, &a, &m);
            approx(out_n.x, 1.0, 1e-5);
            approx(out_n.y, 2.0, 1e-5);
            approx(out_n.z, 3.0, 1e-5);
        }
    }

    #[test]
    fn matrix_inverse_decompose_lookat_and_projections() {
        unsafe {
            let mut rot = D3DXMATRIX::default();
            d3dx_matrix_rotation_yaw_pitch_roll_impl(&mut rot, 0.4, 0.3, -0.2);
            let mut scl = D3DXMATRIX::default();
            d3dx_matrix_scaling_impl(&mut scl, 2.0, 3.0, 4.0);
            let mut trn = D3DXMATRIX::default();
            d3dx_matrix_translation_impl(&mut trn, 5.0, -6.0, 7.0);

            let mut sr = D3DXMATRIX::default();
            let mut srt = D3DXMATRIX::default();
            D3DXMatrixMultiply(&mut sr, &scl, &rot);
            D3DXMatrixMultiply(&mut srt, &sr, &trn);

            let det = d3dx_matrix_determinant_impl(&srt);
            approx(det, 24.0, 1e-4);

            let mut inv = D3DXMATRIX::default();
            let mut out_det = 0.0f32;
            let res = D3DXMatrixInverse(&mut inv, &mut out_det, &srt);
            assert!(!res.is_null());
            approx(out_det, 24.0, 1e-4);

            let mut id = D3DXMATRIX::default();
            D3DXMatrixMultiply(&mut id, &srt, &inv);
            for r in 0..4 {
                for c in 0..4 {
                    approx(id.m[r][c], if r == c { 1.0 } else { 0.0 }, 1e-4);
                }
            }

            let mut ds = D3DXVECTOR3::default();
            let mut dq = D3DXQUATERNION::default();
            let mut dt = D3DXVECTOR3::default();
            assert_eq!(D3DXMatrixDecompose(&mut ds, &mut dq, &mut dt, &srt), S_OK);
            approx(ds.x, 2.0, 1e-4);
            approx(ds.y, 3.0, 1e-4);
            approx(ds.z, 4.0, 1e-4);
            approx(dt.x, 5.0, 1e-4);
            approx(dt.y, -6.0, 1e-4);
            approx(dt.z, 7.0, 1e-4);

            let mut proj = D3DXMATRIX::default();
            d3dx_matrix_perspective_fov_lh_impl(&mut proj, FRAC_PI_2, 1.0, 1.0, 100.0);
            approx(proj.m[0][0], 1.0, 1e-5);
            approx(proj.m[1][1], 1.0, 1e-5);
            approx(proj.m[2][3], 1.0, 1e-5);
            approx(proj.m[3][3], 0.0, 1e-5);

            let eye = D3DXVECTOR3 { x: 0.0, y: 0.0, z: -5.0 };
            let at = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 0.0 };
            let up = D3DXVECTOR3 { x: 0.0, y: 1.0, z: 0.0 };
            let mut view = D3DXMATRIX::default();
            D3DXMatrixLookAtLH(&mut view, &eye, &at, &up);
            approx(view.m[3][2], 5.0, 1e-5);
        }
    }

    #[test]
    fn quaternion_slerp_axis_angle_and_plane() {
        unsafe {
            let axis = D3DXVECTOR3 { x: 0.0, y: 1.0, z: 0.0 };
            let mut q1 = D3DXQUATERNION::default();
            let mut q2 = D3DXQUATERNION::default();
            d3dx_quaternion_rotation_axis_impl(&mut q1, &axis, 0.0);
            d3dx_quaternion_rotation_axis_impl(&mut q2, &axis, FRAC_PI_2);

            let mut mid = D3DXQUATERNION::default();
            d3dx_quaternion_slerp_impl(&mut mid, &q1, &q2, 0.5);
            let mut out_axis = D3DXVECTOR3::default();
            let mut out_angle = 0.0f32;
            D3DXQuaternionToAxisAngle(&mid, &mut out_axis, &mut out_angle);
            approx(out_angle, FRAC_PI_2 * 0.5, 1e-4);
            // Windows/Wine D3DXQuaternionToAxisAngle returns unnormalized (qx, qy, qz) = axis * sin(angle/2)
            approx(out_axis.x, 0.0, 1e-5);
            approx(out_axis.y, (FRAC_PI_2 * 0.25).sin(), 1e-4);
            approx(out_axis.z, 0.0, 1e-5);
            let mut norm_axis = D3DXVECTOR3::default();
            D3DXVec3Normalize(&mut norm_axis, &out_axis);
            approx(norm_axis.y, 1.0, 1e-4);

            let pt = D3DXVECTOR3 { x: 0.0, y: 5.0, z: 0.0 };
            let nrm = D3DXVECTOR3 { x: 0.0, y: 2.0, z: 0.0 };
            let mut pl = D3DXPLANE::default();
            D3DXPlaneFromPointNormal(&mut pl, &pt, &nrm);
            D3DXPlaneNormalize(&mut pl, &pl);
            approx(pl.b, 1.0, 1e-5);
            approx(pl.d, -5.0, 1e-5);

            let l1 = D3DXVECTOR3 { x: 1.0, y: 0.0, z: 2.0 };
            let l2 = D3DXVECTOR3 { x: 1.0, y: 10.0, z: 2.0 };
            let mut hit = D3DXVECTOR3::default();
            assert!(!D3DXPlaneIntersectLine(&mut hit, &pl, &l1, &l2).is_null());
            approx(hit.x, 1.0, 1e-5);
            approx(hit.y, 5.0, 1e-5);
            approx(hit.z, 2.0, 1e-5);
        }
    }

    #[test]
    fn float16_fresnel_and_color_adjust() {
        unsafe {
            let src = [0.0f32, 1.0, -2.5, 65504.0, 0.00006103515625];
            let mut h = [D3DXFLOAT16 { value: 0 }; 5];
            let mut rt = [0.0f32; 5];
            D3DXFloat32To16Array(h.as_mut_ptr(), src.as_ptr(), 5);
            D3DXFloat16To32Array(rt.as_mut_ptr(), h.as_ptr(), 5);
            for i in 0..5 {
                approx(rt[i], src[i], 1e-4);
            }

            let fr = d3dx_fresnel_term_impl(1.0, 1.5);
            approx(fr, 0.04, 1e-4);

            let c = D3DXCOLOR { r: 1.0, g: 0.0, b: 0.0, a: 0.5 };
            let mut gray = D3DXCOLOR::default();
            d3dx_color_adjust_saturation_impl(&mut gray, &c, 0.0);
            approx(gray.r, 0.2125, 1e-4);
            approx(gray.g, 0.2125, 1e-4);
            approx(gray.b, 0.2125, 1e-4);
            approx(gray.a, 0.5, 1e-5);
        }
    }

    #[test]
    fn matrix_stack_com_lifecycle() {
        unsafe {
            let mut stack: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DXCreateMatrixStack(0, &mut stack), S_OK);
            assert!(!stack.is_null());

            let vtbl = *(stack as *const *const *const c_void);
            let push: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(4));
            let pop: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(3));
            let load_id: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(5));
            let mult_mat: unsafe extern "win64" fn(*mut c_void, *const D3DXMATRIX) -> HRESULT =
                std::mem::transmute(*vtbl.add(7));
            let get_top: unsafe extern "win64" fn(*mut c_void) -> *mut D3DXMATRIX =
                std::mem::transmute(*vtbl.add(17));

            assert_eq!(load_id(stack), S_OK);
            assert_eq!(push(stack), S_OK);
            let mut tr = D3DXMATRIX::default();
            d3dx_matrix_translation_impl(&mut tr, 3.0, 4.0, 5.0);
            assert_eq!(mult_mat(stack, &tr), S_OK);
            let top = get_top(stack).read_unaligned();
            approx(top.m[3][0], 3.0, 1e-5);
            approx(top.m[3][1], 4.0, 1e-5);
            approx(top.m[3][2], 5.0, 1e-5);

            assert_eq!(pop(stack), S_OK);
            let popped = get_top(stack).read_unaligned();
            approx(popped.m[3][0], 0.0, 1e-5);
            assert_eq!(com_call_release(stack), 0);
        }
    }

    #[test]
    fn assemble_disassemble_and_inspect_shader() {
        unsafe {
            let asm_src = b"vs_3_0\ndcl_position v0\ndef c0, 1.0, 2.0, 3.0, 4.0\nadd o0, v0, c0\n";
            let mut sh_blob: *mut c_void = std::ptr::null_mut();
            let mut err_blob: *mut c_void = std::ptr::null_mut();
            let hr = D3DXAssembleShader(
                asm_src.as_ptr(),
                asm_src.len() as u32,
                std::ptr::null(),
                std::ptr::null_mut(),
                0,
                &mut sh_blob,
                &mut err_blob,
            );
            assert_eq!(hr, S_OK);
            assert!(!sh_blob.is_null());

            let obj = sh_blob as *mut crate::d3d12::com::Obj<blob::Blob>;
            let code_ptr = (*obj).inner.0.as_ptr() as *const u32;
            assert_eq!(D3DXGetShaderVersion(code_ptr), 0xFFFE_0300);
            assert_eq!(D3DXGetShaderSize(code_ptr) as usize, (*obj).inner.0.len());

            let mut dis_blob: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3DXDisassembleShader(code_ptr, FALSE, b"// test\0".as_ptr(), &mut dis_blob),
                S_OK
            );
            assert!(!dis_blob.is_null());
            let dis_obj = dis_blob as *mut crate::d3d12::com::Obj<blob::Blob>;
            let dis_text = String::from_utf8_lossy(&(*dis_obj).inner.0);
            assert!(dis_text.contains("vs_3_0"), "disasm was: {dis_text}");
            assert!(dis_text.contains("add o0, v0, c0"), "disasm was: {dis_text}");

            assert_eq!(com_call_release(dis_blob), 0);
            assert_eq!(com_call_release(sh_blob), 0);
        }
    }

    #[test]
    fn image_info_from_memory_dds_png_bmp() {
        unsafe {
            // Minimal valid 2x2 PNG IHDR
            let mut png = Vec::new();
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            png.extend_from_slice(&13u32.to_be_bytes());
            png.extend_from_slice(b"IHDR");
            png.extend_from_slice(&16u32.to_be_bytes());
            png.extend_from_slice(&32u32.to_be_bytes());
            png.extend_from_slice(&[8, 6, 0, 0, 0]);
            png.extend_from_slice(&0u32.to_be_bytes());

            let mut info = D3DXIMAGE_INFO::default();
            assert_eq!(
                D3DXGetImageInfoFromFileInMemory(
                    png.as_ptr() as *const c_void,
                    png.len() as u32,
                    &mut info
                ),
                S_OK
            );
            assert_eq!(info.Width, 16);
            assert_eq!(info.Height, 32);
            assert_eq!(info.ImageFileFormat, image::D3DXIFF_PNG);
            assert_eq!(info.Format, image::D3DFMT_A8R8G8B8);

            // Minimal valid 8x4 DXT1 DDS header
            let mut dds = vec![0u8; 128];
            dds[0..4].copy_from_slice(b"DDS ");
            dds[4..8].copy_from_slice(&124u32.to_le_bytes());
            dds[8..12].copy_from_slice(&0x0002_1007u32.to_le_bytes()); // CAPS|HEIGHT|WIDTH|PF|MIPMAPCOUNT
            dds[12..16].copy_from_slice(&4u32.to_le_bytes());
            dds[16..20].copy_from_slice(&8u32.to_le_bytes());
            dds[28..32].copy_from_slice(&3u32.to_le_bytes()); // mips = 3
            dds[76..80].copy_from_slice(&32u32.to_le_bytes());
            dds[80..84].copy_from_slice(&0x4u32.to_le_bytes()); // DDPF_FOURCC
            dds[84..88].copy_from_slice(b"DXT1");

            let mut dds_info = D3DXIMAGE_INFO::default();
            assert_eq!(
                D3DXGetImageInfoFromFileInMemory(
                    dds.as_ptr() as *const c_void,
                    dds.len() as u32,
                    &mut dds_info
                ),
                S_OK
            );
            assert_eq!(dds_info.Width, 8);
            assert_eq!(dds_info.Height, 4);
            assert_eq!(dds_info.MipLevels, 3);
            assert_eq!(dds_info.Format, image::D3DFMT_DXT1);
            assert_eq!(dds_info.ImageFileFormat, image::D3DXIFF_DDS);
        }
    }

    #[test]
    fn spherical_harmonics_bounds_and_constant_table() {
        unsafe {
            // SH direction evaluation & dot product (order 3 => 9 coeffs)
            let dir = D3DXVECTOR3 { x: 0.0, y: 1.0, z: 0.0 };
            let mut sh = [0.0f32; 9];
            D3DXSHEvalDirection(sh.as_mut_ptr(), 3, &dir);
            let dot = d3dx_sh_dot_impl(3, sh.as_ptr(), sh.as_ptr());
            assert!(dot > 0.5 && dot.is_finite(), "SH norm^2 = {dot}");

            let mut scaled = [0.0f32; 9];
            d3dx_sh_scale_impl(scaled.as_mut_ptr(), 3, sh.as_ptr(), 2.0);
            approx(d3dx_sh_dot_impl(3, scaled.as_ptr(), sh.as_ptr()), 2.0 * dot, 1e-4);

            // Ray-triangle intersection & bounding box/sphere
            let p0 = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 5.0 };
            let p1 = D3DXVECTOR3 { x: 2.0, y: 0.0, z: 5.0 };
            let p2 = D3DXVECTOR3 { x: 0.0, y: 2.0, z: 5.0 };
            let origin = D3DXVECTOR3 { x: 0.5, y: 0.5, z: 0.0 };
            let rdir = D3DXVECTOR3 { x: 0.0, y: 0.0, z: 1.0 };
            let (mut u, mut v, mut dist) = (0.0f32, 0.0f32, 0.0f32);
            assert_eq!(D3DXIntersectTri(&p0, &p1, &p2, &origin, &rdir, &mut u, &mut v, &mut dist), TRUE);
            approx(dist, 5.0, 1e-5);
            approx(u, 0.25, 1e-5);
            approx(v, 0.25, 1e-5);

            let verts = [p0, p1, p2];
            let (mut bmin, mut bmax) = (D3DXVECTOR3::default(), D3DXVECTOR3::default());
            assert_eq!(D3DXComputeBoundingBox(verts.as_ptr(), 3, 12, &mut bmin, &mut bmax), S_OK);
            assert_eq!(D3DXBoxBoundProbe(&bmin, &bmax, &origin, &rdir), TRUE);
            let mut center = D3DXVECTOR3::default();
            let mut radius = 0.0f32;
            assert_eq!(D3DXComputeBoundingSphere(verts.as_ptr(), 3, 12, &mut center, &mut radius), S_OK);
            assert_eq!(d3dx_sphere_bound_probe_impl(&center, radius, &origin, &rdir), TRUE);

            // Synthetic D3D9 shader with CTAB comment containing 1 constant "gWorld"
            let mut ctab_bytes = vec![0u8; 72];
            ctab_bytes[0..4].copy_from_slice(&28u32.to_le_bytes()); // Size
            ctab_bytes[4..8].copy_from_slice(&64u32.to_le_bytes()); // Creator offset -> "fxc\0"
            ctab_bytes[8..12].copy_from_slice(&0xFFFE_0300u32.to_le_bytes()); // Version
            ctab_bytes[12..16].copy_from_slice(&1u32.to_le_bytes()); // Constants = 1
            ctab_bytes[16..20].copy_from_slice(&28u32.to_le_bytes()); // ConstantInfo offset
            // ConstantInfo at 28..48
            ctab_bytes[28..32].copy_from_slice(&56u32.to_le_bytes()); // Name offset -> "gWorld\0"
            ctab_bytes[32..34].copy_from_slice(&2u16.to_le_bytes()); // D3DXRS_FLOAT4
            ctab_bytes[34..36].copy_from_slice(&4u16.to_le_bytes()); // RegisterIndex = c4
            ctab_bytes[36..38].copy_from_slice(&4u16.to_le_bytes()); // RegisterCount = 4
            ctab_bytes[40..44].copy_from_slice(&48u32.to_le_bytes()); // TypeInfo offset (not full 16b? pad!)
            ctab_bytes.resize(96, 0);
            ctab_bytes[40..44].copy_from_slice(&68u32.to_le_bytes()); // TypeInfo at 68..84
            ctab_bytes[56..63].copy_from_slice(b"gWorld\0");
            ctab_bytes[64..68].copy_from_slice(b"fxc\0");
            ctab_bytes[68..70].copy_from_slice(&3u16.to_le_bytes()); // MATRIX_COLUMNS
            ctab_bytes[70..72].copy_from_slice(&3u16.to_le_bytes()); // FLOAT
            ctab_bytes[72..74].copy_from_slice(&4u16.to_le_bytes()); // Rows
            ctab_bytes[74..76].copy_from_slice(&4u16.to_le_bytes()); // Cols
            ctab_bytes[76..78].copy_from_slice(&1u16.to_le_bytes()); // Elements

            let ctab_dwords = ctab_bytes.len() / 4;
            let mut bytecode = Vec::new();
            bytecode.push(0xFFFE_0300u32); // vs_3_0
            bytecode.push(0xFFFEu32 | (((ctab_dwords + 1) as u32) << 16)); // COMMENT
            bytecode.push(u32::from_le_bytes(*b"CTAB"));
            for chunk in ctab_bytes.chunks_exact(4) {
                bytecode.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            bytecode.push(0x0000_FFFFu32); // END

            let mut ctab_iface: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DXGetShaderConstantTable(bytecode.as_ptr(), &mut ctab_iface), S_OK);
            assert!(!ctab_iface.is_null());
            let vtbl = *(ctab_iface as *const *const *const c_void);
            let get_by_name: unsafe extern "win64" fn(*mut c_void, *const u8, *const u8) -> *const u8 =
                std::mem::transmute(*vtbl.add(9));
            let get_cdesc: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                *mut shader::D3DXCONSTANT_DESC,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(*vtbl.add(6));
            let h = get_by_name(ctab_iface, std::ptr::null(), b"gWorld\0".as_ptr());
            assert!(!h.is_null());
            let mut cdesc = std::mem::zeroed::<shader::D3DXCONSTANT_DESC>();
            let mut cnt = 1u32;
            assert_eq!(get_cdesc(ctab_iface, h, &mut cdesc, &mut cnt), S_OK);
            assert_eq!(cdesc.RegisterIndex, 4);
            assert_eq!(cdesc.RegisterCount, 4);
            assert_eq!(cdesc.Bytes, 64);
            assert_eq!(com_call_release(ctab_iface), 0);
        }
    }

    #[test]
    fn assemble_shader_rejects_multibyte_utf8_without_panic() {
        unsafe {
            for src in [
                "vs_3_0\nadd \u{feff}r0, v0, c0\n".as_bytes(),
                "vs_3_0\nadd \u{fffd}0, v0, c0\n".as_bytes(),
                b"vs_3_0\nadd \xFF0, v0, c0\n".as_slice(),
            ] {
                let mut sh_blob: *mut c_void = std::ptr::null_mut();
                let mut err_blob: *mut c_void = std::ptr::null_mut();
                let hr = D3DXAssembleShader(
                    src.as_ptr(),
                    src.len() as u32,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    &mut sh_blob,
                    &mut err_blob,
                );
                assert_eq!(hr, image::D3DXERR_INVALIDDATA);
                assert!(sh_blob.is_null());
                if !err_blob.is_null() {
                    assert_eq!(com_call_release(err_blob), 0);
                }
            }
        }
    }

    #[test]
    fn dds_bounds_and_ctab_overflow_safety() {
        unsafe {
            // 1. Legacy DDS with mip_levels = 100 (>= 32 shift overflow hazard)
            let mut dds_huge_mips = vec![0u8; 128];
            dds_huge_mips[0..4].copy_from_slice(b"DDS ");
            dds_huge_mips[4..8].copy_from_slice(&124u32.to_le_bytes());
            dds_huge_mips[8..12].copy_from_slice(&0x0002_1007u32.to_le_bytes());
            dds_huge_mips[12..16].copy_from_slice(&4u32.to_le_bytes());
            dds_huge_mips[16..20].copy_from_slice(&4u32.to_le_bytes());
            dds_huge_mips[28..32].copy_from_slice(&100u32.to_le_bytes());
            dds_huge_mips[76..80].copy_from_slice(&32u32.to_le_bytes());
            dds_huge_mips[80..84].copy_from_slice(&0x4u32.to_le_bytes());
            dds_huge_mips[84..88].copy_from_slice(b"DXT1");
            let mut info = D3DXIMAGE_INFO::default();
            assert_eq!(
                D3DXGetImageInfoFromFileInMemory(
                    dds_huge_mips.as_ptr() as *const c_void,
                    dds_huge_mips.len() as u32,
                    &mut info
                ),
                image::D3DXERR_INVALIDDATA
            );

            // 2. Legacy 4x4 DDS with mip_levels = 10 (> max_mip_levels(4,4,1) = 3)
            dds_huge_mips[28..32].copy_from_slice(&10u32.to_le_bytes());
            assert_eq!(
                D3DXGetImageInfoFromFileInMemory(
                    dds_huge_mips.as_ptr() as *const c_void,
                    dds_huge_mips.len() as u32,
                    &mut info
                ),
                image::D3DXERR_INVALIDDATA
            );

            // 3. DX10 DDS cubemap with arraySize = 0x4000_0000 (array_size * 6 overflow)
            let mut dds_dx10 = vec![0u8; 148];
            dds_dx10[0..4].copy_from_slice(b"DDS ");
            dds_dx10[4..8].copy_from_slice(&124u32.to_le_bytes());
            dds_dx10[8..12].copy_from_slice(&0x0002_1007u32.to_le_bytes());
            dds_dx10[12..16].copy_from_slice(&4u32.to_le_bytes());
            dds_dx10[16..20].copy_from_slice(&4u32.to_le_bytes());
            dds_dx10[28..32].copy_from_slice(&1u32.to_le_bytes());
            dds_dx10[76..80].copy_from_slice(&32u32.to_le_bytes());
            dds_dx10[80..84].copy_from_slice(&0x4u32.to_le_bytes());
            dds_dx10[84..88].copy_from_slice(b"DX10");
            dds_dx10[128..132].copy_from_slice(&28u32.to_le_bytes()); // R8G8B8A8_UNORM
            dds_dx10[132..136].copy_from_slice(&3u32.to_le_bytes()); // TEXTURE2D
            dds_dx10[136..140].copy_from_slice(&0x4u32.to_le_bytes()); // TEXTURECUBE
            dds_dx10[140..144].copy_from_slice(&0x4000_0000u32.to_le_bytes());
            assert_eq!(
                D3DXGetImageInfoFromFileInMemory(
                    dds_dx10.as_ptr() as *const c_void,
                    dds_dx10.len() as u32,
                    &mut info
                ),
                image::D3DXERR_INVALIDDATA
            );

            // 4. DX10 DDS with arraySize = 4096 (> MAX_DDS_ARRAY_SIZE)
            dds_dx10[136..140].copy_from_slice(&0u32.to_le_bytes());
            dds_dx10[140..144].copy_from_slice(&4096u32.to_le_bytes());
            assert_eq!(
                D3DXGetImageInfoFromFileInMemory(
                    dds_dx10.as_ptr() as *const c_void,
                    dds_dx10.len() as u32,
                    &mut info
                ),
                image::D3DXERR_INVALIDDATA
            );

            // 5. CTAB with maximal rows/cols/elements saturates cleanly without overflow
            let mut ctab_bytes = vec![0u8; 96];
            ctab_bytes[0..4].copy_from_slice(&28u32.to_le_bytes());
            ctab_bytes[4..8].copy_from_slice(&64u32.to_le_bytes());
            ctab_bytes[8..12].copy_from_slice(&0xFFFE_0300u32.to_le_bytes());
            ctab_bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
            ctab_bytes[16..20].copy_from_slice(&28u32.to_le_bytes());
            ctab_bytes[28..32].copy_from_slice(&56u32.to_le_bytes());
            ctab_bytes[32..34].copy_from_slice(&2u16.to_le_bytes());
            ctab_bytes[40..44].copy_from_slice(&68u32.to_le_bytes());
            ctab_bytes[56..60].copy_from_slice(b"big\0");
            ctab_bytes[64..68].copy_from_slice(b"fxc\0");
            ctab_bytes[68..70].copy_from_slice(&3u16.to_le_bytes());
            ctab_bytes[70..72].copy_from_slice(&3u16.to_le_bytes());
            ctab_bytes[72..74].copy_from_slice(&0xFFFFu16.to_le_bytes()); // Rows
            ctab_bytes[74..76].copy_from_slice(&0xFFFFu16.to_le_bytes()); // Cols
            ctab_bytes[76..78].copy_from_slice(&0xFFFFu16.to_le_bytes()); // Elements

            let ctab_dwords = ctab_bytes.len() / 4;
            let mut bytecode = Vec::new();
            bytecode.push(0xFFFE_0300u32);
            bytecode.push(0xFFFEu32 | (((ctab_dwords + 1) as u32) << 16));
            bytecode.push(u32::from_le_bytes(*b"CTAB"));
            for chunk in ctab_bytes.chunks_exact(4) {
                bytecode.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            bytecode.push(0x0000_FFFFu32);

            let mut ctab_iface: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DXGetShaderConstantTable(bytecode.as_ptr(), &mut ctab_iface), S_OK);
            let vtbl = *(ctab_iface as *const *const *const c_void);
            let get_by_name: unsafe extern "win64" fn(*mut c_void, *const u8, *const u8) -> *const u8 =
                std::mem::transmute(*vtbl.add(9));
            let get_cdesc: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                *mut shader::D3DXCONSTANT_DESC,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(*vtbl.add(6));
            let h = get_by_name(ctab_iface, std::ptr::null(), b"big\0".as_ptr());
            assert!(!h.is_null());
            let mut cdesc = std::mem::zeroed::<shader::D3DXCONSTANT_DESC>();
            let mut cnt = 1u32;
            assert_eq!(get_cdesc(ctab_iface, h, &mut cdesc, &mut cnt), S_OK);
            assert_eq!(cdesc.Bytes, u32::MAX);
            assert_eq!(com_call_release(ctab_iface), 0);
        }
    }

    #[test]
    fn exports_present_in_d3dx9_43_table() {
        for sym in [
            "D3DXVec2Normalize",
            "D3DXVec2Lerp",
            "D3DXVec3Normalize",
            "D3DXVec3Lerp",
            "D3DXVec4Normalize",
            "D3DXVec4Lerp",
            "D3DXMatrixMultiply",
            "D3DXMatrixInverse",
            "D3DXMatrixDeterminant",
            "D3DXMatrixPerspectiveFovLH",
            "D3DXMatrixLookAtLH",
            "D3DXMatrixDecompose",
            "D3DXQuaternionSlerp",
            "D3DXQuaternionSquad",
            "D3DXPlaneNormalize",
            "D3DXColorAdjustContrast",
            "D3DXColorAdjustSaturation",
            "D3DXFloat32To16Array",
            "D3DXFloat16To32Array",
            "D3DXFresnelTerm",
            "D3DXDeclaratorFromFVF",
            "D3DXFVFFromDeclarator",
            "D3DXGetFVFVertexSize",
            "D3DXGetDeclLength",
            "D3DXGetDeclVertexSize",
            "D3DXComputeNormals",
            "D3DXValidMesh",
            "D3DXValidPatchMesh",
            "D3DXFillTexture",
            "D3DXFillCubeTexture",
            "D3DXFillVolumeTexture",
            "D3DXCreateAnimationController",
            "D3DXComputeNormalMap",
            "D3DXCreateBox",
            "D3DXCreateCylinder",
            "D3DXCreatePolygon",
            "D3DXCreateSphere",
            "D3DXCreateTextA",
            "D3DXCreateTextW",
            "D3DXCreateTorus",
            "D3DXGetDriverLevel",
            "D3DXCheckTextureRequirements",
            "D3DXCheckCubeTextureRequirements",
            "D3DXCheckVolumeTextureRequirements",
            "D3DXCreateTexture",
            "D3DXCreateCubeTexture",
            "D3DXCreateVolumeTexture",
            "D3DXCreatePRTBuffer",
            "D3DXCreatePRTBufferTex",
            "D3DXCreateCompressedAnimationSet",
            "D3DXCreateKeyframedAnimationSet",
            "D3DXIntersect",
            "D3DXIntersectSubset",
            "D3DXOptimizeFaces",
            "D3DXOptimizeVertices",
            "D3DXGenerateOutputDecl",
            "D3DXRectPatchSize",
            "D3DXTriPatchSize",
            "D3DXFrameAppendChild",
            "D3DXFrameCalculateBoundingSphere",
            "D3DXFrameDestroy",
            "D3DXFrameFind",
            "D3DXFrameNumNamedMatrices",
            "D3DXFrameRegisterNamedMatrices",
            "D3DXSHMultiply5",
            "D3DXSHMultiply6",
            "D3DXCheckVersion",
            "D3DXCreateBuffer",
            "D3DXCompileShader",
            "D3DXCompileShaderFromFileA",
            "D3DXCompileShaderFromFileW",
            "D3DXAssembleShader",
            "D3DXDisassembleShader",
            "D3DXGetImageInfoFromFileInMemory",
            "D3DXGetImageInfoFromFileA",
            "D3DXGetImageInfoFromFileW",
            "D3DXCreateMatrixStack",
        ] {
            assert!(crate::lookup("d3dx9_43.dll", sym).is_some(), "missing d3dx9_43.dll!{sym}");
        }
    }
}
