//! Wine 12.0-rc2 dlls/d3dcompiler_43/d3dcompiler_43.spec (LGPL-2.1-or-later).
//! Enumerate this SDK explicitly so later compilers cannot add names to it.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// @exports D3DCompressShaders D3DDecompressShaders
pub use super::d3dcompiler_47::{D3DCompressShaders, D3DDecompressShaders};

// @exports D3DReturnFailure1 DebugSetMute
pub use super::d3dcompiler_47::{D3DReturnFailure1, DebugSetMute};

// @exports D3DDisassemble10Effect
pub use super::d3d10::D3D10DisassembleEffect as D3DDisassemble10Effect;

// @exports D3DCompile D3DCreateBlob D3DDisassemble D3DGetBlobPart D3DGetDebugInfo
// @exports D3DGetInputAndOutputSignatureBlob D3DGetInputSignatureBlob D3DGetOutputSignatureBlob
// @exports D3DPreprocess D3DStripShader
pub use super::d3dcompiler_47::{
    D3DCompile, D3DCreateBlob, D3DDisassemble, D3DGetBlobPart, D3DGetDebugInfo,
    D3DGetInputAndOutputSignatureBlob, D3DGetInputSignatureBlob, D3DGetOutputSignatureBlob,
    D3DPreprocess, D3DStripShader,
};

pub unsafe extern "win64" fn D3DReflect(
    data: *const std::ffi::c_void,
    size: usize,
    iid: *const u8,
    out: *mut *mut std::ffi::c_void,
) -> crate::types::HRESULT {
    super::d3dcompiler_47::legacy_reflect(43, data, size, iid, out)
}
