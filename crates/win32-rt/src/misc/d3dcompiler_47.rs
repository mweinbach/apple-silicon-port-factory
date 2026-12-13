//! d3dcompiler_47.dll: HLSL preprocessing, runtime compilation (via DXC on macOS),
//! pure-Rust DXBC/DXIL COM shader reflection, DXBC blob part manipulation/stripping
//! with retail MD5 re-signing, and structured disassembly.
//!
//! Blob and file entry points adapted from Wine 12.0-rc2,
//! dlls/d3dcompiler_43/{blob,compiler}.c (LGPL-2.1-or-later).
//! Copyright 2010 Rico Schüller, 2009 Matteo Bruni, 2010 Matteo Bruni for
//! CodeWeavers, 2016,2018 Józef Kucia for CodeWeavers.

mod compile;
mod dxbc;
mod files;
mod preproc;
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

unsafe fn shader_arg(value: LPCSTR, default: &str) -> Option<String> {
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

pub unsafe extern "win64" fn D3DCompile(
    src_data: *const c_void,
    src_size: usize,
    source_name: LPCSTR,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: LPCSTR,
    target: LPCSTR,
    flags1: u32,
    _flags2: u32,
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

    let preprocessed = match preproc::preprocess_hlsl_source(&src_str, &src_name, &defs, include) {
        Ok(s) => s,
        Err(err) => {
            if !error_msgs.is_null() {
                error_msgs.write_unaligned(blob::error(&err));
            }
            return E_FAIL;
        }
    };

    match compile::compile_hlsl_platform(&preprocessed, &src_name, &entry_str, &target_str, flags1)
    {
        Ok(outcome) => {
            code.write_unaligned(blob::new(outcome.bytecode));
            if !error_msgs.is_null() && !outcome.warnings.is_empty() {
                error_msgs.write_unaligned(blob::error(&outcome.warnings));
            }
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
    flags2: u32,
    _secondary_flags: u32,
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
        flags2,
        code,
        error_msgs,
    )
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
