//! Reassociate (1 - x/d) - y/d as 1 - (x/d + y/d). This deliberately
//! changes binary32 rounding. A common divisor identifies the pattern;
//! it does not prove a range or grant permission to reassociate.
use super::{bits, Optimization};
use crate::native_dxil::{ir::*, refactor::fast};

pub(super) fn fold(ir: &mut Shader, changes: &mut Vec<Optimization>) {
    if !ir.can_refactor_float
        || ir.disable_optimizations
        || !crate::native_dxil::wave::is_compute(ir)
    {
        return;
    }
    let mut uses = vec![0u8; ir.values.len()];
    for b in &ir.blocks {
        for id in b
            .code
            .iter()
            .flat_map(|i| i.args.iter().copied())
            .chain(b.exit.operand())
        {
            uses[id] = uses[id].saturating_add(1);
        }
    }
    let mut denominators = vec![None; ir.values.len()];
    for (block, b) in ir.blocks.iter_mut().enumerate() {
        for n in 0..b.code.len() {
            let (before, after) = b.code.split_at_mut(n);
            let i = &mut after[0];
            let (Some(id), Op::Binary { code, flags }) = (i.result, &i.op) else {
                continue;
            };
            if ir.values[id].ty != FLOAT || !fast(*flags) {
                continue;
            }
            let [lhs, y] = i.args[..] else { continue };
            if *code == 4 && matches!(ir.values[y].data, Data::Result) {
                denominators[id] = Some((block, y));
                continue;
            }
            if *code != 1 || uses[lhs] != 1 {
                continue;
            }
            // Adjacency puts both divisions before the new sum. No value
            // changes block, crosses another instruction or gains a use.
            let Some(first) = before.last_mut() else {
                continue;
            };
            let Op::Binary {
                code: op @ 1,
                flags: inner,
            } = &mut first.op
            else {
                continue;
            };
            let [one, x] = first.args[..] else { continue };
            let Some((owner, denominator)) = denominators[x] else {
                continue;
            };
            if first.result != Some(lhs)
                || !fast(*inner)
                || *inner != *flags
                || bits(&ir.values, one) != Some(1.0f32.to_bits())
                || x == y
                || owner != block
                || denominators[y] != Some((block, denominator))
            {
                continue;
            }
            *op = 0;
            first.args.copy_from_slice(&[x, y]);
            i.args.copy_from_slice(&[one, lhs]);
            changes.push(Optimization::inst(
                "ratio_residuals",
                i,
                "group two fast ratios with a shared divisor before subtracting from one",
            ));
        }
    }
}
