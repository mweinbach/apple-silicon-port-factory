//! Reuse the static code for repeated compute SampleLevel operations.
//! Each edge still selects its own texture and calls the filter there.
//! No samples, descriptors or coordinates are cached across calls.
use super::*;
use crate::native_dxil::{arrays, emit::FixedLevel, optimize, Optimization};
use std::collections::BTreeMap;

mod ordinary;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Layout {
    cube: bool,
    view_floor: bool,
    table: u32,
    zero_lod: bool,
}

impl Layout {
    fn at(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Self, u32)> {
        let level = FixedLevel::fixed(ir, plan, i)?;
        let id = i.result?;
        let r = level.image;
        let smp = &plan.access[level.sampler];
        if !r.float16_filter
            || r.comparison
            || r.globally_coherent
            || r.raster_ordered
            || smp.comparison
            || plan.ordered.typed(smp)
            || plan.direct_zero_lod == Some(id)
            || plan.shared_zero_lod.contains_key(&id)
            || !i.args[6..9]
                .iter()
                .all(|&arg| ir.undef(arg) || optimize::bits(&ir.values, arg) == Some(0))
        {
            return None;
        }
        // No layer, comparison, coordinate offset or implicit derivative.
        // Volume runs have a separate schedule.
        let cube = match r.kind {
            Kind::Texture2d { component: 9 } => false,
            Kind::TextureCube { component: 9 } => true,
            _ => return None,
        };
        let (Binding::Table { offset, index } | Binding::StaticSampler { offset, index }) =
            smp.binding
        else {
            return None;
        };
        Some((
            Self {
                cube,
                view_floor: !r.heap_lod_samplers.is_empty(),
                table: offset,
                // Only +0 can use a literal throughout this call group.
                zero_lod: optimize::bits(&ir.values, i.args[9]) == Some(0),
            },
            index,
        ))
    }
}

#[derive(Clone, Copy, Debug)]
struct Call {
    leader: Id,
    layout: Layout,
    route_zero: bool,
}

#[derive(Default, Debug)]
pub(in crate::native_dxil) struct LevelCalls(BTreeMap<Id, Call>);

impl LevelCalls {
    pub(in crate::native_dxil) fn contains(&self, id: Id) -> bool {
        self.0.contains_key(&id)
    }

