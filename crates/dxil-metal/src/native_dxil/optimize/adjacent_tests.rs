//! Collapse two short tests that both branch to the same successor.
//! Only speculate scalar comparisons and boolean expressions. Preserve
//! the first test's result when it bypasses the second one.
use super::*;

struct Tests {
    via: usize,
    common: usize,
    other: usize,
    common_on_true: bool,
    first: Id,
    second: Id,
}

fn pair(
    ir: &Shader,
    pred: &[Vec<usize>],
    used: &[bool],
    from: usize,
    common_on_true: bool,
) -> Option<Tests> {
    let Exit::Branch {
        cond: first,
        yes,
        no,
    } = ir.blocks[from].exit
    else {
        return None;
    };
    let (common, via) = if common_on_true { (yes, no) } else { (no, yes) };
    if common == via
        || [0, from].contains(&via)
        || [0, from].contains(&common)
        || pred[via] != [from]
    {
        return None;
    }
    let middle = &ir.blocks[via];
    let Exit::Branch {
        cond: second,
        yes,
        no,
    } = middle.exit
    else {
        return None;
    };
    let (target, other) = if common_on_true { (yes, no) } else { (no, yes) };
    if target != common
        || [0, from, via, common].contains(&other)
        || ir.undef(first)
        || ir.undef(second)
        || middle.code.len() > 3
        || middle.code.last()?.result != Some(second)
    {
        return None;
    }
    if [from, via, common, other].iter().any(|&i| used[i]) {
        return None;
    }
    for i in &middle.code {
        if ir.values[i.result?].ty != BOOL || i.args.iter().any(|&id| ir.undef(id)) {
            return None;
        }
        match i.op {
            Op::Compare { .. } if ir.values[i.args[0]].ty == FLOAT => {}
            Op::Binary {
                code: 10..=12,
                flags: 0,
            } => {}
            _ => return None,
        }
    }
    // Identical destinations alone are insufficient. Parallel copies
    // must agree on every incoming value, regardless of phi order.
    for i in &ir.blocks[common].code {
        let Op::Phi(edges) = &i.op else { break };
        let incoming = |edge| edges.iter().position(|&p| p == edge).map(|n| i.args[n]);
        if incoming(from)? != incoming(via)? {
            return None;
        }
    }
    Some(Tests {
        via,
        common,
        other,
        common_on_true,
        first,
        second,
    })
}

pub(super) fn fold(ir: &mut Shader, changes: &mut Vec<Optimization>) -> Result<bool> {
    let pred = cfg::predecessors(&ir.blocks)?;
    // Disjoint edits preserve the predecessor information for this walk.
    let mut used = vec![false; ir.blocks.len()];
    let mut changed = false;
    for from in cfg::order(&ir.blocks)? {
        let Some(t) = [true, false]
            .into_iter()
            .find_map(|side| pair(ir, &pred, &used, from, side))
        else {
            continue;
        };
        for i in [from, t.via, t.common, t.other] {
            used[i] = true;
        }
        let mut tests = std::mem::take(&mut ir.blocks[t.via].code);
        let last = tests.last().unwrap();
        changes.push(Optimization::inst(
            "adjacent_tests",
            last,
            "branch once for consecutive scalar tests with identical exit values",
        ));
        let id = ir.values.len();
        ir.values.push(Value {
            ty: BOOL,
            data: Data::Result,
        });
        // A select masks an unchosen input. In particular, do not use
        // a strict bitwise or/and on the two source conditions.
        let (yes, no, args) = if t.common_on_true {
            (t.common, t.other, vec![t.first, t.first, t.second])
        } else {
            (t.other, t.common, vec![t.first, t.second, t.first])
        };
        let select = Inst {
            loc: last.loc,
            result: Some(id),
            op: Op::Select,
            args,
        };
        let block = &mut ir.blocks[from];
        block.code.append(&mut tests);
        block.code.push(select);
        block.exit = Exit::Branch { cond: id, yes, no };
        // Pruning removes the second, equal input at the common exit.
        // The distinct successor inherits the original second edge.
        for i in &mut ir.blocks[t.other].code {
            let Op::Phi(edges) = &mut i.op else { break };
            for edge in edges {
                if *edge == t.via {
                    *edge = from;
                }
            }
        }
        changed = true;
    }
    Ok(changed)
}
