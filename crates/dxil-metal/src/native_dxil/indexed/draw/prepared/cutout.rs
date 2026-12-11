//! A checked filter never suppresses a quad. A single late discard
//! can remain in both entries when no later operation needs helpers,
//! observes a different lane, performs an indexed lookup or writes
//! anything besides the same color outputs. Never move the discard.
use super::super::{Binding, Class, Kind};
use super::{Plan, Shader};
use crate::native_dxil::{
    ir::{Inst, Op},
    math,
};

fn tail(ir: &Shader, plan: &Plan, i: &Inst) -> bool {
    match i.op {
        Op::Dx { opcode: 59, .. } => {
            // A fixed in-bounds row in a read-only CBV, with its
            // ordinary guard or the existing whole-draw span proof.
            let [handle, row] = i.args.as_slice() else {
                return false;
            };
            let Some(r) = plan
                .handles
                .get(handle)
                .and_then(|&index| plan.access.get(index))
            else {
                return false;
            };
            let Kind::ConstantBuffer { bytes } = r.kind else {
                return false;
            };
            r.class == Class::Cbv
                && matches!(r.binding, Binding::Root { .. } | Binding::Table { .. })
                && r.count == Some(1)
                && r.index_value.is_none()
                && !r.guarded_index()
                && ir.uint(*row).is_ok_and(|x| x < bytes / 16)
        }
        Op::Dx { opcode, .. } => opcode == 5 || math::signature(opcode).is_some(),
        Op::Vector(_)
        | Op::Binary { .. }
        | Op::Cast(_)
        | Op::Extract(_)
        | Op::Compare { .. }
        | Op::Select
        | Op::Phi(_) => true,
        Op::Memory(_) => false,
    }
}

pub(super) fn eligible<'a>(ir: &'a Shader, plan: &Plan) -> Option<&'a Inst> {
    // checked_domain rejects any other discard, including one on a
    // disjoint branch. Re-entering this block would execute this one
    // again, so walk the whole block if a back edge reaches it.
    let (block, at) = ir.blocks.iter().find_map(|b| {
        let at = b
            .code
            .iter()
            .position(|i| matches!(i.op, Op::Dx { opcode: 82, .. }))?;
        Some((b, at))
    })?;
    let allowed = |i: &Inst| tail(ir, plan, i);
    if !block.code[at + 1..].iter().all(allowed) {
        return None;
    }
    let mut seen = vec![false; ir.blocks.len()];
    let mut work = block.exit.targets();
    while let Some(index) = work.pop() {
        if std::mem::replace(seen.get_mut(index)?, true) {
            continue;
        }
        let next = &ir.blocks[index];
        if !next.code.iter().all(allowed) {
            return None;
        }
        work.extend(next.exit.targets());
    }
    Some(&block.code[at])
}
