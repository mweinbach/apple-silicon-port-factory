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
    let (family, len) = match op {
        63 => ("sampleGrad.f32", 16),
        64 => ("sampleCmp.f32", 11),
        65 => ("sampleCmpLevelZero.f32", 10),
        _ => return Err(invalid("unexpected gradient or comparison opcode")),
    };
    let compare = op != 63;
    let prefix = [H, H, FLOAT, FLOAT, FLOAT, FLOAT, UINT, UINT, UINT];
    let mut params = [FLOAT; 16];
    params[..prefix.len()].copy_from_slice(&prefix);
    signature(family, Ty::Resource(Scalar::F32), &params[..len])?;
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
    let normalized_line = !compare
        && matches!(
            r.kind,
            Kind::Texture1d { component: 13 | 14 } | Kind::Texture1dArray { component: 13 | 14 }
        );
    if !r.kind.supports_depth() && !normalized_line {
        return Err(unsupported(
            "explicit gradients and depth comparisons require supported 1D or 2D float views",
        ));
    }
    let dim = shape(r.kind)?;
    dim.coordinates(ir, &a[2..6])?;
    dim.offsets(ir, &a[6..9])?;
    if compare {
        ir.defined(a[9])?;
        // The fragment emitter handles both descriptor selections with
        // the same quad rules as ordinary implicit samples.
        if op == 64 && !ir.undef(a[10]) {
            return Err(unsupported("SampleCmp with per-sample LOD clamp"));
        }
        if op == 64 {
            let smp = &mut plan.access[sampler];
            smp.sampler_lod = smp.sampler_lod.max(SamplerLod::Implicit);
        }
        plan.access[n].comparison = true;
    } else {
        // The array coordinate has no derivative.
        for d in [&a[9..12], &a[12..15]] {
            for &id in &d[..dim.axes] {
                ir.defined(id)?;
            }
            for &id in &d[dim.axes..] {
                absent(ir, id)?;
            }
        }
        if !ir.undef(a[15]) {
            ir.defined(a[15])?;
            plan.access[sampler].instruction_clamp = Some(true);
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
                .map(|&n| &plan.access[n])
                .filter(|r| r.comparison)
        };
        if let Some(r) = lookup(0) {
            // Both logical lines and 2D views use Metal depth2d or
            // depth2d_array. SampleCmp takes the real spatial footprint,
            // an independent rounded array layer and a scalar reference.
            let color_line = matches!(op, 60 | 61) && shape(r.kind)?.axes == 1;
            if !color_line && !matches!(op, 62..=66) {
                return Err(unsupported("operation on a comparison depth view").at(i.loc));
            }
            scalar[i.result.ok_or_else(|| invalid("missing depth result"))?] = true;
        }
        if !matches!(op, 64..=67) && lookup(1).is_some() {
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

pub(super) fn depth_type(r: &ResourceAccess) -> Result<String> {
    if !r.kind.supports_depth() {
        return Err(unsupported("comparison view dimension or type"));
    }
    let ty = if shape(r.kind)?.array {
        "depth2d_array"
    } else {
        "depth2d"
    };
    Ok(format!("PFTexture<{ty}<float, access::sample>>"))
}

pub(super) fn emit(s: &mut String, ir: &Shader, plan: &Plan, i: &Inst, op: u32) -> Result<()> {
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    let r = &plan.access[plan.handles[&a[0]]];
    let smp = &plan.access[plan.handles[&a[1]]];
    writeln!(
        s,
        "      constant auto& smp = {};",
        sampler(plan, smp)?
    )
    .unwrap();
    let dim = shape(r.kind)?;
    let coords = dim.sample_coords(ir, &a[2..6])?;
    let offsets = dim.offsets(ir, &a[6..9])?;
    let offset = dim.sample_offset(&offsets);
    let id = i.result.unwrap();
    if matches!(op, 64 | 65) {
        let sample = lod::Sample {
            dim,
            dest: format!("v{id}.x"),
            prefix: format!("t.tex.sample_compare(smp.state, {coords}, {}, ", v(9)?),
            suffix: format!(", {offset})"),
        };
        writeln!(s, "      float lod = as_type<float>(uint(smp.meta));").unwrap();
        if op == 64 {
            let spatial = dim.sample_spatial(ir, &a[2..6])?;
            let level = format!("t.tex.calculate_unclamped_lod(smp.state, {spatial}) + lod");
            sample.emit(s, &level, lod::Operation::Implicit("bias(lod)"));
        } else {
            sample.emit(s, "lod", lod::Operation::Level("level(lod)"));
        }
    } else {
        let gradient = |j| -> Result<String> {
            let values = (j..j + dim.axes)
                .map(v)
                .collect::<Result<Vec<_>>>()?
                .join(", ");
            Ok(dim.spatial("float", &values, "0.0f"))
        };
        let (dx, dy) = (gradient(9)?, gradient(12)?);
        let field = if r.comparison { ".x" } else { "" };
        if ir.undef(a[15]) {
            writeln!(s, "      v{id}{field} = t.tex.sample(smp.state, {coords}, gradient2d({dx}, {dy}), {offset});").unwrap();
        } else {
            // The clamped operation requires isotropic filtering at submission.
            // D3D11.3 §7.18.11 scales only the spatial derivatives by the
            // dimensions of the first view level. A logical line has dy.y=0.
            writeln!(s, "      float2 extent = float2(t.tex.get_width(), t.tex.get_height());").unwrap();
            writeln!(s, "      float lod = log2(pf_max(length({dx} * extent), length({dy} * extent)));").unwrap();
            let sample = lod::Sample {
                dim,
                dest: format!("v{id}{field}"),
                prefix: format!("t.tex.sample(smp.state, {coords}, "),
                suffix: format!(", {offset})"),
            };
            sample.emit(s, "lod", lod::Operation::Clamped(v(15)?));
        }
    }
    Ok(())
}