    /// Every caller of a helper shares the same layout. Definitions
    /// recheck the group against the final IR before emission, including
    /// the literal +0 level, ordinary sampler and absent texel offsets.
    pub(in crate::native_dxil) fn route_zero(
        &mut self,
        ir: &Shader,
        changes: &mut Vec<Optimization>,
    ) {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Some(call) = i.result.and_then(|id| self.0.get_mut(&id)) else {
                continue;
            };
            if call.layout.zero_lod && !call.layout.cube {
                call.route_zero = true;
                changes.push(Optimization::inst(
                    "level_zero_route",
                    i,
                    "reuse the hardware sample after checking the live view, bias and minimum",
                ));
            }
        }
    }

    pub(super) fn routes_zero(&self, id: Id) -> bool {
        self.0.get(&id).is_some_and(|call| call.route_zero)
    }

    /// Collect exactly the calls emitted for each body. A joined arm
    /// selects a slot at its join and never calls one of these helpers.
    fn groups<'a>(ir: &'a Shader, plan: &Plan) -> impl Iterator<Item = Vec<&'a Inst>> {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum Group {
            Zero(bool),
            Level(Id),
        }
        let mut groups = BTreeMap::<Group, Vec<&Inst>>::new();
        for (b, block) in ir.blocks.iter().enumerate() {
            if ir.sample_joins.skip_arm(b) {
                continue;
            }
            for i in &block.code {
                let Some(id) = i.result else { continue };
                if !matches!(i.op, Op::Dx { opcode: 62, .. }) {
                    continue;
                }
                let key = if let Some(&floor) = plan.shared_zero_lod.get(&id) {
                    Group::Zero(floor)
                } else {
                    Group::Level(plan.level_calls.0.get(&id).map_or(id, |call| call.leader))
                };
                groups.entry(key).or_default().push(i);
            }
        }
        groups.into_values()
    }

    /// The return type belongs to the whole helper. Compute the union
    /// across all calls and all uses, including loop and phi operands.
    /// Keep the filter itself at full width so that no component can
    /// change a range check, a tap decision or a fallback.
    fn components<'a>(ir: &'a Shader, plan: &Plan) -> Vec<(&'a Inst, GradientColor)> {
        if ir.disable_optimizations
            || !crate::native_dxil::wave::is_compute(ir)
            || (plan.shared_zero_lod.is_empty() && plan.level_calls.0.is_empty())
        {
            return vec![];
        }
        let mut used = optimize::used_lanes(ir);
        for id in ir.blocks.iter().filter_map(|b| b.exit.operand()) {
            used[id] = 15;
        }
        let mut result = vec![];
        for calls in Self::groups(ir, plan) {
            if calls.len() < 2
                || !calls.iter().all(|i| {
                    let id = i.result.unwrap();
                    (plan.shared_zero_lod.contains_key(&id) || plan.level_calls.contains(id))
                        && !ir.sample_runs.contains(id)
                        && !plan.sample_guards.contains(i)
                })
            {
                continue;
            }
            let mask = calls
                .iter()
                .fold(0, |mask, i| mask | used[i.result.unwrap()]);
            let color = match mask {
                1 => GradientColor::Red,
                2..=3 => GradientColor::Rg,
                4..=7 => GradientColor::Rgb,
                _ => continue,
            };
            result.extend(calls.into_iter().map(|i| (i, color)));
        }
        result
    }

    pub(in crate::native_dxil) fn plan_components(
        ir: &Shader,
        plan: &mut Plan,
        changes: &mut Vec<Optimization>,
    ) {
        for (i, color) in Self::components(ir, plan) {
            plan.sample_components.insert(i.result.unwrap(), color);
            changes.push(Optimization::inst(
                "sample_components",
                i,
                format!(
                    "return only the observed {} prefix from the shared filter",
                    color.msl()
                ),
            ));
        }
    }

    pub(in crate::native_dxil) fn verify_components(ir: &Shader, plan: &Plan) -> Result<()> {
        if !plan.sample_components.is_empty() {
            let sites = Self::components(ir, plan);
            if sites.len() != plan.sample_components.len()
                || sites
                    .iter()
                    .any(|(i, color)| plan.sample_components.get(&i.result.unwrap()) != Some(color))
            {
                return Err(invalid(
                    "shared sample component uses changed after verification",
                ));
            }
        }
        Ok(())
    }

    /// A helper can select a live mip interval only when every caller
    /// qualifies. Never make a lane-selected descriptor uniform.
    pub(in crate::native_dxil) fn live_samplers<'a>(ir: &'a Shader, plan: &Plan) -> Vec<&'a Inst> {
        if !plan.rgb_words || ir.disable_optimizations || !crate::native_dxil::wave::is_compute(ir)
        {
            return Vec::new();
        }
        let mut sites: Vec<_> = Self::groups(ir, plan)
            .filter(|calls| {
                calls.iter().all(|i| {
                    let Some(level) = FixedLevel::fixed(ir, plan, i) else {
                        return false;
                    };
                    let id = i.result.unwrap();
                    let image = level.image;
                    let sampler = &plan.access[level.sampler];
                    matches!(
                        image.kind,
                        Kind::Texture2d { component: 9 } | Kind::TextureCube { component: 9 }
                    ) && image.float16_filter
                        && !image.comparison
                        && !image.globally_coherent
                        && !image.raster_ordered
                        && !sampler.comparison
                        && !plan.ordered.typed(sampler)
                        && !plan.ordered_levels.contains(&id)
                        && !plan.shared_levels.contains(&id)
                        && !plan.shared_filters.contains_key(&id)
                        && plan.direct_zero_lod != Some(id)
                })
            })
            .flatten()
            .collect();
        sites.sort_unstable_by_key(|i| i.result);
        sites
    }

    pub(in crate::native_dxil) fn verify_live_samplers(ir: &Shader, plan: &Plan) -> Result<()> {
        if !plan.live_samplers.is_empty() {
            let sites = Self::live_samplers(ir, plan);
            if sites.len() != plan.live_samplers.len()
                || sites
                    .iter()
                    .any(|i| !plan.live_samplers.contains(&i.result.unwrap()))
            {
                return Err(invalid(
                    "live sampler eligibility changed after verification",
                ));
            }
        }
        Ok(())
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut calls = Self::default();
        if ir.disable_optimizations || !crate::native_dxil::wave::is_compute(ir) {
            return calls;
        }
        let mut groups = BTreeMap::<Layout, Vec<&Inst>>::new();
        for (b, block) in ir.blocks.iter().enumerate() {
            // Joined arms select a slot on the incoming edge. Only count
            // and rewrite ordinary, individually emitted calls.
            if ir.sample_joins.skip_arm(b) {
                continue;
            }
            for i in &block.code {
                if let Some((layout, _)) = Layout::at(ir, plan, i) {
                    groups.entry(layout).or_default().push(i);
                }
            }
        }
        for (layout, group) in groups {
            if group.len() < 2 {
                continue;
            }
            let leader = group[0].result.unwrap();
            for i in group {
                calls.0.insert(
                    i.result.unwrap(),
                    Call {
                        leader,
                        layout,
                        route_zero: false,
                    },
                );
                changes.push(Optimization::inst(
                    "level_calls",
                    i,
                    "share an explicit filter while keeping the checked lookup on its original edge",
                ));
            }
        }
        calls
    }

    pub(in crate::native_dxil) fn definitions(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
    ) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut seen = 0;
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Some(call) = i.result.and_then(|id| self.0.get(&id)) else {
                continue;
            };
            if Layout::at(ir, plan, i).map(|(layout, _)| layout) != Some(call.layout) {
                return Err(invalid("shared compute level changed after verification"));
            }
            seen += 1;
            if i.result != Some(call.leader) {
                continue;
            }
            let r = &plan.access[plan.handles[&i.args[0]]];
            let texture = descriptor_type(r, false)?;
            let leader = call.leader;
            let color = plan
                .sample_components
                .get(&leader)
                .copied()
                .unwrap_or_default();
            let ty = color.msl();
            let channels = color.suffix();
            let coords = if call.layout.cube { "float3" } else { "float2" };
            let (extra, level) = if call.layout.zero_lod {
                ("", value(ir, i.args[9])?)
            } else {
                (", float pf_input_level", "pf_input_level".to_owned())
            };
            // Keep even the root-table pointer arithmetic after the null
            // check. A null image cannot cause an access to its sampler.
            let sampler = arrays::table_slot(call.layout.table, "PFSampler", "pf_slot");
            writeln!(
                s,
                "
static __attribute__((noinline)) {ty} pf_compute_level{leader}(
    constant {texture}& t, constant uint* root, uint pf_slot, {coords} pf_pos{extra}) {{
  if (is_null_texture(t.tex)) return {ty}(0);
  constant auto& smp = {sampler};
  float4 pf_out;"
            )
            .unwrap();
            lower(
                s,
                ir,
                i,
                plan,
                Sample {
                    reference: None,
                    op: Operation::Level(format!("{level} + pf_bias")),
                    minimum: None,
                },
                true,
            )?;
            writeln!(s, "  return pf_out{channels};\n}}").unwrap();
        }
        if seen != self.0.len() {
            return Err(invalid("missing compute level call"));
        }
        Ok(())
    }

    pub(in crate::native_dxil) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        i: &Inst,
    ) -> Result<bool> {
        let Some(&call) = i.result.and_then(|id| self.0.get(&id)) else {
            return Ok(false);
        };
        let id = i.result.unwrap();
        let (_, slot) = Layout::at(ir, plan, i)
            .filter(|(layout, _)| *layout == call.layout)
            .ok_or_else(|| invalid("incompatible compute level slot"))?;
        let r = &plan.access[plan.handles[&i.args[0]]];
        let pos = shape(r.kind)?.sample_spatial(ir, &i.args[2..6])?;
        let extra = if call.layout.zero_lod {
            String::new()
        } else {
            format!(", {}", value(ir, i.args[9])?)
        };
        writeln!(
            s,
            "    v{id} = pf_compute_level{}(t, root, {slot}u, {pos}{extra});",
            call.leader
        )
        .unwrap();
        Ok(true)
    }
}
