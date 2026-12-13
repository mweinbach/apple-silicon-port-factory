//! Wine 12 libs/vkd3d/{include/vkd3d_utils.h,libs/vkd3d-utils/
//! vkd3d_utils_main.c,libs/vkd3d-utils/reflection.c} (LGPL-2.1-or-later).
//! These seven functions use the same Win64 structures and COM lifetimes
//! as the runtime's existing compiler and D3D12 providers.
use super::*;
use crate::misc::{d3d10, d3dcompiler_47 as compiler};
use crate::{
    com::{guid, Guid},
    d3d12,
    types::E_NOINTERFACE,
};

pub unsafe extern "win64" fn vkd3d_D3DPreprocess(
    source: usize,
    size: usize,
    name: usize,
    defines: usize,
    include: usize,
    code: usize,
    messages: usize,
) -> i32 {
    compiler::D3DPreprocess(
        source as _,
        size,
        name as _,
        defines as _,
        include as _,
        code as _,
        messages as _,
    )
}

pub unsafe extern "win64" fn vkd3d_D3DCompile2VKD3D(
    source: usize,
    size: usize,
    name: usize,
    defines: usize,
    include: usize,
    entry: usize,
    target: usize,
    flags: u32,
    // Consecutive Win64 stack slots must each consume eight bytes on arm64.
    effects: usize,
    secondary_flags: usize,
    secondary: usize,
    secondary_size: usize,
    code: usize,
    messages: usize,
    version: u32,
) -> i32 {
    if !output::<usize>(code) || (messages != 0 && !output::<usize>(messages)) {
        return E_INVALIDARG;
    }
    write(code, 0usize);
    write(messages, 0usize);
    let Some(profile) = compiler::shader_arg(target as _, "") else {
        return E_INVALIDARG;
    };
    if secondary_size != 0 {
        if !valid(secondary, secondary_size, false) {
            return E_INVALIDARG;
        }
        // The native compiler cannot merge a second effect bytecode stream.
        if messages != 0 {
            write(
                messages,
                d3d12::blob::error("Secondary effect data is not supported by the native compiler.")
                    as usize,
            );
        }
        return E_FAIL;
    }
    if version <= 39 && matches!(profile.as_str(), "fx_4_0" | "fx_4_1") {
        if size == 0 || !valid(source, size, false) {
            return E_INVALIDARG;
        }
        let (Some(name), Some(defines)) = (
            compiler::shader_arg(name as _, ""),
            compiler::preproc::read_guest_defines(defines as _),
        ) else {
            return E_INVALIDARG;
        };
        let text = String::from_utf8_lossy(std::slice::from_raw_parts(source as *const u8, size));
        let result =
            compiler::preproc::preprocess_hlsl_source(&text, &name, &defines, include as _)
                .and_then(|pre| {
                    compiler::compile_preprocessed(
                        &pre,
                        &name,
                        "",
                        &profile,
                        flags,
                        effects as u32,
                        true,
                    )
                });
        if !output::<usize>(code) || (messages != 0 && !output::<usize>(messages)) {
            return E_INVALIDARG;
        }
        return match result {
            Ok((bytes, _)) => {
                write(code, d3d12::blob::new(bytes) as usize);
                S_OK
            }
            Err(e) => {
                if messages != 0 {
                    write(messages, d3d12::blob::error(&e) as usize);
                }
                E_FAIL
            }
        };
    }
    compiler::D3DCompile2(
        source as _,
        size,
        name as _,
        defines as _,
        include as _,
        entry as _,
        target as _,
        flags,
        effects,
        secondary_flags,
        secondary as _,
        secondary_size,
        code as _,
        messages as _,
    )
}
pub unsafe extern "win64" fn vkd3d_D3DReflectVKD3D(
    data: usize,
    size: usize,
    iid: usize,
    dst: usize,
    version: u32,
) -> i32 {
    if !output::<usize>(dst) {
        return E_INVALIDARG;
    }
    write(dst, 0usize);
    let Some(id) = read::<Guid>(iid) else {
        return E_INVALIDARG;
    };
    if version < 40 {
        if version < 33 && id != d3d10::IID_ID3D10ShaderReflection {
            return E_NOINTERFACE;
        }
        return d3d10::compiler_reflection::reflect(version, data as _, size, iid as _, dst as _);
    }
    if version < 47 {
        let sdk = if (43..46).contains(&version) {
            43
        } else {
            version
        };
        return compiler::legacy_reflect(sdk, data as _, size, iid as _, dst as _);
    }
    if id != guid("8d536ca1-0cca-4956-a837-786963755584")
        && id != guid("5a58797d-a72c-478d-8ba2-efc6b0efe88e")
    {
        return E_NOINTERFACE;
    }
    compiler::D3DReflect(data as _, size, iid as _, dst as _)
}

