//! Keep a natural loop together even when DFS interleaves its exits with
//! its body. Each guard runs once per enclosing source iteration, after
//! all its forward predecessors. A lane leaving a loop carries its exact
//! destination through the remaining guards and rejoins outside the loop.
use super::{cfg, indented, transfer, Result, Shader};
use crate::native_dxil::{unsupported, wave};

pub(super) fn check_loop_masks(
    ir: &Shader,
    loops: &cfg::Loops,
    joins: &[Option<usize>],
) -> Result<()> {
    let regions = loops.iter().map(|(&h, members)| {
        // In a simple natural loop each lane can enter only at the header.
        // Removing the one back edge leaves a DAG. The schedule below visits
        // every forward destination after *all* its incoming edges in this
        // iteration, with precisely their union as its active mask. The one
        // break leaves no side exit to defer past another iteration. Neither
        // flat sweeps nor interleaved RPO intervals have this property.
        let mut latches = 0;
        let mut exits = 0;
        let simple = wave::is_compute(ir)
            && members.iter().all(|&b| {
                if b != h && loops.contains_key(&b) {
                    return false;
                }
                for to in ir.blocks[b].exit.targets() {
                    latches += usize::from(to == h);
                    exits += usize::from(!members.contains(&to));
                }
                true
            })
            && latches == 1
            && exits == 1;
        (h, move |b| members.contains(&b), simple)
    });
    super::check_exit_masks(ir, joins, regions)
}

/// Group each loop at its header, keeping siblings in reverse postorder.
/// A forward edge between siblings still goes forward. It can only enter
/// another loop at its header, which came after the source in that order.
fn schedule(order: &[usize], loops: &cfg::Loops, count: usize) -> Vec<usize> {
    let mut parent = vec![count; count];
    for &h in order {
        if let Some(members) = loops.get(&h) {
            for &b in members {
                if b != h {
                    // Outer headers precede inner ones. The last wins.
                    parent[b] = h;
                }
            }
        }
    }
    let mut children = vec![Vec::new(); count + 1];
    for &b in order.iter().rev() {
        children[parent[b]].push(b);
    }
    let mut pending = std::mem::take(&mut children[count]);
    let mut result = Vec::with_capacity(order.len());
    while let Some(b) = pending.pop() {
        result.push(b);
        pending.append(&mut children[b]);
    }
    result
}

/// Only the collective itself runs outside the source block mask. Keep
/// the ordinary instructions on either side in their original order.
pub(in super::super) fn flush_active(out: &mut String, body: &mut String) {
    if !body.is_empty() {
        out.push_str("if (pf_live) {\n");
        indented(out, body, 1);
        out.push_str("}\n");
        body.clear();
    }
}

pub(in super::super) fn masked_schedule(ir: &Shader) -> Result<(Vec<usize>, cfg::Loops)> {
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let loops = cfg::natural_loops(&ir.blocks, &order, &pred)
        .ok_or_else(|| unsupported("masked operations require reducible, bounded loop nesting"))?;
    check_loop_masks(ir, &loops, &cfg::joins(&ir.blocks, &pred))?;
    Ok((schedule(&order, &loops, ir.blocks.len()), loops))
}

/// Every lane follows the same lexical loops until the last member of
/// its collective leaves. A parked lane retains its destination (or the
/// return sentinel) and can still supply pixel inputs or vote on a fault.
/// Only live lanes execute source transfers, including simultaneous phis.
pub(in super::super) fn write_masked(
    out: &mut String,
    ir: &Shader,
    blocks: &[String],
    exit: &str,
    any: impl Fn(&str) -> String,
) -> Result<()> {
    let (order, loops) = masked_schedule(ir)?;
    let mut ends = Vec::new();
    indented(out, "uint block_id = 0u;", 1);
    for (i, &b) in order.iter().enumerate() {
        if let Some(members) = loops.get(&b) {
            let running = any(&format!("block_id == {b}u"));
            indented(out, &format!("while ({running}) {{"), 1 + ends.len());
            ends.push(i + members.len());
        }
        let depth = 1 + ends.len();
        indented(out, "{", depth);
        indented(
            out,
            &format!("const bool pf_live = block_id == {b}u;"),
            depth + 1,
        );
        indented(out, &blocks[b], depth + 1);
        indented(out, "if (pf_live) {", depth + 1);
        transfer(out, ir, b, "block_id = ~0u;", depth + 2)?;
        indented(out, "}", depth + 1);
        indented(out, "}", depth);
        while ends.last() == Some(&(i + 1)) {
            ends.pop();
            indented(out, "}", 1 + ends.len());
        }
    }
    indented(out, exit, 1);
    Ok(())
}

