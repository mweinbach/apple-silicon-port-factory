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
    if compare && !r.kind.supports_depth() {
        return Err(unsupported(
            "depth comparisons require supported 1D or 2D float views",
        ));
    }
    if !compare && component(r.kind)?.0 != Scalar::F32 {
        return Err(unsupported("integer texture sampling"));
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
            smp.sampler_lod = smp.sampler_lod.max(SamplerLod::ImplicitGradient);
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
        let smp = &mut plan.access[sampler];
        smp.sampler_lod = smp.sampler_lod.max(SamplerLod::Gradient);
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
    plan: &mut Plan,
    root: Option<&RootSignature>,
) -> Result<()> {
    // Only a subset of heap images pair texture and sampler selections.
    // Each newly emitted lookup handles its actual dimension, so every
    // used sampler in such a stage can carry that stronger contract.
    let dimensional = plan
        .access
        .iter()
        .any(ResourceAccess::samples_line_or_volume);
    for r in &mut plan.access {
        if dimensional && r.kind == Kind::Sampler && r.read {
            r.sampler_lod = SamplerLod::DimensionAware;
        }
        if let Binding::StaticSampler { index, .. } = r.binding {
            let sampler = root
                .and_then(|rs| rs.desc().static_samplers.get(index as usize))
                .ok_or_else(|| invalid("missing static sampler state"))?;
            if ((sampler.filter >> 7) & 3 == 1) != r.comparison {
                return Err(invalid(
                    "static sampler comparison filter disagrees with declaration",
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
    if !plan.sample_guards.contains(i) {
        writeln!(s, "      constant auto& smp = {};", sampler(plan, smp)?).unwrap();
    }
    let dim = shape(r.kind)?;
    if matches!(op, 64 | 65) {
        let operation = if op == 64 {
            lod::Operation::Implicit { bias: None }
        } else {
            lod::Operation::Level("pf_bias".into())
        };
        lod::emit(s, ir, i, plan, Some(v(9)?), operation, None)
    } else {
        let gradient = |j| -> Result<String> {
            let values = (j..j + dim.axes)
                .map(v)
                .collect::<Result<Vec<_>>>()?
                .join(", ");
            Ok(dim.spatial("float", &values, "0.0f"))
        };
        let op = lod::Operation::Gradient {
            dx: gradient(9)?,
            dy: gradient(12)?,
        };
        let minimum = (!ir.undef(a[15])).then(|| v(15)).transpose()?;
        lod::emit(s, ir, i, plan, None, op, minimum)
    }
}
