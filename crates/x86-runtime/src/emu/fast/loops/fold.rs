//! Recover a scalar recurrence from the expression graph of an unrolled loop.
//! A register may hold alternating temporaries, the accumulator, or both.
//! Exactly one written GPR may be live on entry to each arithmetic body.
//!
//! Follow its output backwards, consuming every input load exactly once in
//! reverse program order. Accept only repeated applications of the same
//! recurrence. Run the final iteration with the original operations so even
//! dead-on-entry temporaries and their ABI widths are correct on every exit.

use super::control::{Step, Stop};
use super::*;

type Id = usize;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Factor {
    Immediate(u64),
    Register(u8),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Xor,
    Mul,
}

#[derive(Clone, Copy)]
enum Node {
    Input(u8),
    Load(usize),
    Constant(u64),
    Binary(Op, Id, Id),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Formula {
    op: Op,
    factor: Factor,
    scale_after: bool,
}

struct Graph {
    nodes: Vec<Node>,
    current: [Id; 16],
    written: u16,
    live: u16,
    loads: usize,
    first: Address,
    bits: u8,
    width: u8,
}

impl Graph {
    fn new(body: &[FastOp]) -> Option<Self> {
        let load = body
            .iter()
            .find(|op| matches!(op.kind, K_MOV_RM | K_MOVZX_RM | K_ALU_RM))?;
        let width = body
            .iter()
            .find(|op| matches!(op.kind, K_ALU_RR | K_ALU_RM | K_IMUL_RR | K_IMUL_RRI))?
            .w;
        if !matches!(width, 32 | 64) {
            return None;
        }
        let mut graph = Self {
            nodes: (0..16).map(Node::Input).collect(),
            current: core::array::from_fn(|r| r),
            written: 0,
            live: 0,
            loads: 0,
            first: Address::new(load)?,
            bits: Self::bits(load),
            width,
        };
        for op in body {
            if !writable(op.r0) || !matches!(op.w, 32 | 64) {
                return None;
            }
            let v = graph.lower(op)?;
            graph.current[op.r0 as usize] = v;
            graph.written |= 1 << op.r0;
        }
        Some(graph)
    }

    fn read(&mut self, reg: u8) -> Option<Id> {
        let id = *self.current.get(reg as usize)?;
        self.live |= (1 << reg) & !self.written;
        Some(id)
    }

    fn push(&mut self, node: Node) -> Id {
        let id = self.nodes.len();
        self.nodes.push(node);
        id
    }

    fn bits(op: &FastOp) -> u8 {
        if op.kind == K_MOVZX_RM {
            op.x & 63
        } else {
            op.w
        }
    }

    fn load(&mut self, op: &FastOp) -> Option<Id> {
        let a = Address::new(op)?;
        if !matches!(self.bits, 8 | 16 | 32 | 64)
            || Self::bits(op) != self.bits
            || a.base != self.first.base
            || a.index != self.first.index
            || a.shift != self.first.shift
            || a.disp
                != self
                    .first
                    .disp
                    .wrapping_add(self.loads as u64 * u64::from(self.bits / 8))
        {
            return None;
        }
        let id = self.push(Node::Load(self.loads));
        self.loads += 1;
        Some(id)
    }

    fn lower(&mut self, op: &FastOp) -> Option<Id> {
        if matches!(op.kind, K_MOV_RM | K_MOVZX_RM) {
            // A 32-bit load defines a zero-extended 64-bit value as well.
            return self.load(op);
        }
        if op.w != self.width {
            return None;
        }
        let (kind, a, b) = match op.kind {
            K_MOV_RR => return self.read(op.r1),
            K_ALU_RR | K_ALU_RM => {
                let kind = match op.x & 63 {
                    A_ADD => Op::Add,
                    A_SUB => Op::Sub,
                    A_XOR => Op::Xor,
                    _ => return None,
                };
                let a = self.read(op.r0)?;
                let b = if op.kind == K_ALU_RM {
                    self.load(op)?
                } else {
                    self.read(op.r1)?
                };
                (kind, a, b)
            }
            K_IMUL_RR => (Op::Mul, self.read(op.r0)?, self.read(op.r1)?),
            K_IMUL_RRI => (
                Op::Mul,
                self.read(op.r1)?,
                self.push(Node::Constant(op.imm)),
            ),
            K_SHIFT_RI if op.x == S_SHL && op.imm < u64::from(op.w) => (
                Op::Mul,
                self.read(op.r0)?,
                self.push(Node::Constant(1 << op.imm)),
            ),
            _ => return None,
        };
        // (x << k) +/- x is a multiply modulo the accumulator width.
        if matches!(kind, Op::Add | Op::Sub) {
            if let Node::Binary(Op::Mul, x, c) = self.nodes[a] {
                if x == b {
                    if let Node::Constant(k) = self.nodes[c] {
                        let value = if kind == Op::Add {
                            k.wrapping_add(1)
                        } else {
                            k.wrapping_sub(1)
                        };
                        let factor = self.push(Node::Constant(value));
                        return Some(self.push(Node::Binary(Op::Mul, x, factor)));
                    }
                }
            }
        }
        Some(self.push(Node::Binary(kind, a, b)))
    }

