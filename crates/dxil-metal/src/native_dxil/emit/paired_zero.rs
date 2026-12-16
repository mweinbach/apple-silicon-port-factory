//! Version a straight-line stretch of shared mip-zero calls. Check both
//! pairs on every visit. Never infer the filter from a texture or slot.
use super::{fixed_level, instruction, Plan, Result, Shader};
use crate::native_dxil::{fused, invalid, ir::*, texture, Optimization};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

type Pair = (usize, usize);
mod hot;
mod sample_loop;

#[derive(Debug, Default)]
pub(in crate::native_dxil) struct PairedZero {
    starts: BTreeMap<Id, (usize, [Pair; 2])>,
    ends: BTreeSet<Id>,
    schedule: Option<sample_loop::Schedule>,
    hot: BTreeMap<Id, hot::Hot>,
}

pub(super) fn pair(ir: &Shader, plan: &Plan, i: &Inst) -> Option<Pair> {
    let id = i.result?;
    if !plan.shared_zero_lod.contains_key(&id)
        || !plan.hardware_zero_lod.contains(&id)
        || plan.memory.omitted_value(id)
        || plan.load_lanes.get(&id) == Some(&0)
    {
        return None;
    }
    let level = fixed_level::Level::fixed(ir, plan, i)?;
    if level.image.guarded_texture
        || level.image.raster_ordered
        || plan.ordered.typed(&plan.access[level.sampler])
    {
        return None;
    }
    Some((plan.handles[&i.args[0]], level.sampler))
}

fn scalar(ir: &Shader, i: &Inst) -> bool {
    i.result
        .is_some_and(|id| ir.values[id].ty == Ty::Scalar(Scalar::F32))
        && matches!(
            i.op,
            Op::Binary { .. }
                | Op::Extract(0..=3)
                | Op::Dx {
                    opcode: 7 | 35 | 36 | 46 | 54..=56,
                    ..
                }
        )
}

impl PairedZero {
    pub(in crate::native_dxil) fn active(&self) -> bool {
        !self.starts.is_empty()
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut runs = Self::default();
        if plan.shared_zero_lod.len() < 8 || !fixed_level::schedulable(ir, plan) {
            return runs;
        }
        for block in &ir.blocks {
            let code = &block.code;
            let mut pos = 0;
            while pos < code.len() {
                let begin = pos;
                let first = &code[pos];
                pos += 1;
                let Some(a) = pair(ir, plan, first) else {
                    continue;
                };
                let mut b = None;
                let mut last = begin;
                let mut counts = [1, 0];
                // Limit duplicated work. No memory effects, wave operations,
                // control edges or additional descriptors inside the region.
                while pos < code.len() && pos - begin < 2048 && counts[0] + counts[1] < 96 {
                    let next = &code[pos];
                    if let Some(key) = pair(ir, plan, next) {
                        if key != a && (*b.get_or_insert(key) != key || a.1 == key.1) {
                            break;
                        }
                        counts[usize::from(key != a)] += 1;
                        last = pos;
                    } else if !scalar(ir, next) && !fixed_level::symbolic(ir, next) {
                        break;
                    }
                    pos += 1;
                }
                if counts[0] >= 4 && counts[1] >= 4 {
                    runs.starts
                        .insert(first.result.unwrap(), (last - begin + 1, [a, b.unwrap()]));
                    runs.ends.insert(code[last].result.unwrap());
                    changes.push(Optimization::inst(
                        "paired_zero",
                        first,
                        format!(
                            "share live guards for {} point and {} linear samples",
                            counts[0], counts[1]
                        ),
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
        let Some(&(len, pairs)) = tail[0].result.and_then(|id| self.starts.get(&id)) else {
            return Ok(());
        };
        s.push_str("{\n  bool pf_pair = true;\n");
        for (index, &(image, sampler)) in pairs.iter().enumerate() {
            let view = texture::descriptor(&plan.access[image])?;
            let state = texture::sampler(plan, &plan.access[sampler])?;
            texture::paired_guard(s, &view, &state, index == 0);
        }
        let hot = self.hot.get(&tail[0].result.unwrap());
        if let Some(h) = hot {
            h.guard(s);
        }
        s.push_str("  if (pf_pair) {\n");
        for i in &tail[..len] {
            if let (Some(schedule), Some(id)) = (&self.schedule, i.result) {
                if schedule.emit(s, ir, plan, id, Some((pairs[0], hot)))? {
                    continue;
                }
            }
            fast(s, ir, plan, i, pairs[0], hot)?;
        }
        s.push_str("  } else {\n");
        Ok(())
    }

    pub(super) fn close(&self, s: &mut String, id: Option<Id>) {
        if id.is_some_and(|v| self.ends.contains(&v)) {
            s.push_str("  }\n}\n");
        }
    }
}

fn fast(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    first: Pair,
    hot: Option<&hot::Hot>,
) -> Result<()> {
    if let (Some(h), Some(id)) = (hot, i.result) {
        if h.replace(s, ir, i, id)? {
            return Ok(());
        }
    }
    if let Some((image, sampler)) = pair(ir, plan, i) {
        let view = texture::descriptor(&plan.access[image])?;
        let point = (image, sampler) == first;
        writeln!(s, "    {{\n      constant auto& t = {view};").unwrap();
        if !point {
            let state = texture::sampler(plan, &plan.access[sampler])?;
            writeln!(s, "      constant auto& smp = {state};").unwrap();
        }
        texture::paired_sample(s, ir, plan, i, point)?;
        s.push_str("    }\n");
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
        return Err(invalid("unexpected instruction in paired samples"));
    }
    Ok(())
}
