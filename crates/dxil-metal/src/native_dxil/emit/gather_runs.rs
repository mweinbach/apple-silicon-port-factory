//! Reuse the view guard and snapped coordinates across successive gathers.
//! Only cross extracts. If a coordinate consumes one, end the run before it.
use super::{fixed_level, Kind, Plan, Result, Shader};
use crate::native_dxil::{ir::*, texture, Optimization};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

mod switch;
pub(super) use switch::{selected, Declarations};

#[derive(Default, Debug)]
pub(in crate::native_dxil) struct GatherRuns {
    first: BTreeMap<Id, Vec<usize>>,
    following: BTreeSet<Id>,
}

fn eligible(ir: &Shader, plan: &Plan, i: &Inst) -> bool {
    let Some(g) = fixed_level::Level::gather(ir, plan, i) else {
        return false;
    };
    let r = g.image;
    r.kind == (Kind::Texture2d { component: 9 })
        && !r.comparison
        && !r.globally_coherent
        && !r.raster_ordered
        && !plan.ordered.typed(&plan.access[g.sampler])
        && !plan.memory.omitted_value(i.result.unwrap())
        && plan.load_lanes.get(&i.result.unwrap()) != Some(&0)
}

impl GatherRuns {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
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
                let start = pos;
                let first = &code[pos];
                pos += 1;
                if !eligible(ir, plan, first) {
                    continue;
                }
                let mut sites = vec![start];
                let mut local = BTreeSet::new();
                let mut coords = BTreeSet::from([&first.args[2..8]]);
                while pos < code.len() && sites.len() < 16 && pos - start < 96 {
                    let i = &code[pos];
                    if matches!(i.op, Op::Extract(0..=3)) {
                        local.insert(i.result.unwrap());
                    } else if eligible(ir, plan, i)
                        && first.args[..2] == i.args[..2]
                        && !i.args[2..8].iter().any(|id| local.contains(id))
                    {
                        coords.insert(&i.args[2..8]);
                        sites.push(pos);
                    } else {
                        break;
                    }
                    pos += 1;
                }
                if sites.len() < 3 || coords.len() == sites.len() {
                    continue;
                }
                changes.push(Optimization::inst(
                    "gather_runs",
                    first,
                    format!(
                        "reuse {} footprints across {} gathers",
                        coords.len(),
                        sites.len()
                    ),
                ));
                for &j in &sites[1..] {
                    runs.following.insert(code[j].result.unwrap());
                }
                runs.first.insert(first.result.unwrap(), sites);
            }
        }
        runs
    }

    pub(super) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        code: &[Inst],
        id: Id,
    ) -> Result<bool> {
        self.emit_at(s, ir, plan, code, id, None)
    }

    fn emit_at(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        code: &[Inst],
        id: Id,
        selected: Option<String>,
    ) -> Result<bool> {
        let Some(sites) = self.first.get(&id) else {
            return Ok(self.following.contains(&id));
        };
        let first = &code[sites[0]];
        let slot = |j: usize| &plan.access[plan.handles[&first.args[j]]];
        let image = match selected {
            Some(expr) => expr,
            None => texture::descriptor(slot(0))?,
        };
        let sampler = texture::sampler(plan, slot(1))?;
        writeln!(s, "{{\n  constant auto& t = {image};").unwrap();
        for &j in sites {
            writeln!(s, "  v{} = float4(0);", code[j].result.unwrap()).unwrap();
        }
        writeln!(
            s,
            "  if (!is_null_texture(t.tex)) {{\n    constant auto& smp = {sampler};"
        )
        .unwrap();
        let mut footprints = BTreeMap::new();
        for &j in sites {
            let i = &code[j];
            let dest = i.result.unwrap();
            let key = &i.args[2..8];
            let coord = *footprints.entry(key).or_insert(dest);
            if coord == dest {
                let uv = texture::gather_coord(ir, i)?;
                writeln!(s, "    float2 pf_uv{coord} = {uv};").unwrap();
            }
            let c = ["x", "y", "z", "w"][ir.uint(i.args[8])? as usize];
            writeln!(
                s,
                "    v{dest} = t.tex.gather(smp.state, pf_uv{coord}, int2(0), component::{c});"
            )
            .unwrap();
        }
        s.push_str("  }\n}\n");
        Ok(true)
    }
}
