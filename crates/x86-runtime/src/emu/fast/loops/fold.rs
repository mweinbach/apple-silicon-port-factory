//! Recover a scalar recurrence from the expression graph of an unrolled loop.
//! A register may hold alternating temporaries, the accumulator, or both.
//! Exactly one written GPR may be live on entry to each arithmetic body.
//!
//! Prove the result is an associative reduction or follow its output backwards,
//! consuming every load once in reverse program order for a repeated recurrence.
//! Run the final iteration with the original operations so even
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

/// A predicate over an unsigned byte, followed by a bitwise transform.
/// OR, AND and XOR with an immediate all reduce to (x & keep) ^ flip.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Mapping {
    offset: u8,
    limit: u16,
    below: bool,
    keep: u32,
    flip: u32,
}

impl Mapping {
    #[inline(always)]
    fn apply(self, value: u64) -> u64 {
        let key = (value as u8).wrapping_add(self.offset);
        if (u16::from(key) < self.limit) == self.below {
            u64::from((value as u32 & self.keep) ^ self.flip)
        } else {
            value
        }
    }
}

#[derive(Clone, Copy)]
enum Node {
    Input(u8),
    Load(usize, Option<Mapping>),
    Offset(Id, u8),
    Masked(Id, u32, u32),
    Constant(u64),
    Rotate(Id, u8),
    Shr(Id, u8),
    Binary(Op, Id, Id),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Formula {
    op: Op,
    factor: Factor,
    scale_after: bool,
    rotate: u8,
    rounding: Option<(u32, u8)>,
    mapping: Option<Mapping>,
}

struct Graph {
    nodes: Vec<Node>,
    current: [Id; 16],
    written: u16,
    live: u16,
    loads: usize,
    stride: u64,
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
            stride: 0,
            first: Address::new(load)?,
            bits: Self::bits(load),
            width,
        };
        let mut ops = body.iter();
        while let Some(op) = ops.next() {
            let (dest, v) = if op.kind == K_ALU_RI && op.x == A_CMP {
                let select = ops.next()?;
                (select.r0, graph.select(op, select)?)
            } else {
                if !writable(op.r0) || !matches!(op.w, 32 | 64) {
                    return None;
                }
                (op.r0, graph.lower(op)?)
            };
            graph.current[dest as usize] = v;
            graph.written |= 1 << dest;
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
        if self.loads == 1 {
            self.stride = a.disp.wrapping_sub(self.first.disp);
            if !(1..=9 * u64::from(u16::MAX)).contains(&self.stride) {
                return None;
            }
        }
        if !matches!(self.bits, 8 | 16 | 32 | 64)
            || Self::bits(op) != self.bits
            || !a.follows(&self.first, self.loads as u64 * self.stride)
        {
            return None;
        }
        let id = self.push(Node::Load(self.loads, None));
        self.loads += 1;
        Some(id)
    }

    // Consume the flag producer and its only user together. The indexed
    // byte, its biased comparison key and both selection arms must all
    // come from the *same* load. Reject a compare on a different input.
    fn select(&mut self, test: &FastOp, select: &FastOp) -> Option<Id> {
        if self.bits != 8
            || test.w != 8
            || test.imm > 255
            || select.kind != K_CMOV_RR
            || select.w != 32
            || !writable(select.r0)
        {
            return None;
        }
        let key = self.read(test.r0)?;
        let (raw, offset) = match self.nodes[key] {
            Node::Offset(id, bias) => (id, bias),
            Node::Load(_, None) => (key, 0),
            _ => return None,
        };
        let Node::Load(index, None) = self.nodes[raw] else {
            return None;
        };
        let dst = self.read(select.r0)?;
        let src = self.read(select.r1)?;
        let (changed, on_true) = if dst == raw {
            (src, true)
        } else if src == raw {
            (dst, false)
        } else {
            return None;
        };
        let Node::Masked(input, keep, flip) = self.nodes[changed] else {
            return None;
        };
        if input != raw || !matches!(select.x, 3 | 4 | 7 | 8) {
            return None;
        }
        let mapping = Mapping {
            offset,
            limit: test.imm as u16 + u16::from(matches!(select.x, 7 | 8)),
            below: on_true == matches!(select.x, 3 | 7),
            keep,
            flip,
        };
        Some(self.push(Node::Load(index, Some(mapping))))
    }