/// Check the guest array graph before handing it to the native ABI decoder.
/// The parameter union at +8 holds a 16-byte table or inline constants.
pub(super) unsafe fn root_pointers(desc: usize, version: u32) -> bool {
    if !matches!(version, 1 | 2) || !valid(desc, 36, false) {
        return false;
    }
    let np = (desc as *const u32).read_unaligned() as usize;
    let params = ((desc + 8) as *const usize).read_unaligned();
    let ns = ((desc + 16) as *const u32).read_unaligned() as usize;
    let samplers = ((desc + 24) as *const usize).read_unaligned();
    if np > 65536
        || ns > 65536
        || !valid(params, np * 32, false)
        || !valid(samplers, ns * 52, false)
    {
        return false;
    }
    let mut total = 0usize;
    for i in 0..np {
        let p = params + i * 32;
        if (p as *const u32).read_unaligned() != 0 {
            continue;
        }
        let nr = ((p + 8) as *const u32).read_unaligned() as usize;
        let ranges = ((p + 16) as *const usize).read_unaligned();
        total += nr;
        if total > 1_048_576 || !valid(ranges, nr * if version == 1 { 20 } else { 24 }, false) {
            return false;
        }
    }
    true
}

unsafe fn root_outputs(dst: usize, err: usize) -> bool {
    if !output::<usize>(dst) || (err != 0 && !output::<usize>(err)) {
        return false;
    }
    write(dst, 0usize);
    write(err, 0usize);
    true
}
pub unsafe extern "win64" fn vkd3d_serialize_root_signature(
    desc: usize,
    version: u32,
    dst: usize,
    err: usize,
) -> i32 {
    if !root_outputs(dst, err) || version != 1 || !root_pointers(desc, version) {
        return E_INVALIDARG;
    }
    d3d12::D3D12SerializeRootSignature(desc as _, version, dst as _, err as _)
}
pub unsafe extern "win64" fn vkd3d_serialize_versioned_root_signature(
    desc: usize,
    dst: usize,
    err: usize,
) -> i32 {
    if !root_outputs(dst, err) {
        return E_INVALIDARG;
    }
    let Some(version) = read::<u32>(desc) else {
        return E_INVALIDARG;
    };
    if !root_pointers(desc.saturating_add(8), version) {
        return E_INVALIDARG;
    }
    d3d12::D3D12SerializeVersionedRootSignature(desc as _, dst as _, err as _)
}
unsafe fn deserialize(data: usize, size: usize, iid: usize, dst: usize, versioned: bool) -> i32 {
    if !root_outputs(dst, 0)
        || !valid(iid, 16, false)
        || size == 0
        || size > u32::MAX as usize
        || !valid(data, size, false)
    {
        return E_INVALIDARG;
    }
    if versioned {
        d3d12::D3D12CreateVersionedRootSignatureDeserializer(data as _, size, iid as _, dst as _)
    } else {
        d3d12::D3D12CreateRootSignatureDeserializer(data as _, size, iid as _, dst as _)
    }
}
pub unsafe extern "win64" fn vkd3d_create_root_signature_deserializer(
    data: usize,
    size: usize,
    iid: usize,
    dst: usize,
) -> i32 {
    deserialize(data, size, iid, dst, false)
}
pub unsafe extern "win64" fn vkd3d_create_versioned_root_signature_deserializer(
    data: usize,
    size: usize,
    iid: usize,
    dst: usize,
) -> i32 {
    deserialize(data, size, iid, dst, true)
}