pub(super) fn write(
    out: &mut String,
    ir: &Shader,
    blocks: &[String],
    exit: &str,
    order: &[usize],
    loops: &cfg::Loops,
    split: Option<super::Split>,
) -> Result<()> {
    let order = schedule(order, loops, blocks.len());
    let mut pos = vec![0; blocks.len()];
    for (i, &b) in order.iter().enumerate() {
        pos[b] = i;
    }
    indented(out, "uint block_id = 0u;", 1);
    let mut active = vec![];
    // At a mandatory join every lane still in the function is transferring
    // here. Emit the block unconditionally, including any synchronization.
    let mut skip_until = 0;
    for (i, &b) in order.iter().enumerate() {
        let depth = 1 + 2 * active.len();
        if let Some(site) = split.as_ref().filter(|site| site.block == b) {
            // Bypassing lanes carry the common return's block ID. They do
            // no memory work and copy no phis for this block. Rendezvous
            // between the prefix guard and the original suffix guard.
            if !active.is_empty() || loops.contains_key(&b) || i >= skip_until {
                return Err(super::invalid(
                    "masked rendezvous inside a loop or missing bypass guard",
                ));
            }
            indented(out, &format!("if (block_id == {b}u) {{"), depth);
            indented(out, &site.prefix, depth + 1);
            indented(out, "}", depth);
            indented(out, site.barrier.trim_start(), depth);
        }
        if i < skip_until {
            indented(out, &format!("if (block_id == {b}u) {{"), depth);
        } else {
            // Scope parallel-copy temporaries even without a guard.
            indented(out, "{", depth);
        }
        let header = loops.get(&b);
        if let Some(members) = header {
            indented(out, "do {", depth + 1);
            active.push((b, i + members.len()));
        }
        let body = depth + 1 + usize::from(header.is_some());
        indented(out, &blocks[b], body);
        transfer(out, ir, b, exit, body)?;
        for to in ir.blocks[b].exit.targets() {
            // A continue skips the rest of this iteration, including any
            // nested loops. A break can cross several scopes at once.
            let until = if pos[to] > i {
                pos[to]
            } else {
                let Some(&(_, end)) = active.iter().find(|&&(h, _)| h == to) else {
                    return Err(unsupported("back edge outside its natural loop"));
                };
                end
            };
            skip_until = skip_until.max(until);
        }
        if header.is_none() {
            indented(out, "}", depth);
        }
        while active.last().is_some_and(|&(_, end)| end == i + 1) {
            let (h, _) = active.pop().unwrap();
            let depth = 1 + 2 * active.len();
            indented(out, &format!("}} while (block_id == {h}u);"), depth + 1);
            indented(out, "}", depth);
        }
    }
    indented(out, "__builtin_unreachable();", 1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::ir::{Block, Exit, Inst, Location, Op};

    #[test]
    fn an_interleaved_exit_waits_for_the_whole_loop() {
        // A lane can leave at the header via 3, or later directly to 5.
        // DFS puts 3 between the header and latch. Executing 3 on those
        // separate visits could split its derivative or subgroup mask.
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let blocks: Vec<_> = [
            Exit::Jump(1),
            branch(3, 2),
            Exit::Jump(4),
            Exit::Jump(5),
            branch(1, 5),
            Exit::Return,
        ]
        .into_iter()
        .map(|exit| Block {
            exit,
            ..Default::default()
        })
        .collect();
        let order = cfg::order(&blocks).unwrap();
        let loops =
            cfg::natural_loops(&blocks, &order, &cfg::predecessors(&blocks).unwrap()).unwrap();
        assert_eq!(order, [0, 1, 3, 2, 4, 5]);
        assert_eq!(schedule(&order, &loops, blocks.len()), [0, 1, 2, 4, 3, 5]);

        // Mask test only. A count at 3 might have counted just the lanes
        // leaving on this iteration. Only 5 is a common outside join.
        let joins = cfg::joins(&blocks, &cfg::predecessors(&blocks).unwrap());
        let mut ir = Shader {
            blocks,
            ..Default::default()
        };
        let mut vote = Inst {
            loc: Location {
                block: 3,
                instruction: 0,
            },
            result: None,
            op: Op::Dx {
                opcode: 135,
                callee: 0,
            },
            args: vec![],
        };
        for b in [3, 4, 5] {
            vote.loc.block = b;
            ir.blocks[b].code.push(vote);
            let proof = check_loop_masks(&ir, &loops, &joins);
            if b == 5 {
                proof.unwrap();
            } else {
                let err = proof.unwrap_err();
                assert!(err.is_unsupported() && err.to_string().contains(&format!("block {b}")));
            }
            vote = ir.blocks[b].code.pop().unwrap();
        }
    }
}