    fn lower(&mut self, op: &FastOp) -> Option<Id> {
        if matches!(op.kind, K_MOV_RM | K_MOVZX_RM) {
            // A 32-bit load defines a zero-extended 64-bit value as well.
            return self.load(op);
        }
        if self.bits == 8 && op.w == 32 {
            match op.kind {
                K_MOV_RR => {
                    let id = self.read(op.r1)?;
                    if matches!(self.nodes[id], Node::Load(..) | Node::Masked(..)) {
                        return Some(id);
                    }
                }
                K_LEA if op.index == RNONE => {
                    let id = self.read(op.base)?;
                    if !matches!(self.nodes[id], Node::Load(_, None)) {
                        return None;
                    }
                    return Some(self.push(Node::Offset(id, op.disp as u8)));
                }
                K_ALU_RI if op.x != A_ADD => {
                    let id = self.read(op.r0)?;
                    if !matches!(self.nodes[id], Node::Load(_, None))
                        && !(self.width == 32 && op.x == A_AND)
                    {
                        return None;
                    }
                    let imm = op.imm as u32;
                    let (keep, flip) = match op.x {
                        A_AND => (imm, 0),
                        A_OR => (!imm, imm),
                        A_XOR => (u32::MAX, imm),
                        _ => return None,
                    };
                    return Some(self.push(Node::Masked(id, keep, flip)));
                }
                _ => {}
            }
        }
        if op.w != self.width {
            return None;
        }
        let (kind, a, b) = match op.kind {
            K_MOV_RR => return self.read(op.r1),
            K_LEA if op.w == 32 && op.disp == 0 && op.index < 16 => {
                let base = self.read(op.base)?;
                let x = self.read(op.index)?;
                let scale = self.push(Node::Constant(1 << (op.x >> 6)));
                let term = self.push(Node::Binary(Op::Mul, x, scale));
                (Op::Add, base, term)
            }
            K_ALU_RI if op.w == 32 && op.x == A_ADD => (
                Op::Add,
                self.read(op.r0)?,
                self.push(Node::Constant(op.imm)),
            ),
            K_SHIFT_RI if op.w == 32 && op.x == S_SHR && (1..32).contains(&op.imm) => {
                let x = self.read(op.r0)?;
                return Some(self.push(Node::Shr(x, op.imm as u8)));
            }
            K_ROT_RI if op.x <= 1 && (1..u64::from(op.w)).contains(&op.imm) => {
                let x = self.read(op.r0)?;
                let amount = if op.x == 0 {
                    op.imm as u8
                } else {
                    op.w - op.imm as u8
                };
                return Some(self.push(Node::Rotate(x, amount)));
            }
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
        if kind == Op::Sub && self.width == 32 {
            // LEA can fold the next input into a scaled index before
            // subtracting that same index. Preserve the modulo-32 sum.
            if let Node::Binary(Op::Add, base, scaled) = self.nodes[a] {
                if let Node::Binary(Op::Mul, x, c) = self.nodes[scaled] {
                    if let (true, Node::Constant(k)) = (x == b, self.nodes[c]) {
                        let factor = self.push(Node::Constant(k.wrapping_sub(1)));
                        let product = self.push(Node::Binary(Op::Mul, x, factor));
                        return Some(self.push(Node::Binary(Op::Add, base, product)));
                    }
                }
            }
            // For the *same* value v, clearing its low d bits equals
            // (v >> d) << d. A different mask or source is not equivalent.
            if let (Node::Masked(v, mask, 0), Node::Shr(x, d)) = (self.nodes[a], self.nodes[b]) {
                if v == x && mask == (u32::MAX << d) {
                    let factor = self.push(Node::Constant((1 << d) - 1));
                    return Some(self.push(Node::Binary(Op::Mul, b, factor)));
                }
            }
        }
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
        let (id, rounding) = match self.nodes[id] {
            Node::Shr(v, shift) => match self.nodes[v] {
                Node::Binary(Op::Add, sum, bias)
                    if matches!(self.nodes[bias], Node::Constant(_)) =>
                {
                    let Node::Constant(k) = self.nodes[bias] else {
                        unreachable!()
                    };
                    (sum, Some((k as u32, shift)))
                }
                _ => (v, Some((0, shift))),
            },
            _ => (id, None),
        };
        let after = self.scale(id);
        let mix = after.map_or(id, |(v, _)| v);
        let (mix, rotate) = match self.nodes[mix] {
            Node::Rotate(x, count) => (x, count),
            _ => (mix, 0),
        };
        let Node::Binary(op @ (Op::Xor | Op::Add), a, b) = self.nodes[mix] else {
            return None;
        };
        if rounding.is_some() && (after.is_some() || rotate != 0 || op != Op::Add) {
            return None;
        }
        let (rest, mapping) = match (self.nodes[a], self.nodes[b]) {
            (Node::Load(k, map), _) if k == load => (b, map),
            (_, Node::Load(k, map)) if k == load => (a, map),
            _ => return None,
        };
        let (prev, factor) = if let Some((_, f)) = after {
            (rest, f)
        } else if rotate != 0 {
            (rest, Factor::Immediate(1))
        } else {
            self.scale(rest).unwrap_or((rest, Factor::Immediate(1)))
        };
        Some((
            prev,
            Formula {
                op,
                factor,
                scale_after: after.is_some(),
                rotate,
                rounding,
                mapping,
            },
        ))
    }

    // Look through a balanced or reordered ADD/XOR tree. A multiset of
    // terms with exactly one entry value and every original load once
    // can be evaluated sequentially in the guest's memory order.
    fn associative(&self, acc: u8) -> Option<Formula> {
        let root = self.current[acc as usize];
        let Node::Binary(op @ (Op::Add | Op::Xor), _, _) = self.nodes[root] else {
            return None;
        };
        let mut pending = vec![root];
        let mut seen = 0u64;
        let mut count = 0;
        while let Some(id) = pending.pop() {
            count += 1;
            if count > 2 * self.loads + 1 {
                return None;
            }
            let term = match self.nodes[id] {
                Node::Binary(k, a, b) if k == op => {
                    pending.extend([a, b]);
                    continue;
                }
                Node::Input(r) if r == acc => 1,
                Node::Load(i, None) => 2u64.checked_shl(i as u32)?,
                _ => return None,
            };
            if seen & term != 0 {
                return None;
            }
            seen |= term;
        }
        if seen.count_ones() as usize != self.loads + 1 {
            return None;
        }
        Some(Formula {
            op,
            factor: Factor::Immediate(1),
            scale_after: false,
            rotate: 0,
            rounding: None,
            mapping: None,
        })
    }

    fn solve(&self, step: Step, stop: Stop) -> Option<(u8, Formula)> {
        let carried = self.live & self.written;
        if self.loads == 0
            || carried.count_ones() != 1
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
        let advance = self.first.scale(step.reg) * step.delta;
        if advance == 0 || (self.loads > 1 && advance != self.loads as u64 * self.stride) {
            return None;
        }
        let acc = carried.trailing_zeros() as u8;
        if let Some(formula) = self.associative(acc) {
            return Some((acc, formula));
        }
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
    stride: u64,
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
            stride: graph.first.scale(step.reg) * step.delta / graph.loads as u64,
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
            || !span(
                first,
                self.stride,
                usize::from(self.bits / 8),
                n * self.unroll,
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
        // Every flag read is paired with its original comparison. There are no
        // RIP references, writes or transfers. The final loads are still pending.
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.stop.finish(cpu, self.step, 1);
        n
    }

    #[inline(always)]
    unsafe fn fold<const W: u32>(&self, acc: u64, k: u64, start: u64, len: u32) -> u64 {
        let mask = u64::from(W / 8 - 1);
        let addresses = (0..len).map(|i| (start + u64::from(i) * self.stride) as usize);
        // Most arithmetic folds use the natural element stride. A field
        // in a packed record may be misaligned on every iteration.
        if W > 8 && self.stride & mask == 0 {
            if start & mask == 0 {
                return self.combine(
                    acc,
                    k,
                    addresses.map(|p| unsafe { mem::load_acq_aligned(p, W) }),
                );
            } else {
                if k == 1 && self.formula.rounding.is_none() && self.formula.rotate == 0 {
                    let op = match self.formula.op {
                        Op::Add => A_ADD,
                        Op::Xor => A_XOR,
                        _ => unreachable!(),
                    };
                    if let Some(v) =
                        unsafe { stream::packed_words::<W>(start, self.stride, len, acc, op) }
                    {
                        return v;
                    }
                }
                return self.combine(
                    acc,
                    k,
                    addresses.map(|p| unsafe { mem::load_acq_misaligned(p, W) }),
                );
            }
        }
        let words = addresses.map(|p| unsafe { mem::load_acq(p, W) });
        if W == 8 {
            if let Some(mapping) = self.formula.mapping {
                return self.combine(acc, k, words.map(|v| mapping.apply(v)));
            }
        }
        self.combine(acc, k, words)
    }

    #[inline(always)]
    fn combine(&self, acc: u64, k: u64, words: impl Iterator<Item = u64>) -> u64 {
        if let Some((bias, shift)) = self.formula.rounding {
            return u64::from(words.fold(acc as u32, |v, x| {
                v.wrapping_mul(k as u32)
                    .wrapping_add(x as u32)
                    .wrapping_add(bias)
                    >> shift
            }));
        }
        if self.formula.rotate != 0 {
            let shift = u32::from(self.formula.rotate);
            let apply = |v: u64, x| match self.formula.op {
                Op::Add => v.wrapping_add(x),
                Op::Xor => v ^ x,
                _ => unreachable!(),
            };
            return if self.width == 32 {
                u64::from(words.fold(acc as u32, |v, x| {
                    (apply(u64::from(v), x) as u32)
                        .rotate_left(shift)
                        .wrapping_mul(k as u32)
                }))
            } else {
                words.fold(acc, |v, x| apply(v, x).rotate_left(shift).wrapping_mul(k))
            };
        }
        // Avoid a loop-carried multiply for plain checksums. Keep each
        // acquire load even when the result is reduced out of order.
        if k == 1 {
            return match self.formula.op {
                Op::Add => words.fold(acc, u64::wrapping_add),
                Op::Xor => words.fold(acc, |a, b| a ^ b),
                _ => unreachable!(),
            };
        }
        match (self.formula.op, self.formula.scale_after) {
            (Op::Add, true) => words.fold(acc, |v, x| v.wrapping_add(x).wrapping_mul(k)),
            (Op::Add, false) => words.fold(acc, |v, x| v.wrapping_mul(k).wrapping_add(x)),
            (Op::Xor, true) => words.fold(acc, |v, x| (v ^ x).wrapping_mul(k)),
            (Op::Xor, false) => words.fold(acc, |v, x| v.wrapping_mul(k) ^ x),
            _ => unreachable!(),
        }
    }
}
