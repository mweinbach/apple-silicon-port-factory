//! MSL 5.11 requires a void vertex function for buffer writes. A companion
//! invocation can report on the real draw only if it reaches the same
//! checks, with the same selectors, as every rasterizing invocation.
use super::{Kind, Plan, Shader};
use crate::native_dxil::{cfg, indexed, ir::*};

/// Track exact integer values in the final verified SSA. One bit per
/// component, including only the words actually requested by a raw load.
/// Both entries see the same IA, patched root and immutable input ranges.
/// No floating choices, undef, merge values, shared memory or wave results
/// can enter this proof. They can still contribute ordinary outputs.
fn exact(ir: &Shader, plan: &Plan, known: &[u8], i: &Inst, id: Id) -> u8 {
    if !matches!(
        ir.values[id].ty,
        BOOL | UINT | Ty::CBuffer(Scalar::U32) | Ty::Resource(Scalar::U32)
    ) {
        return 0;
    }
    let args = &i.args;
    let scalar = |v: Id| known[v] == 1;
    match i.op {
        Op::Binary { .. } | Op::Cast(0..=2) | Op::Compare { .. } | Op::Select => {
            u8::from(args.iter().copied().all(scalar))
        }
        Op::Extract(n) if n < 4 => (known[args[0]] >> n) & 1,
        // loadInput has a statically verified row and column. The same
        // vertex descriptor and draw supply all vertex and instance IDs.
        Op::Dx {
            opcode: 4 | 256 | 257,
            ..
        } => 1,
        Op::Dx {
            opcode: op @ (59 | 68 | 139),
            ..
        } => {
            let Some(&row) = plan.handles.get(&args[0]) else {
                return 0;
            };
            let a = &plan.access[row];
            if a.root_index.is_some()
                || a.index_value.is_some_and(|v| !scalar(v as Id))
                || !scalar(args[1])
                || matches!(a.kind, Kind::Structured { .. }) && !scalar(args[2])
            {
                return 0;
            }
            if op == 139 {
                ir.bits(args[3]).unwrap_or(0) as u8 & 15
            } else {
                15
            }
        }
        _ => 0,
    }
}

pub(super) fn repeatable(ir: &Shader, plan: &Plan) -> bool {
    let Ok(order) = cfg::order(&ir.blocks) else {
        return false;
    };
    if order.len() != ir.blocks.len() {
        return false;
    }
    let mut known: Vec<_> = ir
        .values
        .iter()
        .map(|v| {
            u8::from(matches!(v.ty, BOOL | UINT) && matches!(v.data, Data::Bits(_) | Data::Zero))
        })
        .collect();
    let mut checked = vec![false; order.len()];
    for &b in &order {
        for i in &ir.blocks[b].code {
            if let Some(id) = i.result {
                known[id] = exact(ir, plan, &known, i, id);
            }
            if let Some(a) = indexed::selection(plan, i) {
                if !a.index_value.is_some_and(|v| known[v as Id] == 1) {
                    return false;
                }
                checked[b] = true;
            }
        }
    }

    // Identify the first block that can affect the remaining lookup
    // sequence. Paths with no checks before the same join may diverge on
    // arbitrary shading calculations. Otherwise the branch must be exact.
    // An unseen successor in reverse order is a cycle, outside this proof.
    let end = ir.blocks.len();
    let mut next = vec![None; end];
    for &b in order.iter().rev() {
        let exit = &ir.blocks[b].exit;
        let mut first = None;
        let mut differs = false;
        for target in exit.targets() {
            let Some(n) = next[target] else { return false };
            differs |= *first.get_or_insert(n) != n;
        }
        if differs && !exit.operand().is_some_and(|v| known[v] == 1) {
            return false;
        }
        next[b] = Some(if checked[b] || differs {
            b
        } else {
            first.unwrap_or(end)
        });
    }
    true
}
