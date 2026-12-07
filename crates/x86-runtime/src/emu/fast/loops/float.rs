//! Strictly ordered SSE and VEX.128 loop expressions. Number the register
//! values and memory inputs, then prove the complete expression for each
//! loop-carried value or store. A copy can rename a value, but arithmetic
//! cannot be dropped, commuted, contracted or reassociated.
//!
//! Publish the temporary registers and effects of VEX writes once. Maps
//! keep the final row's numbered results. Reductions use the original
//! FastOps for one final iteration.

use super::control::{Cursor, Step};
use super::transfer::{Cursors, Range, Stream};
use super::*;
use crate::emu::simd_kernels as sk;

mod element;
mod map;
mod reduce;
use element::{Element, Packed};

#[derive(Clone, Copy)]
enum Control {
    Single(Cursor),
    Multiple(Cursors),
}

impl Control {
    fn split(ops: &[FastOp], cc: u8) -> Option<(Self, &[FastOp])> {
        if let Some((cursors, body)) = Cursors::split(ops, cc) {
            return Some((Self::Multiple(cursors), body));
        }
        let (body, cursor) = Cursor::split(ops, cc)?;
        Some((Self::Single(cursor), body))
    }

    fn stream(self, op: &FastOp, advanced: u16) -> Option<Stream> {
        match self {
            Self::Single(cursor) => Stream::single(op, cursor),
            Self::Multiple(cursors) => cursors.stream(op, advanced, 0),
        }
    }

    fn trips(self, cpu: &Cpu, limit: u32) -> u32 {
        match self {
            Self::Single(cursor) => cursor.trips(cpu, limit),
            Self::Multiple(cursors) => cursors.trips(cpu, limit),
        }
    }

