use super::super::{cfg, invalid, ir::*, unsupported, Result};
use super::Interface;
use crate::StageInfo;

impl Interface {
    pub(in crate::native_dxil) fn check(
        &self,
        ir: &Shader,
        i: &Inst,
        op: u32,
        _name: &str,
        signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
    ) -> Result<()> {
        let StageInfo::Mesh {
            max_vertex_output_count: vertices,
            max_primitive_output_count: primitives,
            primitive_topology,
            ..
        } = self.info
        else {
            return Err(unsupported("amplification payload"));
        };
        let a = &i.args;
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
                } else if !ir.undef(a[3]) {
                    return Err(unsupported("line with a third index"));
                }
            }
            170 => return Err(unsupported("mesh payload")),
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
    pub(in crate::native_dxil) fn check_flow(&self, ir: &Shader) -> Result<()> {
        let order = cfg::order(&ir.blocks)?;
        let dom = cfg::dominators(&order, &cfg::predecessors(&ir.blocks)?);
        let mut count = None;
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if matches!(i.op, Op::Dx { opcode: 168, .. }) && count.replace(i.loc).is_some() {
                return Err(invalid("multiple SetMeshOutputCounts calls").at(i.loc));
            }
        }
        if let Some(loc) = count {
            let mut seen = vec![false; ir.blocks.len()];
            let mut stack = ir.blocks[loc.block].exit.targets();
            while let Some(b) = stack.pop() {
                if b == loc.block {
                    return Err(invalid("SetMeshOutputCounts in a loop").at(loc));
                }
                if !std::mem::replace(&mut seen[b], true) {
                    stack.extend(ir.blocks[b].exit.targets());
                }
            }
        }
        for &b in &order {
            for i in &ir.blocks[b].code {
                if matches!(
                    i.op,
                    Op::Dx {
                        opcode: 169 | 171 | 172,
                        ..
                    }
                ) && !count.is_some_and(|c| {
                    if c.block == b {
                        c.instruction < i.loc.instruction
                    } else {
                        cfg::dominates(&dom, c.block, b)
                    }
                }) {
                    return Err(invalid("SetMeshOutputCounts must dominate mesh writes").at(i.loc));
                }
            }
        }
        Ok(())
    }
}
