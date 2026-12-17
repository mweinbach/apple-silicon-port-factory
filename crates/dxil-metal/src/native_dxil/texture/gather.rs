//! DXIL gathers have a fixed view-relative mip and signed six-bit offsets.
//! The coordinate proof and the comparison-gather counterexample are in GATHER.md.
use super::*;

pub(super) fn verify(
    ir: &Shader,
    plan: &mut Plan,
    i: &Inst,
    texture: usize,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    use Ty::Handle as H;
    let a = &i.args;
    let r = &plan.access[texture];
    let dim = shape(r.kind)?;
    if dim.axes != 2 && !dim.cube {
        return Err(invalid(
            "gather requires a 2D or cube texture, optionally arrayed",
        ));
    }
    let scalar = component(r.kind)?.0;
    signature(
        &format!("textureGather.{}", overload(Ty::Scalar(scalar))?.1),
        Ty::Resource(scalar),
        &[H, H, FLOAT, FLOAT, FLOAT, FLOAT, UINT, UINT, UINT],
    )?;
    let sampler = *plan
        .handles
        .get(&a[1])
        .ok_or_else(|| invalid("unresolved gather sampler"))?;
    let smp = &plan.access[sampler];
    if r.class != Class::Srv || smp.kind != Kind::Sampler || smp.comparison {
        return Err(invalid("gather requires an SRV and ordinary sampler"));
    }
    dim.coordinates(ir, &a[2..6])?;
    if ir.uint(a[8])? > 3 {
        return Err(invalid("gather channel"));
    }
    if dim.cube {
        absent(ir, a[6])?;
        absent(ir, a[7])?;
        if ir.graphics.is_some() && (r.nonuniform || smp.nonuniform) {
            return Err(unsupported("nonuniform graphics cube gather"));
        }
    } else if !(ir.undef(a[6]) && ir.undef(a[7])) {
        ir.defined(a[6])?;
        ir.defined(a[7])?;
    }
    plan.access[texture].read = true;
    plan.access[texture].sampled = true;
    plan.access[sampler].read = true;
    Ok(())
}

fn planar<'a>(ir: &'a Shader, plan: &Plan) -> Option<&'a Inst> {
    ir.blocks.iter().flat_map(|b| &b.code).find(|i| {
        matches!(i.op, Op::Dx { opcode: 73, .. })
            && i.args
                .first()
                .and_then(|id| plan.handles.get(id))
                .is_some_and(|&n| {
                    matches!(
                        plan.access[n].kind,
                        Kind::Texture2d { .. } | Kind::Texture2dArray { .. }
                    )
                })
    })
}

pub(in crate::native_dxil) fn plan_gather_snap(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<crate::native_dxil::Optimization>,
) {
    if let Some(i) = planar(ir, plan) {
        plan.gather_snap = true;
        changes.push(crate::native_dxil::Optimization::inst(
            "gather_snap",
            i,
            "snap the reduced gather coordinate with a biased FMA",
        ));
    }
}

fn static_offset(ir: &Shader, i: &Inst) -> Option<(i32, i32)> {
    let a = &i.args;
    if ir.undef(a[6]) && ir.undef(a[7]) {
        return Some((0, 0));
    }
    if matches!(ir.value(a[6]).ok()?.data, Data::Result)
        || matches!(ir.value(a[7]).ok()?.data, Data::Result)
    {
        return None;
    }
    let ox = ir.uint(a[6]).ok()? as i32;
    let oy = ir.uint(a[7]).ok()? as i32;
    ((-8..=7).contains(&ox) && (-8..=7).contains(&oy)).then_some((ox, oy))
}

fn needs_helper(ir: &Shader, plan: &Plan) -> bool {
    if !plan.compat {
        return plan.gather_snap || planar(ir, plan).is_some();
    }
    ir.blocks.iter().flat_map(|b| &b.code).any(|i| {
        matches!(i.op, Op::Dx { opcode: 73, .. })
            && i.args
                .first()
                .and_then(|id| plan.handles.get(id))
                .is_some_and(|&n| {
                    matches!(
                        plan.access[n].kind,
                        Kind::Texture2d { .. } | Kind::Texture2dArray { .. }
                    )
                })
            && static_offset(ir, i).is_none()
    })
}

/// Keep one local helper in each body that uses it. Linked shaders can
/// have distinct resource plans and share their global MSL preamble.
pub(in crate::native_dxil) fn declarations(s: &mut String, ir: &Shader, plan: &Plan) {
    if needs_helper(ir, plan) {
        s.push_str(include_str!("gather.metal"));
        s.push_str(if plan.gather_snap {
            include_str!("gather_snap.metal")
        } else {
            include_str!("gather_cell.metal")
        });
        s.push_str(include_str!("gather_offset.metal"));
    }
}

pub(in crate::native_dxil) fn coord(ir: &Shader, i: &Inst) -> Result<String> {
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    let offset = if ir.undef(a[6]) {
        "uint2(0)".to_owned()
    } else {
        format!("uint2({}, {})", v(6)?, v(7)?)
    };
    Ok(format!(
        "pf_gather_coord(float2({}, {}), float2(t.tex.get_width(), t.tex.get_height()), {offset})",
        v(2)?,
        v(3)?
    ))
}

/// Called inside the null texture guard. The original sampler addresses
/// the four taps, in the same order on Metal and D3D.
pub(super) fn emit(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    dim: Shape,
    vector: &str,
) -> Result<()> {
    let a = &i.args;
    let smp = sampler(plan, &plan.access[plan.handles[&a[1]]])?;
    let args = if dim.cube {
        dim.sample_coords_for(ir, &a[2..6], plan.compat)?
    } else if plan.compat {
        if let Some((ox, oy)) = static_offset(ir, i) {
            let mut coords = dim.sample_coords_for(ir, &a[2..6], true)?;
            write!(coords, ", int2({ox}, {oy})").unwrap();
            coords
        } else {
            let mut coords = coord(ir, i)?;
            dim.append_layer_for(&mut coords, ir, &a[2..6], true)?;
            coords.push_str(", int2(0)");
            coords
        }
    } else {
        let mut coords = coord(ir, i)?;
        dim.append_layer_for(&mut coords, ir, &a[2..6], false)?;
        coords.push_str(", int2(0)");
        coords
    };
    let channel = ["x", "y", "z", "w"][ir.uint(a[8])? as usize];
    let id = i.result.unwrap();
    writeln!(
        s,
        "      v{id} = as_type<{vector}>(t.tex.gather({smp}.state, {args}, component::{channel}));"
    )
    .unwrap();
    Ok(())
}
