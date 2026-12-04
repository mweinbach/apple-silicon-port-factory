//! Stage-specific DXIL operations. Both checking and lowering resolve the
//! physical lane from the same signature. Array rows and control points are
//! independent axes, including in the patch function.
use super::super::{bindings::Plan, emit, math};
use super::*;
use std::{collections::VecDeque, fmt::Write};

pub(in crate::native_dxil) fn handles(op: u32) -> bool {
    matches!(op, 4 | 5 | 103..=108)
}

struct Lane<'a> {
    first: &'a SignatureRow,
    rows: u32,
    column: u32,
}

fn index(ir: &Shader, value: Id, n: u32, axis: &str) -> Result<()> {
    ir.defined(value)?;
    if !matches!(ir.value(value)?.data, Data::Result) && ir.uint(value)? >= n {
        return Err(invalid(format!("{axis} outside 0..{n}")));
    }
    Ok(())
}

fn bounded(ir: &Shader, id: Id, count: u32) -> Result<String> {
    let expr = emit::value(ir, id)?;
    // Out-of-range indirect indexing has no defined DXIL value. Never let
    // it address another payload field or escape the allocation.
    Ok(if matches!(ir.value(id)?.data, Data::Result) {
        format!("min({expr}, {}u)", count - 1)
    } else {
        expr
    })
}

