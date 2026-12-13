//! Wine 12.0-rc2 dlls/d3dcompiler_38/d3dcompiler_38.spec (LGPL-2.1-or-later).
//! The pre-40 exports have different public names and reflection IIDs.

use crate::types::HRESULT;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// @exports D3DReturnFailure1 DebugSetMute
pub use super::d3dcompiler_47::{D3DReturnFailure1, DebugSetMute};

// @exports D3DDisassembleEffect
pub use super::d3d10::D3D10DisassembleEffect as D3DDisassembleEffect;

// @exports D3DCompileFromMemory D3DDisassembleCode D3DGetCodeDebugInfo
// @exports D3DGetInputAndOutputSignatureBlob D3DGetInputSignatureBlob D3DGetOutputSignatureBlob
// @exports D3DPreprocessFromMemory
pub use super::d3dcompiler_47::{
    D3DCompile as D3DCompileFromMemory, D3DDisassemble as D3DDisassembleCode,
    D3DGetDebugInfo as D3DGetCodeDebugInfo, D3DGetInputAndOutputSignatureBlob,
    D3DGetInputSignatureBlob, D3DGetOutputSignatureBlob, D3DPreprocess as D3DPreprocessFromMemory,
};

pub unsafe extern "win64" fn D3DReflectCode(
    data: *const c_void,
    size: usize,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    super::d3d10::compiler_reflection::reflect(38, data, size, iid, out)
}
