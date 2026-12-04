//! Follow one incoming phi edge through an acyclic suffix. DXC can propagate
//! a skipped record's validity through integer flags and finally set counts
//! to zero. No unsigned lane index lies below that count.
//!
//! Facts mean only zero or nonzero, never an assumed value for undef. A
//! reached use fails the proof, including uses in other phi copies. A live
//! back edge also fails it, since a second iteration can change any fact.
use super::*;
use std::collections::BTreeSet;

fn compare(p: u32, x: Option<bool>, y: Option<bool>) -> Option<bool> {
    match (p, x, y) {
        (32, Some(false), n) | (32, n, Some(false)) => n.map(|v| !v),
        (33, Some(false), n) | (33, n, Some(false)) => n,
        (34, Some(false), _) | (36, _, Some(false)) => Some(false),
        (35, _, Some(false)) | (37, Some(false), _) => Some(true),
        (34, n, Some(false)) | (36, Some(false), n) => n,
        (35, Some(false), n) | (37, n, Some(false)) => n.map(|v| !v),
        _ => None,
    }
}

fn fact(i: &Inst, incoming: &BTreeSet<usize>, known: &[Option<bool>]) -> Option<bool> {
    let a = &i.args;
    match &i.op {
        Op::Cast(1) => known[a[0]], // zext preserves zero
        Op::Compare { predicate, .. } => compare(*predicate, known[a[0]], known[a[1]]),
        Op::Phi(pred) => {
            let mut inputs = pred
                .iter()
                .zip(a)
                .filter(|(p, _)| incoming.contains(p))
                .map(|(_, v)| known[*v]);
            let first = inputs.next()??;
            inputs.all(|x| x == Some(first)).then_some(first)
        }
        _ => None,
    }
}

pub(super) fn unobserved(
    ir: &Shader,
    order: &[usize],
    defs: &[Option<(usize, &Inst)>],
    from: usize,
    to: usize,
    id: Id,
) -> bool {
    let mut position = vec![usize::MAX; ir.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        position[b] = n;
    }
    if position[from] >= position[to] || position[to] == usize::MAX {
        return false;
    }
    let mut known: Vec<_> = ir
        .values
        .iter()
        .map(|v| match (v.ty, &v.data) {
            (BOOL | UINT | ULONG, Data::Zero) => Some(false),
            (BOOL | UINT | ULONG, Data::Bits(n)) => Some(*n != 0),
            _ => None,
        })
        .collect();
    if let Exit::Branch { cond, yes, no } = ir.blocks[from].exit {
        if yes != no {
            let taken = yes == to;
            known[cond] = Some(taken);
            if let Some((_, i)) = defs[cond] {
                if let Op::Compare {
                    predicate: p @ (32 | 33),
                    ..
                } = i.op
                {
                    let (x, y) = (i.args[0], i.args[1]);
                    if known[x] == Some(false) {
                        known[y] = Some(taken == (p == 33));
                    } else if known[y] == Some(false) {
                        known[x] = Some(taken == (p == 33));
                    }
                }
            }
            // DXC may extend the branch predicate before taking the edge.
            for i in &ir.blocks[from].code {
                if matches!(i.op, Op::Cast(1)) && i.args[0] == cond {
                    known[i.result.unwrap()] = Some(taken);
                }
            }
        }
    }
    let mut incoming = vec![BTreeSet::new(); ir.blocks.len()];
    incoming[to].insert(from);
    for &b in &order[position[to]..] {
        if incoming[b].is_empty() {
            continue;
        }
        let block = &ir.blocks[b];
        if block.exit.operand() == Some(id) {
            return false;
        }
        for i in &block.code {
            if i.args.contains(&id) {
                return false;
            }
            if let Some(v) = i.result {
                known[v] = fact(i, &incoming[b], &known);
            }
        }
        let next = match block.exit {
            Exit::Branch { cond, yes, no } if known[cond].is_some() => {
                vec![if known[cond] == Some(true) { yes } else { no }]
            }
            _ => block.exit.targets(),
        };
        for n in next {
            if position[n] <= position[b] || position[n] == usize::MAX {
                return false;
            }
            incoming[n].insert(b);
        }
    }
    true
}

#[test]
fn comparisons_hold_for_every_represented_pair() {
    // Equal, ordered and high-bit nonzero operands share the same fact.
    // A missing fact represents both zero and nonzero.
    let facts = [None, Some(false), Some(true)];
    let values = [0, 1, 2, u64::MAX];
    for x in facts {
        for y in facts {
            for a in values
                .into_iter()
                .filter(|&v| x.is_none_or(|b| b == (v != 0)))
            {
                for b in values
                    .into_iter()
                    .filter(|&v| y.is_none_or(|b| b == (v != 0)))
                {
                    let results = [a == b, a != b, a > b, a >= b, a < b, a <= b];
                    for (i, expected) in results.into_iter().enumerate() {
                        if let Some(got) = compare(32 + i as u32, x, y) {
                            assert_eq!(got, expected, "predicate {}, {a} and {b}", 32 + i);
                        }
                    }
                    for signed in 38..=41 {
                        assert_eq!(compare(signed, x, y), None);
                    }
                }
            }
        }
    }
}
