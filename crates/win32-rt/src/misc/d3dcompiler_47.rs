//! d3dcompiler_47.dll: HLSL preprocessing, pure-Rust native SM 4/5 HLSL compilation
//! (with optional DXC fallback on macOS for unsupported profiles/constructs),
//! pure-Rust DXBC/DXIL COM shader reflection, DXBC blob part manipulation/stripping
//! with retail MD5 re-signing, and structured disassembly.
//!
//! Blob and file entry points adapted from Wine 12.0-rc2,
//! dlls/d3dcompiler_43/{blob,compiler}.c (LGPL-2.1-or-later).
//! Copyright 2010 Rico Schüller, 2009 Matteo Bruni, 2010 Matteo Bruni for
//! CodeWeavers, 2016,2018 Józef Kucia for CodeWeavers.

mod compile;
mod compress;
mod dxbc;
mod files;
mod hlsl;
mod linker;
mod trace;
pub(super) mod fx;
pub(super) mod preproc;
mod reflect;

pub(crate) use reflect::reflect_for_d3d10;

// Compiler 33 through 39 accept D3D10 tokenized programs. Require a real,
// signed DXBC container before passing it to the common reflection decoder.
pub(super) unsafe fn compiler_10_input<'a>(
    data: *const c_void,
    size: usize,
) -> Result<(&'a [u8], bool), HRESULT> {
    if !(32..=u32::MAX as usize).contains(&size) {
        return Err(E_INVALIDARG);
    }
    let bytes = guest_bytes(data, size).ok_or(E_INVALIDARG)?;
    let dxbc = dxbc::ParsedDxbc::parse_signed(bytes).ok_or(E_INVALIDARG)?;
    let code = dxbc.part(b"SHDR").ok_or(E_FAIL)?;
    let token = crate::strings::le_u32(code, 0).ok_or(E_FAIL)?;
    let words = crate::strings::le_u32(code, 4).ok_or(E_FAIL)? as usize;
    if token >> 16 > 2 || !matches!(token & 0xffff, 0x40 | 0x41)
        || words < 3 || words * 4 != code.len()
        || dxbc.part(b"SHEX").is_some() || dxbc.part(b"DXIL").is_some()
    {
        return Err(E_FAIL);
    }
    Ok((bytes, dxbc.part(b"Aon9").is_some()))
}

use crate::com::write_null_out;
use crate::d3d12::blob;
use crate::d3d12::com::{self, Guid, Obj};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// @exports D3DCompressShaders D3DDecompressShaders
pub use compress::{D3DCompressShaders, D3DDecompressShaders};

// The retail SDK compilers export the same void, parameterless DebugSetMute
// as D3D9. They have no debug runtime to mute. Verified on x64 compilers
// 33–43 in the June 2010 DirectX redist and the Windows 8/8.1 SDK copies of
// 46/47 (RVA 0x2aebd0 / 0x148de0).
// @exports DebugSetMute
pub use super::d3d9::DebugSetMute;

// The corresponding retail failure-injection hook returns a single false
// byte, independent of all arguments. This is *not* an HRESULT. The Win32
// entry pops 12 bytes (@12), and all eight x64 exports clear AL and return
// without touching memory (e.g. 43 RVA 0xe5bd0, 47 RVA 0x1425f0).
pub extern "win64" fn D3DReturnFailure1(_arg1: usize, _arg2: usize, _arg3: usize) -> u8 {
    0
}

// @exports D3DCreateFunctionLinkingGraph D3DCreateLinker D3DLoadModule D3DReflectLibrary
pub use linker::{D3DCreateFunctionLinkingGraph, D3DCreateLinker, D3DLoadModule, D3DReflectLibrary};

// @exports D3DDisassemble11Trace D3DDisassembleRegion D3DGetTraceInstructionOffsets
pub use trace::{D3DDisassemble11Trace, D3DDisassembleRegion, D3DGetTraceInstructionOffsets};

// @exports D3DDisassemble10Effect
pub use super::d3d10::D3D10DisassembleEffect as D3DDisassemble10Effect;

unsafe fn writable_blob(out: *mut *mut c_void) -> bool {
    !out.is_null()
        && crate::kernel32::memory::IsBadWritePtr(out.cast(), std::mem::size_of::<usize>()) == FALSE
}

