//! Project the CFG onto facts true for the entire invocation group. This
//! graph is only for proof. It never rewrites tests, wave calls or barriers.
//! A separate opt-in compute pass can specialize the checked wave width.
use super::*;

pub(super) struct Graph {
    pub blocks: Vec<Block>,
    pub reachable: Vec<bool>,
    pub known: Vec<Option<u32>>,
}

impl Graph {
    pub fn edge(&self, from: usize, to: usize) -> bool {
        // Callers pass a verified original phi edge. The only terminator
        // rewrite is a branch becoming a single jump.
        self.reachable[from] && !matches!(self.blocks[from].exit, Exit::Jump(other) if other != to)
    }

    fn constant(&self, ir: &Shader, b: usize, i: &Inst) -> Option<u32> {
        let v = |n: usize| self.known[i.args[n]];
        match &i.op {
            // The original WaveOps declaration forces a final pipeline
            // width check, including on cache hits. Never infer this from
            // numthreads or apply it to fragment quads.
            Op::Dx { opcode: 112, .. } => wave::group_width(ir),
            Op::Compare {
                predicate: p @ (32 | 33),
                ..
            } => Some(u32::from((v(0)? == v(1)?) == (*p == 32))),
            Op::Binary { code, .. } if ir.values[i.result?].ty == BOOL => {
                let (x, y) = (v(0), v(1));
                match code {
                    10 if x == Some(0) || y == Some(0) => Some(0),
                    11 if x == Some(1) || y == Some(1) => Some(1),
                    10 => Some(x? & y?),
                    11 => Some(x? | y?),
                    12 => Some(x? ^ y?),
                    _ => None,
                }
            }
            Op::Select => match v(0) {
                Some(0) => v(2),
                Some(_) => v(1),
                None if v(1) == v(2) => v(1),
                _ => None,
            },
            Op::Phi(from) => {
                let mut values = from
                    .iter()
                    .enumerate()
                    .filter(|&(_, &p)| self.edge(p, b))
                    .map(|(n, _)| v(n));
                let first = values.next()??;
                values.all(|v| v == Some(first)).then_some(first)
            }
            _ => None,
        }
    }

    pub fn new(ir: &Shader, assume: Option<(Id, bool)>) -> Result<Self> {
        let mut g = Self {
            blocks: ir
                .blocks
                .iter()
                .map(|b| Block {
                    exit: b.exit.clone(),
                    ..Default::default()
                })
                .collect(),
            reachable: vec![true; ir.blocks.len()],
            known: ir
                .values
                .iter()
                .map(|value| match (value.ty, &value.data) {
                    (BOOL | UINT, Data::Bits(v)) => u32::try_from(*v).ok(),
                    (BOOL | UINT, Data::Zero) => Some(0),
                    _ => None,
                })
                .collect(),
        };
        if let Some((id, bit)) = assume {
            g.known[id] = Some(u32::from(bit));
        }
        // Each round only removes infeasible edges and learns exact values.
        // Stop conservatively on long chains of mutually dependent phis.
        for _ in 0..4 {
            let order = cfg::order(&g.blocks)?;
            g.reachable.fill(false);
            for &b in &order {
                g.reachable[b] = true;
            }
            let mut changed = false;
            for b in order {
                for i in &ir.blocks[b].code {
                    let Some(id) = i.result else { continue };
                    if g.known[id].is_none() && matches!(ir.values[id].ty, BOOL | UINT) {
                        if let Some(v) = g.constant(ir, b, i) {
                            g.known[id] = Some(v);
                            changed = true;
                        }
                    }
                }
                if let Exit::Branch { cond, yes, no } = g.blocks[b].exit {
                    if let Some(bit) = g.known[cond] {
                        g.blocks[b].exit = Exit::Jump(if bit == 0 { no } else { yes });
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        g.reachable.fill(false);
        for b in cfg::order(&g.blocks)? {
            g.reachable[b] = true;
        }
        Ok(g)
    }
}
