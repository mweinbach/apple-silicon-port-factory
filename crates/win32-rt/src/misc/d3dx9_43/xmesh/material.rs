// SPDX-License-Identifier: LGPL-2.1-or-later
//! Packed D3DXMATERIAL and D3DXEFFECTINSTANCE buffers. Adapted from Wine
//! 12.0-rc2 dlls/d3dx9_36/mesh.c, see the authors in xmesh.rs.

use super::{bytes, checked_size, copy_string, put_u32, put_u64, xfile, Hr, Node, Reader};
use super::{storage, LIMIT};
use crate::com::{guid, Guid};
use crate::types::{E_FAIL, E_OUTOFMEMORY};

// D3DMATERIAL9's 68 bytes are followed by four bytes of padding and an
// optional filename pointer on Win64. The same colors and exponent are
// used by the default parameter records in the optional effect buffer.
const MATERIAL_BYTES: usize = 80;
const EFFECT_BYTES: usize = 24;
const DEFAULT_BYTES: usize = 24;
const PARAMS: [(&[u8], usize, usize); 5] = [
    (b"Diffuse\0", 0, 16),
    (b"Power\0", 64, 4),
    (b"Specular\0", 32, 16),
    (b"Emissive\0", 48, 16),
    (b"Ambient\0", 16, 16),
];
const TEXTURE: &[u8] = b"Texture0@Name\0";

// Direct3D 9 EffectInstance, EffectParamString, EffectParamFloats and
// EffectParamDWord. Each STRING in the Lock payload is a Win64 pointer.
// These are material metadata, never a request to load an effect file.
pub(super) const EFFECT: Guid = guid("e331f7e4-0559-4cc2-8e99-1cec1657928f");
const STRING: Guid = guid("1dbc4c88-94c1-46ee-9076-2c28818c9481");
const FLOATS: Guid = guid("3014b9a0-62f5-478c-9b86-e4ac9f4e418b");
const DWORD: Guid = guid("e13963bc-ae51-4c5d-b00f-cfa3a9d97ce5");

pub(super) fn effect_parameter(kind: Guid) -> bool {
    [STRING, FLOATS, DWORD].contains(&kind)
}

pub(super) fn string_offsets(kind: Guid) -> &'static [usize] {
    if kind == STRING {
        &[0, 8]
    } else if [
        xfile::TEXTURE_FILENAME,
        xfile::SKIN_WEIGHTS,
        EFFECT,
        FLOATS,
        DWORD,
    ]
    .contains(&kind)
    {
        &[0]
    } else {
        &[]
    }
}

struct Parameter {
    name: Vec<u8>,
    kind: u32,
    value: Vec<u8>,
}

impl Parameter {
    unsafe fn parse(node: &Node) -> Hr<Self> {
        if !effect_parameter(node.kind) || !node.children.is_empty() {
            log::warn!("D3DX: unsupported X effect parameter template");
            return Err(E_FAIL);
        }
        let mut reader = Reader::new(&node.data);
        let name = copy_string(reader.take(8)?)?;
        if name.len() <= 1 {
            return Err(E_FAIL);
        }
        let (kind, value) = if node.kind == STRING {
            // D3DXEDT_STRING includes the terminating NUL in NumBytes.
            (1, copy_string(reader.take(8)?)?)
        } else {
            let (kind, len) = if node.kind == FLOATS {
                let count = reader.count(4)?;
                if count == 0 {
                    return Err(E_FAIL);
                }
                (2, checked_size(count, 4)?)
            } else {
                (3, 4)
            };
            let source = reader.take(len)?;
            if kind == 2
                && source
                    .chunks_exact(4)
                    .any(|v| !f32::from_le_bytes(v.try_into().unwrap()).is_finite())
            {
                return Err(E_FAIL);
            }
            let mut value = storage(len)?;
            value.extend_from_slice(source);
            (kind, value)
        };
        reader.finish()?;
        Ok(Self { name, kind, value })
    }
}

struct Effect {
    filename: Vec<u8>,
    defaults: Vec<Parameter>,
    packed_bytes: usize,
}

impl Effect {
    unsafe fn parse(node: &Node) -> Hr<Self> {
        if node.data.len() != 8 {
            return Err(E_FAIL);
        }
        let filename = copy_string(&node.data)?;
        let mut defaults = storage(node.children.len())?;
        let mut packed_bytes = checked_size(node.children.len(), DEFAULT_BYTES)? + filename.len();
        for child in &node.children {
            let param = Parameter::parse(child)?;
            packed_bytes = packed_bytes
                .checked_add(param.name.len() + param.value.len())
                .filter(|&n| n <= LIMIT)
                .ok_or(E_OUTOFMEMORY)?;
            defaults.push(param);
        }
        Ok(Self {
            filename,
            defaults,
            packed_bytes,
        })
    }
}

