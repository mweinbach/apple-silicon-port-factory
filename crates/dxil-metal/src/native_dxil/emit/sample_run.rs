//! Schedule a run of adjacent explicit volume samples once. The loop
//! retains the original fetch order. It is legal to cross only symbolic
//! handles and pure projections of the preceding sample. No loop-carried
//! operand, wave, other memory operation or control edge may intervene.
use super::{
    fixed_level::{self, Level},
    Plan, Result, Shader,
};
use crate::native_dxil::{
    arrays,
    bindings::{Binding, ResourceKind},
    invalid,
    ir::*,
    optimize, texture, Optimization,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

#[derive(Default, Debug)]
pub(in crate::native_dxil) struct SampleRuns {
    first: BTreeMap<Id, Run>,
    following: BTreeSet<Id>,
}

#[derive(Debug)]
struct Run {
    slot: u32,
    ids: Vec<Id>,
    rgb_only: bool,
}

const MIN: usize = 3;
const MAX: usize = 8;

impl SampleRuns {
    pub(in crate::native_dxil) fn contains(&self, id: Id) -> bool {
        self.first.contains_key(&id) || self.following.contains(&id)
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        if !fixed_level::schedulable(ir, plan) {
            return out;
        }
        let lanes = optimize::used_lanes(ir);
        for block in &ir.blocks {
            let mut pos = 0;
            let code = &block.code;
            while pos < code.len() {
                let first = &code[pos];
                pos += 1;
                let Some(level) = Level::fixed(ir, plan, first) else {
                    continue;
                };
                if level.image.kind != (ResourceKind::Texture3d { component: 9 })
                    || !level.image.float16_filter
                    || level.image.comparison
                    || !level.image.heap_lod_samplers.is_empty()
                    || ir.uint(first.args[9]).ok() != Some(0)
                    || !first.args[6..9]
                        .iter()
                        .all(|&id| ir.undef(id) || ir.uint(id).ok() == Some(0))
                {
                    continue;
                }
                let id = first.result.unwrap();
                let mut ids = vec![id];
                let mut samples = Vec::new();
                while ids.len() < MAX {
                    let Some(i) = code.get(pos) else { break };
                    if fixed_level::symbolic(ir, i)
                        || matches!(i.op, Op::Extract(0..=3))
                            && i.args.as_slice() == [ids[ids.len() - 1]]
                    {
                        pos += 1;
                        continue;
                    }
                    let Some(next) = Level::fixed(ir, plan, i) else {
                        break;
                    };
                    if level.slot.checked_add(ids.len() as u32) != Some(next.slot)
                        || !level.compatible(&next)
                    {
                        break;
                    }
                    ids.push(i.result.unwrap());
                    samples.push(i);
                    pos += 1;
                }
                if ids.len() < MIN {
                    continue;
                }
                for i in samples {
                    out.following.insert(i.result.unwrap());
                    changes.push(Optimization {
                        pass: "sample_runs",
                        block: i.loc.block,
                        instruction: Some(i.loc.instruction),
                        value: i.result,
                        reason: format!("reuse volume sample loop from {}", first.loc),
                    });
                }
                let rgb_only = ids.iter().all(|&v| lanes[v] & 8 == 0);
                out.first.insert(
                    id,
                    Run {
                        slot: level.slot,
                        ids,
                        rgb_only,
                    },
                );
            }
        }
        out
    }

    /// All SSA destinations are declared in the normal function scope.
    /// Leave the original extraction instructions at their original sites.
    pub(super) fn emit(&self, s: &mut String, ir: &Shader, plan: &Plan, i: &Inst) -> Result<bool> {
        let Some(id) = i.result else { return Ok(false) };
        let Some(run) = self.first.get(&id) else {
            return Ok(self.following.contains(&id));
        };
        let count = run.ids.len();
        let ty = if run.rgb_only { "float3" } else { "float4" };
        let swizzle = if run.rgb_only { ".xyz" } else { "" };
        writeln!(s, "{{\n  {ty} pf_colors[{count}];").unwrap();
        if plan.rgb_words {
            run.shared(s, ir, plan, i)?;
            s.push_str("  else {\n");
        }
        s.push_str("#pragma clang loop unroll(disable)\n");
        writeln!(s, "    for (uint pf_i=0u; pf_i<{count}u; ++pf_i) {{").unwrap();
        texture::emit_selected_level(s, ir, plan, i, &format!("{}u + pf_i", run.slot))?;
        writeln!(s, "      pf_colors[pf_i] = v{id}{swizzle};\n    }}").unwrap();
        if plan.rgb_words {
            s.push_str("  }\n");
        }
        for (j, dest) in run.ids.iter().enumerate() {
            if run.rgb_only {
                writeln!(s, "  v{dest} = float4(pf_colors[{j}], 0.0f);").unwrap();
            } else {
                writeln!(s, "  v{dest} = pf_colors[{j}];").unwrap();
            }
        }
        s.push_str("}\n");
        Ok(true)
    }
}

impl Run {
    /// Ordinary sampler with +0 bias and zero minimum, no view floor, and
    /// explicit level +0. The clamped mip is exactly zero. The state mask
    /// requires linear filtering and clamp on all three axes. Each view
    /// supplies its own mapped texels, but the axes are now identical.
    fn shared(&self, s: &mut String, ir: &Shader, plan: &Plan, i: &Inst) -> Result<()> {
        let r = &plan.access[plan.handles[&i.args[0]]];
        let Binding::Table { offset, .. } = r.binding else {
            return Err(invalid("volume run lost its table"));
        };
        let slot = arrays::table_slot(
            offset,
            &texture::descriptor_type(r, false)?,
            &format!("{}u", self.slot),
        );
        let smp = texture::sampler(plan, &plan.access[plan.handles[&i.args[1]]])?;
        let count = self.ids.len();
        writeln!(s, "  constant auto *pf_views = &{slot};").unwrap();
        writeln!(s,"  bool pf_batch = true;
  int3 pf_size = int3(0);
#pragma clang loop unroll(full)
  for (uint j = 0u; j < {count}u && pf_batch; ++j) {{
    constant auto& img = pf_views[j];
    pf_batch = !is_null_texture(img.tex) && uint(img.meta) == 0u && (uint(img.meta >> 32) & 255u) == 26u;
    if (pf_batch) {{
      int3 size = int3(img.tex.get_width(), img.tex.get_height(), img.tex.get_depth());
      if (j == 0u) pf_size = size;
      else pf_batch = all(size == pf_size);
    }}
  }}
  if (pf_batch) {{
    constant auto& smp = {smp};
    uint word = uint(smp.meta >> 32);
    pf_batch = (smp.spatial & 2047ul) == 1ul && uint(smp.meta) == 0u &&
        word != 0u && (word >> 24) != 0x4eu && (word & 4095u) == 0u;
  }}
  if (pf_batch) {{").unwrap();
        for (axis, &coord) in ["x", "y", "z"].iter().zip(&i.args[2..5]) {
            let uv = super::value(ir, coord)?;
            writeln!(
                s,
                "    auto pf_{axis} = pf_axis({uv}, pf_size.{axis}, 0, 0u, true);"
            )
            .unwrap();
        }
        let swizzle = if self.rgb_only { ".xyz" } else { "" };
        writeln!(
            s,
            "#pragma clang loop unroll(disable)
    for (uint j = 0u; j < {count}u; ++j) {{
      auto tex = pf_views[j].tex;
      auto read_texel = [&](uint3 p) {{ return tex.read(p, 0u); }};
      float4 color;
      if ((pf_x.f | pf_y.f | pf_z.f) == 0u)
        color = read_texel(uint3(pf_x.p.x, pf_y.p.x, pf_z.p.x));
      else
        color = pf_volume_taps(PFRgbSum<44>{{}}, pf_x, pf_y, pf_z, float4(0.0f), read_texel);
      pf_colors[j] = color{swizzle};
    }}
  }}"
        )
        .unwrap();
        Ok(())
    }
}
