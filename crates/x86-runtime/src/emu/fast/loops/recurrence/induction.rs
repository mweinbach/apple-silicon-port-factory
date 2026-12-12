//! Data-only execution when a loop-carried value advances independently
//! of the trip counter. Dispatch the arithmetic once per burst. The final
//! iteration is always decoded normally to publish every temporary.

use super::*;

mod integer;
mod vector;
pub(in crate::emu) use self::vector::PackedSeries;

pub(in crate::emu::fast::loops) struct Induction {
    count: Count,
    kind: Body,
}

enum Body {
    Integer(Series),
    Float(Pair),
    Vector(vector::Series),
}

impl Induction {
    pub(in crate::emu::fast::loops) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (last, expr) = body.split_last()?;
        let count = Count::parse(last, cc)?;
        let kind = if let Some(s) = Series::parse(expr, count.reg) {
            Body::Integer(s)
        } else if let Some(p) = Pair::parse(expr) {
            Body::Float(p)
        } else {
            Body::Vector(vector::Series::parse(expr, count.reg)?)
        };
        Some(Self { count, kind })
    }

    pub(in crate::emu::fast::loops) fn heap_bytes(&self) -> usize {
        match &self.kind {
            Body::Integer(s) => s.projection.heap_bytes(),
            Body::Float(p) => core::mem::size_of_val(&*p.expr),
            Body::Vector(v) => v.heap_bytes(),
        }
    }

    pub(in crate::emu::fast::loops) fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let trips = self.count.trips(cpu, limit);
        if trips == 0 {
            return 0;
        }
        match &self.kind {
            Body::Integer(s) => s.run(cpu, trips),
            Body::Float(p) => p.run(cpu, trips),
            Body::Vector(v) => v.run(cpu, trips),
        }
        self.count.finish(cpu, trips);
        trips
    }
}

/// The low 64 bits of sum(floor((a + i*d)/m)), 0 <= i < n.
/// Split off multiples of the original power of two first. The
/// remaining summands are at most i, so even their sum fits in u64.
fn sum_shifted(count: u32, a: u128, d: u128, shift: u32) -> u64 {
    let n = u64::from(count);
    let m = 1u128 << shift;
    let whole = n
        .wrapping_mul((a >> shift) as u64)
        .wrapping_add((n * n.saturating_sub(1) / 2).wrapping_mul((d >> shift) as u64));
    let a = a & (m - 1);
    let d = d & (m - 1);
    if n == 0 || d == 0 {
        return whole;
    }
    // Exchange rows and columns of the remaining lattice points.
    // The row count never grows and the modulus strictly decreases.
    // Use native division if (n+1)*m - 1 fits in one word.
    macro_rules! remainder {
        ($ty:ty) => {{
            let mut n = n as $ty;
            let mut a = a as $ty;
            let mut d = d as $ty;
            let mut m = m as $ty;
            let mut sum = 0;
            loop {
                let end = n * d + a;
                if end < m {
                    break sum as u64;
                }
                n = end / m;
                a = end % m;
                core::mem::swap(&mut m, &mut d);
                sum += n * (n - 1) / 2 * (d / m) + n * (a / m);
                d %= m;
                a %= m;
            }
        }};
    }
    let partial = if shift <= n.leading_zeros() {
        remainder!(u64)
    } else {
        remainder!(u128)
    };
    whole.wrapping_add(partial)
}

/// A wrapping reduction of a bit transform over an arithmetic progression.
/// The independent step can be a register, an immediate, or INC/DEC.
struct Series {
    projection: Bits,
    step: FastOp,
}

impl Series {
    fn parse(expr: &[FastOp], count: u8) -> Option<Self> {
        let (step, projection) = expr.split_last()?;
        let index = step.r0;
        if !writable(index)
            || !matches!(step.w, 32 | 64)
            || !(matches!(step.kind, K_INC_R | K_DEC_R)
                || matches!(step.kind, K_ALU_RR | K_ALU_RI) && matches!(step.x, A_ADD | A_SUB))
        {
            return None;
        }
        let p = Bits::parse(projection, index)?;
        let op = projection[0];
        let mut changed = (1u16 << index) | (1 << op.r0) | (1 << p.dst);
        if matches!(p.transform, Transform::MulXor) {
            changed |= 1 << op.r1;
        }
        let invariant = |r: u8| r < 16 && r != count && changed & (1 << r) == 0;
        let uses_arg = !matches!(
            p.transform,
            Transform::Tzcnt
                | Transform::Blsr
                | Transform::Blsmsk
                | Transform::Blsi
                | Transform::Rorx(_)
        );
        if op.w != step.w
            || changed & (1 << count) != 0
            || uses_arg && !invariant(p.arg)
            || step.kind == K_ALU_RR && !invariant(step.r1)
        {
            return None;
        }
        Some(Self {
            projection: p,
            step: *step,
        })
    }

