// SPDX-License-Identifier: LGPL-2.1-or-later
// Mesh, material and effect layouts from Wine 12.0-rc2 include/d3dx9mesh.h,
// Copyright 2009 David Adam, 2010 Tony Wasserka. See LICENSE-LGPL-2.1.

use super::super::{mesh::TYPE_SIZE, mesh_object::unpack, D3DVERTEXELEMENT9 as Element};
use super::*;

#[repr(C)]
#[derive(Clone, Copy)]
struct Material {
    values: [f32; 17],
    texture: *const u8,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Instance {
    file: *const u8,
    count: u32,
    defaults: *const Parameter,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Parameter {
    name: *const u8,
    kind: u32,
    bytes: u32,
    data: *const u8,
}
const _: () = assert!(
    size_of::<Material>() == 80 && size_of::<Instance>() == 24 && size_of::<Parameter>() == 24
);

unsafe fn effect(w: &mut Writer, e: Instance) -> Hr {
    if e.file.is_null() && e.count == 0 {
        return Ok(());
    }
    check_array(e.defaults, e.count as usize)?;
    w.block(b"EffectInstance", b"")?;
    w.string(&name(e.file)?)?;
    for i in 0..e.count as usize {
        let p = e.defaults.add(i).read_unaligned();
        let parameter = name(p.name)?;
        if parameter.is_empty() {
            return Err(INVALID);
        }
        let n = p.bytes as usize;
        check_array(p.data, n)?;
        let kind: &[u8] = match p.kind {
            1 if n > 0 => b"EffectParamString",
            2 if n > 0 && n % 4 == 0 => b"EffectParamFloats",
            3 if n == 4 => b"EffectParamDWord",
            _ => return Err(INVALID),
        };
        w.block(kind, b"")?;
        w.string(&parameter)?;
        match p.kind {
            1 => {
                let bytes = std::slice::from_raw_parts(p.data, n);
                w.string(bytes.strip_suffix(&[0]).ok_or(INVALID)?)?;
            }
            2 => {
                let values: Vec<_> = (0..n / 4)
                    .map(|j| p.data.cast::<f32>().add(j).read_unaligned())
                    .collect();
                w.value(values.len() as u32)?;
                w.floats(&values, b',', b";")?;
            }
            _ => w.value(p.data.cast::<u32>().read_unaligned())?,
        }
        w.end()?;
    }
    w.end()
}

unsafe fn materials(w: &mut Writer, mesh: &Geometry, src: &Container) -> Hr {
    let n = src.num_materials as usize;
    if n == 0 {
        if mesh.attributes.iter().any(|&v| v != 0) {
            return Err(INVALID);
        }
        return Ok(());
    }
    let ptr = src.materials.cast::<Material>();
    let instances = src.effects.cast::<Instance>();
    check_array(ptr, n)?;
    if !instances.is_null() {
        check_array(instances, n)?;
    }
    if mesh.attributes.iter().any(|&id| id as usize >= n) {
        return Err(INVALID);
    }
    w.block(b"MeshMaterialList", b"")?;
    w.value(n as u32)?;
    w.value(mesh.faces.len() as u32)?;
    w.integers(&mesh.attributes, b";\n")?;
    for i in 0..n {
        let m = ptr.add(i).read_unaligned();
        w.block(b"Material", b"")?;
        w.floats(&m.values[..4], b';', b";;")?;
        w.floats(&m.values[16..], b';', b";")?;
        w.floats(&m.values[8..11], b';', b";;")?;
        w.floats(&m.values[12..15], b';', b";;\n")?;
        if !m.texture.is_null() {
            w.block(b"TextureFilename", b"")?;
            w.string(&name(m.texture)?)?;
            w.end()?;
        }
        if !instances.is_null() {
            effect(w, instances.add(i).read_unaligned())?;
        }
        w.end()?;
    }
    w.end()
}

fn field(row: &[u8], e: Element) -> &[u8] {
    let off = e.offset as usize;
    &row[off..off + TYPE_SIZE[e.elem_type as usize] as usize]
}

fn vectors(w: &mut Writer, g: &Geometry, e: Element, width: usize) -> Hr {
    let rows = g.vertices.chunks_exact(g.layout.stride);
    let count = rows.len();
    w.value(count as u32)?;
    for (i, row) in rows.enumerate() {
        let v = unpack(e.elem_type, field(row, e))?;
        if width == 4 {
            w.value(i as u32)?;
        }
        let end = if i + 1 == count { b";;\n" } else { b";,\n" };
        w.floats(&v[..width], b';', if width == 4 { b";;" } else { b"" })?;
        if width == 4 {
            w.delimiter(&end[1..])?;
        } else {
            w.delimiter(end)?;
        }
    }
    Ok(())
}

fn faces(w: &mut Writer, items: &[[u32; 3]]) -> Hr {
    w.value(items.len() as u32)?;
    for (i, face) in items.iter().enumerate() {
        w.value(3)?;
        w.integers(
            face,
            if i + 1 == items.len() {
                b";;\n"
            } else {
                b";,\n"
            },
        )?;
    }
    Ok(())
}

// Preserve nonstandard vertex channels explicitly in DeclData. Omitting
// the channel silently would discard data on a round trip through the SDK.
fn declarations(w: &mut Writer, g: &Geometry, extra: &[Element]) -> Hr {
    if extra.is_empty() {
        return Ok(());
    }
    w.block(b"DeclData", b"")?;
    w.value(extra.len() as u32)?;
    let mut stride = 0;
    for (i, e) in extra.iter().enumerate() {
        for v in [e.elem_type, e.method, e.usage, e.usage_index] {
            w.value(v as u32)?;
        }
        w.delimiter(if i + 1 == extra.len() { b";" } else { b"," })?;
        stride += TYPE_SIZE[e.elem_type as usize] as usize;
    }
    let count = g.vertices.len() / g.layout.stride;
    let mut words = Vec::with_capacity(count * stride / 4);
    for row in g.vertices.chunks_exact(g.layout.stride) {
        for &e in extra {
            let bytes = field(row, e);
            if bytes.len() % 4 != 0 {
                return Err(INVALID);
            }
            words.extend(
                bytes
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap())),
            );
        }
    }
    w.value(words.len() as u32)?;
    w.integers(&words, b";")?;
    w.end()
}