/// Bound the scan and preflight each page, including when a UTF-16 code unit
/// spans two pages at an odd address. Do not read beyond the first terminator.
unsafe fn z_length<T: Copy + Default + PartialEq>(value: *const T, limit: usize) -> Option<usize> {
    if value.is_null() {
        return None;
    }
    let width = std::mem::size_of::<T>();
    let mut i = 0;
    while i < limit {
        let cursor = value.wrapping_add(i);
        let page_remaining = 4096 - (cursor as usize & 4095);
        let count = (page_remaining / width).max(1).min(limit - i);
        if crate::kernel32::memory::IsBadReadPtr(cursor.cast(), count * width) != FALSE {
            return None;
        }
        for j in 0..count {
            if cursor.wrapping_add(j).read_unaligned() == T::default() {
                return Some(i + j);
            }
        }
        i += count;
    }
    None
}

unsafe fn ansi_string(value: LPCSTR, budget: &mut usize) -> Option<String> {
    let length = z_length(value, *budget)?;
    *budget -= length + 1;
    Some(String::from_utf8_lossy(std::slice::from_raw_parts(value, length)).into_owned())
}

pub(super) unsafe fn shader_arg(value: LPCSTR, default: &str) -> Option<String> {
    if value.is_null() {
        Some(default.to_owned())
    } else {
        ansi_string(value, &mut (1024 * 1024))
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`d3dcompiler_47.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn D3DCreateBlob(size: usize, out_blob: *mut *mut c_void) -> HRESULT {
    if !writable_blob(out_blob) {
        return D3DERR_INVALIDCALL;
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        return E_OUTOFMEMORY;
    }
    bytes.resize(size, 0);
    out_blob.write_unaligned(blob::new(bytes));
    S_OK
}

pub unsafe extern "win64" fn D3DReadFileToBlob(
    filename: LPCWSTR,
    contents: *mut *mut c_void,
) -> HRESULT {
    // Opening takes precedence over output validation, including for a missing file.
    let file = match files::ShaderFile::open_read(filename) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    if !writable_blob(contents) {
        return E_INVALIDARG;
    }
    match file.read() {
        Ok(bytes) => {
            contents.write_unaligned(blob::new(bytes));
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn D3DWriteBlobToFile(
    contents: *mut c_void,
    filename: LPCWSTR,
    overwrite: BOOL,
) -> HRESULT {
    files::write_blob(contents, filename, overwrite)
}

const D3DERR_INVALIDCALL: HRESULT = 0x8876_086Cu32 as HRESULT;

/// Check every mapped region before forming a Rust slice. Checking for a DXBC
/// signature or trusting the container's own size cannot prove readability.
unsafe fn guest_bytes<'a>(data: *const c_void, size: usize) -> Option<&'a [u8]> {
    if data.is_null()
        || size > isize::MAX as usize
        || crate::kernel32::memory::IsBadReadPtr(data, size) != FALSE
    {
        return None;
    }
    Some(std::slice::from_raw_parts(data.cast(), size))
}

unsafe fn blob_input<'a>(data: *const u8, size: usize) -> Result<&'a [u8], HRESULT> {
    if !(32..=u32::MAX as usize).contains(&size) {
        return Err(D3DERR_INVALIDCALL);
    }
    let input = guest_bytes(data.cast(), size).ok_or(D3DERR_INVALIDCALL)?;
    // The 47 DLL reports an invalid call for raw section data and truncated
    // containers, even if the fixed header fits (Wine's tests/blob.c, >= 46).
    if &input[..4] != b"DXBC" || crate::strings::le_u32(input, 24) != Some(size as u32) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(input)
}

pub unsafe extern "win64" fn D3DStripShader(
    bytecode: *const u8,
    bytecode_len: usize,
    strip_flags: u32,
    stripped_blob: *mut *mut c_void,
) -> HRESULT {
    if !writable_blob(stripped_blob) {
        return E_FAIL;
    }
    let input = match blob_input(bytecode, bytecode_len) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let Some(rebuilt) = dxbc::strip_dxbc_container(input, strip_flags) else {
        return E_FAIL;
    };
    stripped_blob.write_unaligned(blob::new(rebuilt));
    S_OK
}

pub unsafe extern "win64" fn D3DGetBlobPart(
    src_data: *const c_void,
    src_size: usize,
    part: u32,
    flags: u32,
    out_part: *mut *mut c_void,
) -> HRESULT {
    // Wine and the Windows DLL leave the caller's existing pointer intact on failure.
    if !writable_blob(out_part)
        || flags != 0
        || !matches!(part, 0..=dxbc::D3D_BLOB_DEBUG_NAME
            | dxbc::D3D_BLOB_TEST_ALTERNATE_SHADER..=dxbc::D3D_BLOB_TEST_COMPILE_REPORT)
    {
        return D3DERR_INVALIDCALL;
    }
    let input = match blob_input(src_data.cast(), src_size) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    match dxbc::extract_blob_part(input, part) {
        Ok(data) => {
            out_part.write_unaligned(blob::new(data));
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn D3DGetInputSignatureBlob(
    data: *const c_void,
    size: usize,
    signature: *mut *mut c_void,
) -> HRESULT {
    D3DGetBlobPart(
        data,
        size,
        dxbc::D3D_BLOB_INPUT_SIGNATURE_BLOB,
        0,
        signature,
    )
}

pub unsafe extern "win64" fn D3DGetOutputSignatureBlob(
    data: *const c_void,
    size: usize,
    signature: *mut *mut c_void,
) -> HRESULT {
    D3DGetBlobPart(
        data,
        size,
        dxbc::D3D_BLOB_OUTPUT_SIGNATURE_BLOB,
        0,
        signature,
    )
}

pub unsafe extern "win64" fn D3DGetInputAndOutputSignatureBlob(
    data: *const c_void,
    size: usize,
    signature: *mut *mut c_void,
) -> HRESULT {
    D3DGetBlobPart(
        data,
        size,
        dxbc::D3D_BLOB_INPUT_AND_OUTPUT_SIGNATURE_BLOB,
        0,
        signature,
    )
}

pub unsafe extern "win64" fn D3DGetDebugInfo(
    data: *const c_void,
    size: usize,
    debug_info: *mut *mut c_void,
) -> HRESULT {
    D3DGetBlobPart(data, size, dxbc::D3D_BLOB_DEBUG_INFO, 0, debug_info)
}

pub unsafe extern "win64" fn D3DSetBlobPart(
    src_data: *const c_void,
    src_size: usize,
    part: u32,
    _flags: u32,
    part_data: *const c_void,
    part_size: usize,
    new_shader: *mut *mut c_void,
) -> HRESULT {
    if !writable_blob(new_shader) {
        return E_INVALIDARG;
    }
    write_null_out(new_shader);
    if src_data.is_null()
        || src_size == 0
        || src_size > u32::MAX as usize
        || part_size > u32::MAX as usize
    {
        return E_INVALIDARG;
    }
    if part_data.is_null() && part_size > 0 {
        return E_INVALIDARG;
    }
    let Some(input) = guest_bytes(src_data, src_size) else {
        return E_INVALIDARG;
    };
    let payload = if part_data.is_null() {
        None
    } else {
        let Some(bytes) = guest_bytes(part_data, part_size) else {
            return E_INVALIDARG;
        };
        Some(bytes)
    };
    match dxbc::replace_blob_part(input, part, payload) {
        Ok(rebuilt) => {
            new_shader.write_unaligned(blob::new(rebuilt));
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn D3DDisassemble(
    src_data: *const c_void,
    src_size: usize,
    flags: u32,
    comments: LPCSTR,
    disassembly: *mut *mut c_void,
) -> HRESULT {
    if !writable_blob(disassembly) {
        return E_INVALIDARG;
    }
    write_null_out(disassembly);
    if src_data.is_null() || src_size == 0 {
        return E_INVALIDARG;
    }
    let Some(input) = guest_bytes(src_data, src_size) else {
        return E_INVALIDARG;
    };
    let comment_str = if comments.is_null() {
        None
    } else {
        let Some(comment) = shader_arg(comments, "") else {
            return E_INVALIDARG;
        };
        Some(comment)
    };
    let Some(text) = reflect::format_disassembly(input, flags, comment_str.as_deref()) else {
        return E_FAIL;
    };
    let mut buf = text.into_bytes();
    buf.push(0);
    disassembly.write_unaligned(blob::new(buf));
    S_OK
}

pub unsafe extern "win64" fn D3DPreprocess(
    src_data: *const c_void,
    src_size: usize,
    source_name: LPCSTR,
    defines: *const c_void,
    include: *mut c_void,
    code_text: *mut *mut c_void,
    error_msgs: *mut *mut c_void,
) -> HRESULT {
    if (!code_text.is_null() && !writable_blob(code_text))
        || (!error_msgs.is_null() && !writable_blob(error_msgs))
    {
        return E_INVALIDARG;
    }
    write_null_out(code_text);
    write_null_out(error_msgs);
    if src_data.is_null() || src_size == 0 || code_text.is_null() {
        return E_INVALIDARG;
    }
    let Some(raw) = guest_bytes(src_data, src_size) else {
        return E_INVALIDARG;
    };
    let src_str = String::from_utf8_lossy(raw);
    let (Some(src_name), Some(defs)) = (shader_arg(source_name, ""), preproc::read_guest_defines(defines))
    else {
        return E_INVALIDARG;
    };

    match preproc::preprocess_hlsl_source(&src_str, &src_name, &defs, include) {
        Ok(expanded) => {
            let mut buf = expanded.into_bytes();
            buf.push(0);
            code_text.write_unaligned(blob::new(buf));
            S_OK
        }
        Err(err) => {
            if !error_msgs.is_null() {
                error_msgs.write_unaligned(blob::error(&err));
            }
            E_FAIL
        }
    }
}

pub(super) fn compile_preprocessed(
    source: &str,
    name: &str,
    entry: &str,
    target: &str,
    flags1: u32,
    flags2: u32,
    legacy: bool,
) -> Result<(Vec<u8>, String), String> {
    if matches!(target, "fx_4_0" | "fx_4_1") {
        fx::compile(source, target, flags2, legacy)
            .map(|bytes| (bytes, String::new()))
            .map_err(str::to_owned)
    } else {
        compile::compile_hlsl_platform(source, name, entry, target, flags1)
            .map(|outcome| (outcome.bytecode, outcome.warnings))
    }
}

pub unsafe extern "win64" fn D3DCompile(
    src_data: *const c_void,
    src_size: usize,
    source_name: LPCSTR,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: LPCSTR,
    target: LPCSTR,
    flags1: u32,
    flags2: u32,
    code: *mut *mut c_void,
    error_msgs: *mut *mut c_void,
) -> HRESULT {
    if (!code.is_null() && !writable_blob(code)) || (!error_msgs.is_null() && !writable_blob(error_msgs)) {
        return E_INVALIDARG;
    }
    write_null_out(code);
    write_null_out(error_msgs);
    if src_data.is_null() || src_size == 0 || target.is_null() || code.is_null() {
        return E_INVALIDARG;
    }

    let Some(raw) = guest_bytes(src_data, src_size) else {
        return E_INVALIDARG;
    };
    let src_str = String::from_utf8_lossy(raw);
    let (Some(src_name), Some(entry_str), Some(target_str), Some(defs)) = (
        shader_arg(source_name, ""),
        shader_arg(entrypoint, "main"),
        shader_arg(target, ""),
        preproc::read_guest_defines(defines),
    ) else {
        return E_INVALIDARG;
    };

    let rs_wrapped = hlsl::rootsig_sentinel_suffix(&target_str, &entry_str)
        .map(|suffix| format!("{src_str}\n{suffix}\n"));
    let src_for_preproc = rs_wrapped.as_deref().unwrap_or(&src_str);
    let preprocessed = match preproc::preprocess_hlsl_source(src_for_preproc, &src_name, &defs, include) {
        Ok(s) => s,
        Err(err) => {
            if writable_blob(error_msgs) {
                error_msgs.write_unaligned(blob::error(&err));
            }
            return E_FAIL;
        }
    };

    if !writable_blob(code) || (!error_msgs.is_null() && !writable_blob(error_msgs)) {
        return E_INVALIDARG;
    }
    let outcome = compile_preprocessed(
        &preprocessed, &src_name, &entry_str, &target_str, flags1, flags2, false,
    );
    match outcome {
        Ok((bytes, warnings)) => {
            code.write_unaligned(blob::new(bytes));
            if !error_msgs.is_null() && !warnings.is_empty() {
                error_msgs.write_unaligned(blob::error(&warnings));
            }
            S_OK
        }
        Err(err) => {
            if writable_blob(error_msgs) {
                error_msgs.write_unaligned(blob::error(&err));
            }
            E_FAIL
        }
    }
}

pub unsafe extern "win64" fn D3DCompileFromFile(
    filename: LPCWSTR,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: LPCSTR,
    target: LPCSTR,
    flags1: u32,
    flags2: u32,
    code: *mut *mut c_void,
    error_msgs: *mut *mut c_void,
) -> HRESULT {
    let bytes = match files::ShaderFile::open_read(filename).and_then(|file| file.read()) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    // Our ANSI code page is UTF-8. Pass the guest path to the compiler and
    // standard include handler, keeping the host mount out of diagnostics.
    let name = crate::path::absolute(&crate::strings::from_wide(filename));
    let source_name = reflect::make_cstring(&name);
    D3DCompile(
        bytes.as_ptr().cast(),
        bytes.len(),
        source_name.as_ptr().cast(),
        defines,
        include,
        entrypoint,
        target,
        flags1,
        flags2,
        code,
        error_msgs,
    )
}

pub unsafe extern "win64" fn D3DCompile2(
    src_data: *const c_void,
    src_size: usize,
    source_name: LPCSTR,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: LPCSTR,
    target: LPCSTR,
    flags1: u32,
    // Prevent the host ABI from packing two Win64 stack arguments together.
    flags2: usize,
    _secondary_flags: usize,
    _secondary_data: *const c_void,
    _secondary_size: usize,
    code: *mut *mut c_void,
    error_msgs: *mut *mut c_void,
) -> HRESULT {
    D3DCompile(
        src_data,
        src_size,
        source_name,
        defines,
        include,
        entrypoint,
        target,
        flags1,
        flags2 as u32,
        code,
        error_msgs,
    )
}

// SDK 40--46 each accept only their own reflection IID and shader models.
// Wine 12.0-rc2 libs/vkd3d/libs/vkd3d-utils/reflection.c,
// reflection_iid_supported and d3d12_reflection_init (LGPL-2.1-or-later).
// Copyright 2009 Henri Verbeet for CodeWeavers, 2010 Rico Schüller.
pub(super) unsafe fn legacy_reflect(
    sdk: u32,
    data: *const c_void,
    size: usize,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    use reflect::ReflectionApi;
    if !writable_blob(out) {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if guest_bytes(iid.cast(), 16).is_none() {
        return E_INVALIDARG;
    }
    let bytes = (32..=u32::MAX as usize).contains(&size)
        .then(|| guest_bytes(data, size)).flatten();
    let Some((bytes, parsed)) = bytes.and_then(|bytes| {
        dxbc::ParsedDxbc::parse_signed(bytes).map(|parsed| (bytes, parsed))
    }) else {
        return match sdk {
            40..=42 => E_INVALIDARG,
            43 if !data.is_null() && size >= 32 => E_FAIL,
            _ => D3DERR_INVALIDCALL,
        };
    };
    let Some(code) = parsed.part(b"SHDR").or_else(|| parsed.part(b"SHEX")) else {
        return E_FAIL;
    };
    let Some(token) = crate::strings::le_u32(code, 0) else { return E_FAIL };
    if token >> 16 > 5 || !matches!(token & 0xffff, 0x40 | 0x41 | 0x50)
        || code.len() < 12 || crate::strings::le_u32(code, 4).map(|n| n as usize * 4) != Some(code.len())
        || parsed.part(b"DXIL").is_some()
    {
        return E_FAIL;
    }
    let expected = match sdk {
        40..=42 => ReflectionApi::D3D11_42,
        43 => ReflectionApi::D3D11_43,
        46 => ReflectionApi::D3D11_47,
        _ => return E_INVALIDARG,
    };
    if reflect::iid_to_reflection_api(&iid.cast::<Guid>().read_unaligned()) != Some(expected) {
        return E_NOINTERFACE;
    }
    let Some(reflection) = reflect::parse_shader_reflection(bytes) else { return E_FAIL };
    let obj = Obj::new(reflect::ShaderReflection::from_parsed(reflection, expected));
    out.write_unaligned(obj.cast());
    S_OK
}

pub unsafe extern "win64" fn D3DReflect(
    src_data: *const c_void,
    src_size: usize,
    iid: *const u8,
    reflector: *mut *mut c_void,
) -> HRESULT {
    if !writable_blob(reflector) {
        return E_INVALIDARG;
    }
    write_null_out(reflector);
    if src_data.is_null() || src_size == 0 || guest_bytes(iid.cast(), 16).is_none() {
        return E_INVALIDARG;
    }
    let Some(req_iid) = Guid::read(iid as *const Guid) else {
        return E_INVALIDARG;
    };
    let api = if req_iid == com::IID_IUnknown {
        reflect::ReflectionApi::D3D12
    } else if let Some(a) = reflect::iid_to_reflection_api(&req_iid) {
        a
    } else {
        return E_NOINTERFACE;
    };

    let Some(bytes) = guest_bytes(src_data, src_size) else {
        return E_INVALIDARG;
    };
    let Some(parsed) = reflect::parse_shader_reflection(bytes) else {
        return E_FAIL;
    };

    let obj = Obj::new(reflect::ShaderReflection::from_parsed(parsed, api)) as *mut c_void;
    reflector.write_unaligned(obj);
    S_OK
}

#[cfg(test)]
mod tests;
