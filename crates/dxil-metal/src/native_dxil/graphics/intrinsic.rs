//! DXIL graphics operations. The common verifier checks call/LLVM types and
//! annotates handles. Preserve every store, discard and sample at its SSA site.
use super::super::{bindings::Plan, emit, invalid, ir::*, texture, unsupported, Result};
use super::{Component, Field, Interface, Semantic};
use std::{collections::VecDeque, fmt::Write};

pub(in crate::native_dxil) fn handles(op: u32) -> bool {
    matches!(op, 4 | 5 | 60 | 61 | 64 | 82..=86 | 90 | 91 | 256 | 257)
}

impl Interface {
    pub(in crate::native_dxil) fn check_stage(&self, ir: &Shader) -> Result<()> {
        // The shared importer also accepts compute storage. A vertex or
        // fragment invocation has no threadgroup in which to allocate or sync.
        if ir.globals.values().any(|g| g.initial.is_none()) || super::uses(ir, 80) {
            return Err(unsupported("threadgroup storage or barrier in graphics"));
        }
        let allowed = if let Some(linked) = self.linked {
            linked.possibly_unwritten
        } else if self.standalone.is_some() {
            [15; 8]
        } else {
            [0; 8]
        };
        self.check_writes(ir, allowed).map(|_| ())
    }

    pub(in crate::native_dxil) fn field(
        &self,
        ir: &Shader,
        args: &[Id],
        load: bool,
    ) -> Result<(usize, &Field, u32)> {
        let [id, row, column, _] = *args else {
            return Err(invalid(
                "expected signature id, row, column and value or vertex axis",
            ));
        };
        let id = ir.uint(id)?;
        if matches!(ir.value(row)?.data, Data::Result) {
            return Err(unsupported(format!(
                "dynamic row of signature element {id}"
            )));
        }
        let (row, column) = (ir.uint(row)?, ir.uint(column)?);
        let fields = if load { &self.inputs } else { &self.outputs };
        let (n, f) = fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.id == id && f.row == row)
            .ok_or_else(|| invalid(format!("unknown signature element {id} row {row}")))?;
        if column >= f.width {
            return Err(invalid(format!(
                "column {column} outside {}{}",
                f.name, f.index
            )));
        }
        if load && f.semantic == Semantic::SampleIndex {
            return Err(invalid("SV_SampleIndex requires dx.op.sampleIndex"));
        }
        Ok((n, f, column))
    }

    /// Intersect definitely written lanes on surviving incoming edges, including
    /// loop back edges. Record the union of missing pixel color lanes.
    /// At each merge the set of definitely written lanes can only shrink.
    pub(super) fn check_writes(
        &self,
        ir: &Shader,
        allowed: [u8; 8],
    ) -> Result<super::outputs::ColorWrites> {
        let mut writes = super::outputs::ColorWrites::default();
        if self.outputs.is_empty() {
            return Ok(writes);
        }
        let mut incoming = vec![None; ir.blocks.len()];
        *incoming
            .first_mut()
            .ok_or_else(|| invalid("missing entry block"))? = Some(vec![0u8; self.outputs.len()]);
        let mut todo = VecDeque::from([0]);
        'block: while let Some(b) = todo.pop_front() {
            let mut set = incoming[b].as_ref().unwrap().clone();
            let mut complete = |set: &[u8], what: &str| -> Result<()> {
                for (f, &mask) in self.outputs.iter().zip(set) {
                    let required = self.output_mask(f);
                    if mask & required != required {
                        // D3D11.3 §16.9.1 leaves a declared pixel color channel
                        // without a write undefined. This says nothing about
                        // depth, coverage or pre-raster outputs. A linked entry
                        // can only rely on choices made on the original graph.
                        if f.semantic == Semantic::Target
                            && required & !mask & !allowed[f.index as usize] == 0
                        {
                            writes.missing[f.index as usize] |= required & !mask;
                            continue;
                        }
                        return Err(unsupported(format!(
                            "block {b} may {what} incomplete {}{} (mask {mask:#x}, need {required:#x})",
                            f.name, f.index
                        )));
                    }
                }
                Ok(())
            };
            for i in &ir.blocks[b].code {
                // Only a proven discard kills an edge of this dataflow proof.
                // Keep the original CFG, instruction checks and emission intact
                // (including helper-lane work and effects *before* the discard).
                if matches!(i.op, Op::Dx { opcode: 82, .. }) {
                    let [condition] = i.args[..] else {
                        return Err(invalid("invalid discard operands"));
                    };
                    if ir.bits(condition) == Ok(1) {
                        continue 'block;
                    }
                }
                if matches!(i.op, Op::Dx { opcode: 5, .. }) {
                    let (n, f, col) = self.field(ir, &i.args, false)?;
                    set[n] |= 1 << col;
                    if f.semantic == Semantic::Target {
                        writes.stored[f.index as usize] |= 1 << col;
                    }
                }
                if ir.geometry.is_some()
                    && matches!(
                        i.op,
                        Op::Dx {
                            opcode: 97 | 99,
                            ..
                        }
                    )
                {
                    complete(&set, "emit").map_err(|e| e.at(i.loc))?;
                    set.fill(0);
                }
            }
            if ir.geometry.is_none() && matches!(ir.blocks[b].exit, Exit::Return) {
                complete(&set, "return")?;
            }
            for next in ir.blocks[b].exit.targets() {
                let edge = incoming
                    .get_mut(next)
                    .ok_or_else(|| invalid("missing successor"))?;
                if let Some(prev) = edge {
                    let mut changed = false;
                    for (old, &new) in prev.iter_mut().zip(&set) {
                        changed |= *old & new != *old;
                        *old &= new;
                    }
                    if !changed {
                        continue;
                    }
                } else {
                    *edge = Some(set.clone());
                }
                todo.push_back(next);
            }
        }
        Ok(writes)
    }
}

