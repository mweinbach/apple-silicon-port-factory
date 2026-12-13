//! Only change explicit packed selection and the extent computation. The
//! descriptor guards, hardware paths and tap callback stay at their sites.
use super::*;
use crate::native_dxil::{wave, Passes};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Level(Id),
    Joined(usize),
}

fn ordinary<'a>(ir: &Shader, plan: &'a Plan, i: &'a Inst) -> Option<FixedLevel<'a>> {
    let id = i.result?;
    if i.args.len() != 10
        || !i.args[6..9]
            .iter()
            .all(|&arg| ir.undef(arg) || optimize::bits(&ir.values, arg) == Some(0))
        || ir.sample_runs.contains(id)
        || plan.direct_zero_lod == Some(id)
        || plan.shared_zero_lod.contains_key(&id)
        || plan.shared_levels.contains(&id)
        || plan.shared_filters.contains_key(&id)
        || plan.shared_gradients.contains(&id)
    {
        return None;
    }
    let level = FixedLevel::fixed(ir, plan, i)?;
    let image = level.image;
    let sampler = &plan.access[level.sampler];
    // Only a current link authorizes interpreting the live pair. The host
    // still checks the exact sampler words, finite endpoints and bias,
    // view format, floor and lifetime for every actual submission.
    let link = u32::try_from(level.sampler).ok()?;
    if !matches!(
        image.kind,
        Kind::TextureCube { component: 9 } | Kind::Texture3d { component: 9 }
    ) || !image.float16_filter
        || !image.packed_samplers.as_deref()?.contains(&link)
        || !image.heap_lod_samplers.is_empty()
        || image.fractional_lod
        || sampler.kind != Kind::Sampler
        || sampler.instruction_clamp != Some(false)
        || !matches!(
            sampler.sampler_lod,
            SamplerLod::Explicit | SamplerLod::DimensionAware
        )
        || plan.ordered.typed(sampler)
        || [image, sampler].into_iter().any(|a| {
            !a.read
                || a.write
                || a.atomic
                || a.comparison
                || a.counter
                || a.globally_coherent
                || a.raster_ordered
                || a.indexed_draw.is_some()
        })
    {
        return None;
    }
    Some(level)
}

/// Every caller of a shared body must qualify. A join uses the original
/// per-lane slot under its pending guard. Recheck all its arms, including
/// the common sampler and SSA operands. Do not share any descriptor.
fn sites<'a>(ir: &'a Shader, plan: &Plan) -> Vec<(&'a Inst, bool)> {
    if ir.disable_optimizations || !wave::is_compute(ir) || !plan.rgb_words {
        return Vec::new();
    }
    let mut groups = BTreeMap::<Group, Vec<(usize, &Inst)>>::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if !matches!(i.op, Op::Dx { opcode: 62, .. }) {
                continue;
            }
            let Some(id) = i.result else { continue };
            let key = if ir.sample_joins.skip_arm(b) {
                let Exit::Jump(to) = block.exit else {
                    return Vec::new();
                };
                Group::Joined(to)
            } else {
                Group::Level(plan.level_calls.0.get(&id).map_or(id, |call| call.leader))
            };
            groups.entry(key).or_default().push((b, i));
        }
    }
    let mut sites = Vec::new();
    for (key, group) in groups {
        let Some(first) = ordinary(ir, plan, group[0].1) else {
            continue;
        };
        let cube = matches!(first.image.kind, Kind::TextureCube { .. });
        let mut joined = None;
        if group.iter().all(|&(b, i)| {
            let Some(next) = ordinary(ir, plan, i) else {
                return false;
            };
            match key {
                Group::Level(_) => first.image.kind == next.image.kind,
                Group::Joined(_) => {
                    let Some((leader, slot)) = ir.sample_joins.level_arm(ir, b) else {
                        return false;
                    };
                    if b == leader {
                        joined = Some(i);
                    }
                    !cube && slot == next.slot && first.compatible(&next)
                }
            }
        }) {
            match key {
                Group::Level(_) => sites.extend(group.into_iter().map(|(_, i)| (i, cube))),
                Group::Joined(_) if group.len() >= 2 => {
                    if let Some(i) = joined {
                        sites.push((i, false));
                    }
                }
                Group::Joined(_) => {}
            }
        }
    }
    sites.sort_unstable_by_key(|(i, _)| i.result);
    sites
}

impl LevelCalls {
    pub(in crate::native_dxil) fn plan_ordinary(
        ir: &Shader,
        plan: &mut Plan,
        passes: Passes,
        changes: &mut Vec<Optimization>,
    ) {
        for (i, cube) in sites(ir, plan) {
            let id = i.result.unwrap();
            if passes.ordered_levels {
                plan.ordered_levels.insert(id);
                changes.push(Optimization::inst(
                    "ordered_levels",
                    i,
                    "choose mips from authenticated limits with no resource or instruction minimum",
                ));
            }
            if passes.cube_width && cube && plan.cube_centers {
                plan.cube_width.insert(id);
                changes.push(Optimization::inst(
                    "cube_width",
                    i,
                    "derive the selected cube side from the bound view's first mip",
                ));
            }
        }
    }

    pub(in crate::native_dxil) fn verify_ordinary(ir: &Shader, plan: &Plan) -> Result<()> {
        if plan.ordered_levels.is_empty() && plan.cube_width.is_empty() {
            return Ok(());
        }
        let sites = sites(ir, plan);
        if !plan.ordered_levels.is_empty()
            && (sites.len() != plan.ordered_levels.len()
                || sites
                    .iter()
                    .any(|(i, _)| !plan.ordered_levels.contains(&i.result.unwrap())))
        {
            return Err(invalid(
                "ordinary level selection changed after verification",
            ));
        }
        if !plan.cube_width.is_empty()
            && (!plan.cube_centers
                || sites.iter().filter(|(_, cube)| *cube).count() != plan.cube_width.len()
                || sites
                    .iter()
                    .any(|(i, cube)| *cube != plan.cube_width.contains(&i.result.unwrap())))
        {
            return Err(invalid(
                "cube view width eligibility changed after verification",
            ));
        }
        Ok(())
    }
}
