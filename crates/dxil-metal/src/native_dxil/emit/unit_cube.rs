//! A unit face has one texel. At larger mips, match the whole signed
//! cell before sharing taps. Share only requests to the same
//! dispatch-uniform table entry at the actual, already selected mip.
//! Keep all checked binding, sampler and control-flow operations in place.
use super::{Binding, FixedLevel, Kind, Plan, Shader};
use crate::native_dxil::{
    cfg, graphics, invalid,
    ir::{Id, Inst, Op},
    optimize, wave, Optimization, Result,
};

#[derive(Debug, PartialEq, Eq)]
struct Site {
    block: usize,
    instruction: usize,
    result: Id,
    image: Binding,
    sampler: Binding,
}

#[derive(Default, Debug)]
pub(in crate::native_dxil) struct UnitCube {
    sites: Vec<Site>,
    run6: bool,
    cells: bool,
}

// Only ordinary operations with no subgroup, shared memory, derivative,
// atomic or rendezvous effects. New opcodes require review. Late UAV
// writes remain in order and retain the original resource contract.
fn independent(i: &Inst) -> bool {
    match i.op {
        Op::Dx { opcode, .. } => matches!(
            opcode,
            6..=59 | 62 | 66..=69 | 72..=74 | 93..=96 | 130..=132 | 139..=140 | 216..=217
        ),
        Op::Memory(_) => false,
        Op::Vector(_)
        | Op::Binary { .. }
        | Op::Cast(_)
        | Op::Extract(_)
        | Op::Compare { .. }
        | Op::Select
        | Op::Phi(_) => true,
    }
}

// Every path from a candidate's entire block must reach return without
// another collective or a loop. In reverse RPO a back edge sees false.
// An already completed prefix can contain guest waves and barriers.
// Widened synchronization, helper lanes and guarded voting are excluded
// separately, because they need not appear as instructions in the CFG.
fn suffix(ir: &Shader) -> Option<Vec<bool>> {
    let mut safe = vec![false; ir.blocks.len()];
    for b in cfg::order(&ir.blocks).ok()?.into_iter().rev() {
        let block = &ir.blocks[b];
        safe[b] = block.code.iter().all(independent)
            && block.exit.targets().into_iter().all(|next| safe[next]);
    }
    Some(safe)
}

impl UnitCube {
    fn proof(ir: &Shader, plan: &Plan) -> Option<Vec<Site>> {
        if ir.disable_optimizations
            || !wave::is_compute(ir)
            || wave::group_width(ir) != Some(32)
            || !plan.rgb_words
            || !plan.cube_centers
            || !plan.cube_weights
            || !plan.shared_cube_taps
            || plan.memory.masked_sync.is_some()
            || graphics::uses_derivatives(ir)
            || plan.access.iter().any(|r| {
                r.guarded_index()
                    || r.mip_guard.is_some()
                    || r.inactive.is_some()
                    || r.indexed_draw.is_some()
            })
        {
            return None;
        }
        let safe = suffix(ir)?;
        let mut sites = Vec::new();
        let mut table = None;
        for (block, basic) in ir.blocks.iter().enumerate() {
            for (instruction, i) in basic.code.iter().enumerate() {
                if !matches!(i.op, Op::Dx { opcode: 62, .. }) {
                    continue;
                }
                let image = plan.access.get(*plan.handles.get(i.args.first()?)?)?;
                if !matches!(image.kind, Kind::TextureCube { component: 9 }) {
                    continue;
                }
                let result = i.result?;
                if !safe[block]
                    || ir.sample_joins.skip_arm(block)
                    || plan.level_calls.contains(result)
                    || plan.shared_levels.contains(&result)
                    || plan.shared_filters.contains_key(&result)
                    || plan.shared_zero_lod.contains_key(&result)
                    || plan.direct_zero_lod == Some(result)
                    || i.args.len() != 10
                    || !i.args[6..9]
                        .iter()
                        .all(|&arg| ir.undef(arg) || optimize::bits(&ir.values, arg) == Some(0))
                {
                    return None;
                }
                // FixedLevel checks both constant selectors, root and
                // array indirections, the exact SRV class, view guards,
                // and a table or static sampler. A cleared nonuniform
                // flag alone would not prove a constant selection.
                let sampler = plan.access.get(*plan.handles.get(&i.args[1])?)?;
                let fixed = FixedLevel::fixed(ir, plan, i)?;
                let link = u32::try_from(fixed.sampler).ok()?;
                if !image.read
                    || !image.float16_filter
                    || !image.packed_samplers.as_deref()?.contains(&link)
                    || sampler.kind != Kind::Sampler
                    || !sampler.read
                    || sampler.write
                    || sampler.atomic
                    || plan.ordered.typed(sampler)
                    || [image, sampler].into_iter().any(|r| {
                        r.comparison || r.globally_coherent || r.raster_ordered || r.counter
                    })
                {
                    return None;
                }
                // Even if a backend tail-merges two calls, it must not
                // make the texture object a per-lane selection. The
                // sampler still controls each lane's own mip and taps.
                if table.is_some_and(|binding| binding != image.binding) {
                    return None;
                }
                table = Some(image.binding);
                sites.push(Site {
                    block,
                    instruction,
                    result,
                    image: image.binding,
                    sampler: sampler.binding,
                });
            }
        }
        (!sites.is_empty()).then_some(sites)
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        run6: bool,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let Some(sites) = Self::proof(ir, plan) else {
            return Self::default();
        };
        for site in &sites {
            let i = &ir.blocks[site.block].code[site.instruction];
            changes.push(Optimization::inst(
                "cube_unit_solo",
                i,
                "resolve all three positive taps directly on packed unit cube faces",
            ));
            if run6 {
                changes.push(Optimization::inst(
                    "cube_unit_run6",
                    i,
                    "share demanded unit faces only at a common mip in six active lanes",
                ));
            }
        }
        Self {
            sites,
            run6,
            cells: false,
        }
    }

