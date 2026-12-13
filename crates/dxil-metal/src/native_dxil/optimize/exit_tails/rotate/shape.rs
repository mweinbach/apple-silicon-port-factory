//! Recover the same natural loop before and after deleting one private exit.
use super::*;

pub(super) struct Region {
    pub gate: usize,
    pub entry: usize,
    pub head: usize,
    pub probe: usize,
    pub latch: usize,
    pub early: usize,
    pub inner: usize,
    pub out: usize,
    pub join: usize,
}

fn jump(ir: &Shader, b: usize) -> Option<usize> {
    match ir.blocks[b].exit {
        Exit::Jump(to) => Some(to),
        _ => None,
    }
}

fn distinct(a: &[usize]) -> bool {
    a.iter().copied().collect::<BTreeSet<_>>().len() == a.len()
}

impl Region {
    pub(super) fn find(
        ir: &Shader,
        loops: &cfg::Loops,
        pred: &[Vec<usize>],
        eligible: &[bool],
        head: usize,
        rotated: bool,
    ) -> Option<Self> {
        let body = loops.get(&head)?;
        if !(3..=24).contains(&body.len()) || pred[head].len() != 2 {
            return None;
        }
        let latch = *pred[head].iter().find(|p| body.contains(*p))?;
        let entry = *pred[head].iter().find(|p| !body.contains(*p))?;
        let &[gate] = pred[entry].as_slice() else {
            return None;
        };
        let Exit::Branch {
            yes: inner,
            no: retry,
            ..
        } = ir.blocks[latch].exit
        else {
            return None;
        };
        let Exit::Branch {
            yes: out, no: seed, ..
        } = ir.blocks[gate].exit
        else {
            return None;
        };
        let Exit::Branch {
            yes: probe,
            no: stop,
            ..
        } = ir.blocks[head].exit
        else {
            return None;
        };
        let Exit::Branch {
            yes: early,
            no: descend,
            ..
        } = ir.blocks[probe].exit
        else {
            return None;
        };
        let join = jump(ir, out)?;
        if !distinct(&[gate, entry, head, probe, latch, inner, out, join])
            || seed != entry
            || retry != head
            || stop != inner
            || jump(ir, entry)? != head
            || jump(ir, inner)? != out
            || !body.contains(&probe)
            || !body.contains(&descend)
            || pred[probe] != [head]
            || pred[out].len() != 2
            || pred[inner].len() != (if rotated { 3 } else { 2 })
            || !ir.blocks[inner]
                .code
                .iter()
                .all(|i| matches!(i.op, Op::Phi(_)))
        {
            return None;
        }
        if rotated {
            if early != inner {
                return None;
            }
        } else if !distinct(&[gate, entry, head, probe, latch, inner, out, join, early])
            || pred[early] != [probe]
            || jump(ir, early)? != join
            || !(2..=3).contains(&pred[join].len())
        {
            return None;
        }
        // The only cycle is the one backedge. Both continuing arms
        // must reach the latch, and no other entrance can bypass the
        // checks that establish the sign fact.
        for &b in body.iter().chain([&gate, &entry, &inner, &out, &early]) {
            let block = &ir.blocks[b];
            if !eligible[b]
                || crate::native_dxil::emit::scheduled_exit(ir, b)
                || block.code.len() > 128
                || block.code.iter().any(|i| {
                    !matches!(
                        i.op,
                        Op::Phi(_)
                            | Op::Compare { .. }
                            | Op::Binary { code: 0..=2 | 7 | 8 | 10..=12, .. }
                            | Op::Cast(3 | 5)
                            | Op::Extract(_)
                            | Op::Select
                            | Op::Dx {
                                opcode: 27 | 31 | 139,
                                ..
                            }
                    )
                })
            {
                return None;
            }
            if !body.contains(&b) {
                if loops.contains_key(&b) {
                    return None;
                }
                continue;
            }
            if (b != head && (loops.contains_key(&b) || pred[b].iter().any(|p| !body.contains(p))))
                || !matches!(block.exit, Exit::Branch { .. } | Exit::Jump(_))
                || block.exit.targets().into_iter().any(|to| {
                    if to == head {
                        b != latch
                    } else if body.contains(&to) {
                        false
                    } else {
                        !((b == probe && to == early) || ((b == head || b == latch) && to == inner))
                    }
                })
            {
                return None;
            }
        }
        if [gate, entry, inner, out, early, join]
            .iter()
            .any(|b| body.contains(b))
            || !eligible[join]
            || loops.contains_key(&join)
        {
            return None;
        }
        Some(Self {
            gate,
            entry,
            head,
            probe,
            latch,
            early,
            inner,
            out,
            join,
        })
    }

    // A PHI has exactly one matching incoming value on each edge.
    // Check both copies of the seed and step independently.
    pub(super) fn chain(&self, ir: &Shader, output: Id) -> Option<Chain> {
        let read = |b, v, from| incoming(local(ir, b, v)?, from);
        let seed = read(self.out, output, self.gate)?;
        let inside = read(self.out, output, self.inner)?;
        let header = read(self.inner, inside, self.head)?;
        let step = read(self.inner, inside, self.latch)?;
        if read(self.head, header, self.entry)? != seed
            || read(self.head, header, self.latch)? != step
            || (self.early == self.inner && read(self.inner, inside, self.probe)? != header)
        {
            return None;
        }
        Some(Chain {
            seed,
            step,
            header,
            inside,
            output,
        })
    }

    pub(super) fn nonnegative(&self, ir: &Shader, index: Chain) -> Option<()> {
        // Entry and retry are both the false side of signed x < 0.
        for (block, expected) in [(self.gate, index.seed), (self.latch, index.step)] {
            let cond = ir.blocks[block].exit.operand()?;
            let cmp = local(ir, block, cond)?;
            let &[x, zero] = cmp.args.as_slice() else {
                return None;
            };
            if !matches!(
                cmp.op,
                Op::Compare {
                    predicate: 40,
                    flags: 0
                }
            ) || x != expected
                || ir.ty(x).ok()? != UINT
                || ir.uint(zero).ok()? != 0
            {
                return None;
            }
        }
        Some(())
    }
}