    fn run(&self, cpu: &mut Cpu, trips: u32) {
        let p = &self.projection;
        let op = self.step;
        let n = trips - 1;
        if n > 0 {
            let first = cpu.rget(op.r0, op.w);
            let amount = match op.kind {
                K_ALU_RR => cpu.rget(op.r1, op.w),
                K_ALU_RI => op.imm,
                _ => 1,
            };
            let delta = if op.kind == K_DEC_R || op.kind != K_INC_R && op.x == A_SUB {
                amount.wrapping_neg()
            } else {
                amount
            };
            let arg = cpu.rget(p.arg, op.w);
            let sum = self.sum(first, delta, arg, n);
            let acc = cpu.rget(p.dst, op.w);
            cpu.rset(
                p.dst,
                op.w,
                if p.subtract {
                    acc.wrapping_sub(sum)
                } else {
                    acc.wrapping_add(sum)
                },
            );
            cpu.rset(
                op.r0,
                op.w,
                first.wrapping_add(delta.wrapping_mul(u64::from(n))),
            );
        }
        for o in p.expr.iter().chain(core::iter::once(&op)) {
            let fx = unsafe { exec(cpu, o) };
            debug_assert!(matches!(fx, Fx::Done));
        }
    }

    fn sum(&self, first: u64, delta: u64, arg: u64, n: u32) -> u64 {
        use Transform::*;
        let wide = self.projection.wide;
        let width = if wide { 64 } else { 32 };
        let mask = if wide { u64::MAX } else { u32::MAX as u64 };
        // Only the low w bits contribute to the wrapping sum. Each
        // projected input must nevertheless be truncated before use.
        macro_rules! reduce {
            ($f:expr) => {{
                let mut sum = 0u64;
                let mut value = first;
                for _ in 0..n {
                    sum = sum.wrapping_add(($f)(value & mask));
                    value = value.wrapping_add(delta);
                }
                sum
            }};
        }
        match self.projection.transform {
            AndNot { invert_count: true } => reduce!(|v: u64| !v & arg),
            AndNot {
                invert_count: false,
            } => reduce!(|v: u64| v & !arg),
            Tzcnt if n >= 64 => integer::trailing(n, first, delta, width, true),
            Blsi if n >= 256 => integer::trailing(n, first, delta, width, false),
            Blsr if n >= 256 => integer::reset_lowest(n, first, delta, width),
            Blsmsk if n >= 256 => integer::trailing(n, first, delta, width, false)
                .wrapping_mul(2)
                .wrapping_sub(u64::from(n)),
            Tzcnt => reduce!(|v: u64| u64::from(v.trailing_zeros().min(width))),
            Blsr => reduce!(|v: u64| v & v.wrapping_sub(1)),
            Blsmsk => reduce!(|v: u64| v ^ v.wrapping_sub(1)),
            Blsi => reduce!(|v: u64| v & v.wrapping_neg()),
            Bextr => {
                let start = (arg & 255) as u32;
                if start >= width {
                    return 0;
                }
                let field = !u64::MAX.checked_shl((arg >> 8) as u8 as u32).unwrap_or(0);
                reduce!(|v: u64| (v >> start) & field)
            }
            Bzhi => integer::cyclic(n, first, delta, 256, |v: u64| {
                arg & !u64::MAX.checked_shl(v as u8 as u32).unwrap_or(0)
            }),
            Shlx => integer::cyclic(n, first, delta, width, |v: u64| {
                arg << (v as u32 & (width - 1))
            }),
            Shrx => integer::cyclic(n, first, delta, width, |v: u64| {
                arg >> (v as u32 & (width - 1))
            }),
            Sarx => {
                let signed = if wide { arg as i64 } else { arg as i32 as i64 };
                integer::cyclic(n, first, delta, width, |v: u64| {
                    (signed >> (v as u32 & (width - 1))) as u64
                })
            }
            Rorx(k) if n >= 1024 => integer::rotate(n, first, delta & mask, width, k),
            Rorx(k) if wide => reduce!(|v: u64| v.rotate_right(k)),
            Rorx(k) => reduce!(|v: u64| u64::from((v as u32).rotate_right(k))),
            Pdep | Pext => {
                let extract = matches!(self.projection.transform, Pext);
                let perm = crate::emu::simd_kernels::BitPermutation::new(arg);
                if extract {
                    reduce!(|v: u64| perm.extract(v))
                } else {
                    reduce!(|v: u64| perm.deposit(v))
                }
            }
            MulXor if wide => integer::products(n, first, delta, arg),
            MulXor => reduce!(|v: u64| {
                let product = v * arg;
                (product >> 32) ^ product
            }),
        }
    }
}

