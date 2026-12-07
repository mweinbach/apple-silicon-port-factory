//! Repeated scalar loads and stores with one or two induction variables.
//! Preserve the exact access sequence even for an invariant source, aliases,
//! overlapping ranges, mixed widths and interleaved cursor updates.

use super::control::{Step, Stop};
use super::stores::Store;
use super::*;

const MAX_MOVES: usize = 8;

#[derive(Clone, Copy)]
pub(super) struct Cursors {
    step: Step,
    second: Option<Step>,
    stop: Stop,
}

impl Cursors {
    /// The update responsible for the exit comparison can occur anywhere
    /// amongst the accesses. The two updates must be independent.
    pub(super) fn parse(body: &[FastOp], cc: u8) -> Option<Self> {
        let (test, body) = body.split_last()?;
        let mut steps = body.iter().filter_map(Step::parse);
        let mut step = steps.next()?;
        let mut second = steps.next();
        if steps.next().is_some() {
            return None;
        }
        if let Some(other) = second {
            if other.reg == step.reg {
                return None;
            }
            if test.r0 == other.reg {
                second = Some(step);
                step = other;
            }
        }
        let stop = Stop::parse(test, cc, step)?;
        if second.is_some_and(|s| s.reg == stop.other()) {
            return None;
        }
        Some(Self { step, second, stop })
    }

    fn updates(&self) -> impl Iterator<Item = Step> {
        core::iter::once(self.step).chain(self.second)
    }

    fn changes(&self, r: u8) -> bool {
        self.updates().any(|s| s.reg == r) || self.stop.changed(r)
    }

    pub(super) fn trips(&self, cpu: &Cpu, limit: u32) -> u32 {
        self.stop.trips(cpu, self.step, limit)
    }

    pub(super) fn finish(&self, cpu: &mut Cpu, n: u32) {
        if let Some(s) = self.second {
            s.finish(cpu, n);
        }
        self.stop.finish(cpu, self.step, n);
    }