impl Interface {
    fn lane(&self, ir: &Shader, i: &Inst, op: u32) -> Result<Lane<'_>> {
        let &[id, row, column, ..] = i.args.as_slice() else {
            return Err(invalid("short signature operation"));
        };
        let fields = match (self.phase, op) {
            (_, 4) => &self.input,
            (Phase::Hull(_) | Phase::Domain, 5) | (Phase::Patch(_), 103) => &self.output,
            (Phase::Domain, 104) | (Phase::Patch(_), 106) => &self.patch,
            _ => return Err(invalid(format!("opcode {op} in {:?}", self.phase))),
        };
        let id = ir.uint(id)?;
        let mut matching = fields.iter().filter(|f| f.id == id);
        let first = matching
            .next()
            .ok_or_else(|| invalid(format!("unknown signature id {id}")))?;
        let rows = 1 + matching.count() as u32;
        index(ir, row, rows, "signature row")?;
        let column = ir.uint(column)?;
        if column >= first.width {
            return Err(invalid("column outside signature element"));
        }
        if matches!(ir.value(row)?.data, Data::Result) {
            if matches!(op, 5 | 106) {
                return Err(unsupported("indirect tessellation output row"));
            }
            if first.dynamic_mask & (1 << column) == 0 {
                return Err(invalid(
                    "dynamic row missing from DXIL signature index mask",
                ));
            }
        }
        Ok(Lane {
            first,
            rows,
            column: first.column + column,
        })
    }

    pub(in crate::native_dxil) fn check(
        &self,
        ir: &Shader,
        i: &Inst,
        op: u32,
        signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
    ) -> Result<()> {
        let a = &i.args;
        match op {
            4 | 5 | 103 | 104 | 106 => {
                let lane = self.lane(ir, i, op)?;
                let (ty, suffix) = if lane.first.component == 9 {
                    (FLOAT, "f32")
                } else {
                    (UINT, "i32")
                };
                let family = match op {
                    4 => "loadInput",
                    5 => "storeOutput",
                    103 => "loadOutputControlPoint",
                    104 => "loadPatchConstant",
                    _ => "storePatchConstant",
                };
                let name = format!("{family}.{suffix}");
                match op {
                    4 | 103 => {
                        signature(&name, ty, &[UINT, UINT, BYTE, UINT])?;
                        let count = match (self.phase, op) {
                            (Phase::Patch(h), 103) => h.outputs,
                            _ => self.inputs,
                        };
                        index(ir, a[3], count, "control point")
                    }
                    104 => signature(&name, ty, &[UINT, UINT, BYTE]),
                    _ => {
                        signature(&name, Ty::Void, &[UINT, UINT, BYTE, ty])?;
                        ir.defined(a[3])
                    }
                }
            }
            105 if matches!(self.phase, Phase::Domain) => {
                signature("domainLocation.f32", FLOAT, &[BYTE])?;
                let n = if self.domain == 2 { 3 } else { 2 };
                if ir.uint(a[0])? >= n {
                    return Err(invalid("domain location component"));
                }
                Ok(())
            }
            107 if matches!(self.phase, Phase::Hull(_)) => {
                signature("outputControlPointID.i32", UINT, &[])
            }
            108 => signature("primitiveID.i32", UINT, &[]),
            _ => Err(invalid(format!("opcode {op} in {:?}", self.phase))),
        }
    }

    pub(in crate::native_dxil) fn check_body(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        // Adjacent primitives may evaluate a domain point more than once.
        // GS batches also repeat the object work. Neither may depend on
        // writes, group convergence or an implementation-specific wave.
        if ir.globals.values().any(|g| g.initial.is_none()) || plan.access.iter().any(|a| a.write) {
            return Err(unsupported(
                "group storage or resource write in tessellation",
            ));
        }
        if !super::super::arrays::parameters(plan).is_empty() {
            return Err(unsupported("direct heaps in linked hull or domain"));
        }
        let mut writes = vec![[0u8; 32]; ir.blocks.len()];
        for (b, block) in ir.blocks.iter().enumerate() {
            for i in &block.code {
                let Op::Dx { opcode: op, .. } = i.op else {
                    continue;
                };
                if matches!(op, 5 | 106) {
                    let l = self.lane(ir, i, op)?;
                    let reg = l.first.register + ir.uint(i.args[1])?;
                    writes[b][reg as usize] |= 1 << l.column;
                } else if !handles(op)
                    && math::signature(op).is_none()
                    && !matches!(op, 57 | 59 | 62 | 63 | 66 | 68 | 72 | 73 | 139 | 216..=218)
                {
                    return Err(unsupported(format!("opcode {op} in tessellation")).at(i.loc));
                }
            }
        }
        // A returned register must be defined on every path, including loop
        // exits. Intersections only lose bits, so back edges converge.
        let outputs = if matches!(self.phase, Phase::Patch(_)) {
            &self.patch
        } else {
            &self.output
        };
        let mut incoming = vec![None; ir.blocks.len()];
        incoming[0] = Some([0u8; 32]);
        let mut todo = VecDeque::from([0]);
        while let Some(b) = todo.pop_front() {
            let mut set = incoming[b].unwrap();
            for (x, w) in set.iter_mut().zip(writes[b]) {
                *x |= w;
            }
            if matches!(ir.blocks[b].exit, Exit::Return) {
                for f in outputs {
                    let mask = ((1u8 << f.width) - 1) << f.column;
                    if set[f.register as usize] & mask != mask {
                        return Err(unsupported(format!(
                            "block {b} returns incomplete {}{}",
                            f.name, f.index
                        )));
                    }
                }
            }
            for next in ir.blocks[b].exit.targets() {
                let mut merged = set;
                if let Some(old) = incoming[next] {
                    for (x, y) in merged.iter_mut().zip(old) {
                        *x &= y;
                    }
                    if merged == old {
                        continue;
                    }
                }
                incoming[next] = Some(merged);
                todo.push_back(next);
            }
        }
        Ok(())
    }

    pub(in crate::native_dxil) fn instruction(
        &self,
        s: &mut String,
        ir: &Shader,
        i: &Inst,
        op: u32,
    ) -> Result<()> {
        let a = &i.args;
        let expr = match op {
            105 => format!("location[{}]", ir.uint(a[0])?),
            107 => "pointID".into(),
            108 => "patchID".into(),
            _ => {
                let lane = self.lane(ir, i, op)?;
                let reg = format!(
                    "{}u + {}",
                    lane.first.register,
                    bounded(ir, a[1], lane.rows)?
                );
                let col = lane.column;
                let load = match (self.phase, op) {
                    (_, 5 | 106) => {
                        writeln!(
                            s,
                            "result.row[{reg}][{col}] = as_type<uint>({});",
                            emit::value(ir, a[3])?
                        )
                        .unwrap();
                        return Ok(());
                    }
                    (Phase::Domain, 4) => format!(
                        "payload.point[{} * payload.stride + {reg}][{col}]",
                        bounded(ir, a[3], self.inputs)?
                    ),
                    (_, 4) => format!(
                        "input[{}].row[{reg}][{col}]",
                        bounded(ir, a[3], self.inputs)?
                    ),
                    (Phase::Patch(h), 103) => format!(
                        "output[{} * {}u + {reg}][{col}]",
                        bounded(ir, a[3], h.outputs)?,
                        signature::rows(&self.output)
                    ),
                    (Phase::Domain, 104) => format!("payload.constants.row[{reg}][{col}]"),
                    _ => return Err(invalid("unchecked tessellation instruction")),
                };
                if lane.first.component == 9 {
                    format!("as_type<float>({load})")
                } else {
                    load
                }
            }
        };
        writeln!(s, "v{} = {expr};", i.result.unwrap()).unwrap();
        Ok(())
    }
}
