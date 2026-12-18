//! A verified SetMeshOutputCounts in the entry block cannot be in a loop.
//! Require all vertex stores in that block too. Index emission may still
//! branch: it already writes directly to the Metal mesh on both paths.
use super::super::ir::*;
use crate::StageInfo;

pub(in crate::native_dxil) fn eligible(ir: &Shader) -> Option<&Inst> {
    let mesh = ir.mesh.as_ref()?;
    let StageInfo::Mesh {
        max_vertex_output_count: vertices,
        max_primitive_output_count: primitives,
        max_payload_size_in_bytes: 0,
        ..
    } = mesh.info
    else {
        return None;
    };
    if vertices != ir.threads.iter().product::<u32>()
        || vertices == 0
        || primitives == 0
        || mesh.primitive.words != 0
        || mesh.vertex.words == 0
        || !ir.globals.is_empty()
        || !ir.resources.is_empty()
    {
        return None;
    }
    let mut written = vec![false; mesh.vertex.words as usize];
    let mut counts = None;
    let mut lane = None;
    for (block, b) in ir.blocks.iter().enumerate() {
        for i in &b.code {
            let a = &i.args;
            match i.op {
                Op::Dx { opcode: 96, .. } if block == 0 => lane = i.result,
                Op::Dx { opcode: 168, .. } => {
                    if block != 0
                        || counts.replace(i).is_some()
                        || ir.uint(a[0]).ok()? != vertices
                        || ir.uint(a[1]).ok()? != primitives
                    {
                        return None;
                    }
                }
                Op::Dx { opcode: 171, .. } => {
                    if block != 0 || counts.is_none() || Some(a[4]) != lane {
                        return None;
                    }
                    let (field, rows) = mesh.vertex.element(ir.uint(a[0]).ok()?).ok()?;
                    let col = ir.uint(a[2]).ok()?;
                    if rows != 1
                        || field.scalar() != "float"
                        || ir.uint(a[1]).ok()? != 0
                        || col >= field.row.width
                        || std::mem::replace(&mut written[(field.offset + col) as usize], true)
                    {
                        return None;
                    }
                }
                Op::Dx {
                    opcode: 170 | 172 | 173,
                    ..
                } => return None,
                _ => {}
            }
        }
    }
    counts.filter(|_| written.into_iter().all(|v| v))
}

/// Relaxed direct vertex export for `Profile::Compat`: allows resources,
/// threadgroup memory, payloads, integer/uint/float fields, dynamic
/// non-loop `SetMeshOutputCounts`, and conditional/per-lane vertex writes
/// whenever `max_vertex_output_count <= numthreads`, there are no primitive
/// outputs, and every `storeVertexOutput` writes to `local_index` (or
/// `threadIdInGroup.x` on a 1D non-remapped threadgroup) at constant row/col.
pub(in crate::native_dxil) fn eligible_compat(ir: &Shader) -> Option<&Inst> {
    let mesh = ir.mesh.as_ref()?;
    let StageInfo::Mesh {
        max_vertex_output_count: vertices,
        max_primitive_output_count: primitives,
        ..
    } = mesh.info
    else {
        return None;
    };
    let stride = ir.threads.iter().product::<u32>();
    if vertices == 0
        || vertices > stride
        || primitives == 0
        || mesh.primitive.words != 0
        || mesh.vertex.words == 0
    {
        return None;
    }
    let order = super::super::cfg::order(&ir.blocks).ok()?;
    let pred = super::super::cfg::predecessors(&ir.blocks).ok()?;
    let loops = super::super::cfg::natural_loops(&ir.blocks, &order, &pred)?;
    let one_d = ir.threads[1] == 1
        && ir.threads[2] == 1
        && !super::super::wave::uses_quad_remap(ir);
    let mut lanes = Vec::new();
    for b in &ir.blocks {
        for i in &b.code {
            match i.op {
                Op::Dx { opcode: 96, .. } => {
                    if let Some(id) = i.result {
                        lanes.push(id);
                    }
                }
                Op::Dx { opcode: 95, .. } if one_d && ir.uint(i.args[0]).ok() == Some(0) => {
                    if let Some(id) = i.result {
                        lanes.push(id);
                    }
                }
                _ => {}
            }
        }
    }
    let mut counts = None;
    for (block, b) in ir.blocks.iter().enumerate() {
        for i in &b.code {
            let a = &i.args;
            match i.op {
                Op::Dx { opcode: 168, .. } => {
                    if loops.values().any(|members| members.contains(&block)) {
                        return None;
                    }
                    counts = counts.or(Some(i));
                }
                Op::Dx { opcode: 171, .. } => {
                    if !lanes.contains(&a[4]) {
                        return None;
                    }
                    let (field, rows) = mesh.vertex.element(ir.uint(a[0]).ok()?).ok()?;
                    let col = ir.uint(a[2]).ok()?;
                    if rows != 1
                        || !matches!(field.scalar(), "float" | "int" | "uint")
                        || ir.uint(a[1]).ok()? != 0
                        || col >= field.row.width
                    {
                        return None;
                    }
                }
                Op::Dx { opcode: 172 | 173, .. } => return None,
                _ => {}
            }
        }
    }
    counts
}
