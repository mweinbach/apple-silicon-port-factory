//! Sink a common scalar operation past a branch. When one arm consists
//! entirely of that operation, the short edge can go straight to the join.
//! Keep the other arm conditional, including any divide or exceptional input.
use super::*;

struct Pair {
    short: usize,
    long: usize,
    join: usize,
}

fn pair(ir: &Shader, pred: &[Vec<usize>], uses: &[u8], from: usize) -> Option<Pair> {
    let Exit::Branch { cond, yes, no } = ir.blocks[from].exit else {
        return None;
    };
    if ir.undef(cond)
        || yes == no
        || yes == 0
        || no == 0
        || pred[yes] != [from]
        || pred[no] != [from]
    {
        return None;
    }
    let (short, long) = match (ir.blocks[yes].code.len(), ir.blocks[no].code.len()) {
        (1, 2..) => (yes, no),
        (2.., 1) => (no, yes),
        _ => return None,
    };
    let (Exit::Jump(join), Exit::Jump(other)) = (&ir.blocks[short].exit, &ir.blocks[long].exit)
    else {
        return None;
    };
    let join = *join;
    if join != *other || [0, from, short, long].contains(&join) || pred[join].len() != 2 {
        return None;
    }

    let (phi, rest) = ir.blocks[join].code.split_first()?;
    let Op::Phi(edges) = &phi.op else { return None };
    if rest.first().is_some_and(|i| matches!(i.op, Op::Phi(_))) || edges.len() != 2 {
        return None;
    }
    // Each operation has exactly one user, on the corresponding phi
    // edge. Keep both operand order and DXIL floating-point flags.
    let mut operation = None;
    for arm in [short, long] {
        let last = ir.blocks[arm].code.last()?;
        let Op::Binary { code, flags } = last.op else {
            return None;
        };
        let value = last.result?;
        let edge = edges.iter().position(|&e| e == arm)?;
        if !matches!(code, 0..=2)
            || ir.values[value].ty != FLOAT
            || uses[value] != 1
            || phi.args[edge] != value
            || last.args.iter().any(|&id| ir.undef(id))
            || operation
                .replace((code, flags))
                .is_some_and(|old| old != (code, flags))
        {
            return None;
        }
    }
    Some(Pair { short, long, join })
}

pub(super) fn fold(ir: &mut Shader, changes: &mut Vec<Optimization>) -> Result<bool> {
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
    let pred = cfg::predecessors(&ir.blocks)?;
    let mut changed = false;
    for from in cfg::order(&ir.blocks)? {
        let Some(Pair { short, long, join }) = pair(ir, &pred, &uses, from) else {
            continue;
        };
        let left = ir.blocks[short].code.pop().unwrap();
        let right = ir.blocks[long].code.pop().unwrap();
        let join_code = &mut ir.blocks[join].code;
        let output = &mut join_code[0];
        changes.push(Optimization::inst(
            "joined_arithmetic",
            output,
            "select operands on the incoming edges of a shared floating-point operation",
        ));
        // Keep the original phi result and all users. Fresh phis must
        // precede the operation, and copy operands in parallel on each edge.
        let mut args = Vec::with_capacity(2);
        let mut phis = Vec::with_capacity(2);
        for (a, b) in left.args.into_iter().zip(right.args) {
            if a == b {
                args.push(a);
                continue;
            }
            let id = ir.values.len();
            ir.values.push(Value {
                ty: FLOAT,
                data: Data::Result,
            });
            // At most one new reference per removed operation. No new
            // definition can be a candidate arithmetic tail in this walk.
            uses.push(1);
            args.push(id);
            phis.push(Inst {
                loc: output.loc,
                result: Some(id),
                op: Op::Phi(vec![from, long]),
                args: vec![a, b],
            });
        }
        output.op = left.op;
        output.args = args;
        join_code.splice(..0, phis);
        let Exit::Branch { yes, no, .. } = &mut ir.blocks[from].exit else {
            unreachable!()
        };
        if *yes == short {
            *yes = join;
        } else {
            *no = join;
        }
        changed = true;
    }
    Ok(changed)
}
