//! Wine 12.0-rc2 dlls/d3dx9_36/ (LGPL-2.1-or-later).
//! Shared names are listed in port_manifest::d3dx_forwards.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub extern "win64" fn D3DXCheckVersion(d3d: u32, sdk: u32) -> crate::types::BOOL {
    i32::from(d3d == 32 && sdk == 36)
}

// @exports D3DXCreateFragmentLinker D3DXCreateFragmentLinkerEx D3DXGatherFragments
// @exports D3DXGatherFragmentsFromFileA D3DXGatherFragmentsFromFileW
// @exports D3DXGatherFragmentsFromResourceA D3DXGatherFragmentsFromResourceW
pub use super::d3dx9_43::fragments::{
    D3DXCreateFragmentLinker,
    D3DXCreateFragmentLinkerEx,
    D3DXGatherFragments,
    D3DXGatherFragmentsFromFileA,
    D3DXGatherFragmentsFromFileW,
    D3DXGatherFragmentsFromResourceA,
    D3DXGatherFragmentsFromResourceW,
};

pub use super::d3dx9_43::effects::sdk36::{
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
