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