/// A scalar recurrence and a second, ordered addition or subtraction.
/// The second operation adjusts either the running result or its operand.
/// All three live-in registers have independent meanings.
struct Pair {
    scalar: Scalar,
    update_rhs: bool,
    subtract: bool,
    increment: u8,
    expr: Box<[FastOp]>,
}

impl Pair {
    fn parse(expr: &[FastOp]) -> Option<Self> {
        let (step, prefix) = expr.split_last()?;
        let s = Scalar::parse(prefix)?;
        let op = step.x & 63;
        let update_rhs = step.r0 != s.dst;
        if step.kind != K_VFP_RR
            || !matches!(step.w & 3, VM_LEG | VM_V128)
            || !(if s.double { 6..=7 } else { 0..=1 }).contains(&op)
            || step.r0 != ((step.imm >> 8) & 15) as u8
            || update_rhs && step.r0 != s.rhs
            || step.r1 >= 16
            || [s.dst, s.rhs].contains(&step.r1)
        {
            return None;
        }
        Some(Self {
            scalar: s,
            update_rhs,
            subtract: op & 1 != 0,
            increment: step.r1,
            expr: expr.into(),
        })
    }

    fn run(&self, cpu: &mut Cpu, trips: u32) {
        let s = self.scalar;
        let dst = s.dst as usize;
        let rhs = s.rhs as usize;
        let inc = self.increment as usize;
        macro_rules! evolve {
            ($fp:ty, $bits:ty) => {{
                let mut x = <$fp>::from_bits(cpu.xmm[dst] as $bits);
                let mut y = <$fp>::from_bits(cpu.xmm[rhs] as $bits);
                let d = <$fp>::from_bits(cpu.xmm[inc] as $bits);
                let delta = if self.subtract { -d } else { d };
                macro_rules! run {
                    ($op:expr) => {{
                        // Split the loop here. Selection inside the
                        // loop can turn into an unconditional square
                        // root followed by a conditional select.
                        match (s.sqrt, self.update_rhs) {
                            (false, false) => {
                                for _ in 1..trips {
                                    x = ($op)(x, y) + delta;
                                }
                            }
                            (false, true) => {
                                for _ in 1..trips {
                                    x = ($op)(x, y);
                                    y += delta;
                                }
                            }
                            (true, false) => {
                                for _ in 1..trips {
                                    x = ($op)(x, y).sqrt() + delta;
                                }
                            }
                            (true, true) => {
                                for _ in 1..trips {
                                    x = ($op)(x, y).sqrt();
                                    y += delta;
                                }
                            }
                        }
                    }};
                }
                match s.binary {
                    Some(0) => run!(|a: $fp, b: $fp| a + b),
                    Some(1) => run!(|a: $fp, b: $fp| a - b),
                    Some(2) => run!(|a: $fp, b: $fp| a * b),
                    Some(3) => run!(|a: $fp, b: $fp| a / b),
                    _ => run!(|a: $fp, _: $fp| a),
                }
                // Every changed lane feeds itself. A NaN therefore
                // persists. Replay from entry on that cold path to recover
                // the correct payload and sign at each point of origin.
                if x.is_nan() || self.update_rhs && y.is_nan() {
                    trips
                } else {
                    let high = !(<$bits>::MAX as u128);
                    cpu.xmm[dst] = (cpu.xmm[dst] & high) | u128::from(x.to_bits());
                    if self.update_rhs {
                        cpu.xmm[rhs] = (cpu.xmm[rhs] & high) | u128::from(y.to_bits());
                    }
                    1
                }
            }};
        }
        let remaining = if s.double {
            evolve!(f64, u64)
        } else {
            evolve!(f32, u32)
        };
        for _ in 0..remaining {
            for op in &self.expr {
                let fx = unsafe { exec(cpu, op) };
                debug_assert!(matches!(fx, Fx::Done));
            }
        }
    }
}
