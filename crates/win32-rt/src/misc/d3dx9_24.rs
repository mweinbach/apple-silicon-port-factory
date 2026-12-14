//! Wine 12.0-rc2 dlls/d3dx9_24/ (LGPL-2.1-or-later).
//! Shared names are listed in port_manifest::d3dx_forwards.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[path = "d3dx9/target157.rs"]
mod target157;
// @exports D3DXGetTargetDescByName D3DXGetTargetDescByVersion
pub use target157::{D3DXGetTargetDescByName, D3DXGetTargetDescByVersion};

pub extern "win64" fn D3DXCheckVersion(d3d: u32, sdk: u32) -> crate::types::BOOL {
    i32::from(d3d == 32 && sdk == 24)
}

// @exports D3DXCpuOptimizations
pub use super::d3dx10_43::D3DXCpuOptimizations;

// @exports D3DXCreateFragmentLinker D3DXGatherFragments D3DXGatherFragmentsFromFileA
// @exports D3DXGatherFragmentsFromFileW D3DXGatherFragmentsFromResourceA D3DXGatherFragmentsFromResourceW
pub use super::d3dx9_43::fragments::{
    D3DXCreateFragmentLinker,
    D3DXGatherFragments,
    D3DXGatherFragmentsFromFileA,
    D3DXGatherFragmentsFromFileW,
    D3DXGatherFragmentsFromResourceA,
    D3DXGatherFragmentsFromResourceW,
};

pub use super::d3dx9_43::effects::sdk25::{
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

// @exports D3DXCreatePRTEngine
pub use super::d3dx9_43::D3DXCreatePRTEngine;
