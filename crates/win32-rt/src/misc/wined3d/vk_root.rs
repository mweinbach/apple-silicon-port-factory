//! vkd3d-shader 2.2 root descriptions, conversions and ownership. Adapted
//! from Wine 12 libs/vkd3d/libs/vkd3d-shader/dxbc.c (LGPL-2.1-or-later).
//! Reuse the same RTS0 parser and ABI reader as the D3D12 device.
use super::*;
use dxil_metal::root_signature::{DescriptorRangeType, RootParameterKind, RootSignatureDesc};

type Parameters = (Vec<[u64; 4]>, Vec<Vec<u32>>);
type Samplers = Vec<[u32; 13]>;

unsafe fn root(src: usize) -> Result<RootSignatureDesc, String> {
    let v = read::<u32>(src).ok_or("Missing root signature.")?;
    if !root_pointers(src.saturating_add(8), v) {
        return Err("Invalid root signature version or arrays.".into());
    }
    d3d12_metal::rootsig::desc_from_versioned(src as _)
}
fn pair(x: u32, y: u32) -> u64 {
    u64::from(x) | (u64::from(y) << 32)
}
unsafe fn materialize(dst: usize, d: &RootSignatureDesc, v: u32) -> i32 {
    if !output::<[usize; 6]>(dst) || !matches!(v, 1 | 2) {
        return BAD_ARGUMENT;
    }
    let mut params = Vec::with_capacity(d.parameters.len());
    let mut tables = vec![];
    let upgrade = d.version as u32 == 1 && v == 2;
    for p in &d.parameters {
        let mut words = [p.kind.raw_type() as u64, 0, 0, p.visibility as u64];
        match &p.kind {
            RootParameterKind::DescriptorTable(ranges) => {
                let mut data = Vec::with_capacity(ranges.len() * if v == 1 { 5 } else { 6 });
                for r in ranges {
                    data.extend_from_slice(&[
                        r.range_type as u32,
                        r.num_descriptors,
                        r.base_shader_register,
                        r.register_space,
                    ]);
                    if v == 2 {
                        data.push(if upgrade { 3 } else { r.flags });
                    }
                    data.push(r.offset_in_descriptors_from_table_start);
                }
                if !data.is_empty() {
                    words[1] = ranges.len() as u64;
                    words[2] = data.as_ptr() as u64;
                    tables.push(data);
                }
            }
            RootParameterKind::Constants {
                shader_register,
                register_space,
                num_32bit_values,
            } => {
                words[1] = pair(*shader_register, *register_space);
                words[2] = u64::from(*num_32bit_values);
            }
            RootParameterKind::Descriptor(_, desc) => {
                words[1] = pair(desc.shader_register, desc.register_space);
                if v == 2 {
                    words[2] = if upgrade { 2 } else { u64::from(desc.flags) };
                }
            }
        }
        params.push(words);
    }
    let samplers = d
        .static_samplers
        .iter()
        .map(|s| {
            [
                s.filter,
                s.address_u,
                s.address_v,
                s.address_w,
                s.mip_lod_bias.to_bits(),
                s.max_anisotropy,
                s.comparison_func,
                s.border_color,
                s.min_lod.to_bits(),
                s.max_lod.to_bits(),
                s.shader_register,
                s.register_space,
                s.visibility,
            ]
        })
        .collect::<Samplers>();
    let desc = [
        v as usize,
        params.len(),
        if params.is_empty() {
            0
        } else {
            params.as_ptr() as usize
        },
        samplers.len(),
        if samplers.is_empty() {
            0
        } else {
            samplers.as_ptr() as usize
        },
        d.flags as usize,
    ];
    keep::<Parameters>(desc[2], (params, tables));
    keep::<Samplers>(desc[4], samplers);
    write(dst, desc);
    S_OK
}
pub unsafe extern "win64" fn vkd3d_shader_free_root_signature(desc: usize) {
    if !output::<[usize; 6]>(desc) || !matches!(read::<u32>(desc), Some(1 | 2)) {
        return;
    }
    if let Some(addr) = read::<usize>(desc + 16) {
        dispose::<Parameters>(addr);
    }
    if let Some(addr) = read::<usize>(desc + 32) {
        dispose::<Samplers>(addr);
    }
    write(desc, [0usize; 6]);
}
pub unsafe extern "win64" fn vkd3d_shader_convert_root_signature(
    dst: usize,
    version: u32,
    src: usize,
) -> i32 {
    if dst == src || !matches!(version, 1 | 2) || read::<u32>(src) == Some(version) {
        return BAD_ARGUMENT;
    }
    let Ok(d) = root(src) else {
        return BAD_ARGUMENT;
    };
    materialize(dst, &d, version)
}
pub unsafe extern "win64" fn vkd3d_shader_parse_root_signature(
    code: usize,
    dst: usize,
    messages: usize,
) -> i32 {
    if !messages_start(messages) || !output::<[usize; 6]>(dst) {
        return BAD_ARGUMENT;
    }
    write(dst, [0usize; 6]);
    let Some(bytes) = read::<Code>(code).and_then(|v| v.bytes()) else {
        return BAD_ARGUMENT;
    };
    let c = match container(bytes, 0) {
        Ok(c) => c,
        Err(e) => return message(messages, BAD_ARGUMENT, e),
    };
    let Some(data) = c.part(*b"RTS0") else {
        // The Wine section walker leaves the output cleared when absent.
        return S_OK;
    };
    let desc = match RootSignatureDesc::from_rts0(data) {
        Ok(d) => d,
        Err(e) => return message(messages, BAD_ARGUMENT, e.to_string()),
    };
    materialize(dst, &desc, desc.version as u32)
}
pub unsafe extern "win64" fn vkd3d_shader_serialize_root_signature(
    src: usize,
    dst: usize,
    messages: usize,
) -> i32 {
    if !messages_start(messages) || !output::<Code>(dst) {
        return BAD_ARGUMENT;
    }
    let d = match root(src) {
        Ok(d) => d,
        Err(e) => return message(messages, BAD_ARGUMENT, e),
    };
    for p in &d.parameters {
        if let RootParameterKind::DescriptorTable(ranges) = &p.kind {
            let sampler = |r: &dxil_metal::root_signature::DescriptorRange| {
                r.range_type == DescriptorRangeType::Sampler
            };
            if ranges.iter().any(sampler) && !ranges.iter().all(sampler) {
                return message(
                    messages,
                    BAD_ARGUMENT,
                    "Cannot mix resources and samplers in one descriptor table.",
                );
            }
        }
    }
    publish_code(dst, d.to_blob(), false)
}
