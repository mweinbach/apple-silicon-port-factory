//! Sampling operations whose contract extends beyond a color view and an
//! ordinary sampler. Keep the additional requirements in the binding plan.
use super::*;
use crate::RootSignature;

pub(super) fn verify(
    ir: &Shader,
    plan: &mut Plan,
    i: &Inst,
    op: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    use Ty::Handle as H;
    let a = &i.args;
    let compare = op == 65;
    let prefix = [H, H, FLOAT, FLOAT, FLOAT, FLOAT, UINT, UINT, UINT];
    let mut params = [FLOAT; 16];
    params[..prefix.len()].copy_from_slice(&prefix);
    signature(
        if compare {
            "sampleCmpLevelZero.f32"
        } else {
            "sampleGrad.f32"
        },
        Ty::Resource(Scalar::F32),
        &params[..if compare { 10 } else { 16 }],
    )?;
    let handle = |id: Id| {
        plan.handles
            .get(&id)
            .copied()
            .ok_or_else(|| invalid(format!("unresolved sample handle %{id}")))
    };
    let (n, sampler) = (handle(a[0])?, handle(a[1])?);
    let r = &plan.access[n];
    let smp = &plan.access[sampler];
    if r.class != Class::Srv || smp.kind != Kind::Sampler || smp.comparison != compare {
        return Err(invalid("sample requires an SRV and matching sampler type"));
    }
    let line_gradient = !compare
        && matches!(
            r.kind,
            Kind::Texture1d {
                component: 9 | 13 | 14
            } | Kind::Texture1dArray {
                component: 9 | 13 | 14
            }
        );
    if !line_gradient
        && !matches!(
            r.kind,
            Kind::Texture2d { component: 9 } | Kind::Texture2dArray { component: 9 }
        )
    {
        return Err(unsupported(
            "explicit gradients require supported 1D or 2D float views, depth comparisons require 2D float views",
        ));
    }
    let dim = shape(r.kind)?;
    dim.coordinates(ir, &a[2..6])?;
    dim.offsets(ir, &a[6..9])?;
    if compare {
        ir.defined(a[9])?;
        plan.access[n].comparison = true;
    } else {
        // The array coordinate has no derivative. A per-sample clamp can
        // make the permitted mip interval empty in D3D, which requires an
        // out-of-bounds result. The sampler's clamps are absent from the ABI.
        for d in [&a[9..12], &a[12..15]] {
            for &id in &d[..dim.axes] {
                ir.defined(id)?;
            }
            for &id in &d[dim.axes..] {
                absent(ir, id)?;
            }
        }
        if !ir.undef(a[15]) {
            return Err(unsupported("SampleGrad with per-sample LOD clamp"));
        }
        plan.access[sampler].zero_bias = true;
    }
    plan.access[n].read = true;
    plan.access[n].sampled = true;
    plan.access[sampler].read = true;
    Ok(())
}

/// Check after all uses have been visited. Metal depth fetches return one
/// component. Admit ordinary sampling and loads of that component through
/// the same depth view. Never fabricate missing color or residency lanes.
pub(in crate::native_dxil) fn check_sampling(
    ir: &Shader,
    plan: &Plan,
    root: Option<&RootSignature>,
) -> Result<()> {
    for r in &plan.access {
        if let Binding::StaticSampler { index, .. } = r.binding {
            let sampler = root
                .and_then(|rs| rs.desc().static_samplers.get(index as usize))
                .ok_or_else(|| invalid("missing static sampler state"))?;
            if ((sampler.filter >> 7) & 3 == 1) != r.comparison {
                return Err(invalid(
                    "static sampler comparison filter disagrees with declaration",
                ));
            }
            if r.zero_bias && sampler.mip_lod_bias != 0. {
                return Err(unsupported(
                    "nonzero static sampler bias with explicit gradients",
                ));
            }
        }
    }
    if !plan.access.iter().any(|r| r.comparison) {
        return Ok(());
    }
    let mut scalar = vec![false; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Op::Dx {
            opcode: op @ (60..=67 | 73 | 74),
            ..
        } = i.op
        else {
            continue;
        };
        let lookup = |j: usize| {
            i.args
                .get(j)
                .and_then(|id| plan.handles.get(id))
                .is_some_and(|&n| plan.access[n].comparison)
        };
        if lookup(0) {
            if !matches!(op, 62 | 63 | 65 | 66) {
                return Err(unsupported("operation on a comparison depth view").at(i.loc));
            }
            scalar[i.result.ok_or_else(|| invalid("missing depth result"))?] = true;
        }
        if !matches!(op, 65..=67) && lookup(1) {
            return Err(invalid("comparison sampler used by ordinary sample").at(i.loc));
        }
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if !matches!(i.op, Op::Extract(0)) && i.args.iter().any(|&v| scalar[v]) {
            return Err(
                unsupported("only the red component of a depth fetch is available").at(i.loc),
            );
        }
    }
    Ok(())
}

pub(super) fn depth_descriptor(r: &ResourceAccess) -> Result<String> {
    let ty = match r.kind {
        Kind::Texture2d { component: 9 } => "depth2d",
        Kind::Texture2dArray { component: 9 } => "depth2d_array",
        _ => return Err(unsupported("comparison view dimension or type")),
    };
    table(r, &format!("PFTexture<{ty}<float, access::sample>>"))
}

pub(super) fn emit(s: &mut String, ir: &Shader, plan: &Plan, i: &Inst, op: u32) -> Result<()> {
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    let r = &plan.access[plan.handles[&a[0]]];
    let smp = &plan.access[plan.handles[&a[1]]];
    writeln!(
        s,
        "      constant auto& smp = {};",
        table(smp, "PFSampler")?
    )
    .unwrap();
    let dim = shape(r.kind)?;
    let coords = dim.sample_coords(ir, &a[2..6])?;
    let offsets = dim.offsets(ir, &a[6..9])?;
    let offset = dim.sample_offset(&offsets);
    let id = i.result.unwrap();
    if op == 65 {
        // D3D sample_c_lz starts at level zero, then applies sampler bias
        // and clamps. The runtime stores bias separately from Metal state.
        writeln!(s, "      float lod = as_type<float>(uint(smp.meta));").unwrap();
        writeln!(
            s,
            "      v{id}.x = t.tex.sample_compare(smp.state, {coords}, {}, level(lod), {offset});",
            v(9)?
        )
        .unwrap();
    } else {
        let gradient = |j| -> Result<String> {
            let values = (j..j + dim.axes)
                .map(v)
                .collect::<Result<Vec<_>>>()?
                .join(", ");
            Ok(dim.spatial("float", &values, "0.0f"))
        };
        let grad = format!("gradient2d({}, {})", gradient(9)?, gradient(12)?);
        let field = if r.comparison { ".x" } else { "" };
        writeln!(
            s,
            "      v{id}{field} = t.tex.sample(smp.state, {coords}, {grad}, {offset});"
        )
        .unwrap();
    }
    Ok(())
}
