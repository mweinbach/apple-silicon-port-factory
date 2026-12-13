//! Wine 12.0-rc2 dlls/d3dx11_42/ (LGPL-2.1-or-later).
//! Shared names are listed in port_manifest::d3dx_forwards.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub extern "win64" fn D3DX11CheckVersion(d3d: u32, sdk: u32) -> crate::types::BOOL {
    i32::from(d3d == 7 && sdk == 42)
}
