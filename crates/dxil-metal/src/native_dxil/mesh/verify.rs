use super::super::{cfg, invalid, ir::*, memory, unsupported, Result};
use super::Interface;
use crate::StageInfo;

impl Interface {
    pub(in crate::native_dxil) fn check(
        &self,
        ir: &Shader,
        i: &Inst,
        op: u32,
        name: &str,
        signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
    ) -> Result<()> {
        let a = &i.args;
        if matches!(op, 170 | 173) {
            // check_payload_types compared the full overload to the original
            // named type. Verify the executable shape here as for other ops.
            let family = name
                .strip_prefix("dx.op.")
                .ok_or_else(|| invalid("bad payload intrinsic"))?;
            let ptr = |space| Ty::Pointer {
                space,
                scalar: None,
            };
            match (op, &self.info) {
                (170, StageInfo::Mesh { .. }) if family.starts_with("getMeshPayload.") => {
                    signature(family, ptr(memory::PRIVATE), &[])?
                }
                (173, StageInfo::Amplification { .. }) if family.starts_with("dispatchMesh.") => {
                    let payload = ir.ty(*a
                        .get(3)
                        .ok_or_else(|| invalid("missing DispatchMesh payload"))?)?;
                    if payload != ptr(memory::SHARED) && payload != ptr(memory::PRIVATE) {
                        return Err(invalid("bad DispatchMesh payload type"));
                    }
                    signature(family, Ty::Void, &[UINT, UINT, UINT, payload])?;
                    for &id in a {
                        ir.defined(id)?;
                    }
                }
                _ => return Err(invalid("payload operation or stage mismatch")),
            }
            if self.payload_words() == 0 {
                return Err(invalid("missing mesh payload"));
            }
            return Ok(());
        }
        let StageInfo::Mesh {
            max_vertex_output_count: vertices,
            max_primitive_output_count: primitives,
            primitive_topology,
            ..
        } = self.info
        else {
            return Err(invalid("mesh output in amplification stage"));
        };
        let bounded = |id, limit| {
            ir.defined(id)?;
            if !matches!(ir.value(id)?.data, Data::Result) && ir.uint(id)? >= limit {
                return Err(invalid(format!(
                    "mesh value %{} exceeds declared range 0..{limit}",
                    id
                )));
            }
            Ok(())
        };
        match op {
            168 => {
                signature("setMeshOutputCounts", Ty::Void, &[UINT, UINT])?;
                bounded(a[0], vertices + 1)?;
                bounded(a[1], primitives + 1)?;
            }
            169 => {
                signature("emitIndices", Ty::Void, &[UINT; 4])?;
                bounded(a[0], primitives)?;
                bounded(a[1], vertices)?;
                bounded(a[2], vertices)?;
                if primitive_topology == 2 {
                    bounded(a[3], vertices)?;
                } else if !ir.undef(a[3]) && ir.uint(a[3]).ok() != Some(0) {
                    return Err(unsupported("line with a nonzero third index"));
                }
            }
            171 | 172 => {
                let (outputs, count, family) = if op == 171 {
                    (&self.vertex, vertices, "storeVertexOutput")
                } else {
                    (&self.primitive, primitives, "storePrimitiveOutput")
                };
                let id = ir.uint(*a.first().ok_or_else(|| invalid("missing mesh output ID"))?)?;
                let (field, rows) = outputs.element(id)?;
                let (ty, suffix) = if field.row.component == 9 {
                    (FLOAT, "f32")
                } else {
                    (UINT, "i32")
                };
                signature(
                    &format!("{family}.{suffix}"),
                    Ty::Void,
                    &[UINT, UINT, BYTE, ty, UINT],
                )?;
                bounded(a[1], rows)?;
                if ir.uint(a[2])? >= field.row.width {
                    return Err(invalid("mesh output column exceeds signature width"));
                }
                ir.defined(a[3])?;
                bounded(a[4], count)?;
            }
            _ => return Err(invalid("amplification operation in mesh stage")),
        }
        Ok(())
    }

    /// Output counts must be set once before any component or index writes.
    /// DXIL permits a group-uniform early exit that emits no geometry.
    pub(in crate::native_dxil) fn check_flow(
        &self,
        ir: &Shader,
        layout: &memory::Layout,
    ) -> Result<()> {
        if matches!(self.info, StageInfo::Amplification { .. }) {
            return self.check_dispatch(ir, layout);
        }
        let order = cfg::order(&ir.blocks)?;
        let dom = cfg::dominators(&order, &cfg::predecessors(&ir.blocks)?);
        // Source locations remain stable across optimization. Use current
        // block and instruction positions for dominance, even after pruning.
        let mut count = None;
        for (b, block) in ir.blocks.iter().enumerate() {
            for (n, i) in block.code.iter().enumerate() {
                if matches!(i.op, Op::Dx { opcode: 168, .. })
                    && count.replace((b, n, i.loc)).is_some()
                {
                    return Err(invalid("multiple SetMeshOutputCounts calls").at(i.loc));
                }
            }
        }
        if let Some((block, _, loc)) = count {
            if block != 0 && memory::barrier::varying_blocks(ir)?[block] {
                return Err(unsupported("potentially divergent SetMeshOutputCounts").at(loc));
            }
            let mut seen = vec![false; ir.blocks.len()];
            let mut stack = ir.blocks[block].exit.targets();
            while let Some(b) = stack.pop() {
                if b == block {
                    return Err(invalid("SetMeshOutputCounts in a loop").at(loc));
                }
                if !std::mem::replace(&mut seen[b], true) {
                    stack.extend(ir.blocks[b].exit.targets());
                }
            }
        }
        for &b in &order {
            for (n, i) in ir.blocks[b].code.iter().enumerate() {
                if matches!(
                    i.op,
                    Op::Dx {
                        opcode: 169 | 171 | 172,
                        ..
                    }
                ) && !count.is_some_and(|(block, pos, _)| {
                    if block == b {
                        pos < n
                    } else {
                        cfg::dominates(&dom, block, b)
                    }
                }) {
                    return Err(invalid("SetMeshOutputCounts must dominate mesh writes").at(i.loc));
                }
            }
        }
        Ok(())
    }
}
