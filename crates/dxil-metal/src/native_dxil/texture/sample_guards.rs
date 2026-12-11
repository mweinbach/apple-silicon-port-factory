//! Move a texture null check into a shared explicit 2D filter. The
//! sampler is addressed only on the non-null side. Keep dynamic,
//! excluded, heap and ordered sampler operands in the original caller.
use super::{invalid, Binding, Inst, Kind, Plan, Result, Shader};
use crate::native_dxil::{cfg, ir::Id, Optimization, Passes};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

mod prepared;

#[derive(Default)]
pub(in crate::native_dxil) struct SampleGuards {
    pub(super) gradient_table: Option<u32>,
    pub(super) level_table: Option<u32>,
    pub(super) linear_mip_pairs: bool,
    pub(super) line_blends: bool,
    pub(super) line_extrema: bool,
    pub(super) footprints: BTreeMap<Id, Id>,
    footprint_edges: bool,
    pub(super) outline_footprints: bool,
    pub(super) compact_footprints: bool,
    pub(in crate::native_dxil) shared_ellipse: bool,
    pub(in crate::native_dxil) bounded_ellipse: bool,
    pub(super) shared_line_samples: bool,
    pub(super) guarded_endpoints: bool,
    slots: BTreeMap<Id, u32>,
}

fn table_slot(plan: &Plan, i: &Inst) -> Option<(u32, u32)> {
    let r = &plan.access[*plan.handles.get(i.args.get(1)?)?];
    if r.kind != Kind::Sampler
        || r.index_value.is_some()
        || r.inactive.is_some()
        || r.comparison
        || plan.ordered.typed(r)
    {
        return None;
    }
    let (Binding::Table { offset, index } | Binding::StaticSampler { offset, index }) = r.binding
    else {
        return None;
    };
    (offset % 4 == 0).then_some((offset / 4, index))
}

#[derive(Default)]
struct FootprintGroups {
    leaders: BTreeMap<Id, Id>,
    carried: BTreeSet<Id>,
}

// Name a shared plan by its first sample. Only the four gradient values
// participate. The UV, descriptor, sampler, extent and mip limits remain
// private to each lookup, and no load or failure can cross another one.
fn footprint_groups(ir: &Shader, plan: &Plan, edges: bool) -> FootprintGroups {
    let mut groups = FootprintGroups::default();
    let (Ok(order), Ok(pred)) = (cfg::order(&ir.blocks), cfg::predecessors(&ir.blocks)) else {
        return groups;
    };
    let mut tail = vec![None; ir.blocks.len()];
    for n in order {
        if ir.sample_joins.skip_arm(n) {
            continue;
        }
        // A unique predecessor dominates this reachable block. Carry
        // just its final plan to the first gradient, never across a join,
        // a skipped arm or a block with no eligible sample. A loop header
        // with an incoming edge and a back edge always starts afresh.
        let mut previous = match pred[n].as_slice() {
            &[p] if edges && n != 0 => tail[p],
            _ => None,
        };
        let mut first = BTreeMap::new();
        for i in &ir.blocks[n].code {
            let Some(id) = i.result.filter(|id| plan.shared_gradients.contains(id)) else {
                continue;
            };
            let prior = previous.take();
            // gradient_shape admits only explicit, unshifted float 2D
            // operands. Ignore unused Z and reject undefined components.
            let args = [i.args[9], i.args[10], i.args[12], i.args[13]];
            if args.iter().any(|&v| ir.undef(v)) {
                tail[n] = None;
                continue;
            }
            if let Some((_, leader)) = prior.filter(|(old, _)| *old == args) {
                first.insert(args, leader);
                groups.carried.insert(id);
            }
            let leader = *first.entry(args).or_insert(id);
            tail[n] = Some((args, leader));
            if leader != id {
                groups.leaders.insert(leader, leader);
                groups.leaders.insert(id, leader);
            }
        }
    }
    groups
}