    pub(in crate::native_dxil) fn enable_cells(
        &mut self,
        ir: &Shader,
        changes: &mut Vec<Optimization>,
    ) {
        // Use exactly the same fixed-table, inline, terminal sites.
        // A missing proof must leave the ordinary program unchanged.
        self.cells = !self.sites.is_empty();
        for site in &self.sites {
            changes.push(Optimization::inst(
                "cube_cell_reads",
                &ir.blocks[site.block].code[site.instruction],
                "share positive packed cube taps at an identical mip, face and signed cell",
            ));
        }
    }

    pub(in crate::native_dxil) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if self.sites.is_empty() && !self.lanes() {
            return Ok(());
        }
        if Self::proof(ir, plan).as_ref() != Some(&self.sites) {
            return Err(invalid("unit cube proof changed before emission"));
        }
        Ok(())
    }

    pub(in crate::native_dxil) fn run6(&self) -> bool {
        self.run6
    }

    pub(in crate::native_dxil) fn lanes(&self) -> bool {
        self.run6() || self.cells
    }

    pub(super) fn parameters(&self, ir: &Shader) -> &'static str {
        match wave::parameters(ir) {
            // Some kernels have no guest wave instructions. Use the
            // physical builtins, never a flattened threadgroup index.
            "" if self.lanes() => ", uint pf_lane [[thread_index_in_simdgroup]], uint pf_width [[threads_per_simdgroup]]",
            existing => existing,
        }
    }

    pub(super) fn header(&self, plan: &Plan) -> &'static str {
        macro_rules! variant {
            ($suffix:literal) => {
                if plan.cube_terms {
                    include_str!(concat!(
                        env!("OUT_DIR"),
                        "/cube_centers_weighted",
                        $suffix,
                        "_terms.metal"
                    ))
                } else {
                    include_str!(concat!(
                        env!("OUT_DIR"),
                        "/cube_centers_weighted",
                        $suffix,
                        ".metal"
                    ))
                }
            };
        }
        if self.sites.is_empty() {
            return if plan.cube_row_reads {
                variant!("_shared_rows")
            } else if plan.shared_cube_taps {
                variant!("_shared")
            } else if plan.cube_weights {
                variant!("")
            } else {
                include_str!(concat!(env!("OUT_DIR"), "/cube_centers.metal"))
            };
        }
        match (plan.cube_row_reads, self.run6, self.cells) {
            (false, false, false) => variant!("_shared_unit"),
            (false, true, false) => variant!("_shared_unit_run6"),
            (true, false, false) => variant!("_shared_rows_unit"),
            (true, true, false) => variant!("_shared_rows_unit_run6"),
            (false, false, true) => variant!("_shared_unit_cells"),
            (false, true, true) => variant!("_shared_unit_run6_cells"),
            (true, false, true) => variant!("_shared_rows_unit_cells"),
            (true, true, true) => variant!("_shared_rows_unit_run6_cells"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::ir::{Block, Exit, Location};

    fn effect(opcode: u32, exit: Exit) -> Block {
        Block {
            code: vec![Inst {
                loc: Location {
                    block: 0,
                    instruction: 0,
                },
                result: None,
                op: Op::Dx { opcode, callee: 0 },
                args: vec![],
            }],
            exit,
        }
    }

    #[test]
    fn only_a_completed_prefix_may_have_collectives() {
        // Synthetic graphs exercise the schedule proof alone. The ordinary
        // frontend must still verify the source and all opcode signatures.
        for opcode in [
            60, 61, 78, 79, 80, 83, 110, 112, 115, 121, 135, 166, 222, 244, 245, 246, 9999,
        ] {
            let mut ir = Shader {
                blocks: vec![
                    effect(opcode, Exit::Jump(1)),
                    effect(
                        62,
                        Exit::Branch {
                            cond: 0,
                            yes: 2,
                            no: 3,
                        },
                    ),
                    Block::default(),
                    Block::default(),
                ],
                ..Shader::default()
            };
            assert_eq!(suffix(&ir).unwrap(), [false, true, true, true]);
            ir.blocks[3] = effect(opcode, Exit::Return);
            assert_eq!(suffix(&ir).unwrap(), [false, false, true, false]);
            ir.blocks[3] = effect(62, Exit::Jump(1));
            assert_eq!(suffix(&ir).unwrap(), [false, false, true, false]);
            ir.blocks[3] = effect(62, Exit::Jump(3));
            assert_eq!(suffix(&ir).unwrap(), [false, false, true, false]);
            ir.blocks[3].exit = Exit::Jump(9);
            assert!(suffix(&ir).is_none());
        }
    }
}
