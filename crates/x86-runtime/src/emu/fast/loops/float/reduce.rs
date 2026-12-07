//! Ordered scalar and packed reductions. Match the recurrence against
//! every operand in the unrolled row. A second stream is fetched in the
//! original groups, never interleaved with the first one.

use super::*;
use Value::{Entry, Read};

#[derive(Clone, Copy)]
enum Fold {
    Plain(u8),
    Square,
    Dot(Row),
    Weighted(u8),
    Extrema(u8),
}

pub(super) struct Reduction {
    lanes: Lanes,
    first: Row,
    acc: u8,
    reversed: bool,
    fold: Fold,
}

impl Reduction {
    pub(super) fn prove(t: &Trace) -> Option<Self> {
        let mut carried = t.written & t.incoming;
        if !(1..=2).contains(&carried.count_ones()) {
            return None;
        }
        let mut acc = carried.trailing_zeros() as u8;
        let candidate = |acc, reversed, fold, streams: &[Stream]| {
            let first = Row::new(streams, t.lanes.bytes())?;
            let plan = Self {
                lanes: t.lanes,
                first,
                acc,
                reversed,
                fold,
            };
            plan.matches(t).then_some(plan)
        };
        if carried.count_ones() == 2 {
            carried &= carried - 1;
            let mut other = carried.trailing_zeros() as u8;
            if t.get(t.regs[usize::from(acc)])?.op == 5 {
                core::mem::swap(&mut acc, &mut other);
            }
            return [false, true]
                .into_iter()
                .find_map(|rev| candidate(acc, rev, Fold::Extrema(other), &t.reads));
        }
        let op = t.get(t.regs[usize::from(acc)])?.op;
        if op > 5 {
            return None;
        }
        for rev in [false, true] {
            if let Some(p) = candidate(acc, rev, Fold::Plain(op), &t.reads) {
                return Some(p);
            }
            if op != 0 {
                continue;
            }
            if let Some(p) = candidate(acc, rev, Fold::Square, &t.reads) {
                return Some(p);
            }
            if t.reads.len() % 2 == 0 {
                let (a, b) = t.reads.split_at(t.reads.len() / 2);
                if let Some(rhs) = Row::new(b, t.lanes.bytes()) {
                    if let Some(p) = candidate(acc, rev, Fold::Dot(rhs), a) {
                        return Some(p);
                    }
                }
            }
            for expr in &t.expr {
                if expr.op == 2 && expr.a == Entry(acc) {
                    if let Some(k) = t.fixed(expr.b) {
                        if let Some(p) = candidate(acc, rev, Fold::Weighted(k), &t.reads) {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }

    fn matches(&self, t: &Trace) -> bool {
        let mut proof = Proof::new(t);
        let mut check = || {
            let mut x = Entry(self.acc);
            let second = match self.fold {
                Fold::Extrema(i) => i,
                _ => self.acc,
            };
            let mut y = Entry(second);
            let order = |x, v| if self.reversed { (v, x) } else { (x, v) };
            for i in 0..self.first.count {
                let v = Read(i);
                let (op, term) = match self.fold {
                    Fold::Plain(op) => (op, v),
                    Fold::Square => (0, proof.binary(2, v, v)?),
                    Fold::Dot(row) => (0, proof.binary(2, v, Read(row.count + i))?),
                    Fold::Weighted(k) => {
                        x = proof.binary(2, x, Entry(k))?;
                        (0, v)
                    }
                    Fold::Extrema(_) => {
                        let (a, b) = order(y, v);
                        y = proof.binary(5, a, b)?;
                        (4, v)
                    }
                };
                let (a, b) = order(x, term);
                x = proof.binary(op, a, b)?;
            }
            (t.regs[usize::from(self.acc)] == x
                && (second == self.acc || t.regs[usize::from(second)] == y))
                .then_some(())
        };
        check().is_some() && proof.complete()
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, n: u32) -> bool {
        let bytes = self.lanes.bytes();
        if bytes == 16 && !mem::tso_vec() {
            return false;
        }
        let Some(a) = self.first.bind(cpu, n, bytes) else {
            return false;
        };
        let b = if let Fold::Dot(row) = self.fold {
            let Some(b) = row.bind(cpu, n, bytes) else {
                return false;
            };
            b
        } else {
            Range::default()
        };
        if n > 1 {
            unsafe {
                match self.lanes {
                    Lanes::Ss => self.apply::<f32>(cpu, n - 1, a, b),
                    Lanes::Sd => self.apply::<f64>(cpu, n - 1, a, b),
                    Lanes::Ps => self.apply::<Packed<false>>(cpu, n - 1, a, b),
                    Lanes::Pd => self.apply::<Packed<true>>(cpu, n - 1, a, b),
                }
            }
        }
        true
    }

    #[inline(never)]
    unsafe fn apply<T: Element>(&self, cpu: &mut Cpu, n: u32, a: Range, b: Range) {
        let mut x = T::unpack(cpu.xmm[usize::from(self.acc)]);
        let flush = matches!(self.fold, Fold::Plain(4 | 5) | Fold::Extrema(_))
            && crate::emu::denorm::minmax_flush();
        // In every accepted recurrence the first operand supplies the
        // scalar passthrough bits. The loaded input has zero high bits.
        let finish = |v: T, old| v.bits() | if self.reversed { 0 } else { old & T::HIGH };
        let reversed = self.reversed;
        let combine = |op, x: T, v: T| {
            if reversed {
                v.binary(op, x, flush)
            } else {
                x.binary(op, v, flush)
            }
        };
        let count = usize::from(self.first.count);
        // Flatten only a contiguous, single-input stream. The address
        // proof covers all rows and the exact load and fold order stays
        // unchanged. Dot products keep their two ordered groups of reads.
        let (rows, items) = if self.first.first.contiguous((count * T::BYTES) as u64) {
            (1, n as usize * count)
        } else {
            (n, count)
        };
        macro_rules! each {
            ($v:ident, $f:expr) => {{
                for i in 0..rows {
                    let start = a.at(i);
                    for j in 0..items {
                        let $v = unsafe { T::load(start + j * T::BYTES) };
                        x = $f;
                    }
                }
            }};
        }
        match self.fold {
            Fold::Plain(0) => each!(v, combine(0, x, v)),
            Fold::Plain(1) => each!(v, combine(1, x, v)),
            Fold::Plain(2) => each!(v, combine(2, x, v)),
            Fold::Plain(3) => each!(v, combine(3, x, v)),
            Fold::Plain(4) => each!(v, combine(4, x, v)),
            Fold::Plain(_) => each!(v, combine(5, x, v)),
            Fold::Square => each!(v, combine(0, x, v.binary(2, v, false))),
            Fold::Weighted(k) => {
                let factor = T::unpack(cpu.xmm[usize::from(k)]);
                each!(v, combine(0, x.binary(2, factor, false), v));
            }
            Fold::Extrema(second) => {
                let mut y = T::unpack(cpu.xmm[usize::from(second)]);
                each!(v, {
                    y = combine(5, y, v);
                    combine(4, x, v)
                });
                cpu.xmm[usize::from(second)] = finish(y, cpu.xmm[usize::from(second)]);
            }
            Fold::Dot(_) => {
                macro_rules! pairs {
                    ($k:expr) => {{
                        for i in 0..n {
                            let lhs: [T; $k] = core::array::from_fn(|j| unsafe {
                                T::load(a.at(i) + j * T::BYTES)
                            });
                            for (j, u) in lhs.into_iter().enumerate() {
                                let v = unsafe { T::load(b.at(i) + j * T::BYTES) };
                                x = combine(0, x, u.binary(2, v, false));
                            }
                        }
                    }};
                }
                match count {
                    1 => pairs!(1),
                    2 => pairs!(2),
                    4 => pairs!(4),
                    _ => unreachable!(),
                }
            }
        }
        cpu.xmm[usize::from(self.acc)] = finish(x, cpu.xmm[usize::from(self.acc)]);
    }
}