impl SampleGuards {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        passes: &Passes,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        for (gradient, group) in [(true, &plan.shared_gradients), (false, &plan.shared_levels)] {
            // The endpoint wrapper is inline. Moving its guard there
            // would no longer combine the checks into a shared body.
            if group.is_empty() || (!gradient && plan.level_endpoints) {
                continue;
            }
            let mut table = None;
            let mut rows = Vec::new();
            for i in ir.blocks.iter().flat_map(|b| &b.code) {
                let Some(id) = i.result.filter(|id| group.contains(id)) else {
                    continue;
                };
                let Some((offset, index)) = table_slot(plan, i) else {
                    break;
                };
                if *table.get_or_insert(offset) != offset {
                    break;
                }
                rows.push((i, id, index));
            }
            // All callers of one helper must use the same convention.
            if rows.len() != group.len() {
                continue;
            }
            if gradient {
                out.gradient_table = table;
                if plan.primary_mip && plan.short_gradient_lines && passes.linear_mip_pairs {
                    out.linear_mip_pairs = true;
                    changes.push(Optimization::inst(
                        "linear_mip_pairs",
                        rows[0].0,
                        "share one short gradient line across adjacent full-range linear mips",
                    ));
                    if passes.line_extrema {
                        out.line_extrema = true;
                        changes.push(Optimization::inst(
                            "line_extrema",
                            rows[0].0,
                            "clamp a short line to its upper mip before the lower endpoint",
                        ));
                    }
                    if passes.line_blends {
                        out.line_blends = true;
                        changes.push(Optimization::inst(
                            "line_blends",
                            rows[0].0,
                            "use fixed half weights and strictly interior mip interpolation",
                        ));
                    }
                }
            } else {
                out.level_table = table;
                if plan.primary_mip && passes.guarded_endpoints {
                    out.guarded_endpoints = true;
                    changes.push(Optimization::inst(
                        "guarded_endpoints",
                        rows[0].0,
                        "sample a proven mip endpoint after the shared null check",
                    ));
                }
            }
            for (i, id, index) in rows {
                out.slots.insert(id, index);
                changes.push(Optimization::inst(
                    "shared_sample_guards",
                    i,
                    "check a null texture in the shared filter before loading the selected sampler",
                ));
            }
        }
        if out.linear_mip_pairs && passes.shared_footprints {
            out.footprint_edges = passes.footprint_edges;
            let groups = footprint_groups(ir, plan, out.footprint_edges);
            out.footprints = groups.leaders;
            let mut builders = 0;
            for i in ir.blocks.iter().flat_map(|b| &b.code) {
                if let Some(id) = i.result {
                    let builder = out.footprints.get(&id) == Some(&id);
                    if builder && passes.compact_footprints && !out.compact_footprints {
                        out.compact_footprints = true;
                        changes.push(Optimization::inst(
                            "compact_footprints",
                            i,
                            "pack the exponent and one-tap threshold of shared texture gradients",
                        ));
                    }
                    if builder && passes.shared_ellipse && !out.shared_ellipse {
                        out.shared_ellipse = true;
                        changes.push(Optimization::inst(
                            "shared_ellipse",
                            i,
                            "share normalized axis arithmetic with the full gradient filter",
                        ));
                        if passes.bounded_ellipse {
                            out.bounded_ellipse = true;
                            changes.push(Optimization::inst(
                                "bounded_ellipse",
                                i,
                                "normalize the principal direction in the power-scaled domain",
                            ));
                        }
                    }
                    if builder
                        && passes.shared_line_samples
                        && !out.shared_line_samples
                        && out.footprints.len() < plan.shared_gradients.len()
                    {
                        out.shared_line_samples = true;
                        changes.push(Optimization::inst(
                            "shared_line_samples",
                            i,
                            "use the same adjacent-mip sampling body for both gradient wrappers",
                        ));
                    }
                    if builder && passes.outline_footprints {
                        builders += 1;
                        if builders == 2 {
                            out.outline_footprints = true;
                            changes.push(Optimization::inst(
                                "outline_footprints",
                                i,
                                "use one function to build distinct shared gradient plans",
                            ));
                        }
                    }
                    if groups.carried.contains(&id) {
                        changes.push(Optimization::inst(
                            "footprint_edges",
                            i,
                            "reuse equal explicit gradient axes from the sole predecessor",
                        ));
                    } else if out.footprints.get(&id).is_some_and(|&first| first != id) {
                        changes.push(Optimization::inst(
                            "shared_footprints",
                            i,
                            "reuse the normalized gradient axes of a preceding sample in this block",
                        ));
                    }
                }
            }
        }
        out
    }

    pub(in crate::native_dxil) fn declare_footprints(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
    ) -> Result<()> {
        if !self.footprints.is_empty() {
            if !self.linear_mip_pairs
                || self.gradient_table.is_none()
                || self.footprints != footprint_groups(ir, plan, self.footprint_edges).leaders
            {
                return Err(invalid(
                    "shared gradient operands changed after verification",
                ));
            }
            for (&id, &leader) in &self.footprints {
                if leader == id {
                    let ty = if plan.prepared_squares { "PFSquarePlan" } else { "PFPlanePlan" };
                    writeln!(s, "  {ty} pf_line{id};").unwrap();
                }
            }
        }
        Ok(())
    }

    pub(super) fn contains(&self, i: &Inst) -> bool {
        i.result.is_some_and(|id| self.slots.contains_key(&id))
    }

    pub(super) fn arguments(&self, plan: &Plan, i: &Inst, gradient: bool) -> Result<String> {
        let table = if gradient {
            self.gradient_table
        } else {
            self.level_table
        };
        let slot = i.result.and_then(|id| self.slots.get(&id)).copied();
        match (table, slot) {
            (None, None) => Ok("smp".into()),
            (Some(base), Some(index)) if table_slot(plan, i) == Some((base, index)) => {
                Ok(format!("root, {index}u"))
            }
            _ => Err(invalid("inconsistent shared sampler selection")),
        }
    }
}

/// Keep the literal root offset. Different fixed indices may select
/// different samplers, including after the command list was recorded.
pub(super) fn header(s: &mut String, name: &str, table: Option<u32>, params: &str) {
    color_header(s, name, table, params, super::GradientColor::Rgba)
}

fn color_header(
    s: &mut String,
    name: &str,
    table: Option<u32>,
    params: &str,
    color: super::GradientColor,
) {
    let ty = color.msl();
    let argument = if table.is_some() {
        "constant uint* root, uint pf_slot"
    } else {
        "constant PFSampler& smp"
    };
    writeln!(
        s,
        "
static __attribute__((noinline)) {ty} {name}(
    constant PFTexture<texture2d<float, access::sample>>& t,
    {argument}, float2 pf_pos, {params}) {{"
    )
    .unwrap();
    if let Some(base) = table {
        writeln!(s, "  if (is_null_texture(t.tex)) return {ty}(0);").unwrap();
        writeln!(
            s,
            "  constant auto& smp = reinterpret_cast<constant PFTable<PFSampler>*>(root + {base})->slots[pf_slot];"
        )
        .unwrap();
    }
}