    fn factor(&self, id: Id) -> Option<Factor> {
        match self.nodes[id] {
            Node::Constant(v) => Some(Factor::Immediate(v)),
            Node::Input(r) if self.written & (1 << r) == 0 => Some(Factor::Register(r)),
            _ => None,
        }
    }

    fn scale(&self, id: Id) -> Option<(Id, Factor)> {
        let Node::Binary(Op::Mul, a, b) = self.nodes[id] else {
            return None;
        };
        if let Some(factor) = self.factor(b) {
            Some((a, factor))
        } else {
            Some((b, self.factor(a)?))
        }
    }

    fn peel(&self, id: Id, load: usize) -> Option<(Id, Formula)> {
        let after = self.scale(id);
        let mix = after.map_or(id, |(v, _)| v);
        let Node::Binary(op @ (Op::Xor | Op::Add), a, b) = self.nodes[mix] else {
            return None;
        };
        let rest = match (self.nodes[a], self.nodes[b]) {
            (Node::Load(k), _) if k == load => b,
            (_, Node::Load(k)) if k == load => a,
            _ => return None,
        };
        let (prev, factor) = if let Some((_, f)) = after {
            (rest, f)
        } else {
            self.scale(rest).unwrap_or((rest, Factor::Immediate(1)))
        };
        Some((
            prev,
            Formula {
                op,
                factor,
                scale_after: after.is_some(),
            },
        ))
    }

    fn solve(&self, step: Step, stop: Stop) -> Option<(u8, Formula)> {
        let carried = self.live & self.written;
        if carried.count_ones() != 1
            || self.written & (1 << step.reg) != 0
            || self.live & (1 << step.reg) != 0
            || (stop.other() < 16 && self.written & (1 << stop.other()) != 0)
            || (stop.changed(stop.other()) && self.live & (1 << stop.other()) != 0)
        {
            return None;
        }
        for r in [self.first.base, self.first.index] {
            if r < 16 && (self.written & (1 << r) != 0 || stop.changed(r)) {
                return None;
            }
        }
        if self.first.scale(step.reg) * step.delta != self.loads as u64 * u64::from(self.bits / 8) {
            return None;
        }
        let acc = carried.trailing_zeros() as u8;
        let mut id = self.current[acc as usize];
        let mut formula = None;
        for load in (0..self.loads).rev() {
            let (prev, f) = self.peel(id, load)?;
            if formula.replace(f).is_some_and(|old| old != f) {
                return None;
            }
            id = prev;
        }
        if !matches!(self.nodes[id], Node::Input(r) if r == acc) {
            return None;
        }
        Some((acc, formula?))
    }
}

pub(super) struct Fold {
    addr: Address,
    step: Step,
    stop: Stop,
    acc: u8,
    width: u8,
    bits: u8,
    unroll: u32,
    formula: Formula,
    tail: Box<[FastOp]>,
}

impl Fold {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [arithmetic @ .., update, test] = body else {
            return None;
        };
        let step = Step::parse(update)?;
        let stop = Stop::parse(test, cc, step)?;
        let graph = Graph::new(arithmetic)?;
        let (acc, formula) = graph.solve(step, stop)?;
        Some(Self {
            addr: graph.first,
            step,
            stop,
            acc,
            width: graph.width,
            bits: graph.bits,
            unroll: graph.loads as u32,
            formula,
            tail: arithmetic.into(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.tail)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let first = self.addr.at(cpu);
        if n == 0
            || !is_valid_guest_range(
                first,
                (n * self.unroll) as usize * usize::from(self.bits / 8),
            )
        {
            return 0;
        }
        if n > 1 {
            let value = cpu.rget(self.acc, self.width);
            let factor = match self.formula.factor {
                Factor::Immediate(k) => k,
                Factor::Register(r) => cpu.rget(r, self.width),
            };
            let inputs = (n - 1) * self.unroll;
            let next = unsafe {
                match self.bits {
                    8 => self.fold::<8>(value, factor, first, inputs),
                    16 => self.fold::<16>(value, factor, first, inputs),
                    32 => self.fold::<32>(value, factor, first, inputs),
                    64 => self.fold::<64>(value, factor, first, inputs),
                    _ => unreachable!(),
                }
            };
            cpu.rset(self.acc, self.width, next);
            self.stop.finish(cpu, self.step, n - 1);
        }
        // None of these operations consume flags, refer to RIP, write memory,
        // or change control flow. The final loads have not yet been issued.
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.stop.finish(cpu, self.step, 1);
        n
    }

    #[inline(always)]
    unsafe fn fold<const W: u32>(&self, acc: u64, k: u64, start: u64, len: u32) -> u64 {
        let words = (0..len)
            .map(|i| unsafe { mem::load_acq(start as usize + i as usize * (W as usize / 8), W) });
        match (self.formula.op, self.formula.scale_after) {
            (Op::Add, true) => words.fold(acc, |v, x| v.wrapping_add(x).wrapping_mul(k)),
            (Op::Add, false) => words.fold(acc, |v, x| v.wrapping_mul(k).wrapping_add(x)),
            (Op::Xor, true) => words.fold(acc, |v, x| (v ^ x).wrapping_mul(k)),
            (Op::Xor, false) => words.fold(acc, |v, x| v.wrapping_mul(k) ^ x),
            _ => unreachable!(),
        }
    }
}
