//! One live descriptor check for a straight-line run of array samples.
//! Do not move samples across arithmetic: later coordinates can depend
//! on any of the preceding colors. Both paths assign the same SSA names.
use super::{fixed_level, instruction, Kind, Plan, Result, Shader};
use crate::native_dxil::{fused, invalid, ir::*, optimize, texture, Optimization};
use std::{collections::BTreeMap, fmt::Write};

#[derive(Default, Debug)]
pub(in crate::native_dxil) struct ArrayLevels {
    // First and last SSA results delimit the fallback in the normal emitter.
    start: BTreeMap<Id, (usize, Option<u32>)>,
    end: std::collections::BTreeSet<Id>,
    // One cold, explicit-LOD body per conditional run. Each call still
    // evaluates its own descriptor, null test, sampler, UV and layer.
    fallback: BTreeMap<Id, Id>,
}

fn pair(ir: &Shader, plan: &Plan, i: &Inst, active: bool) -> Option<(usize, usize)> {
    let sample = if active {
        fixed_level::Level::conditional(ir, plan, i)?
    } else {
        fixed_level::Level::fixed(ir, plan, i)?
    };
    let r = sample.image;
    if r.kind != (Kind::Texture2dArray { component: 9 })
        || r.comparison
        || !r.float16_filter
        || r.globally_coherent
        || r.guarded_texture
        || r.raster_ordered
        || plan.ordered.typed(&plan.access[sample.sampler])
        || optimize::bits(&ir.values, i.args[9]) != Some(0)
        || plan.level_calls.contains(i.result?)
        || plan.shared_levels.contains(&i.result?)
        || plan.sample_components.contains_key(&i.result?)
        || plan.memory.omitted_value(i.result?)
        || plan.load_lanes.get(&i.result?) == Some(&0)
        || (r.inactive.is_some()
            && (plan.direct_zero_lod == i.result
                || plan.hardware_zero_lod.contains(&i.result?)
                || plan.shared_filters.contains_key(&i.result?)
                || plan.shared_zero_lod.contains_key(&i.result?)
                || texture::shape(r.kind)
                    .ok()?
                    .offsets(ir, &i.args[6..9])
                    .ok()?
                    .iter()
                    .any(|&x| x != 0)))
    {
        return None;
    }
    Some((plan.handles[&i.args[0]], sample.sampler))
}

fn scalar(ir: &Shader, i: &Inst) -> bool {
    i.result
        .is_some_and(|id| ir.values[id].ty == Ty::Scalar(Scalar::F32))
        && matches!(
            i.op,
            Op::Binary { .. }
                | Op::Extract(0..=3)
                | Op::Dx {
                    opcode: 35 | 36 | 46 | 54..=56,
                    ..
                }
        )
}

impl ArrayLevels {
    pub(in crate::native_dxil) fn has_fallbacks(&self) -> bool {
        !self.fallback.is_empty()
    }

    pub(in crate::native_dxil) fn fallback(&self, id: Id) -> Option<Id> {
        self.fallback.get(&id).copied()
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        active: bool,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut runs = Self::default();
        if !fixed_level::schedulable(ir, plan) {
            return runs;
        }
        for block in &ir.blocks {
            let code = &block.code;
            let mut pos = 0;
            while pos < code.len() {
                let begin = pos;
                let first = &code[pos];
                pos += 1;
                let Some(key) = pair(ir, plan, first, active) else {
                    continue;
                };
                let group = plan.access[key.0].inactive.map(|g| g.group);
                let mut last = begin;
                let mut count = 1;
                // Cap the duplicated scalar work, including long dependent chains.
                while pos < code.len() && pos - begin < 128 && count < 8 {
                    let next = &code[pos];
                    if pair(ir, plan, next, active) == Some(key) {
                        if group.is_some() && next.args[4] != first.args[4] {
                            break;
                        }
                        last = pos;
                        count += 1;
                    } else if !scalar(ir, next) && !fixed_level::symbolic(ir, next) {
                        break;
                    }
                    pos += 1;
                }
                if count >= 4 {
                    runs.start
                        .insert(first.result.unwrap(), (last - begin + 1, group));
                    runs.end.insert(code[last].result.unwrap());
                    if group.is_some() {
                        let leader = first.result.unwrap();
                        for i in &code[begin..=last] {
                            if pair(ir, plan, i, true) == Some(key) {
                                runs.fallback.insert(i.result.unwrap(), leader);
                            }
                        }
                    }
                    changes.push(Optimization::inst(
                        if group.is_some() {
                            "active_array_zero"
                        } else {
                            "array_zero_runs"
                        },
                        first,
                        format!("share the live mip-zero guard across {count} array samples"),
                    ));
                }
            }
        }
        runs
    }

