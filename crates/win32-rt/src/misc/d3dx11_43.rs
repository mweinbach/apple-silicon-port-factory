// Ported from Wine 11.23 dlls/d3dx11_43/ (LGPL-2.1-or-later)
//! `d3dx11_43.dll`: DirectX 11 helper utilities — SDK version check, HLSL shader
//! compilation & preprocessing, image metadata inspection, texture & SRV creation
//! from memory/file/resource (DDS/BMP/PNG/JPEG/GIF/TIFF/TGA), mipmap filtering,
//! texture-to-texture copying, and async loaders + `ID3DX11ThreadPump`.

#![allow(non_camel_case_types, non_snake_case)]

use crate::com::{com_call_release, com_call_slot, write_null_out};
use crate::d3d11::types::{
    bind_flag, misc_flag, resource_dim, usage, D3D11_BOX, D3D11_ERROR_FILE_NOT_FOUND,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE1D_DESC, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE3D_DESC,
    DXGI_SAMPLE_DESC,
};
use crate::misc::d3dcompiler_47::{D3DCompile, D3DPreprocess};
use crate::misc::d3dx10_43::async_io;
use crate::misc::d3dx9_43::image::{
    decode_image_to_texture, parse_image_info, read_resource_a, read_resource_w, read_win_file_a,
    read_win_file_w, D3DX11_IMAGE_INFO, D3DX_DEFAULT, DXGI_FORMAT_FROM_FILE,
};
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_NOTIMPL, FALSE, HRESULT, S_OK, TRUE};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DX11_IMAGE_LOAD_INFO {
    pub Width: u32,
    pub Height: u32,
    pub Depth: u32,
    pub FirstMipLevel: u32,
    pub MipLevels: u32,
    pub Usage: u32,
    pub BindFlags: u32,
    pub CpuAccessFlags: u32,
    pub MiscFlags: u32,
    pub Format: u32,
    pub Filter: u32,
    pub MipFilter: u32,
    pub pSrcInfo: *mut D3DX11_IMAGE_INFO,
}

