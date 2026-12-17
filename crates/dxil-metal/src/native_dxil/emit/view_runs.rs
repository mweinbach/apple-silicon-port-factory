//! Share the direct-view decision without lifting samples or coordinates.
//! Leave each call's null initialization and full filter on the original edge.
use super::{fixed_level, instruction, paired_zero, Plan, Result, Shader};
use crate::native_dxil::{fused, invalid, ir::*, texture, Optimization};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

#[derive(Debug, Default)]
pub(in crate::native_dxil) struct ViewRuns {
    starts: BTreeMap<Id, usize>,
    ends: BTreeSet<Id>,
}

fn pair(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(usize, usize)> {
    if plan.shared_zero_lod.get(&i.result?) != Some(&true) {
        return None;
    }
    paired_zero::pair(ir, plan, i)
}

// No other resource accesses, control flow, wave operations or side effects.
fn scalar(ir: &Shader, i: &Inst) -> bool {
    i.result.is_some_and(|id| ir.values[id].ty == FLOAT)
        && matches!(
            i.op,
            Op::Binary { .. }
                | Op::Extract(0..=3)
                | Op::Dx {
                    opcode: 7 | 12 | 13 | 22 | 35 | 36 | 46 | 54..=56,
                    ..
                }
        )
}

impl ViewRuns {
    pub(in crate::native_dxil) fn active(&self) -> bool {
        !self.starts.is_empty()
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut runs = Self::default();
        // The predicate also replaces the tests in the shared wrapper. Every
        // view caller must already permit tagged hardware interpolation.
        if !plan.inline_zero_view
            || plan.paired_zero.active()
            || !fixed_level::schedulable(ir, plan)
            || plan
                .shared_zero_lod
                .iter()
                .any(|(id, &view)| view && !plan.hardware_zero_lod.contains(id))
        {
            return runs;
        }
        for b in &ir.blocks {
            let mut pos = 0;
            while pos < b.code.len() {
                let start = pos;
                let first = &b.code[pos];
                pos += 1;
                let Some(key) = pair(ir, plan, first) else {
                    continue;
                };
                let mut last = start;
                let mut count = 1;
                // Bound code growth, including any arithmetic between reads.
                while pos < b.code.len() && pos - start < 64 && count < 4 {
                    let next = &b.code[pos];
                    if pair(ir, plan, next) == Some(key) {
                        last = pos;
                        count += 1;
                    } else if !scalar(ir, next) && !fixed_level::symbolic(ir, next) {
                        break;
                    }
                    pos += 1;
                }
                if count > 1 {
                    runs.starts.insert(first.result.unwrap(), last - start + 1);
                    runs.ends.insert(b.code[last].result.unwrap());
                    changes.push(Optimization::inst(
                        "view_runs",
                        first,
                        format!("share a live mip-zero view test across {count} reads"),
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
        let Some(&len) = tail[0].result.and_then(|id| self.starts.get(&id)) else {
            return Ok(());
        };
        let (image, sampler) =
            pair(ir, plan, &tail[0]).ok_or_else(|| invalid("changed mip-zero view"))?;
        let r = &plan.access[image];
        let view = texture::descriptor(r)?;
        let state = texture::sampler(plan, &plan.access[sampler])?;
        let dim = texture::shape(r.kind)?;
        writeln!(
            s,
            "{{
  constant auto& t = {view};
  bool direct = false;
  if (!is_null_texture(t.tex)) {{
    constant auto& smp = {state};
    direct = pf_direct_view(t, smp);
  }}
  if (direct) {{
    constant auto& smp = {state};"
        )
        .unwrap();
        for i in &tail[..len] {
            if pair(ir, plan, i) == Some((image, sampler)) {
                let id = i.result.unwrap();
                let uv = dim.sample_coords_for(ir, &i.args[2..6], plan.compat)?;
                let suffix = plan
                    .sample_components
                    .get(&id)
                    .copied()
                    .unwrap_or_default()
                    .suffix();
                writeln!(
                    s,
                    "  v{id} = t.tex.sample(smp.state, {uv}, level(0.0f), int2(0, 0)){suffix};"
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
                return Err(invalid("unexpected operation in mip-zero view run"));
            }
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
