//! DXIL graphics operations. The common verifier checks call/LLVM types and
//! annotates handles. Preserve every store, discard and sample at its SSA site.
use super::super::{
    bindings::{Plan, ResourceKind},
    emit, invalid,
    ir::*,
    unsupported, Result,
};
use super::{Component, Field, Interface, Semantic};
use crate::DescriptorRangeType as Class;
use std::{collections::VecDeque, fmt::Write};

pub(in crate::native_dxil) fn handles(op: u32) -> bool {
    matches!(op, 4 | 5 | 60 | 61 | 82..=86 | 90 | 91 | 256 | 257)
}

impl Interface {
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

    /// A DXIL return exposes the whole output struct. Intersect definitely
    /// written lanes on incoming edges, including loop back edges. Decline
    /// partial output paths instead of manufacturing their missing values.
    pub(in crate::native_dxil) fn check_writes(&self, ir: &Shader) -> Result<()> {
        if self.outputs.is_empty() {
            return Ok(());
        }
        let mut incoming = vec![None; ir.blocks.len()];
        incoming[0] = Some(vec![0u8; self.outputs.len()]);
        let mut todo = VecDeque::from([0]);
        while let Some(b) = todo.pop_front() {
            let mut set = incoming[b].as_ref().unwrap().clone();
            let complete = |set: &[u8], what: &str| -> Result<()> {
                for (f, &mask) in self.outputs.iter().zip(set) {
                    if mask != (1 << f.width) - 1 {
                        return Err(unsupported(format!(
                            "block {b} may {what} incomplete {}{} (mask {mask:#x})",
                            f.name, f.index
                        )));
                    }
                }
                Ok(())
            };
            for i in &ir.blocks[b].code {
                if matches!(i.op, Op::Dx { opcode: 5, .. }) {
                    let (n, _, col) = self.field(ir, &i.args, false)?;
                    set[n] |= 1 << col;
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
                if let Some(prev) = &mut incoming[next] {
                    let mut changed = false;
                    for (old, &new) in prev.iter_mut().zip(&set) {
                        changed |= *old & new != *old;
                        *old &= new;
                    }
                    if !changed {
                        continue;
                    }
                } else {
                    incoming[next] = Some(set.clone());
                }
                todo.push_back(next);
            }
        }
        Ok(())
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
        60 | 61 => {
            let mut params = vec![
                Ty::Handle,
                Ty::Handle,
                FLOAT,
                FLOAT,
                FLOAT,
                FLOAT,
                UINT,
                UINT,
                UINT,
                FLOAT,
            ];
            if op == 61 {
                params.push(FLOAT);
            }
            signature(
                if op == 60 {
                    "sample.f32"
                } else {
                    "sampleBias.f32"
                },
                Ty::Resource(Scalar::F32),
                &params,
            )?;
            let handle = |id: Id| {
                plan.handles
                    .get(&id)
                    .copied()
                    .ok_or_else(|| invalid(format!("unresolved sample handle %{id}")))
            };
            let (texture, sampler) = (handle(a[0])?, handle(a[1])?);
            let r = &ir.resources[texture];
            if r.class != Class::Srv
                || !matches!(
                    r.kind,
                    ResourceKind::Texture2d {
                        component: 9 | 13 | 14
                    }
                )
                || ir.resources[sampler].kind != ResourceKind::Sampler
            {
                return Err(unsupported(
                    "sample requires a float 2D SRV and ordinary sampler",
                ));
            }
            ir.defined(a[2])?;
            ir.defined(a[3])?;
            if ![4, 5, 8].iter().all(|&j| ir.undef(a[j])) {
                return Err(unsupported("extra 2D sample coordinate or offset"));
            }
            offsets(ir, a)?;
            if op == 61 {
                ir.defined(a[9])?;
            }
            let clamp = *a.last().unwrap();
            if !ir.undef(clamp) {
                ir.defined(clamp)?;
            }
            plan.access[texture].read = true;
            plan.access[sampler].read = true;
        }
        82 => {
            signature("discard", Ty::Void, &[BOOL])?;
            ir.defined(a[0])?;
        }
        83..=86 => {
            signature("unary.f32", FLOAT, &[FLOAT])?;
            ir.defined(a[0])?;
        }
        90 => signature("sampleIndex.i32", UINT, &[])?,
        91 => signature("coverage.i32", UINT, &[])?,
        256 => signature("startVertexLocation.i32", UINT, &[])?,
        257 => signature("startInstanceLocation.i32", UINT, &[])?,
        _ => return Err(unsupported("graphics intrinsic")),
    }
    Ok(())
}

fn offsets(ir: &Shader, args: &[Id]) -> Result<[i32; 2]> {
    let mut out = [0, 0];
    for (dst, &id) in out.iter_mut().zip(&args[6..8]) {
        if !ir.undef(id) {
            if matches!(ir.value(id)?.data, Data::Result) {
                return Err(unsupported("dynamic sample offset"));
            }
            *dst = ir.uint(id)? as i32;
            if !(-8..=7).contains(dst) {
                return Err(unsupported("sample offset outside [-8,7]"));
            }
        }
    }
    Ok(out)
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
            let mut rhs = v(3)?;
            if f.component == Component::Int {
                rhs = format!("as_type<int>({rhs})");
            }
            writeln!(s, "pf_out.{} = {rhs};", f.lane(col)).unwrap();
            return Ok(());
        }
        60 | 61 => {
            let resource = |j: usize| &plan.access[plan.handles[&a[j]]];
            let tex = emit::table(resource(0), "PFTexture<texture2d<float>>")?;
            let sampler = emit::table(resource(1), "PFSampler")?;
            let mut bias = "as_type<float>(uint(smp.meta))".to_string();
            if op == 61 {
                write!(bias, " + {}", v(9)?).unwrap();
            }
            let mut clamp = "as_type<float>(uint(t.meta))".to_string();
            if !ir.undef(*a.last().unwrap()) {
                clamp = format!("max({clamp}, {})", v(a.len() - 1)?);
            }
            let [x, y] = offsets(ir, a)?;
            writeln!(
                s,
                "{{\n  constant auto& t = {tex};\n  constant auto& smp = {sampler};"
            )
            .unwrap();
            writeln!(s, "  v{} = is_null_texture(t.tex) ? float4(0.0f) : t.tex.sample(smp.state, float2({}, {}), bias({bias}), min_lod_clamp({clamp}), int2({x}, {y}));\n}}",
                i.result.unwrap(), v(2)?, v(3)?).unwrap();
            return Ok(());
        }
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