pub(super) unsafe fn write(w: &mut Writer, src: &Container) -> Hr {
    write_with_lod(w, src, None)
}

pub(super) unsafe fn write_with_lod(
    w: &mut Writer,
    src: &Container,
    metadata: Option<&[u32]>,
) -> Hr {
    if src.kind != 1 || src.mesh.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let label = name(src.name)?;
    let g = Geometry::read(Mesh(src.mesh))?;
    let n = g.vertices.len() / g.layout.stride;
    if g.vertices.len() > LIMIT || g.faces.len() > LIMIT / 12 {
        return Err(E_OUTOFMEMORY);
    }
    let mut native = [None; 4];
    let mut extra = Vec::new();
    for &e in g.layout.attributes() {
        let field = match (e.method, e.usage, e.usage_index, e.elem_type) {
            (0, 0, 0, 2) => 0,
            (0, 3, 0, 2) => 1,
            (0, 5, 0, 1) => 2,
            (0, 10, 0, 4) => 3,
            _ => {
                extra.push(e);
                continue;
            }
        };
        if native[field].replace(e).is_some() {
            return Err(INVALID);
        }
    }
    let [position, normal, uv, diffuse] = native;
    w.block(b"Mesh", &label)?;
    vectors(w, &g, position.ok_or(INVALID)?, 3)?;
    faces(w, &g.faces)?;
    if let Some(e) = normal {
        w.block(b"MeshNormals", b"")?;
        vectors(w, &g, e, 3)?;
        faces(w, &g.faces)?;
        w.end()?;
    }
    for (e, kind, width) in [
        (uv, &b"MeshTextureCoords"[..], 2),
        (diffuse, &b"MeshVertexColors"[..], 4),
    ] {
        if let Some(e) = e {
            w.block(kind, b"")?;
            vectors(w, &g, e, width)?;
            w.end()?;
        }
    }
    declarations(w, &g, &extra)?;
    if !src.adjacency.is_null() {
        let count = g.faces.len() * 3;
        check_array(src.adjacency, count)?;
        let neighbors: Vec<_> = (0..count)
            .map(|i| src.adjacency.add(i).read_unaligned())
            .collect();
        if neighbors
            .iter()
            .any(|&id| id != u32::MAX && id as usize >= g.faces.len())
        {
            return Err(INVALID);
        }
        w.block(b"FaceAdjacency", b"")?;
        w.value(count as u32)?;
        w.integers(&neighbors, b";")?;
        w.end()?;
    }
    materials(w, &g, src)?;
    if let Some(words) = metadata {
        w.block(b"PMInfo", b"")?;
        w.integers(words, b";")?;
        w.end()?;
    }
    if !src.skin_info.is_null() {
        super::skin::write(w, src.skin_info, n, &g.faces)?;
    }
    w.end()
}
