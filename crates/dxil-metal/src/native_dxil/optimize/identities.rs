//! Exact identities over verified scalar SSA. Facts belong to individual
//! values, never to a variable, resource, control region or neighboring lane.
//! Do not propagate them through a phi, select, numeric conversion or load.
use super::super::ir::*;

#[derive(Clone, Copy)]
pub(super) enum Fact {
    Absolute,
    Saturated,
    Bitcast(Id),
    Extended(Id),
}

pub(super) fn observe(
    facts: &mut [Option<Fact>],
    values: &[Value],
    result: Id,
    i: &Inst,
) -> Option<Id> {
    use Fact::*;
    let &source = i.args.first()?;
    if matches!(values[source].data, Data::Undef) {
        return None;
    }
    let ty = values[result].ty;
    let input = values[source].ty;
    let previous = facts[source];
    let produced = match i.op {
        Op::Dx { opcode: 7, .. } if ty == FLOAT => {
            // Saturation maps either zero and NaN to +0. All other
            // outputs already have a clear sign and lie in [0, 1].
            if matches!(previous, Some(Saturated)) {
                return Some(source);
            }
            Saturated
        }
        Op::Dx { opcode: 6, .. } if ty == FLOAT => {
            if matches!(previous, Some(Absolute | Saturated)) {
                return Some(source);
            }
            Absolute
        }
        Op::Cast(11) if matches!((input, ty), (FLOAT, UINT) | (UINT, FLOAT)) => {
            if let Some(Bitcast(x)) = previous {
                return (values[x].ty == ty).then_some(x);
            }
            Bitcast(source)
        }
        Op::Cast(1 | 2) => Extended(source),
        Op::Cast(0) => {
            // Truncate only back to the original width. Both sign and
            // zero extension preserve those low bits.
            if let Some(Extended(x)) = previous {
                return (values[x].ty == ty).then_some(x);
            }
            return None;
        }
        Op::Binary {
            code: 10 | 11,
            flags: 0,
        } if matches!(ty, BOOL | UINT | ULONG) && source == i.args[1] => {
            return Some(source);
        }
        _ => return None,
    };
    facts[result] = Some(produced);
    None
}

// A positive normal lower bound or negative normal upper bound rules
// out zero and denormal results. A NaN always loses to the literal and
// ties have identical bits. No assumptions about the other operand.
pub(super) fn normal_bound(op: u32, word: u32) -> bool {
    let x = f32::from_bits(word);
    x.is_normal() && matches!((op, x.is_sign_positive()), (35, true) | (36, false))
}

#[cfg(test)]
mod tests {
    use super::super::{rewrite, Rewrite};
    use super::*;

    #[test]
    fn normal_bound_requires_the_matching_sign_and_a_finite_normal() {
        for sign in [0, 0x8000_0000] {
            for mag in [0, 1, 0x007f_ffff, 0x7f80_0000, 0x7f80_0001, 0x7fc0_0000] {
                assert!(!normal_bound(35, mag | sign));
                assert!(!normal_bound(36, mag | sign));
            }
            for mag in [0x0080_0000, 0x3f80_0000, 0x7f7f_ffff] {
                assert_eq!(normal_bound(35, mag | sign), sign == 0);
                assert_eq!(normal_bound(36, mag | sign), sign != 0);
                assert!(!normal_bound(37, mag | sign));
            }
        }
    }

    #[test]
    fn cancel_inverse_pairs_and_rewrite_uses_in_branches_and_phis() {
        let mut ir = Shader {
            blocks: vec![Block::default(), Block::default()],
            values: [
                FLOAT, UINT, FLOAT, UINT, FLOAT, BOOL, UINT, BOOL, ULONG, UINT, BOOL, UINT, UINT,
                UINT, UINT, BOOL,
            ]
            .into_iter()
            .map(|ty| Value {
                ty,
                data: Data::Result,
            })
            .collect(),
            ..Default::default()
        };
        let op = |id, op, args: &[Id]| Inst {
            result: Some(id),
            op,
            args: args.to_vec(),
            loc: Location {
                block: 0,
                instruction: id,
            },
        };
        ir.blocks[0].code = vec![
            op(1, Op::Cast(11), &[0]),
            op(2, Op::Cast(11), &[1]),
            op(3, Op::Cast(3), &[2]),
            op(4, Op::Cast(5), &[3]),
            op(5, Op::Cast(0), &[1]),
            op(6, Op::Cast(2), &[5]),
            op(7, Op::Cast(0), &[6]),
            op(8, Op::Cast(1), &[3]),
            op(9, Op::Cast(0), &[8]),
            op(10, Op::Cast(0), &[8]),
            op(11, Op::Binary { code: 10, flags: 0 }, &[9, 3]),
            op(12, Op::Binary { code: 11, flags: 0 }, &[11, 3]),
            op(13, Op::Binary { code: 12, flags: 0 }, &[12, 3]),
            op(14, Op::Binary { code: 11, flags: 0 }, &[13, 1]),
            op(15, Op::Cast(0), &[14]),
        ];
        ir.blocks[0].exit = Exit::Branch {
            cond: 7,
            yes: 1,
            no: 1,
        };
        ir.blocks[1].code = vec![op(16, Op::Phi(vec![0, 0]), &[12, 9])];
        ir.values.push(Value {
            ty: UINT,
            data: Data::Result,
        });
        let mut changes = Vec::new();
        let n = ir.values.len();
        rewrite(&mut ir, Rewrite::Identities(vec![None; n]), &mut changes).unwrap();
        let ids: Vec<_> = changes.iter().map(|x| x.value.unwrap()).collect();
        assert_eq!(ids, [2, 7, 9, 11, 12]);
        assert_eq!(ir.blocks[0].code[1].args, [0]);
        assert!(matches!(ir.blocks[0].exit, Exit::Branch { cond: 5, .. }));
        assert_eq!(ir.blocks[1].code[0].args, [3, 3]);
    }
}