impl Default for D3DX11_IMAGE_LOAD_INFO {
    fn default() -> Self {
        Self {
            Width: D3DX_DEFAULT,
            Height: D3DX_DEFAULT,
            Depth: D3DX_DEFAULT,
            FirstMipLevel: D3DX_DEFAULT,
            MipLevels: D3DX_DEFAULT,
            Usage: D3DX_DEFAULT,
            BindFlags: D3DX_DEFAULT,
            CpuAccessFlags: D3DX_DEFAULT,
            MiscFlags: D3DX_DEFAULT,
            Format: DXGI_FORMAT_FROM_FILE,
            Filter: D3DX_DEFAULT,
            MipFilter: D3DX_DEFAULT,
            pSrcInfo: std::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3DX11_TEXTURE_LOAD_INFO {
    pub pSrcBox: *mut D3D11_BOX,
    pub pDstBox: *mut D3D11_BOX,
    pub SrcFirstMip: u32,
    pub DstFirstMip: u32,
    pub NumMips: u32,
    pub SrcFirstElement: u32,
    pub DstFirstElement: u32,
    pub NumElements: u32,
    pub Filter: u32,
    pub MipFilter: u32,
}

// ============================================================================
// Version Check
// ============================================================================

pub unsafe extern "win64" fn D3DX11CheckVersion(d3d_sdk_ver: u32, d3dx_sdk_ver: u32) -> BOOL {
    if d3d_sdk_ver == 7 && d3dx_sdk_ver == 43 {
        TRUE
    } else {
        FALSE
    }
}

// ============================================================================
// Shader Compilation & Preprocessing
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11CompileFromMemory(
    src_data: *const u8,
    src_data_len: usize,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags1: u32,
    flags2: u32,
    _pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    let hr = D3DCompile(
        src_data as *const c_void,
        src_data_len,
        filename,
        defines,
        include,
        entrypoint,
        profile,
        flags1,
        flags2,
        out_shader,
        out_errors,
    );
    if !out_hr.is_null() {
        out_hr.write_unaligned(hr);
    }
    hr
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11CompileFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags1: u32,
    flags2: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_a(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        entrypoint,
        profile,
        flags1,
        flags2,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11CompileFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags1: u32,
    flags2: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_w(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        entrypoint,
        profile,
        flags1,
        flags2,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11CompileFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags1: u32,
    flags2: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_a(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        entrypoint,
        profile,
        flags1,
        flags2,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11CompileFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    _filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const u8,
    profile: *const u8,
    flags1: u32,
    flags2: u32,
    pump: *mut c_void,
    out_shader: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_shader);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_w(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11CompileFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        entrypoint,
        profile,
        flags1,
        flags2,
        pump,
        out_shader,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11PreprocessShaderFromMemory(
    src_data: *const u8,
    src_data_len: usize,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    _pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    let hr = D3DPreprocess(
        src_data as *const c_void,
        src_data_len,
        filename,
        defines,
        include,
        out_text,
        out_errors,
    );
    if !out_hr.is_null() {
        out_hr.write_unaligned(hr);
    }
    hr
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11PreprocessShaderFromFileA(
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_a(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11PreprocessShaderFromFileW(
    filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_win_file_w(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11PreprocessShaderFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    filename: *const u8,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_a(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        filename,
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn D3DX11PreprocessShaderFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    _filename: *const u16,
    defines: *const c_void,
    include: *mut c_void,
    pump: *mut c_void,
    out_text: *mut *mut c_void,
    out_errors: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_text);
    write_null_out(out_errors);
    let Ok(bytes) = read_resource_w(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11PreprocessShaderFromMemory(
        bytes.as_ptr(),
        bytes.len(),
        std::ptr::null(),
        defines,
        include,
        pump,
        out_text,
        out_errors,
        out_hr,
    )
}

// ============================================================================
// Image Info Inspection
// ============================================================================

pub unsafe extern "win64" fn D3DX11GetImageInfoFromMemory(
    src_data: *const c_void,
    src_data_size: usize,
    pump: *mut c_void,
    info: *mut D3DX11_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    if src_data.is_null() || src_data_size == 0 {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    }
    if !pump.is_null() {
        let mut loader: *mut c_void = std::ptr::null_mut();
        let mut proc_ptr: *mut c_void = std::ptr::null_mut();
        let hr = async_io::create_async_memory_loader(src_data, src_data_size, &mut loader);
        if hr < 0 {
            return hr;
        }
        let hr = async_io::create_async_texture_info_processor(info, &mut proc_ptr);
        if hr < 0 {
            return hr;
        }
        return async_io::submit_to_pump(pump, loader, proc_ptr, out_hr, std::ptr::null_mut());
    }
    let slice = std::slice::from_raw_parts(src_data as *const u8, src_data_size);
    let hr = match parse_image_info(slice).and_then(|p| p.to_d3dx10()) {
        Ok(i) => {
            if !info.is_null() {
                info.write_unaligned(i);
            }
            S_OK
        }
        Err(_) => E_FAIL,
    };
    if !out_hr.is_null() {
        out_hr.write_unaligned(hr);
    }
    hr
}

pub unsafe extern "win64" fn D3DX11GetImageInfoFromFileA(
    filename: *const u8,
    pump: *mut c_void,
    info: *mut D3DX11_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    if filename.is_null() {
        return E_FAIL;
    }
    if !pump.is_null() {
        let mut loader: *mut c_void = std::ptr::null_mut();
        let mut proc_ptr: *mut c_void = std::ptr::null_mut();
        let hr = async_io::create_async_file_loader_a(filename, &mut loader);
        if hr < 0 {
            return hr;
        }
        let hr = async_io::create_async_texture_info_processor(info, &mut proc_ptr);
        if hr < 0 {
            return hr;
        }
        return async_io::submit_to_pump(pump, loader, proc_ptr, out_hr, std::ptr::null_mut());
    }
    let Ok(bytes) = read_win_file_a(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11GetImageInfoFromMemory(
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        std::ptr::null_mut(),
        info,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11GetImageInfoFromFileW(
    filename: *const u16,
    pump: *mut c_void,
    info: *mut D3DX11_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    if filename.is_null() {
        return E_FAIL;
    }
    if !pump.is_null() {
        let mut loader: *mut c_void = std::ptr::null_mut();
        let mut proc_ptr: *mut c_void = std::ptr::null_mut();
        let hr = async_io::create_async_file_loader_w(filename, &mut loader);
        if hr < 0 {
            return hr;
        }
        let hr = async_io::create_async_texture_info_processor(info, &mut proc_ptr);
        if hr < 0 {
            return hr;
        }
        return async_io::submit_to_pump(pump, loader, proc_ptr, out_hr, std::ptr::null_mut());
    }
    let Ok(bytes) = read_win_file_w(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11GetImageInfoFromMemory(
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        std::ptr::null_mut(),
        info,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11GetImageInfoFromResourceA(
    module: *mut c_void,
    resource: *const u8,
    pump: *mut c_void,
    info: *mut D3DX11_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    if resource.is_null() {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    }
    if !pump.is_null() {
        let mut loader: *mut c_void = std::ptr::null_mut();
        let mut proc_ptr: *mut c_void = std::ptr::null_mut();
        let hr = async_io::create_async_resource_loader_a(module, resource, &mut loader);
        if hr < 0 {
            if !out_hr.is_null() {
                out_hr.write_unaligned(hr);
            }
            return hr;
        }
        let hr = async_io::create_async_texture_info_processor(info, &mut proc_ptr);
        if hr < 0 {
            if !out_hr.is_null() {
                out_hr.write_unaligned(hr);
            }
            return hr;
        }
        return async_io::submit_to_pump(pump, loader, proc_ptr, out_hr, std::ptr::null_mut());
    }
    let Ok(bytes) = read_resource_a(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11GetImageInfoFromMemory(
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        std::ptr::null_mut(),
        info,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11GetImageInfoFromResourceW(
    module: *mut c_void,
    resource: *const u16,
    pump: *mut c_void,
    info: *mut D3DX11_IMAGE_INFO,
    out_hr: *mut HRESULT,
) -> HRESULT {
    if resource.is_null() {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    }
    if !pump.is_null() {
        let mut loader: *mut c_void = std::ptr::null_mut();
        let mut proc_ptr: *mut c_void = std::ptr::null_mut();
        let hr = async_io::create_async_resource_loader_w(module, resource, &mut loader);
        if hr < 0 {
            if !out_hr.is_null() {
                out_hr.write_unaligned(hr);
            }
            return hr;
        }
        let hr = async_io::create_async_texture_info_processor(info, &mut proc_ptr);
        if hr < 0 {
            if !out_hr.is_null() {
                out_hr.write_unaligned(hr);
            }
            return hr;
        }
        return async_io::submit_to_pump(pump, loader, proc_ptr, out_hr, std::ptr::null_mut());
    }
    let Ok(bytes) = read_resource_w(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11GetImageInfoFromMemory(
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        std::ptr::null_mut(),
        info,
        out_hr,
    )
}

// ============================================================================
// Texture & SRV Creation
// ============================================================================

unsafe fn create_d3d11_texture_from_bytes(
    device: *mut c_void,
    bytes: &[u8],
    load_info_ptr: *const D3DX11_IMAGE_LOAD_INFO,
    out_texture: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_texture);
    if device.is_null() || out_texture.is_null() || bytes.is_empty() {
        return E_INVALIDARG;
    }
    let li = if load_info_ptr.is_null() {
        D3DX11_IMAGE_LOAD_INFO::default()
    } else {
        load_info_ptr.read_unaligned()
    };

    let point_filter = (li.Filter & 0xFFFF) == 2; // D3DX11_FILTER_POINT
    let decoded = match decode_image_to_texture(
        bytes,
        li.Width,
        li.Height,
        li.MipLevels,
        li.Format,
        point_filter,
    ) {
        Ok(t) => t,
        Err(hr) => return hr,
    };

    if !li.pSrcInfo.is_null() {
        if let Ok(src_info) = decoded.info.to_d3dx10() {
            li.pSrcInfo.write_unaligned(src_info);
        }
    }

    let d3d_usage = if li.Usage == D3DX_DEFAULT {
        usage::DEFAULT
    } else {
        li.Usage
    };
    let d3d_bind = if li.BindFlags == D3DX_DEFAULT {
        bind_flag::SHADER_RESOURCE
    } else {
        li.BindFlags
    };
    let d3d_cpu = if li.CpuAccessFlags == D3DX_DEFAULT {
        0
    } else {
        li.CpuAccessFlags
    };
    let d3d_misc = if li.MiscFlags == D3DX_DEFAULT {
        decoded.misc_flags
    } else {
        li.MiscFlags | decoded.misc_flags
    };

    let init_data: Vec<D3D11_SUBRESOURCE_DATA> = decoded
        .subresources
        .iter()
        .map(|s| D3D11_SUBRESOURCE_DATA {
            pSysMem: s.data.as_ptr() as *const c_void,
            SysMemPitch: s.row_pitch,
            SysMemSlicePitch: s.slice_pitch,
        })
        .collect();
    let init_ptr = if init_data.is_empty() {
        std::ptr::null()
    } else {
        init_data.as_ptr()
    };

    let mut tex: *mut c_void = std::ptr::null_mut();
    let hr = match decoded.dimension {
        resource_dim::TEXTURE1D => {
            let desc = D3D11_TEXTURE1D_DESC {
                Width: decoded.width,
                MipLevels: decoded.mip_levels,
                ArraySize: decoded.array_size,
                Format: decoded.dxgi_format,
                Usage: d3d_usage,
                BindFlags: d3d_bind,
                CPUAccessFlags: d3d_cpu,
                MiscFlags: d3d_misc,
            };
            // ID3D11Device::CreateTexture1D = slot 4
            com_call_slot(
                device,
                4,
                &desc as *const D3D11_TEXTURE1D_DESC as u64,
                init_ptr as u64,
                &mut tex as *mut *mut c_void as u64,
            )
        }
        resource_dim::TEXTURE3D => {
            let desc = D3D11_TEXTURE3D_DESC {
                Width: decoded.width,
                Height: decoded.height,
                Depth: decoded.depth,
                MipLevels: decoded.mip_levels,
                Format: decoded.dxgi_format,
                Usage: d3d_usage,
                BindFlags: d3d_bind,
                CPUAccessFlags: d3d_cpu,
                MiscFlags: d3d_misc,
            };
            // ID3D11Device::CreateTexture3D = slot 6
            com_call_slot(
                device,
                6,
                &desc as *const D3D11_TEXTURE3D_DESC as u64,
                init_ptr as u64,
                &mut tex as *mut *mut c_void as u64,
            )
        }
        _ => {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: decoded.width,
                Height: decoded.height,
                MipLevels: decoded.mip_levels,
                ArraySize: decoded.array_size,
                Format: decoded.dxgi_format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: d3d_usage,
                BindFlags: d3d_bind,
                CPUAccessFlags: d3d_cpu,
                MiscFlags: d3d_misc,
            };
            // ID3D11Device::CreateTexture2D = slot 5
            com_call_slot(
                device,
                5,
                &desc as *const D3D11_TEXTURE2D_DESC as u64,
                init_ptr as u64,
                &mut tex as *mut *mut c_void as u64,
            )
        }
    };
    if hr >= 0 {
        out_texture.write_unaligned(tex);
    }
    hr
}

pub unsafe extern "win64" fn D3DX11CreateTextureFromMemory(
    device: *mut c_void,
    src_data: *const c_void,
    src_data_size: usize,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    _pump: *mut c_void,
    out_texture: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_texture);
    if device.is_null() || src_data.is_null() || src_data_size == 0 || out_texture.is_null() {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_INVALIDARG);
        }
        return E_INVALIDARG;
    }
    let slice = std::slice::from_raw_parts(src_data as *const u8, src_data_size);
    let hr = create_d3d11_texture_from_bytes(device, slice, load_info, out_texture);
    if !out_hr.is_null() {
        out_hr.write_unaligned(hr);
    }
    hr
}

pub unsafe extern "win64" fn D3DX11CreateTextureFromFileA(
    device: *mut c_void,
    filename: *const u8,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_texture: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_texture);
    let Ok(bytes) = read_win_file_a(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11CreateTextureFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_texture,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11CreateTextureFromFileW(
    device: *mut c_void,
    filename: *const u16,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_texture: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_texture);
    let Ok(bytes) = read_win_file_w(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11CreateTextureFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_texture,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11CreateTextureFromResourceA(
    device: *mut c_void,
    module: *mut c_void,
    resource: *const u8,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_texture: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_texture);
    let Ok(bytes) = read_resource_a(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11CreateTextureFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_texture,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11CreateTextureFromResourceW(
    device: *mut c_void,
    module: *mut c_void,
    resource: *const u16,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_texture: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_texture);
    let Ok(bytes) = read_resource_w(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11CreateTextureFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_texture,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11CreateShaderResourceViewFromMemory(
    device: *mut c_void,
    src_data: *const c_void,
    src_data_size: usize,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_srv: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_srv);
    if device.is_null() || src_data.is_null() || src_data_size == 0 || out_srv.is_null() {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_INVALIDARG);
        }
        return E_INVALIDARG;
    }
    let mut tex: *mut c_void = std::ptr::null_mut();
    let hr = D3DX11CreateTextureFromMemory(
        device,
        src_data,
        src_data_size,
        load_info,
        pump,
        &mut tex,
        std::ptr::null_mut(),
    );
    if hr < 0 || tex.is_null() {
        if !out_hr.is_null() {
            out_hr.write_unaligned(hr);
        }
        return hr;
    }
    let mut srv: *mut c_void = std::ptr::null_mut();
    // ID3D11Device::CreateShaderResourceView = slot 7
    let hr = com_call_slot(
        device,
        7,
        tex as u64,
        0, // NULL desc => default view of entire resource
        &mut srv as *mut *mut c_void as u64,
    );
    com_call_release(tex);
    if hr >= 0 {
        out_srv.write_unaligned(srv);
    }
    if !out_hr.is_null() {
        out_hr.write_unaligned(hr);
    }
    hr
}

pub unsafe extern "win64" fn D3DX11CreateShaderResourceViewFromFileA(
    device: *mut c_void,
    filename: *const u8,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_srv: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_srv);
    let Ok(bytes) = read_win_file_a(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11CreateShaderResourceViewFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_srv,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11CreateShaderResourceViewFromFileW(
    device: *mut c_void,
    filename: *const u16,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_srv: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_srv);
    let Ok(bytes) = read_win_file_w(filename) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(D3D11_ERROR_FILE_NOT_FOUND);
        }
        return D3D11_ERROR_FILE_NOT_FOUND;
    };
    D3DX11CreateShaderResourceViewFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_srv,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11CreateShaderResourceViewFromResourceA(
    device: *mut c_void,
    module: *mut c_void,
    resource: *const u8,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_srv: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_srv);
    let Ok(bytes) = read_resource_a(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11CreateShaderResourceViewFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_srv,
        out_hr,
    )
}

pub unsafe extern "win64" fn D3DX11CreateShaderResourceViewFromResourceW(
    device: *mut c_void,
    module: *mut c_void,
    resource: *const u16,
    load_info: *const D3DX11_IMAGE_LOAD_INFO,
    pump: *mut c_void,
    out_srv: *mut *mut c_void,
    out_hr: *mut HRESULT,
) -> HRESULT {
    write_null_out(out_srv);
    let Ok(bytes) = read_resource_w(module, resource) else {
        if !out_hr.is_null() {
            out_hr.write_unaligned(E_FAIL);
        }
        return E_FAIL;
    };
    D3DX11CreateShaderResourceViewFromMemory(
        device,
        bytes.as_ptr() as *const c_void,
        bytes.len(),
        load_info,
        pump,
        out_srv,
        out_hr,
    )
}

// ============================================================================
// Texture Filtering, Copying & Saving
// ============================================================================

pub unsafe extern "win64" fn D3DX11FilterTexture(
    context: *mut c_void,
    texture: *mut c_void,
    _src_level: u32,
    _filter: u32,
) -> HRESULT {
    if texture.is_null() {
        return E_INVALIDARG;
    }
    let mut device: *mut c_void = std::ptr::null_mut();
    // ID3D11DeviceChild::GetDevice = slot 3
    let _ = com_call_slot(texture, 3, &mut device as *mut *mut c_void as u64, 0, 0);
    if device.is_null() {
        return E_FAIL;
    }

    let mut owned_ctx: *mut c_void = std::ptr::null_mut();
    let ctx = if context.is_null() {
        // ID3D11Device::GetImmediateContext = slot 40
        let _ = com_call_slot(device, 40, &mut owned_ctx as *mut *mut c_void as u64, 0, 0);
        owned_ctx
    } else {
        context
    };

    let mut res_type = 0u32;
    let _ = com_call_slot(texture, 7, &mut res_type as *mut u32 as u64, 0, 0);
    let mut can_gen_mips = false;
    if res_type == resource_dim::TEXTURE2D {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        let _ = com_call_slot(texture, 10, &mut desc as *mut D3D11_TEXTURE2D_DESC as u64, 0, 0);
        can_gen_mips = (desc.MiscFlags & misc_flag::GENERATE_MIPS) != 0
            && (desc.BindFlags & bind_flag::SHADER_RESOURCE) != 0;
    }

    if can_gen_mips && !ctx.is_null() {
        let mut srv: *mut c_void = std::ptr::null_mut();
        let hr = com_call_slot(device, 7, texture as u64, 0, &mut srv as *mut *mut c_void as u64);
        if hr >= 0 && !srv.is_null() {
            // ID3D11DeviceContext::GenerateMips = slot 54
            let _ = com_call_slot(ctx, 54, srv as u64, 0, 0);
            com_call_release(srv);
        }
    }

    if !owned_ctx.is_null() {
        com_call_release(owned_ctx);
    }
    com_call_release(device);
    S_OK
}

pub unsafe extern "win64" fn D3DX11LoadTextureFromTexture(
    context: *mut c_void,
    src_texture: *mut c_void,
    load_info: *const D3DX11_TEXTURE_LOAD_INFO,
    dst_texture: *mut c_void,
) -> HRESULT {
    if src_texture.is_null() || dst_texture.is_null() {
        return E_INVALIDARG;
    }

    let mut owned_ctx: *mut c_void = std::ptr::null_mut();
    let ctx = if context.is_null() {
        let mut device: *mut c_void = std::ptr::null_mut();
        let _ = com_call_slot(src_texture, 3, &mut device as *mut *mut c_void as u64, 0, 0);
        if !device.is_null() {
            let _ = com_call_slot(device, 40, &mut owned_ctx as *mut *mut c_void as u64, 0, 0);
            com_call_release(device);
        }
        owned_ctx
    } else {
        context
    };

    if ctx.is_null() {
        return E_INVALIDARG;
    }

    let full_copy = if load_info.is_null() {
        true
    } else {
        let info = load_info.read_unaligned();
        info.pSrcBox.is_null()
            && info.pDstBox.is_null()
            && info.SrcFirstMip == 0
            && info.DstFirstMip == 0
            && info.SrcFirstElement == 0
            && info.DstFirstElement == 0
            && (info.NumMips == D3DX_DEFAULT || info.NumMips == 0)
            && (info.NumElements == D3DX_DEFAULT || info.NumElements == 0)
    };

    if full_copy {
        // ID3D11DeviceContext::CopyResource = slot 47
        let _ = com_call_slot(ctx, 47, dst_texture as u64, src_texture as u64, 0);
    } else {
        let info = load_info.read_unaligned();
        let mut src_mips = 1u32;
        let mut src_arr = 1u32;
        let mut dst_mips = 1u32;
        let mut res_type = 0u32;
        let _ = com_call_slot(src_texture, 7, &mut res_type as *mut u32 as u64, 0, 0);
        if res_type == resource_dim::TEXTURE2D {
            let mut sdesc = D3D11_TEXTURE2D_DESC::default();
            let mut ddesc = D3D11_TEXTURE2D_DESC::default();
            let _ = com_call_slot(src_texture, 10, &mut sdesc as *mut D3D11_TEXTURE2D_DESC as u64, 0, 0);
            let _ = com_call_slot(dst_texture, 10, &mut ddesc as *mut D3D11_TEXTURE2D_DESC as u64, 0, 0);
            src_mips = sdesc.MipLevels.max(1);
            src_arr = sdesc.ArraySize.max(1);
            dst_mips = ddesc.MipLevels.max(1);
        }
        let num_mips = if info.NumMips == D3DX_DEFAULT || info.NumMips == 0 {
            src_mips.saturating_sub(info.SrcFirstMip).max(1)
        } else {
            info.NumMips
        };
        let num_elems = if info.NumElements == D3DX_DEFAULT || info.NumElements == 0 {
            src_arr.saturating_sub(info.SrcFirstElement).max(1)
        } else {
            info.NumElements
        };
        let (dx, dy, dz) = if !info.pDstBox.is_null() {
            let b = info.pDstBox.read_unaligned();
            (b.left, b.top, b.front)
        } else {
            (0, 0, 0)
        };
        // CopySubresourceRegion takes 9 arguments (exceeding call_guest8's 8-arg limit),
        // so only invoke slot 46 directly when `ctx` is verified to be our native host
        // `D3d11Context` (never transmute a guest/hooked x86-64 COM vtable on ARM64).
        let Some(_native_ctx) =
            crate::d3d12::com::Obj::<crate::d3d11::context::D3d11Context>::from_iface(ctx)
        else {
            if !owned_ctx.is_null() {
                com_call_release(owned_ctx);
            }
            return E_NOTIMPL;
        };
        let vtbl = std::ptr::read_unaligned(ctx as *const *const usize);
        if !vtbl.is_null() {
            let fn_addr = std::ptr::read_unaligned(vtbl.add(46));
            if fn_addr != 0 {
                // ID3D11DeviceContext::CopySubresourceRegion (9 args)
                let copy_region: unsafe extern "win64" fn(
                    *mut c_void,
                    *mut c_void,
                    u32,
                    u32,
                    u32,
                    u32,
                    *mut c_void,
                    u32,
                    *const D3D11_BOX,
                ) = std::mem::transmute(fn_addr);
                for e in 0..num_elems {
                    for m in 0..num_mips {
                        let s_sub = info
                            .SrcFirstElement
                            .saturating_add(e)
                            .saturating_mul(src_mips)
                            .saturating_add(info.SrcFirstMip.saturating_add(m));
                        let d_sub = info
                            .DstFirstElement
                            .saturating_add(e)
                            .saturating_mul(dst_mips)
                            .saturating_add(info.DstFirstMip.saturating_add(m));
                        copy_region(
                            ctx,
                            dst_texture,
                            d_sub,
                            dx,
                            dy,
                            dz,
                            src_texture,
                            s_sub,
                            info.pSrcBox,
                        );
                    }
                }
            }
        }
    }

    if !owned_ctx.is_null() {
        com_call_release(owned_ctx);
    }
    S_OK
}

pub unsafe extern "win64" fn D3DX11SaveTextureToMemory(
    context: *mut c_void,
    texture: *mut c_void,
    _format: u32,
    out_buf: *mut *mut c_void,
    _flags: u32,
) -> HRESULT {
    write_null_out(out_buf);
    if context.is_null() || texture.is_null() || out_buf.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3DX11SaveTextureToFileA(
    context: *mut c_void,
    texture: *mut c_void,
    _format: u32,
    filename: *const u8,
) -> HRESULT {
    if context.is_null() || texture.is_null() || filename.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3DX11SaveTextureToFileW(
    context: *mut c_void,
    texture: *mut c_void,
    _format: u32,
    filename: *const u16,
) -> HRESULT {
    if context.is_null() || texture.is_null() || filename.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

// ============================================================================
// Async Loaders, Processors & ThreadPump Exports
// ============================================================================

pub unsafe extern "win64" fn D3DX11CreateAsyncMemoryLoader(
    data: *const c_void,
    data_size: usize,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_memory_loader(data, data_size, out_loader)
}

pub unsafe extern "win64" fn D3DX11CreateAsyncFileLoaderA(
    filename: *const u8,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_file_loader_a(filename, out_loader)
}

pub unsafe extern "win64" fn D3DX11CreateAsyncFileLoaderW(
    filename: *const u16,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_file_loader_w(filename, out_loader)
}

pub unsafe extern "win64" fn D3DX11CreateAsyncResourceLoaderA(
    module: *mut c_void,
    resource: *const u8,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_resource_loader_a(module, resource, out_loader)
}

pub unsafe extern "win64" fn D3DX11CreateAsyncResourceLoaderW(
    module: *mut c_void,
    resource: *const u16,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_resource_loader_w(module, resource, out_loader)
}

pub unsafe extern "win64" fn D3DX11CreateAsyncTextureInfoProcessor(
    info: *mut D3DX11_IMAGE_INFO,
    out_proc: *mut *mut c_void,
) -> HRESULT {
    async_io::create_async_texture_info_processor(info, out_proc)
}

pub unsafe extern "win64" fn D3DX11CreateThreadPump(
    io_threads: u32,
    proc_threads: u32,
    out_pump: *mut *mut c_void,
) -> HRESULT {
    async_io::create_thread_pump(io_threads, proc_threads, out_pump)
}

// ============================================================================
// Unit Tests (MUST remain at the VERY BOTTOM for build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable_once;
    use crate::misc::d3dx9_43::image::{D3DX10_IFF_BMP, D3DX10_IFF_DDS, DXGI_FORMAT_BC3_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    fn make_2x2_bmp() -> Vec<u8> {
        let mut b = vec![0u8; 54 + 16];
        let total_len = b.len() as u32;
        b[0..2].copy_from_slice(b"BM");
        b[2..6].copy_from_slice(&total_len.to_le_bytes());
        b[10..14].copy_from_slice(&54u32.to_le_bytes());
        b[14..18].copy_from_slice(&40u32.to_le_bytes());
        b[18..22].copy_from_slice(&2i32.to_le_bytes());
        b[22..26].copy_from_slice(&(-2i32).to_le_bytes()); // top-down
        b[26..28].copy_from_slice(&1u16.to_le_bytes());
        b[28..30].copy_from_slice(&32u16.to_le_bytes());
        // BGRA pixel (0,0) = red (B=0, G=0, R=255, A=255)
        b[54..58].copy_from_slice(&[0, 0, 255, 255]);
        b[58..62].copy_from_slice(&[0, 255, 0, 255]);
        b[62..66].copy_from_slice(&[255, 0, 0, 255]);
        b[66..70].copy_from_slice(&[255, 255, 255, 255]);
        b
    }

    #[test]
    fn check_version_and_dds_dx10_info() {
        unsafe {
            assert_eq!(D3DX11CheckVersion(7, 43), TRUE);
            assert_eq!(D3DX11CheckVersion(7, 42), FALSE);
            assert_eq!(D3DX11CheckVersion(29, 43), FALSE);

            let mut dds = vec![0u8; 148];
            dds[0..4].copy_from_slice(b"DDS ");
            dds[4..8].copy_from_slice(&124u32.to_le_bytes());
            dds[8..12].copy_from_slice(&0x0002_1007u32.to_le_bytes());
            dds[12..16].copy_from_slice(&16u32.to_le_bytes());
            dds[16..20].copy_from_slice(&32u32.to_le_bytes());
            dds[28..32].copy_from_slice(&2u32.to_le_bytes());
            dds[76..80].copy_from_slice(&32u32.to_le_bytes());
            dds[80..84].copy_from_slice(&0x4u32.to_le_bytes());
            dds[84..88].copy_from_slice(b"DX10");
            dds[128..132].copy_from_slice(&DXGI_FORMAT_BC3_UNORM.to_le_bytes());
            dds[132..136].copy_from_slice(&resource_dim::TEXTURE2D.to_le_bytes());
            dds[140..144].copy_from_slice(&4u32.to_le_bytes()); // arraySize = 4

            let mut info = D3DX11_IMAGE_INFO::default();
            let mut out_hr = E_FAIL;
            assert_eq!(
                D3DX11GetImageInfoFromMemory(
                    dds.as_ptr() as *const c_void,
                    dds.len(),
                    std::ptr::null_mut(),
                    &mut info,
                    &mut out_hr
                ),
                S_OK
            );
            assert_eq!(out_hr, S_OK);
            assert_eq!(info.Width, 32);
            assert_eq!(info.Height, 16);
            assert_eq!(info.ArraySize, 4);
            assert_eq!(info.MipLevels, 2);
            assert_eq!(info.Format, DXGI_FORMAT_BC3_UNORM);
            assert_eq!(info.ImageFileFormat, D3DX10_IFF_DDS);
        }
    }

    #[repr(C)]
    struct MockD3D11Obj {
        vtbl: *const usize,
        refcount: AtomicU32,
        last_tex_w: u32,
        last_tex_h: u32,
        last_tex_fmt: u32,
        last_first_pixel: [u8; 4],
        srv_created: u32,
        copy_res_calls: u32,
    }

    unsafe extern "win64" fn mock_qi(
        _this: *mut c_void,
        _riid: *const crate::com::Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        crate::types::E_NOINTERFACE
    }
    unsafe extern "win64" fn mock_add_ref(this: *mut c_void) -> u32 {
        (*(this as *mut MockD3D11Obj))
            .refcount
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
    unsafe extern "win64" fn mock_release(this: *mut c_void) -> u32 {
        (*(this as *mut MockD3D11Obj))
            .refcount
            .fetch_sub(1, Ordering::AcqRel)
            .saturating_sub(1)
    }
    unsafe extern "win64" fn mock_create_tex2d(
        this: *mut c_void,
        desc: *const D3D11_TEXTURE2D_DESC,
        init: *const D3D11_SUBRESOURCE_DATA,
        out_tex: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &mut *(this as *mut MockD3D11Obj);
        let d = desc.read_unaligned();
        obj.last_tex_w = d.Width;
        obj.last_tex_h = d.Height;
        obj.last_tex_fmt = d.Format;
        if !init.is_null() {
            let s = init.read_unaligned();
            if !s.pSysMem.is_null() {
                let px = std::slice::from_raw_parts(s.pSysMem as *const u8, 4);
                obj.last_first_pixel.copy_from_slice(px);
            }
        }
        obj.refcount.fetch_add(1, Ordering::Relaxed);
        out_tex.write_unaligned(this);
        S_OK
    }
    unsafe extern "win64" fn mock_create_srv(
        this: *mut c_void,
        _res: *mut c_void,
        _desc: *const c_void,
        out_srv: *mut *mut c_void,
    ) -> HRESULT {
        let obj = &mut *(this as *mut MockD3D11Obj);
        obj.srv_created += 1;
        obj.refcount.fetch_add(1, Ordering::Relaxed);
        out_srv.write_unaligned(this);
        S_OK
    }
    unsafe extern "win64" fn mock_copy_res(
        this: *mut c_void,
        _dst: *mut c_void,
        _src: *mut c_void,
    ) {
        let obj = &mut *(this as *mut MockD3D11Obj);
        obj.copy_res_calls += 1;
    }
    unsafe extern "win64" fn mock_noop() -> HRESULT {
        S_OK
    }

    #[test]
    fn create_texture_srv_and_load_texture_from_texture_with_mock_device() {
        static VTBL: OnceLock<[usize; 55]> = OnceLock::new();
        let vtbl_ptr = register_vtable_once(&VTBL, || {
            let mut slots = [mock_noop as *const () as usize; 55];
            slots[0] = mock_qi as *const () as usize;
            slots[1] = mock_add_ref as *const () as usize;
            slots[2] = mock_release as *const () as usize;
            slots[5] = mock_create_tex2d as *const () as usize;
            slots[7] = mock_create_srv as *const () as usize;
            slots[46] = 0xDEAD_BEEF; // poison slot 46: must never be transmuted on non-native ctx
            slots[47] = mock_copy_res as *const () as usize;
            slots
        });

        unsafe {
            let mut dev = MockD3D11Obj {
                vtbl: vtbl_ptr,
                refcount: AtomicU32::new(1),
                last_tex_w: 0,
                last_tex_h: 0,
                last_tex_fmt: 0,
                last_first_pixel: [0; 4],
                srv_created: 0,
                copy_res_calls: 0,
            };
            let dev_ptr = &mut dev as *mut MockD3D11Obj as *mut c_void;
            let bmp = make_2x2_bmp();

            let mut src_info = D3DX11_IMAGE_INFO::default();
            let mut li = D3DX11_IMAGE_LOAD_INFO::default();
            li.pSrcInfo = &mut src_info;

            let mut srv: *mut c_void = std::ptr::null_mut();
            let mut hr_out = E_FAIL;
            let hr = D3DX11CreateShaderResourceViewFromMemory(
                dev_ptr,
                bmp.as_ptr() as *const c_void,
                bmp.len(),
                &li,
                std::ptr::null_mut(),
                &mut srv,
                &mut hr_out,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(hr_out, S_OK);
            assert!(!srv.is_null());
            assert_eq!(dev.last_tex_w, 2);
            assert_eq!(dev.last_tex_h, 2);
            assert_eq!(dev.last_tex_fmt, DXGI_FORMAT_R8G8B8A8_UNORM);
            assert_eq!(dev.last_first_pixel, [255, 0, 0, 255]); // RGBA red
            assert_eq!(dev.srv_created, 1);
            assert_eq!(src_info.ImageFileFormat, D3DX10_IFF_BMP);

            // CopyResource path in D3DX11LoadTextureFromTexture (separate mock texture vtable
            // where slot 7 is ID3D11Resource::GetType, not ID3D11Device::CreateShaderResourceView).
            static RES_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
            unsafe extern "win64" fn mock_get_type(_this: *mut c_void, out_ty: *mut u32) {
                if !out_ty.is_null() {
                    out_ty.write_unaligned(resource_dim::TEXTURE2D);
                }
            }
            unsafe extern "win64" fn mock_get_desc(
                _this: *mut c_void,
                out_desc: *mut D3D11_TEXTURE2D_DESC,
            ) {
                if !out_desc.is_null() {
                    let mut d = D3D11_TEXTURE2D_DESC::default();
                    d.Width = 2;
                    d.Height = 2;
                    d.MipLevels = 1;
                    d.ArraySize = 1;
                    out_desc.write_unaligned(d);
                }
            }
            let res_vtbl_ptr = register_vtable_once(&RES_VTBL, || {
                let mut slots = [mock_noop as *const () as usize; 16];
                slots[0] = mock_qi as *const () as usize;
                slots[1] = mock_add_ref as *const () as usize;
                slots[2] = mock_release as *const () as usize;
                slots[7] = mock_get_type as *const () as usize;
                slots[10] = mock_get_desc as *const () as usize;
                slots
            });
            let mut tex = MockD3D11Obj {
                vtbl: res_vtbl_ptr,
                refcount: AtomicU32::new(1),
                last_tex_w: 0,
                last_tex_h: 0,
                last_tex_fmt: 0,
                last_first_pixel: [0; 4],
                srv_created: 0,
                copy_res_calls: 0,
            };
            let tex_ptr = &mut tex as *mut MockD3D11Obj as *mut c_void;

            assert_eq!(
                D3DX11LoadTextureFromTexture(dev_ptr, tex_ptr, std::ptr::null(), tex_ptr),
                S_OK
            );
            assert_eq!(dev.copy_res_calls, 1);

            // Partial-copy path with a non-native (mock/guest) context must return E_NOTIMPL
            // rather than directly transmuting vtable slot 46 (CopySubresourceRegion).
            let load_info = D3DX11_TEXTURE_LOAD_INFO {
                pSrcBox: std::ptr::null_mut(),
                pDstBox: std::ptr::null_mut(),
                SrcFirstMip: 0,
                DstFirstMip: 0,
                NumMips: 1,
                SrcFirstElement: 0,
                DstFirstElement: 0,
                NumElements: 1,
                Filter: 0,
                MipFilter: 0,
            };
            assert_eq!(
                D3DX11LoadTextureFromTexture(dev_ptr, tex_ptr, &load_info, tex_ptr),
                E_NOTIMPL
            );
        }
    }

    fn make_synthetic_pe_with_rcdata(name: &str, payload: &[u8]) -> Vec<u8> {
        let mut pe = vec![0u8; 0x200 + payload.len()];
        pe[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        pe[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        pe[0x40..0x44].copy_from_slice(&0x4550u32.to_le_bytes());
        pe[0xC4..0xC8].copy_from_slice(&16u32.to_le_bytes());
        pe[0xD8..0xDC].copy_from_slice(&0x100u32.to_le_bytes());
        pe[0xDC..0xE0].copy_from_slice(&0x100u32.to_le_bytes());

        let root = 0x100usize;
        pe[root + 14..root + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[root + 16..root + 20].copy_from_slice(&10u32.to_le_bytes());
        pe[root + 20..root + 24].copy_from_slice(&(0x8000_0000u32 | 0x18).to_le_bytes());

        let tdir = root + 0x18;
        pe[tdir + 12..tdir + 14].copy_from_slice(&1u16.to_le_bytes());
        pe[tdir + 16..tdir + 20].copy_from_slice(&(0x8000_0000u32 | 0x58).to_le_bytes());
        pe[tdir + 20..tdir + 24].copy_from_slice(&(0x8000_0000u32 | 0x30).to_le_bytes());

        let ldir = root + 0x30;
        pe[ldir + 14..ldir + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[ldir + 16..ldir + 20].copy_from_slice(&0x0409u32.to_le_bytes());
        pe[ldir + 20..ldir + 24].copy_from_slice(&0x48u32.to_le_bytes());

        let dent = root + 0x48;
        pe[dent..dent + 4].copy_from_slice(&0x200u32.to_le_bytes());
        pe[dent + 4..dent + 8].copy_from_slice(&(payload.len() as u32).to_le_bytes());

        let utf16: Vec<u16> = name.encode_utf16().collect();
        let npos = root + 0x58;
        pe[npos..npos + 2].copy_from_slice(&(utf16.len() as u16).to_le_bytes());
        for (i, ch) in utf16.iter().enumerate() {
            pe[npos + 2 + i * 2..npos + 4 + i * 2].copy_from_slice(&ch.to_le_bytes());
        }

        pe[0x200..0x200 + payload.len()].copy_from_slice(payload);
        pe
    }

    #[test]
    fn async_resource_image_info_queues_safely_on_pump_d3dx11() {
        unsafe {
            let bmp = make_2x2_bmp();
            let pe = make_synthetic_pe_with_rcdata("BMPIMG", &bmp);
            let hmod = pe.as_ptr() as *mut c_void;

            let mut pump: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DX11CreateThreadPump(1, 1, &mut pump), S_OK);
            assert!(!pump.is_null());

            let mut info_a = D3DX11_IMAGE_INFO::default();
            let mut hr_a: HRESULT = E_FAIL;
            let mut info_w = D3DX11_IMAGE_INFO::default();
            let mut hr_w: HRESULT = E_FAIL;

            assert_eq!(
                D3DX11GetImageInfoFromResourceA(
                    hmod,
                    b"BMPIMG\0".as_ptr(),
                    pump,
                    &mut info_a,
                    &mut hr_a,
                ),
                S_OK
            );
            let res_w: Vec<u16> = "BMPIMG\0".encode_utf16().collect();
            assert_eq!(
                D3DX11GetImageInfoFromResourceW(
                    hmod,
                    res_w.as_ptr(),
                    pump,
                    &mut info_w,
                    &mut hr_w,
                ),
                S_OK
            );

            let vtbl = *(pump as *const *const *const c_void);
            let get_count: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtbl.add(4));
            let wait_all: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(5));
            assert_eq!(get_count(pump), 2);
            assert_eq!(wait_all(pump), S_OK);
            assert_eq!(get_count(pump), 0);
            assert_eq!(hr_a, S_OK);
            assert_eq!(info_a.Width, 2);
            assert_eq!(info_a.Height, 2);
            assert_eq!(info_a.ImageFileFormat, D3DX10_IFF_BMP);
            assert_eq!(hr_w, S_OK);
            assert_eq!(info_w.Width, 2);
            assert_eq!(info_w.Height, 2);
            assert_eq!(info_w.ImageFileFormat, D3DX10_IFF_BMP);
            assert_eq!(com_call_release(pump), 0);
        }
    }

    #[test]
    fn thread_pump_and_async_memory_loader_d3dx11() {
        unsafe {
            let mut pump: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DX11CreateThreadPump(1, 2, &mut pump), S_OK);
            assert!(!pump.is_null());

            let bmp = make_2x2_bmp();
            let mut info = D3DX11_IMAGE_INFO::default();
            let mut hr_out = E_FAIL;
            assert_eq!(
                D3DX11GetImageInfoFromMemory(
                    bmp.as_ptr() as *const c_void,
                    bmp.len(),
                    pump,
                    &mut info,
                    &mut hr_out
                ),
                S_OK
            );
            let vtbl = *(pump as *const *const *const c_void);
            let process_dev: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(*vtbl.add(6));
            assert_eq!(process_dev(pump, 1), S_OK);
            assert_eq!(hr_out, S_OK);
            assert_eq!(info.Width, 2);
            assert_eq!(info.Height, 2);
            assert_eq!(com_call_release(pump), 0);
        }
    }

    #[test]
    fn exports_present_in_d3dx11_43_table() {
        for sym in [
            "D3DX11CheckVersion",
            "D3DX11CompileFromMemory",
            "D3DX11CompileFromFileA",
            "D3DX11CompileFromFileW",
            "D3DX11CompileFromResourceA",
            "D3DX11CompileFromResourceW",
            "D3DX11GetImageInfoFromMemory",
            "D3DX11GetImageInfoFromFileA",
            "D3DX11GetImageInfoFromFileW",
            "D3DX11CreateTextureFromMemory",
            "D3DX11CreateTextureFromFileA",
            "D3DX11CreateTextureFromFileW",
            "D3DX11CreateShaderResourceViewFromMemory",
            "D3DX11CreateShaderResourceViewFromFileA",
            "D3DX11CreateShaderResourceViewFromFileW",
            "D3DX11FilterTexture",
            "D3DX11LoadTextureFromTexture",
            "D3DX11CreateAsyncMemoryLoader",
            "D3DX11CreateAsyncFileLoaderA",
            "D3DX11CreateAsyncFileLoaderW",
            "D3DX11CreateThreadPump",
        ] {
            assert!(crate::lookup("d3dx11_43.dll", sym).is_some(), "missing d3dx11_43.dll!{sym}");
        }
    }
}