    fn finish(self, cpu: &mut Cpu, n: u32) {
        match self {
            Self::Single(cursor) => cursor.finish(cpu, n),
            Self::Multiple(cursors) => cursors.finish(cpu, n),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lanes {
    Ss,
    Sd,
    Ps,
    Pd,
}

impl Lanes {
    fn from_op(op: &FastOp) -> Option<Self> {
        match op.x & 63 {
            0..=5 => Some(Self::Ss),
            6..=11 => Some(Self::Sd),
            12..=17 => Some(Self::Ps),
            18..=23 => Some(Self::Pd),
            _ => None,
        }
    }

    #[inline(always)]
    fn bytes(self) -> usize {
        match self {
            Self::Ss => 4,
            Self::Sd => 8,
            Self::Ps | Self::Pd => 16,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Entry(u8),
    Read(u8),
    Expr(u8),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Expr {
    op: u8,
    a: Value,
    b: Value,
    mask: Option<Value>,
}

const LT: u8 = 6;
const BLEND: u8 = 7;

struct Trace {
    lanes: Lanes,
    reads: Vec<Stream>,
    stores: Vec<(Stream, Value)>,
    expr: Vec<Expr>,
    regs: [Value; 16],
    incoming: u16,
    written: u16,
    clear: u16,
}

impl Trace {
    fn read(&mut self, r: u8) -> Option<Value> {
        let value = *self.regs.get(usize::from(r))?;
        if let Value::Entry(s) = value {
            self.incoming |= 1 << s;
        }
        Some(value)
    }

    fn lower(control: Control, ops: &[FastOp]) -> Option<Self> {
        let first = ops
            .iter()
            .find(|op| matches!(op.kind, K_VFP_RR | K_VFP_RM))?;
        let lanes = Lanes::from_op(first)?;
        let mut trace = Self {
            lanes,
            reads: vec![],
            stores: vec![],
            expr: vec![],
            regs: core::array::from_fn(|i| Value::Entry(i as u8)),
            incoming: 0,
            written: 0,
            clear: 0,
        };
        let mut advanced = 0;
        for op in ops {
            if matches!(control, Control::Multiple(_)) {
                if let Some(step) = Step::parse(op) {
                    advanced |= 1 << step.reg;
                    continue;
                }
            }
            let width = lanes.bytes().trailing_zeros() as u8;
            if op.kind == K_VST {
                if op.w >> 4 != width || trace.stores.len() == 4 {
                    return None;
                }
                let value = trace.read(op.r1)?;
                trace.stores.push((control.stream(op, advanced)?, value));
                continue;
            }
            if op.r0 >= 16 || !matches!(op.w & 3, VM_LEG | VM_V128) {
                return None;
            }
            let b = match op.kind {
                K_VSHUF_RR | K_VFP_RR | K_VBLENDV_RR => trace.read(op.r1)?,
                K_VSHUF_RM | K_VFP_RM => {
                    // Keep all reads and stores in their original order,
                    // even when two guest streams overlap in memory.
                    if op.w >> 4 != width || trace.reads.len() == 8 || !trace.stores.is_empty() {
                        return None;
                    }
                    let id = trace.reads.len() as u8;
                    trace.reads.push(control.stream(op, advanced)?);
                    Value::Read(id)
                }
                _ => return None,
            };
            let code = op.x & 63;
            let value = match op.kind {
                K_VSHUF_RR if code == VS_MOV => b,
                K_VSHUF_RM
                    if matches!(
                        (lanes, code),
                        (Lanes::Ss, VS_ZX32)
                            | (Lanes::Sd, VS_ZX64)
                            | (Lanes::Ps | Lanes::Pd, VS_MOV)
                    ) =>
                {
                    b
                }
                K_VFP_RR | K_VFP_RM | K_VBLENDV_RR => {
                    let a = trace.read((op.imm >> 8) as u8 & 15)?;
                    let id = trace.expr.len() as u8;
                    let (op, mask) = match (op.kind, lanes, code) {
                        (K_VBLENDV_RR, Lanes::Ps, 2) => {
                            (BLEND, Some(trace.read(op.imm as u8 & 15)?))
                        }
                        (K_VBLENDV_RR, _, _) => return None,
                        (_, Lanes::Ps, VF_CMPPS) if op.imm as u8 == 1 => (LT, None),
                        _ if Lanes::from_op(op)? == lanes => (code % 6, None),
                        _ => return None,
                    };
                    trace.expr.push(Expr { op, a, b, mask });
                    Value::Expr(id)
                }
                _ => return None,
            };
            trace.regs[usize::from(op.r0)] = value;
            trace.written |= 1 << op.r0;
            if op.w & 3 == VM_V128 {
                trace.clear |= 1 << op.r0;
            }
        }
        (!trace.reads.is_empty()).then_some(trace)
    }

    fn get(&self, value: Value) -> Option<Expr> {
        let Value::Expr(i) = value else { return None };
        self.expr.get(usize::from(i)).copied()
    }

    fn fixed(&self, value: Value) -> Option<u8> {
        let Value::Entry(i) = value else { return None };
        (self.written & (1 << i) == 0).then_some(i)
    }
}

/// Match a proposed computation against the numbered values. Consume
/// every guest arithmetic instruction exactly once, with both inputs in
/// their original positions. A register copy needs no operation of its own.
struct Proof<'a> {
    trace: &'a Trace,
    used: u32,
}

impl<'a> Proof<'a> {
    fn new(trace: &'a Trace) -> Self {
        Self { trace, used: 0 }
    }

    fn binary(&mut self, op: u8, a: Value, b: Value) -> Option<Value> {
        self.take(Expr {
            op,
            a,
            b,
            mask: None,
        })
    }

    fn take(&mut self, node: Expr) -> Option<Value> {
        let (id, _) = self
            .trace
            .expr
            .iter()
            .enumerate()
            .find(|(i, x)| **x == node && self.used & (1 << i) == 0)?;
        self.used |= 1 << id;
        Some(Value::Expr(id as u8))
    }

    fn complete(self) -> bool {
        self.used.count_ones() as usize == self.trace.expr.len()
    }
}

/// One row is one ordered run of adjacent memory operands. The stride to
/// the next row need not match its size, even for overlapping operands.
#[derive(Clone, Copy)]
struct Row {
    first: Stream,
    count: u8,
}

impl Row {
    fn new(streams: &[Stream], bytes: usize) -> Option<Self> {
        let first = *streams.first()?;
        if !matches!(streams.len(), 1 | 2 | 4 | 8)
            || !streams
                .iter()
                .enumerate()
                .all(|(i, s)| s.follows(&first, (i * bytes) as u64))
        {
            return None;
        }
        Some(Self {
            first,
            count: streams.len() as u8,
        })
    }

    fn bind(self, cpu: &Cpu, n: u32, bytes: usize) -> Option<Range> {
        self.first.bind(cpu, n, bytes * usize::from(self.count))
    }
}

pub(super) struct Float(Box<Plan>);

struct Plan {
    control: Control,
    computation: Computation,
}

enum Computation {
    Reduction(reduce::Reduction, Box<[FastOp]>),
    Map(map::Map),
}

impl Float {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        if !body.iter().any(|op| matches!(op.kind, K_VFP_RR | K_VFP_RM)) {
            return None;
        }
        let (control, ops) = Control::split(body, cc)?;
        let trace = Trace::lower(control, ops)?;
        let computation = if trace.stores.is_empty() {
            Computation::Reduction(reduce::Reduction::prove(&trace)?, body.into())
        } else {
            Computation::Map(map::Map::prove(&trace)?)
        };
        Some(Self(Box::new(Plan {
            control,
            computation,
        })))
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of::<Plan>()
            + match &self.0.computation {
                Computation::Reduction(_, tail) => core::mem::size_of_val(&**tail),
                Computation::Map(map) => map.heap_bytes(),
            }
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let plan = &self.0;
        let n = plan.control.trips(cpu, limit);
        if n == 0 || crate::emu::denorm::software_mode(cpu.jx.mxcsr) {
            return 0;
        }
        let (reduction, tail) = match &plan.computation {
            Computation::Reduction(reduction, tail) => (reduction, tail),
            Computation::Map(map) => {
                if !unsafe { map.run(cpu, n) } {
                    return 0;
                }
                plan.control.finish(cpu, n);
                return n;
            }
        };
        if !unsafe { reduction.run(cpu, n) } {
            return 0;
        }
        if n > 1 {
            plan.control.finish(cpu, n - 1);
        }
        for op in tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done | Fx::FuseJcc));
        }
        n
    }
}