pub(super) struct Material {
    values: [u8; 68],
    texture: Option<Vec<u8>>,
    effect: Option<Effect>,
}

impl Material {
    pub(super) fn name_bytes(&self) -> usize {
        self.texture.as_ref().map_or(0, Vec::len)
            + self.effect.as_ref().map_or(0, |effect| effect.packed_bytes)
    }

    fn encode(fields: [f32; 17], texture: Option<Vec<u8>>) -> Self {
        let mut values = [0u8; 68];
        for (chunk, x) in values.chunks_exact_mut(4).zip(fields) {
            chunk.copy_from_slice(&x.to_le_bytes());
        }
        Self {
            values,
            texture,
            effect: None,
        }
    }

    pub(super) fn gray() -> Self {
        let mut fields = [0.0; 17];
        fields[..3].fill(0.5);
        fields[8..11].fill(0.5);
        Self::encode(fields, None)
    }

    pub(super) unsafe fn parse(node: &Node) -> Hr<Self> {
        if node.kind != xfile::MATERIAL {
            return Err(E_FAIL);
        }
        let mut r = Reader::new(&node.data);
        let diffuse = r.floats::<4>()?;
        let power = r.float()?;
        let specular = r.floats::<3>()?;
        let emissive = r.floats::<3>()?;
        r.finish()?;
        let mut fields = [0.0; 17];
        fields[..4].copy_from_slice(&diffuse);
        fields[7] = 1.0;
        fields[8..11].copy_from_slice(&specular);
        fields[11] = 1.0;
        fields[12..15].copy_from_slice(&emissive);
        fields[15] = 1.0;
        fields[16] = power;
        let texture = node
            .children
            .iter()
            .rev()
            .find(|c| c.kind == xfile::TEXTURE_FILENAME)
            .map(|n| copy_string(&n.data))
            .transpose()?;
        let mut result = Self::encode(fields, texture);
        let mut instances = node.children.iter().filter(|child| child.kind == EFFECT);
        if let Some(instance) = instances.next() {
            if instances.next().is_some() {
                return Err(E_FAIL);
            }
            result.effect = Some(Effect::parse(instance)?);
        }
        Ok(result)
    }
}

// blob::new keeps the allocation of the completed Vec. Do not resize the
// output after taking its base address. Each text string includes its NUL.
pub(super) fn materials(input: &[Material]) -> Hr<Vec<u8>> {
    let mut next = checked_size(input.len(), MATERIAL_BYTES)?;
    let len = input.iter().try_fold(next, |n, mat| {
        n.checked_add(mat.texture.as_ref().map_or(0, Vec::len))
            .ok_or(E_OUTOFMEMORY)
    })?;
    let mut out = bytes(len)?;
    let base = out.as_ptr() as u64;
    for (i, mat) in input.iter().enumerate() {
        let offset = i * MATERIAL_BYTES;
        out[offset..offset + 68].copy_from_slice(&mat.values);
        if let Some(name) = &mat.texture {
            put_u64(&mut out, offset + 72, base + next as u64);
            out[next..next + name.len()].copy_from_slice(name);
            next += name.len();
        }
    }
    Ok(out)
}

fn parameter(
    out: &mut [u8],
    offset: usize,
    next: &mut usize,
    name: &[u8],
    kind: u32,
    value: &[u8],
) {
    let base = out.as_ptr() as u64;
    put_u64(out, offset, base + *next as u64);
    out[*next..*next + name.len()].copy_from_slice(name);
    *next += name.len();
    put_u32(out, offset + 8, kind);
    put_u32(out, offset + 12, value.len() as u32);
    put_u64(out, offset + 16, base + *next as u64);
    out[*next..*next + value.len()].copy_from_slice(value);
    *next += value.len();
}

