//! Wine 12.0-rc2 dlls/d3dx10_39/ (LGPL-2.1-or-later).
//! Shared names are listed in port_manifest::d3dx_forwards.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "D3DX10CreateReduction")];

// @exports D3DX10CreateReduction
pub use super::d3dx10_37::D3DX10CreateReduction;

pub use super::d3dx10_43::shader::legacy::{
    D3DX10CreateEffectFromFileA, D3DX10CreateEffectFromFileW, D3DX10CreateEffectFromMemory,
    D3DX10CreateEffectFromResourceA, D3DX10CreateEffectFromResourceW,
};
// @exports D3DX10CreateEffectFromFileA D3DX10CreateEffectFromFileW D3DX10CreateEffectFromMemory
// @exports D3DX10CreateEffectFromResourceA D3DX10CreateEffectFromResourceW


// @exports D3DX10DisassembleEffect
pub use super::d3d10::D3D10DisassembleEffect as D3DX10DisassembleEffect;

pub extern "win64" fn D3DX10CheckVersion(d3d: u32, sdk: u32) -> crate::types::BOOL {
    i32::from(d3d == 29 && sdk == 39)
}

// @exports D3DX10DisassembleShader
pub use super::d3d10::D3D10DisassembleShader as D3DX10DisassembleShader;

// D3DX10Core.h requests the extended ID3D10ShaderReflection1 interface.
// The older D3DX10 DLLs explicitly forward this call to SDK 39.
pub unsafe extern "win64" fn D3DX10ReflectShader(
    data: *const std::ffi::c_void,
    size: usize,
    out: *mut *mut std::ffi::c_void,
) -> crate::types::HRESULT {
    static IID_REFLECTION1: crate::com::Guid =
        crate::com::guid("c3457783-a846-47ce-9520-cea6f66e7447");
    super::d3dcompiler_39::D3DReflectCode(
        data,
        size,
        std::ptr::addr_of!(IID_REFLECTION1).cast(),
        out,
    )
}
