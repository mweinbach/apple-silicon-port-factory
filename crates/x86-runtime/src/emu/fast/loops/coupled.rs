//! A pair of dependent sums with multiplicative reductions. Compilers
//! often implement a remainder using a high product and shift/subtract.
//! Preserve the actual arithmetic for every operand, including unusual
//! multipliers and overflows. No divisor or input range is inferred.

use super::control::Cursor;
use super::*;

#[derive(Clone, Copy)]
enum Factor {
    Immediate(u64),
    Register(u8),
}

#[derive(Clone, Copy)]
struct Reduction {
    factor: Factor,
    right: u8,
    left: u8,
}

fn alu(op: &FastOp, kind: u8, dst: u8, src: u8) -> bool {
    (op.kind, op.x, op.w, op.r0, op.r1) == (K_ALU_RR, kind, 32, dst, src)
}

impl Reduction {
    // At entry src was just written by ADD r32, so it is zero-extended.
    // Return the two overwritten registers to the caller's liveness proof.
    fn parse(ops: &mut core::slice::Iter<'_, FastOp>, src: u8) -> Option<(Self, u8, [u8; 2])> {
        let start = ops.next()?;
        let out = start.r0;
        if start.w != 64 || start.r1 != src {
            return None;
        }
        let factor = match start.kind {
            K_MOV_RR => {
                let mul = ops.next()?;
                if mul.kind != K_IMUL_RR || mul.r0 != out || mul.w != 64 || mul.r1 >= 16 {
                    return None;
                }
                Factor::Register(mul.r1)
            }
            K_IMUL_RRI => Factor::Immediate(start.imm),
            _ => return None,
        };
        let (right, copy, left, sub, add) = (
            ops.next()?,
            ops.next()?,
            ops.next()?,
            ops.next()?,
            ops.next()?,
        );
        let temp = copy.r0;
        if !distinct(&[src, out, temp])
            || (right.kind, right.x, right.w, right.r0) != (K_SHIFT_RI, S_SHR, 64, out)
            || !(1..64).contains(&right.imm)
            || (copy.kind, copy.w, copy.r1) != (K_MOV_RR, 32, out)
            || (left.kind, left.x, left.w, left.r0) != (K_SHIFT_RI, S_SHL, 32, temp)
            || !(1..32).contains(&left.imm)
            || !alu(sub, A_SUB, out, temp)
            || !(alu(add, A_ADD, out, src) || alu(add, A_ADD, src, out))
        {
            return None;
        }
        Some((
            Self {
                factor,
                right: right.imm as u8,
                left: left.imm as u8,
            },
            add.r0,
            [out, temp],
        ))
    }

    fn bind(self, cpu: &Cpu) -> Bound {
        Bound {
            multiplier: match self.factor {
                Factor::Immediate(k) => k,
                Factor::Register(r) => cpu.gpr[r as usize],
            },
            right: self.right,
            left: self.left,
        }
    }
}

#[derive(Clone, Copy)]
struct Bound {
    multiplier: u64,
    left: u8,
    right: u8,
}

impl Bound {
    #[inline(always)]
    fn apply(self, x: u32) -> u32 {
        let q = (u64::from(x).wrapping_mul(self.multiplier) >> self.right) as u32;
        x.wrapping_add(q).wrapping_sub(q << self.left)
    }
}

pub(super) struct Coupled {
    cursor: Cursor,
    addr: Address,
    a: u8,
    b: u8,
    stages: Box<[[Reduction; 2]]>,
    tail: Box<[FastOp]>,
}

impl Coupled {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (ops, cursor) = Cursor::split(body, cc)?;
        let [first, add, ..] = ops else {
            return None;
        };
        if first.kind != K_MOVZX_RM {
            return None;
        }
        let addr = Address::new(first)?;
        let mut ops_iter = ops.iter();
        let mut a = add.r1;
        let mut b = None;
        let mut initial_b = None;
        let mut stages = Vec::new();
        while let Some(load) = ops_iter.next() {
            if load.kind != K_MOVZX_RM
                || load.w != 32
                || load.x & 63 != 8
                || !Address::new(load)?.follows(&addr, stages.len() as u64)
                || !distinct(&[load.r0, a])
                || !alu(ops_iter.next()?, A_ADD, load.r0, a)
            {
                return None;
            }
            let (first, next_a, scratch) = Reduction::parse(&mut ops_iter, load.r0)?;
            let second_add = ops_iter.next()?;
            let prev_b = b.unwrap_or(second_add.r0);
            // The old second sum must survive the whole first stage.
            if load.r0 == prev_b
                || scratch.contains(&prev_b)
                || !alu(second_add, A_ADD, prev_b, next_a)
            {
                return None;
            }
            initial_b.get_or_insert(prev_b);
            let (second, next_b, temp) = Reduction::parse(&mut ops_iter, prev_b)?;
            if temp.contains(&next_a) {
                return None;
            }
            stages.push([first, second]);
            a = next_a;
            b = Some(next_b);
        }
        let b = b?;
        if a != add.r1
            || Some(b) != initial_b
            || a == b
            || !matches!(stages.len(), 1 | 2 | 4)
            || !cursor.valid_address(addr)
            || addr.scale(cursor.step.reg) * cursor.step.delta != stages.len() as u64
        {
            return None;
        }
        // All admissible instructions write r0. All memory addresses share
        // the same base and index. Check the full set, including late writes.
        let writes = ops.iter().try_fold(0u16, |set, op| {
            (writable(op.r0) && !cursor.protected(op.r0)).then(|| set | (1 << op.r0))
        })?;
        if [addr.base, addr.index]
            .iter()
            .any(|&r| r < 16 && writes & (1 << r) != 0)
            || stages.iter().flatten().any(|d| {
                matches!(d.factor, Factor::Register(r)
                if cursor.protected(r) || writes & (1 << r) != 0)
            })
        {
            return None;
        }
        Some(Self {
            cursor,
            addr,
            a,
            b,
            stages: stages.into(),
            tail: ops.into(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.stages) + core::mem::size_of_val(&*self.tail)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursor.trips(cpu, limit);
        let first = self.addr.at(cpu);
        if n == 0 || !is_valid_guest_range(first, n as usize * self.stages.len()) {
            return 0;
        }
        if n > 1 {
            unsafe {
                match self.stages.len() {
                    1 => self.apply::<1>(cpu, first as usize, n - 1),
                    2 => self.apply::<2>(cpu, first as usize, n - 1),
                    4 => self.apply::<4>(cpu, first as usize, n - 1),
                    _ => unreachable!(),
                }
            }
            self.cursor.finish(cpu, n - 1);
        }
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.cursor.finish(cpu, 1);
        n
    }

    unsafe fn apply<const N: usize>(&self, cpu: &mut Cpu, mut p: usize, n: u32) {
        let stages: [[Bound; 2]; N] = core::array::from_fn(|i| self.stages[i].map(|d| d.bind(cpu)));
        let mut a = cpu.rget(self.a, 32) as u32;
        let mut b = cpu.rget(self.b, 32) as u32;
        for _ in 0..n {
            for [reduce_a, reduce_b] in stages {
                let byte = unsafe { mem::load_acq_aligned(p, 8) as u32 };
                p += 1;
                a = reduce_a.apply(a.wrapping_add(byte));
                b = reduce_b.apply(b.wrapping_add(a));
            }
        }
        cpu.rset(self.a, 32, u64::from(a));
        cpu.rset(self.b, 32, u64::from(b));
    }
}
