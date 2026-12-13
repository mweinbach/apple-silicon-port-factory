//! Coalesce the null checks on explicit loads of one checked SRV.
//! The descriptor selection stays at the first access. Keep every read
//! in order and defer only its pure extracts until all reads have issued.
//! A later coordinate that consumes a deferred result ends the group.
use super::{descriptor_type, emit_load, Class, Kind, Plan, Result, Shader};
use crate::native_dxil::{emit, indexed, ir::*, Optimization};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

mod distinct;
pub(in crate::native_dxil) use distinct::capped_mips;

#[derive(Clone, Copy)]
pub(in crate::native_dxil) struct ReadAxis {
    pub origin: Id,
    pub step: i8,
    pub edge: bool,
}

impl ReadAxis {
    fn mode(self) -> &'static str {
        if self.edge {
            "clamp_to_edge"
        } else {
            "clamp_to_border"
        }
    }
}

#[derive(Default)]
pub(in crate::native_dxil) struct LoadGroups {
    // Empty for a delayed instruction. The final load owns the indices
    // of all delayed reads and extracts in the same verified block.
    at: BTreeMap<Id, Vec<usize>>,
    // Final loads whose entire group lies on a proven non-null edge.
    nonnull: BTreeSet<Id>,
    pub(in crate::native_dxil) offsets: BTreeMap<Id, [ReadAxis; 2]>,
}

fn row(plan: &Plan, i: &Inst) -> Option<usize> {
    if !matches!(i.op, Op::Dx { opcode: 66, .. }) || plan.load_lanes.get(&i.result?) == Some(&0) {
        return None;
    }
    let r = indexed::selection(plan, i)?;
    (r.guarded_texture
        && r.class == Class::Srv
        && r.kind == (Kind::Texture2d { component: 9 })
        && !r.atomic
        && !r.comparison
        && !r.globally_coherent
        && r.mip_guard.is_none())
    .then(|| plan.handles[&i.args[0]])
}

impl LoadGroups {
    pub(in crate::native_dxil) fn contains(&self, id: Id) -> bool {
        self.at.contains_key(&id)
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
        distinct_mips: bool,
    ) -> Self {
        let mut groups = Self::default();
        if plan.reused_texture_slots.is_empty() {
            return groups;
        }
        for b in &ir.blocks {
            let code = &b.code;
            let mut start = 0;
            while let Some(first) = code.get(start) {
                let Some(handle) = row(plan, first) else {
                    start += 1;
                    continue;
                };
                let mut delayed = vec![start];
                let mut last = 0;
                // Bound both lookahead and extra live values on imported IR.
                for (n, i) in code.iter().enumerate().skip(start + 1).take(32) {
                    let Some(id) = i.result else { break };
                    let depends = i
                        .args
                        .iter()
                        .any(|a| delayed.iter().any(|&p| code[p].result == Some(*a)));
                    if matches!(i.op, Op::Extract(_)) && depends {
                        delayed.push(n);
                    } else if depends {
                        break;
                    } else if row(plan, i) == Some(handle)
                        && plan.reused_texture_slots.contains(&id)
                    {
                        last = delayed.len();
                        delayed.push(n);
                    } else if !matches!(
                        i.op,
                        Op::Binary { code: 0 | 1, .. }
                            | Op::Dx {
                                opcode: 37..=40,
                                ..
                            }
                    ) || ir.values[id].ty != UINT
                    {
                        break;
                    }
                }
                if last == 0 {
                    start += 1;
                    continue;
                }
                delayed.truncate(last + 1);
                let tail = &code[delayed[last]];
                start = delayed[last] + 1;
                for &n in &delayed[..last] {
                    groups.at.insert(code[n].result.unwrap(), Vec::new());
                }
                groups.at.insert(tail.result.unwrap(), delayed);
                changes.push(Optimization {
                    pass: "group_texture_loads",
                    block: first.loc.block,
                    instruction: Some(first.loc.instruction),
                    value: first.result,
                    reason: "share one null test across independent reads of a checked texture"
                        .into(),
                });
            }
        }
        if distinct_mips {
            groups.prove_nonnull(ir, plan, changes);
        }
        groups
    }

    pub(in crate::native_dxil) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        code: &[Inst],
        id: Id,
    ) -> Result<bool> {
        let Some(group) = self.at.get(&id) else {
            return Ok(false);
        };
        let Some(&start) = group.first() else {
            return Ok(true);
        };
        let r = &plan.access[plan.handles[&code[start].args[0]]];
        let ty = descriptor_type(r, false)?;
        let reads = || {
            group
                .iter()
                .map(|&n| &code[n])
                .filter(|i| matches!(i.op, Op::Dx { .. }))
        };
        writeln!(s, "  {{ // {} checked texture loads", code[start].loc).unwrap();
        writeln!(
            s,
            "    constant auto& t = *reinterpret_cast<constant {ty}*>(pf_texture_slot);"
        )
        .unwrap();
        let guard = !self.nonnull.contains(&id);
        if guard {
            for i in reads() {
                writeln!(s, "    v{} = float4(0);", i.result.unwrap()).unwrap();
            }
            s.push_str("    if (!is_null_texture(t.tex)) {\n");
        }
        for i in reads() {
            let result = i.result.unwrap();
            let axes = self.offsets.get(&result);
            if let Some(&[x, y]) = axes {
                // Keep the original load for earlier language targets.
                // Transparent black preserves the view's absent-channel
                // defaults and swizzles for positive out-of-bounds taps.
                let border = if x.edge && y.edge {
                    ""
                } else {
                    "border_color::transparent_black, "
                };
                writeln!(s,
                    "#if __METAL_VERSION__ >= 410
      {{
        constexpr sampler tap(s_address::{}, t_address::{}, {border}filter::nearest, mip_filter::nearest);
        v{result} = t.tex.read(tap, int2(v{}, v{}), int2({}, {}), {});
      }}
#else",
                    x.mode(), y.mode(), x.origin, y.origin, x.step, y.step, emit::value(ir, i.args[1])?
                ).unwrap();
            }
            emit_load(s, ir, i, r, "float4").map_err(|e| e.at(i.loc))?;
            if axes.is_some() {
                s.push_str("#endif\n");
            }
        }
        if guard {
            s.push_str("    }\n");
        }
        s.push_str("  }\n");
        for &n in group {
            let i = &code[n];
            if matches!(i.op, Op::Extract(_)) {
                emit::instruction(s, ir, plan, i).map_err(|e| e.at(i.loc))?;
            }
        }
        Ok(true)
    }
}
