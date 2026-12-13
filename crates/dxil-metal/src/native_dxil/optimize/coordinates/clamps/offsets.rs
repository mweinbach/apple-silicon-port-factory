//! Prove sampler offsets from scalar coordinates already classified by
//! the fragment bounds pass. The extent must come from the very mip,
//! view and axis being read. Preserve every read and its original guard.
use super::{bits, Bound, Id, Inst, Op, Optimization, Plan, Shader};
use crate::native_dxil::texture::ReadAxis;
use std::collections::BTreeMap;

struct Proof<'a> {
    ir: &'a Shader,
    defs: Vec<Option<&'a Inst>>,
    bounds: &'a [Bound],
    copies: &'a BTreeMap<Id, usize>,
}

impl Proof<'_> {
    // Only follow the identity operands already proved by this pass.
    // Bound the search, even on very long imported clamp chains.
    fn source(&self, mut id: Id) -> Option<Id> {
        for _ in 0..4 {
            let Some(&index) = self.copies.get(&id) else {
                return Some(id);
            };
            id = *self.defs[id]?.args.get(index)?;
        }
        None
    }

    fn step(&self, id: Id, literal: u32) -> Option<Id> {
        let i = self.defs[self.source(id)?]?;
        if !matches!(i.op, Op::Binary { code: 0, flags: 0 }) {
            return None;
        }
        let [a, b] = i.args[..] else { return None };
        if bits(&self.ir.values, a) == Some(literal) {
            Some(b)
        } else {
            (bits(&self.ir.values, b) == Some(literal)).then_some(a)
        }
    }

    fn shifted(&self, id: Id) -> Option<(ReadAxis, Id)> {
        use Bound::*;
        let id = self.source(id)?;
        let i = self.defs[id]?;
        if let [a, b] = i.args[..] {
            for (x, y) in [(a, b), (b, a)] {
                match i.op {
                    // Signed max repairs unsigned wrap at zero. For
                    // p in [0,E], p-1 never exceeds the last texel.
                    Op::Dx { opcode: 37, .. } if bits(&self.ir.values, y) == Some(0) => {
                        if let Some(origin) = self.step(x, u32::MAX) {
                            if let Interior(e) | Inclusive(e) = self.bounds[origin] {
                                return Some((
                                    ReadAxis {
                                        origin,
                                        step: -1,
                                        edge: true,
                                    },
                                    e,
                                ));
                            }
                        }
                    }
                    // Both min operations have the same order here.
                    // Capping at E can only replace one out-of-range
                    // position by another. Capping at E-1 needs edge.
                    Op::Dx {
                        opcode: 38 | 40, ..
                    } => {
                        let Some(origin) = self.step(x, 1) else {
                            continue;
                        };
                        let (Dimension(e) | Last(e)) = self.bounds[y] else {
                            continue;
                        };
                        if matches!(self.bounds[origin], Interior(n) | Inclusive(n) if n == e) {
                            return Some((
                                ReadAxis {
                                    origin,
                                    step: 1,
                                    edge: matches!(self.bounds[y], Last(_)),
                                },
                                e,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        let (origin, step) = self.step(id, 1).map_or((id, 0), |base| (base, 1));
        let (Interior(e) | Inclusive(e)) = self.bounds[origin] else {
            return None;
        };
        let edge = step == 0 && matches!(self.bounds[origin], Interior(_));
        Some((ReadAxis { origin, step, edge }, e))
    }

    fn axis(&self, read: &Inst, lane: u32) -> Option<(ReadAxis, Id)> {
        let (axis, extent) = self.shifted(read.args[2 + lane as usize])?;
        let field = self.defs[extent]?;
        if !matches!(field.op, Op::Extract(n) if n == lane) {
            return None;
        }
        let query = self.defs[field.args[0]]?;
        if !matches!(query.op, Op::Dx { opcode: 72, .. }) || query.args != read.args[..2] {
            return None;
        }
        Some((axis, query.result?))
    }

    fn read(&self, read: &Inst, plan: &Plan) -> Option<[ReadAxis; 2]> {
        if read.args.len() != 8
            || read.args[5..]
                .iter()
                .any(|&id| !self.ir.undef(id) && bits(&self.ir.values, id) != Some(0))
        {
            return None;
        }
        let (x, a) = self.axis(read, 0)?;
        let (y, b) = self.axis(read, 1)?;
        // At a live SRV the base level exists. For a dynamic mip,
        // require the cap against that same view's level count. The
        // group handles nulls before either form can issue a read.
        if a != b
            || (x.step == 0 && y.step == 0)
            || (self.ir.uint(read.args[1]).ok() != Some(0) && !plan.capped_mips.contains(&a))
        {
            return None;
        }
        Some([x, y])
    }
}

pub(super) fn derive(
    ir: &Shader,
    plan: &mut Plan,
    bounds: &[Bound],
    changes: &mut Vec<Optimization>,
) {
    if plan.reused_texture_slots.is_empty() {
        return;
    }
    let mut defs = vec![None; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
    }
    let proof = Proof {
        ir,
        defs,
        bounds,
        copies: &plan.coordinate_clamps,
    };
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Some(id) = i.result else { continue };
        if !matches!(i.op, Op::Dx { opcode: 66, .. }) || !plan.texture_loads.contains(id) {
            continue;
        }
        if let Some(axes) = proof.read(i, plan) {
            plan.texture_loads.offsets.insert(id, axes);
            changes.push(Optimization::inst(
                "offset_loads",
                i,
                "use a checked Metal 4.1 sampler offset for the same mip and texel",
            ));
        }
    }
}
