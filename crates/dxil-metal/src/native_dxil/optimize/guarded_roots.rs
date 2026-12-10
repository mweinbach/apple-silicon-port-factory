//! Eliminate a one-instruction diamond with a positive-zero bypass.
//! Keep the selected argument on the active edge. On the bypass edge
//! the only additional operation is sqrt(+0), which returns +0.
use super::*;

struct Region {
    arm: usize,
    join: usize,
    incoming: usize,
    input: Id,
    zero: Id,
}

fn region(
    ir: &Shader,
    pred: &[Vec<usize>],
    from: usize,
    arm: usize,
    join: usize,
) -> Option<Region> {
    // The arm's argument is available at 'from' by dominance. The join
    // must have exactly these incoming edges, with no intervening work.
    if arm == 0
        || join == 0
        || from == arm
        || from == join
        || arm == join
        || pred[arm] != [from]
        || pred[join].len() != 2
        || !matches!(ir.blocks[arm].exit, Exit::Jump(to) if to == join)
    {
        return None;
    }
    let [sqrt] = ir.blocks[arm].code.as_slice() else {
        return None;
    };
    let Op::Dx { opcode: 24, .. } = sqrt.op else {
        return None;
    };
    let value = sqrt.result?;
    let [input] = sqrt.args[..] else { return None };
    if ir.values[value].ty != FLOAT || ir.undef(input) {
        return None;
    }

    let (phi, rest) = ir.blocks[join].code.split_first()?;
    if rest.first().is_some_and(|i| matches!(i.op, Op::Phi(_))) {
        return None;
    }
    let Op::Phi(edges) = &phi.op else { return None };
    let incoming = edges.iter().position(|&b| b == from)?;
    if edges.len() != 2 || edges[1 - incoming] != arm || phi.args[1 - incoming] != value {
        return None;
    }
    let zero = phi.args[incoming];
    // Numeric equality would incorrectly accept negative zero.
    (bits(&ir.values, zero) == Some(0)).then_some(Region {
        arm,
        join,
        incoming,
        input,
        zero,
    })
}

pub(super) fn fold(ir: &mut Shader, changes: &mut Vec<Optimization>) -> Result<bool> {
    if !ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .any(|i| matches!(i.op, Op::Dx { opcode: 24, .. }))
    {
        return Ok(false);
    }
    let pred = cfg::predecessors(&ir.blocks)?;
    let mut changed = false;
    for from in cfg::order(&ir.blocks)? {
        let Exit::Branch { cond, yes, no } = ir.blocks[from].exit else {
            continue;
        };
        if ir.undef(cond) {
            continue;
        }
        let Some(r) = region(ir, &pred, from, yes, no).or_else(|| region(ir, &pred, from, no, yes))
        else {
            continue;
        };

        // Preserve both original result IDs and source locations. Only
        // the new select needs a fresh SSA number. The caller prunes the
        // abandoned edge and revalidates the graph before any further pass.
        let mut sqrt = ir.blocks[r.arm].code.pop().unwrap();
        changes.push(Optimization::inst(
            "guarded_roots",
            &sqrt,
            "select the argument before a square root with a positive-zero bypass",
        ));
        let id = ir.values.len();
        ir.values.push(Value {
            ty: FLOAT,
            data: Data::Result,
        });
        let (x, y) = if r.arm == yes {
            (r.input, r.zero)
        } else {
            (r.zero, r.input)
        };
        let phi = &mut ir.blocks[r.join].code[0];
        phi.args[r.incoming] = sqrt.result.unwrap();
        let loc = phi.loc;
        sqrt.args[0] = id;
        let block = &mut ir.blocks[from];
        block.code.push(Inst {
            loc,
            result: Some(id),
            op: Op::Select,
            args: vec![cond, x, y],
        });
        block.code.push(sqrt);
        block.exit = Exit::Jump(r.join);
        changed = true;
    }
    Ok(changed)
}