pub(in crate::native_dxil) fn check(
    ir: &Shader,
    i: &Inst,
    op: u32,
    plan: &mut Plan,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    let g = ir
        .graphics
        .as_ref()
        .ok_or_else(|| invalid("missing graphics interface"))?;
    let a = &i.args;
    if !matches!(op, 4 | 5) && g.vertex != matches!(op, 256 | 257) {
        return Err(unsupported("intrinsic unavailable at this graphics stage"));
    }
    match op {
        4 | 5 => {
            let (_, f, _) = g.field(ir, a, op == 4)?;
            let (ty, suffix) = match f.component {
                Component::Float => (FLOAT, "f32"),
                _ => (UINT, "i32"),
            };
            if op == 4 {
                signature(
                    &format!("loadInput.{suffix}"),
                    ty,
                    &[UINT, UINT, BYTE, UINT],
                )?;
                if let Some(gs) = &ir.geometry {
                    if f.semantic == Semantic::PrimitiveId {
                        return Err(invalid("SV_PrimitiveID requires dx.op.primitiveID"));
                    }
                    gs.check_vertex(ir, a[3])?;
                } else if !ir.undef(a[3]) {
                    return Err(invalid("unexpected vertex axis"));
                }
            } else {
                signature(
                    &format!("storeOutput.{suffix}"),
                    Ty::Void,
                    &[UINT, UINT, BYTE, ty],
                )?;
                ir.defined(a[3])?;
            }
        }
        60 | 61 | 64 => return texture::verify(ir, plan, i, op, signature),
        82 => {
            signature("discard", Ty::Void, &[BOOL])?;
            ir.defined(a[0])?;
        }
        83..=86 => {
            signature("unary.f32", FLOAT, &[FLOAT])?;
            ir.defined(a[0])?;
        }
        90 => {
            signature("sampleIndex.i32", UINT, &[])?;
            if !g.inputs.iter().any(|f| f.semantic == Semantic::SampleIndex) {
                return Err(invalid("sampleIndex without SV_SampleIndex"));
            }
        }
        91 => signature("coverage.i32", UINT, &[])?,
        256 => signature("startVertexLocation.i32", UINT, &[])?,
        257 => signature("startInstanceLocation.i32", UINT, &[])?,
        _ => return Err(unsupported("graphics intrinsic")),
    }
    Ok(())
}

pub(in crate::native_dxil) fn instruction(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    op: u32,
) -> Result<()> {
    let g = ir
        .graphics
        .as_ref()
        .ok_or_else(|| invalid("missing graphics interface"))?;
    let a = &i.args;
    let v = |j: usize| emit::value(ir, a[j]);
    let expr = match op {
        4 => {
            let (_, f, col) = g.field(ir, a, true)?;
            f.load(col)
        }
        5 => {
            let (_, f, col) = g.field(ir, a, false)?;
            if g.output_mask(f) & (1 << col) == 0 {
                return Ok(());
            }
            let mut rhs = v(3)?;
            if g.exports_float_bits(f) {
                // Preserve the final register word, including signed zero and
                // NaN payloads. All original SSA and store types remain float.
                rhs = format!("as_type<uint>({rhs})");
            } else if f.component == Component::Int {
                rhs = format!("as_type<int>({rhs})");
            }
            writeln!(s, "pf_out.{} = {rhs};", f.lane(col, g.output_width(f))).unwrap();
            return Ok(());
        }
        60 | 61 | 64 => return texture::emit(s, ir, plan, i, op),
        82 => {
            writeln!(s, "if ({}) discard_fragment();", v(0)?).unwrap();
            return Ok(());
        }
        83..=86 => {
            let axis = if matches!(op, 83 | 85) {
                "dfdx"
            } else {
                "dfdy"
            };
            let fine = format!("{axis}({})", v(0)?);
            // D3D permits the coarse derivative to choose one pair for
            // the whole quad. Pick an active lane, including at edges.
            if op < 85 {
                format!("quad_broadcast_first({fine})")
            } else {
                fine
            }
        }
        90 => "pf_sample".into(),
        91 => "pf_coverage".into(),
        256 => "pf_base_vertex".into(),
        257 => "pf_base_instance".into(),
        _ => return Err(unsupported("unverified graphics intrinsic")),
    };
    writeln!(s, "v{} = {expr};", i.result.unwrap()).unwrap();
    Ok(())
}