    pub(super) fn open(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        tail: &[Inst],
    ) -> Result<()> {
        let first = &tail[0];
        let Some(&(len, group)) = first.result.and_then(|v| self.start.get(&v)) else {
            return Ok(());
        };
        let (image, sampler) = pair(ir, plan, first, group.is_some())
            .ok_or_else(|| invalid("changed array sample"))?;
        let r = &plan.access[image];
        if r.inactive.map(|g| g.group) != group {
            return Err(invalid("changed array exclusion group"));
        }
        let dim = texture::shape(r.kind)?;
        let view = texture::descriptor(r)?;
        let state = texture::sampler(plan, &plan.access[sampler])?;
        if let Some(group) = group {
            // Never move the descriptor access above the source branch.
            // Inactive dispatches retain the original null projection. Only
            // an active array with a live sampler can use this fast path.
            let slice = dim.sample_layer_for(ir, &first.args[2..6], plan.compat)?;
            writeln!(
                s,
                "{{
  constant auto& t = {view};
  bool pf_array_fast = false;
  if (!pf_exclude{group} && !is_null_texture(t.tex)) {{
    constant auto& smp = {state};
    if ((smp.meta & ((1ul << 44) - 1ul)) == 0ul && uint(t.meta) == 0u &&
        (t.meta == 0ul || (((smp.meta >> 56) == 0xa1ul || (smp.meta >> 56) == 0xa3ul) &&
                          (smp.spatial & 255ul) == 1ul))) {{
      pf_array_fast = true;
      uint pf_slice = {slice};"
            )
            .unwrap();
        } else {
            // The untagged view has no floor or software filter. With zero
            // bias and zero ordinary minimum, the full path samples mip zero.
            // Extended bounds on an untagged view already use the hardware fetch.
            writeln!(
                s,
                "{{
  constant auto& t = {view};
  bool pf_array_fast = false;
  if (!is_null_texture(t.tex) && t.meta == 0ul) {{
    constant auto& smp = {state};
    if ((smp.meta & ((1ul << 44) - 1ul)) == 0ul) {{
      pf_array_fast = true;"
            )
            .unwrap();
        }
        for i in &tail[..len] {
            if pair(ir, plan, i, group.is_some()) == Some((image, sampler)) {
                let id = i.result.unwrap();
                let coords = if group.is_some() {
                    if i.args[4] != first.args[4] {
                        return Err(invalid("changed array layer"));
                    }
                    format!("{}, pf_slice", dim.sample_spatial(ir, &i.args[2..6])?)
                } else {
                    dim.sample_coords_for(ir, &i.args[2..6], plan.compat)?
                };
                let offset = dim.sample_offset(&dim.offsets(ir, &i.args[6..9])?);
                writeln!(
                    s,
                    "      v{id} = t.tex.sample(smp.state, {coords}, level(0.0f), {offset});"
                )
                .unwrap();
            } else if scalar(ir, i) {
                let id = i.result.unwrap();
                if !plan.memory.omitted_value(id)
                    && plan.load_lanes.get(&id) != Some(&0)
                    && !matches!(
                        plan.fusions.get(&id),
                        Some(fused::Action::Product | fused::Action::Intermediate)
                    )
                {
                    instruction(s, ir, plan, i)?;
                }
            } else if !fixed_level::symbolic(ir, i) {
                return Err(invalid("unexpected operation in array sample run"));
            }
        }
        s.push_str("    }\n  }\n  if (!pf_array_fast) {\n");
        Ok(())
    }

    pub(super) fn close(&self, s: &mut String, id: Option<Id>) {
        if id.is_some_and(|v| self.end.contains(&v)) {
            s.push_str("  }\n}\n");
        }
    }
}
