//! Wine 12.0-rc2 dlls/d3dx9_40/ (LGPL-2.1-or-later).
//! Shared names are listed in port_manifest::d3dx_forwards.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub extern "win64" fn D3DXCheckVersion(d3d: u32, sdk: u32) -> crate::types::BOOL {
    i32::from(d3d == 32 && sdk == 40)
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

// @exports D3DXCreatePRTEngine
pub use super::d3dx9_43::D3DXCreatePRTEngine;