pub(super) fn effects(input: &[Material]) -> Hr<Vec<u8>> {
    let implicit = PARAMS
        .iter()
        .map(|(name, _, len)| DEFAULT_BYTES + name.len() + len)
        .sum::<usize>();
    let total = input
        .iter()
        .try_fold(checked_size(input.len(), EFFECT_BYTES)?, |n, mat| {
            let extra = match &mat.effect {
                Some(effect) => effect.packed_bytes,
                None => {
                    implicit
                        + mat
                            .texture
                            .as_ref()
                            .map_or(0, |s| DEFAULT_BYTES + TEXTURE.len() + s.len())
                }
            };
            n.checked_add(extra)
                .filter(|&total| total <= LIMIT)
                .ok_or(E_OUTOFMEMORY)
        })?;
    let mut out = bytes(total)?;
    let base = out.as_ptr() as u64;
    let mut next = input.len() * EFFECT_BYTES;
    for (i, mat) in input.iter().enumerate() {
        let offset = i * EFFECT_BYTES;
        // An explicit EffectInstance supplies its own defaults. Keep the
        // Wine-generated material defaults for every implicit entry.
        let count = match &mat.effect {
            Some(effect) => effect.defaults.len(),
            None => PARAMS.len() + usize::from(mat.texture.is_some()),
        };
        put_u32(&mut out, offset + 8, count as u32);
        if count != 0 {
            put_u64(&mut out, offset + 16, base + next as u64);
        }
        let mut param = next;
        next += count * DEFAULT_BYTES;
        if let Some(effect) = &mat.effect {
            put_u64(&mut out, offset, base + next as u64);
            out[next..next + effect.filename.len()].copy_from_slice(&effect.filename);
            next += effect.filename.len();
            for default in &effect.defaults {
                parameter(
                    &mut out,
                    param,
                    &mut next,
                    &default.name,
                    default.kind,
                    &default.value,
                );
                param += DEFAULT_BYTES;
            }
            continue;
        }
        for (name, start, len) in PARAMS {
            parameter(
                &mut out,
                param,
                &mut next,
                name,
                2,
                &mat.values[start..start + len],
            );
            param += DEFAULT_BYTES;
        }
        if let Some(texture) = &mat.texture {
            parameter(&mut out, param, &mut next, TEXTURE, 1, texture);
        }
    }
    debug_assert_eq!(next, total);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::super::mesh_object::{tests::TestDevice, Interface};
    use super::super::{D3DXLoadMeshFromXInMemory, D3DXLoadMeshFromXof};
    use super::*;
    use crate::com::com_call_slot_raw;
    use crate::types::S_OK;
    use std::ptr::null_mut;

    const MIXED: &str = r#"xof 0303txt 0032 Mesh {
        3;0;0;0;,1;0;0;,0;1;0;;1;3;0,1,2;;
        MeshMaterialList {3;1;0;;
            Material {0;1;0;1;;4;1;1;1;;0;0;0;;
                TextureFilename {"albedo.png";}
                EffectInstance {"paint.fx";
                    EffectParamFloats {"Tint";3;0.25,0.5,-1;;}
                    EffectParamString {"Layer@Name";"coating.png";}
                    EffectParamDWord {"Flags";4294967295;}
                }
            }
            Material {1;0;0;1;;8;0;0;0;;0;0;0;;TextureFilename {"wood.png";}}
            Material {1;0;0;1;;8;0;0;0;;0;0;0;;EffectInstance {"empty.fx";}}
        }
    }"#;

    unsafe fn payload(buffer: &Interface) -> &[u8] {
        let ptr = com_call_slot_raw(buffer.ptr(), 3, &[]).unwrap() as *const u8;
        let len = com_call_slot_raw(buffer.ptr(), 4, &[]).unwrap() as u32;
        std::slice::from_raw_parts(ptr, len as usize)
    }

    fn word(data: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
    }

    fn pointer(data: &[u8], offset: usize) -> usize {
        u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap()) as usize
    }

    fn inside(data: &[u8], offset: usize) -> usize {
        let ptr = pointer(data, offset)
            .checked_sub(data.as_ptr() as usize)
            .unwrap();
        assert!(ptr < data.len());
        ptr
    }

    fn parameter_is(data: &[u8], record: usize, kind: u32, name: &[u8], value: &[u8]) {
        let key = inside(data, record);
        let val = inside(data, record + 16);
        assert_eq!(&data[key..key + name.len()], name);
        assert_eq!(word(data, record + 8), kind);
        assert_eq!(word(data, record + 12) as usize, value.len());
        assert_eq!(&data[val..val + value.len()], value);
    }

    #[test]
    fn mixed_explicit_and_material_defaults_are_independent_of_the_source_document() {
        unsafe {
            let mut device = TestDevice::new();
            for from_data in [false, true] {
                let [mut mesh, mut materials, mut effects] = [null_mut(); 3];
                let mut count = 0;
                let text = MIXED.as_bytes().to_vec();
                let hr = if from_data {
                    let roots = xfile::mesh_document(&text).unwrap();
                    let src = Interface::adopt(xfile::data_for_node(&roots[0]).unwrap()).unwrap();
                    D3DXLoadMeshFromXof(
                        src.ptr(),
                        0x220,
                        device.ptr(),
                        null_mut(),
                        &mut materials,
                        &mut effects,
                        &mut count,
                        &mut mesh,
                    )
                } else {
                    D3DXLoadMeshFromXInMemory(
                        text.as_ptr().cast(),
                        text.len() as u32,
                        0x220,
                        device.ptr(),
                        null_mut(),
                        &mut materials,
                        &mut effects,
                        &mut count,
                        &mut mesh,
                    )
                };
                drop(text);
                assert_eq!(hr, S_OK);
                assert_eq!(count, 3);
                let mesh = Interface::adopt(mesh).unwrap();
                let mat = Interface::adopt(materials).unwrap();
                let fx = Interface::adopt(effects).unwrap();
                let m = payload(&mat);
                let albedo = inside(m, 72);
                assert_eq!(&m[albedo..albedo + 11], b"albedo.png\0");
                drop((mesh, mat));
                let e = payload(&fx);
                let filename = inside(e, 0);
                let defaults = inside(e, 16);
                assert_eq!(&e[filename..filename + 9], b"paint.fx\0");
                assert_eq!(word(e, 8), 3);
                let tint: Vec<_> = [0.25f32, 0.5, -1.]
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
                    .collect();
                parameter_is(e, defaults, 2, b"Tint\0", &tint);
                parameter_is(e, defaults + 24, 1, b"Layer@Name\0", b"coating.png\0");
                parameter_is(e, defaults + 48, 3, b"Flags\0", &u32::MAX.to_le_bytes());
                assert_eq!(pointer(e, 24), 0);
                assert_eq!(word(e, 32), 6);
                parameter_is(
                    e,
                    inside(e, 40) + 5 * 24,
                    1,
                    b"Texture0@Name\0",
                    b"wood.png\0",
                );
                let third = inside(e, 48);
                assert_eq!(&e[third..third + 9], b"empty.fx\0");
                assert_eq!((word(e, 56), pointer(e, 64)), (0, 0));
                drop(fx);
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }

    #[test]
    fn invalid_or_ambiguous_effects_do_not_publish_partial_outputs() {
        unsafe {
            let mut device = TestDevice::new();
            for text in [
                MIXED.replace(
                    "EffectParamDWord {\"Flags\";4294967295;}",
                    "EffectDWord {1;}",
                ),
                MIXED.replace(
                    "EffectParamString {\"Layer@Name\"",
                    "EffectParamString {\"\"",
                ),
                MIXED.replace(
                    "EffectInstance {\"paint.fx\";",
                    "EffectInstance {\"second.fx\";} EffectInstance {\"paint.fx\";",
                ),
            ] {
                let [mut mesh, mut effects] = [1usize as *mut std::ffi::c_void; 2];
                let mut count = 123;
                assert!(
                    D3DXLoadMeshFromXInMemory(
                        text.as_ptr().cast(),
                        text.len() as u32,
                        0x220,
                        device.ptr(),
                        null_mut(),
                        null_mut(),
                        &mut effects,
                        &mut count,
                        &mut mesh
                    ) < 0
                );
                assert_eq!((mesh as usize, effects as usize, count), (1, 1, 123));
                assert_eq!((device.live.get(), device.refs()), (0, 1));
            }
        }
    }

    #[test]
    fn parameters_reject_truncated_pointer_records_nonfinite_floats_and_wrong_counts() {
        let name = b"test\0";
        let ptr = (name.as_ptr() as u64).to_le_bytes();
        for (kind, words) in [
            (STRING, vec![1]),
            (DWORD, vec![]),
            (DWORD, vec![1, 2]),
            (FLOATS, vec![0]),
            (FLOATS, vec![1, f32::INFINITY.to_bits()]),
            (FLOATS, vec![u32::MAX, 0]),
            (FLOATS, vec![1, 0, 0]),
        ] {
            let mut data = ptr.to_vec();
            data.extend(words.into_iter().flat_map(u32::to_le_bytes));
            let node = Node::external(kind, data, vec![]);
            assert!(unsafe { Parameter::parse(&node) }.is_err());
        }
        let mut empty = ptr.to_vec();
        empty.extend_from_slice(&((name.as_ptr() as usize + 4) as u64).to_le_bytes());
        let node = Node::external(STRING, empty, vec![]);
        assert_eq!(unsafe { Parameter::parse(&node) }.unwrap().value, b"\0");
    }
}