    /// Fold all preceding pointer updates into the initial displacement.
    /// A changing counter or data register is never part of a stream address.
    pub(super) fn stream(&self, op: &FastOp, advanced: u16, temps: u16) -> Option<Stream> {
        let mut addr = Address::new(op)?;
        for reg in [addr.base, addr.index] {
            if self.stop.changed(reg) || reg < 16 && (temps & (1 << reg)) != 0 {
                return None;
            }
        }
        let mut stride = 0;
        for step in self.updates() {
            let offset = step.delta * addr.scale(step.reg);
            if advanced & (1 << step.reg) != 0 {
                addr.disp = addr.disp.wrapping_add(offset);
            }
            stride += offset;
        }
        Some(Stream { addr, stride })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stream {
    addr: Address,
    stride: u64,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Range {
    first: u64,
    stride: u64,
}

impl Stream {
    /// True if consecutive iterations consume exactly one run of `bytes`.
    pub(super) fn contiguous(&self, bytes: u64) -> bool {
        self.stride == bytes
    }

    /// Compare the addresses symbolically, including already-folded updates.
    pub(super) fn follows(&self, first: &Self, offset: u64) -> bool {
        self.stride == first.stride && self.addr.follows(&first.addr, offset)
    }

    #[inline]
    pub(super) fn bind(&self, cpu: &Cpu, n: u32, bytes: usize) -> Option<Range> {
        let first = self.addr.at(cpu);
        span(first, self.stride, bytes, n).then_some(Range {
            first,
            stride: self.stride,
        })
    }
}

impl Range {
    #[inline(always)]
    fn aligned(&self, bits: u32) -> bool {
        (self.first | self.stride) & u64::from(bits / 8 - 1) == 0
    }

    #[inline(always)]
    pub(super) fn at(&self, i: u32) -> usize {
        (self.first + self.stride * u64::from(i)) as usize
    }
}

enum Source {
    Constant(u64),
    Register(u8),
    Load {
        from: Stream,
        temp: u8,
        width: u8,
        signed: bool,
    },
}

struct Move {
    source: Source,
    target: Stream,
    bits: u8,
}

pub(super) struct Transfer {
    cursors: Cursors,
    moves: Box<[Move]>,
}

impl Transfer {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        if !body.iter().any(|op| matches!(op.kind, K_MOV_MR | K_MOV_MI)) {
            return None;
        }
        let cursors = Cursors::parse(body, cc)?;
        let body = &body[..body.len() - 1];
        let mut temps = 0u16;
        for op in body {
            if matches!(op.kind, K_MOV_RM | K_MOVZX_RM | K_MOVSX_RM) {
                if !writable(op.r0) || cursors.changes(op.r0) || op.r0 == cursors.stop.other() {
                    return None;
                }
                temps |= 1 << op.r0;
            }
        }
        let mut advanced = 0u16;
        let mut pending = None;
        let mut moves = Vec::new();
        for op in body {
            if let Some(step) = Step::parse(op) {
                advanced |= 1 << step.reg;
                continue;
            }
            if !matches!(op.w, 8 | 16 | 32 | 64) {
                return None;
            }
            let addr = cursors.stream(op, advanced, temps)?;
            let source = match op.kind {
                K_MOV_RM | K_MOVZX_RM | K_MOVSX_RM if pending.is_none() => {
                    let bits = if op.kind == K_MOV_RM { op.w } else { op.x & 63 };
                    pending = Some((addr, op, bits));
                    continue;
                }
                K_MOV_MI if pending.is_none() => Source::Constant(op.imm),
                K_MOV_MR if op.r1 < 16 => match pending.take() {
                    Some((from, load, bits)) if op.r1 == load.r0 && op.w == bits => Source::Load {
                        from,
                        temp: load.r0,
                        width: load.w,
                        signed: load.kind == K_MOVSX_RM,
                    },
                    None if !cursors.changes(op.r1) && temps & (1 << op.r1) == 0 => {
                        Source::Register(op.r1)
                    }
                    _ => return None,
                },
                _ => return None,
            };
            if moves.len() == MAX_MOVES || addr.stride == 0 {
                return None;
            }
            moves.push(Move {
                source,
                target: addr,
                bits: op.w,
            });
        }
        if pending.is_some() || moves.is_empty() {
            return None;
        }
        Some(Self {
            cursors,
            moves: moves.into_boxed_slice(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.moves)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursors.trips(cpu, limit);
        if n == 0 {
            return 0;
        }
        if let [m] = &*self.moves {
            let Some(mut bound) = m.bind(cpu, n) else {
                return 0;
            };
            unsafe {
                match m.bits {
                    8 => bound.repeat::<8>(n),
                    16 => bound.repeat::<16>(n),
                    32 => bound.repeat::<32>(n),
                    64 => bound.repeat::<64>(n),
                    _ => unreachable!(),
                }
            }
            m.commit(cpu, bound.value);
        } else if self
            .moves
            .iter()
            .all(|m| !matches!(m.source, Source::Load { .. }))
        {
            let mut fields = [Store::default(); MAX_MOVES];
            let fields = &mut fields[..self.moves.len()];
            for (m, slot) in self.moves.iter().zip(&mut *fields) {
                let Some(b) = m.bind(cpu, n) else { return 0 };
                *slot = Store {
                    first: b.target.first,
                    stride: b.target.stride,
                    value: b.value,
                    bits: b.bits,
                };
            }
            unsafe { stores::repeat(fields, n, |_| false) };
        } else {
            // Validate every stream before the first write. Commit the final
            // iteration's temporaries in order, including partial registers.
            let mut scratch = [Bound::default(); MAX_MOVES];
            let ready = &mut scratch[..self.moves.len()];
            for (b, m) in ready.iter_mut().zip(self.moves.iter()) {
                let Some(bound) = m.bind(cpu, n) else {
                    return 0;
                };
                *b = bound;
            }
            for i in 0..n {
                for m in &mut *ready {
                    unsafe { m.perform(i, m.bits) };
                }
            }
            for (m, b) in self.moves.iter().zip(ready) {
                m.commit(cpu, b.value);
            }
        }
        self.cursors.finish(cpu, n);
        n
    }
}

#[derive(Default, Clone, Copy)]
struct Bound {
    source: Option<Range>,
    target: Range,
    value: u64,
    bits: u32,
}

impl Move {
    fn bind(&self, cpu: &Cpu, n: u32) -> Option<Bound> {
        let bytes = usize::from(self.bits / 8);
        let target = self.target.bind(cpu, n, bytes)?;
        let (source, value) = match self.source {
            Source::Constant(v) => (None, v),
            Source::Register(r) => (None, cpu.rget(r, self.bits)),
            Source::Load { from, .. } => (Some(from.bind(cpu, n, bytes)?), 0),
        };
        Some(Bound {
            source,
            target,
            value,
            bits: u32::from(self.bits),
        })
    }

    fn commit(&self, cpu: &mut Cpu, value: u64) {
        if let Source::Load {
            temp,
            width,
            signed,
            ..
        } = self.source
        {
            let value = if signed {
                super::super::exec::sext(value, self.bits)
            } else {
                value
            };
            cpu.rset(temp, width, value);
        }
    }
}

impl Bound {
    #[inline(always)]
    unsafe fn perform(&mut self, i: u32, bits: u32) {
        if let Some(src) = self.source {
            self.value = unsafe { mem::load_acq(src.at(i), bits) };
        }
        unsafe { mem::store_rel(self.target.at(i), bits, self.value) };
    }

    #[inline(always)]
    unsafe fn repeat<const W: u32>(&mut self, n: u32) {
        // Both first and stride must be aligned. This keeps the common
        // copy/fill loop free of per-element alignment and kind checks.
        if self.target.aligned(W) {
            match self.source {
                None => {
                    for i in 0..n {
                        unsafe { mem::store_rel_aligned(self.target.at(i), W, self.value) };
                    }
                    return;
                }
                Some(src) if src.aligned(W) => {
                    for i in 0..n {
                        self.value = unsafe { mem::load_acq_aligned(src.at(i), W) };
                        unsafe { mem::store_rel_aligned(self.target.at(i), W, self.value) };
                    }
                    return;
                }
                _ => {}
            }
        }
        for i in 0..n {
            unsafe { self.perform(i, W) };
        }
    }
}
