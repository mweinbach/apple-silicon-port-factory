//! Vector reductions with one, two or four independent accumulators.
//! Track the exact input set and live-in register for each expression. Only
//! integer operations associative and commutative at the guest lane width are
//! eligible. Reads keep their instruction order even when arithmetic moves.

use super::control::{Step, Stop};
use super::*;
use crate::emu::simd_kernels as sk;

#[derive(Clone, Copy)]
struct Value {
    origin: u16,
    inputs: u64,
}

impl Value {
    fn combine(self, rhs: Self) -> Option<Self> {
        // Bitsets represent terms with multiplicity one, including for XOR.
        if self.origin & rhs.origin != 0 || self.inputs & rhs.inputs != 0 {
            return None;
        }
        Some(Self {
            origin: self.origin | rhs.origin,
            inputs: self.inputs | rhs.inputs,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Binary {
    Int(u8),
    Logic(u8),
}

impl Binary {
    fn parse(op: &FastOp) -> Option<Self> {
        let sub = op.x & 63;
        match op.kind {
            K_VINT_RR | K_VINT_RM
                if matches!(
                    sub,
                    VI_PADDB
                        | VI_PADDW
                        | VI_PADDD
                        | VI_PADDQ
                        | VI_PMINUB
                        | VI_PMAXUB
                        | VI_PMINSW
                        | VI_PMAXSW
                        | VI_PMINSB
                        | VI_PMAXSB
                        | VI_PMINUW
                        | VI_PMAXUW
                        | VI_PMINUD
                        | VI_PMAXUD
                        | VI_PMINSD
                        | VI_PMAXSD
                ) =>
            {
                Some(Self::Int(sub))
            }
            K_VSHUF_RR | K_VSHUF_RM if matches!(sub, VS_XOR | VS_AND | VS_OR) => {
                Some(Self::Logic(sub))
            }
            _ => None,
        }
    }

    #[inline(always)]
    fn combine(self, a: u128, b: u128) -> u128 {
        match self {
            Self::Int(VI_PADDB) => sk::paddb(a, b),
            Self::Int(VI_PADDW) => sk::paddw(a, b),
            Self::Int(VI_PADDD) => sk::paddd(a, b),
            Self::Int(VI_PADDQ) => sk::paddq(a, b),
            Self::Int(VI_PMINUB) => sk::pminub(a, b),
            Self::Int(VI_PMAXUB) => sk::pmaxub(a, b),
            Self::Int(VI_PMINSW) => sk::pminsw(a, b),
            Self::Int(VI_PMAXSW) => sk::pmaxsw(a, b),
            Self::Int(VI_PMINSB) => sk::pminsb(a, b),
            Self::Int(VI_PMAXSB) => sk::pmaxsb(a, b),
            Self::Int(VI_PMINUW) => sk::pminuw(a, b),
            Self::Int(VI_PMAXUW) => sk::pmaxuw(a, b),
            Self::Int(VI_PMINUD) => sk::pminud(a, b),
            Self::Int(VI_PMAXUD) => sk::pmaxud(a, b),
            Self::Int(VI_PMINSD) => sk::pminsd(a, b),
            Self::Int(VI_PMAXSD) => sk::pmaxsd(a, b),
            Self::Logic(VS_XOR) => a ^ b,
            Self::Logic(VS_AND) => a & b,
            Self::Logic(VS_OR) => a | b,
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Input {
    bytes: u8,
    extend: Option<u8>,
}

impl Input {
    fn parse(op: &FastOp) -> Option<Self> {
        match op.kind {
            K_VSHUF_RM | K_VINT_RM if vector::full_width(op) => Some(Self {
                bytes: 1 << (op.w >> 4),
                extend: None,
            }),
            K_PMOVX
                if op.x & 0x20 != 0 && matches!(op.imm, 16 | 32 | 64 | 128) && op.w >> 2 < 12 =>
            {
                Some(Self {
                    bytes: op.imm as u8 / 8,
                    extend: Some(op.w >> 2),
                })
            }
            _ => None,
        }
    }

    #[inline(always)]
    unsafe fn read(self, p: usize, wide: bool) -> (u128, u128) {
        if let Some(code) = self.extend {
            let raw = if self.bytes == 16 {
                unsafe { mem::load128_acq(p) }
            } else {
                unsafe { mem::load_acq(p, u32::from(self.bytes) * 8) as u128 }
            };
            sk::pmovsx_zx(raw, code, wide)
        } else {
            let lo = unsafe { mem::load128_acq(p) };
            let hi = if wide {
                unsafe { mem::load128_acq(p + 16) }
            } else {
                0
            };
            (lo, hi)
        }
    }
}

pub(super) struct Packed {
    addr: Address,
    step: Step,
    stop: Stop,
    kind: Binary,
    input: Input,
    mode: u8,
    loads: u32,
    regs: [u8; 4],
    count: u32,
    tail: Box<[FastOp]>,
}

impl Packed {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [arithmetic @ .., update, test] = body else {
            return None;
        };
        let first = arithmetic.first()?;
        let mode = first.w & 3;
        let input = Input::parse(first)?;
        let addr = Address::new(first)?;
        let step = Step::parse(update)?;
        let stop = Stop::parse(test, cc, step)?;
        if mode > VM_V256 || stop.changed(addr.base) || stop.changed(addr.index) {
            return None;
        }
        let kind = arithmetic.iter().find_map(Binary::parse)?;
        let mut regs: [Value; 16] = core::array::from_fn(|r| Value {
            origin: 1 << r,
            inputs: 0,
        });
        let (mut loads, mut writes, mut live) = (0u32, 0u16, 0u16);
        for op in arithmetic {
            if op.w & 3 != mode || op.r0 >= 16 {
                return None;
            }
            let mut read = |r: u8| {
                let v = *regs.get(r as usize)?;
                live |= (1 << r) & !writes;
                Some(v)
            };
            let src = if matches!(op.kind, K_VINT_RR | K_VSHUF_RR) {
                read(op.r1)?
            } else {
                if loads >= 64
                    || Input::parse(op)? != input
                    || !Address::new(op)?.follows(&addr, u64::from(loads) * u64::from(input.bytes))
                {
                    return None;
                }
                loads += 1;
                Value {
                    origin: 0,
                    inputs: 1 << (loads - 1),
                }
            };
            let value = if op.kind == K_PMOVX || op.kind == K_VSHUF_RM && op.x & 63 == VS_MOV {
                src
            } else if Binary::parse(op)? == kind {
                read(((op.imm >> 8) & 15) as u8)?.combine(src)?
            } else {
                return None;
            };
            writes |= 1 << op.r0;
            regs[op.r0 as usize] = value;
        }
        let carry = live & writes;
        let count = carry.count_ones();
        if !matches!(count, 1 | 2 | 4)
            || loads % count != 0
            || addr.scale(step.reg) * step.delta != u64::from(loads) * u64::from(input.bytes)
        {
            return None;
        }
        // Prove that a round-robin pass consumes every term in each output
        // once and sends it back to the same register across the backedge.
        let mut order = [RNONE; 4];
        for (r, value) in regs
            .iter()
            .enumerate()
            .filter(|(r, _)| carry & (1 << r) != 0)
        {
            let lane = value.inputs.trailing_zeros();
            if value.origin != 1 << r || lane >= count || order[lane as usize] != RNONE {
                return None;
            }
            let expected = (lane..loads)
                .step_by(count as usize)
                .fold(0u64, |mask, i| mask | (1 << i));
            if expected != value.inputs {
                return None;
            }
            order[lane as usize] = r as u8;
        }
        Some(Self {
            addr,
            step,
            stop,
            kind,
            input,
            mode,
            loads,
            regs: order,
            count,
            tail: arithmetic.into(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.tail)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let start = self.addr.at(cpu);
        let bytes = (n * self.loads) as usize * usize::from(self.input.bytes);
        if n == 0 || !mem::tso_vec() || !is_valid_guest_range(start, bytes) {
            return 0;
        }
        if n > 1 {
            let groups = (n - 1) * self.loads / self.count;
            unsafe {
                match self.count {
                    1 => self.reduce::<1>(cpu, start as usize, groups),
                    2 => self.reduce::<2>(cpu, start as usize, groups),
                    4 => self.reduce::<4>(cpu, start as usize, groups),
                    _ => unreachable!(),
                }
            }
            self.stop.finish(cpu, self.step, n - 1);
        }
        // Preserve every last temporary and the original VEX upper-lane mode.
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.stop.finish(cpu, self.step, 1);
        n
    }

    unsafe fn reduce<const N: usize>(&self, cpu: &mut Cpu, mut p: usize, groups: u32) {
        let wide = self.mode == VM_V256;
        let mut sums: [(u128, u128); N] = core::array::from_fn(|i| {
            let r = usize::from(self.regs[i]);
            (cpu.xmm[r], cpu.ymm_hi[r])
        });
        // Move common width and lane decisions out of the loop. Keep the
        // full set of less common widening combinations in a shared path.
        #[inline(always)]
        unsafe fn narrow<const N: usize>(
            sums: &mut [(u128, u128); N],
            mut p: usize,
            groups: u32,
            input: Input,
            kind: Binary,
        ) {
            for _ in 0..groups {
                for sum in &mut *sums {
                    let (lo, _) = unsafe { input.read(p, false) };
                    p += usize::from(input.bytes);
                    sum.0 = kind.combine(sum.0, lo);
                }
            }
        }
        macro_rules! ordinary {
            ($($op:ident),*) => {
                match self.kind {
                    $(Binary::Int($op) => unsafe {
                        narrow(&mut sums,p,groups,Input{bytes:16,extend:None}, Binary::Int($op))
                    },)*
                    other => unsafe {narrow(&mut sums,p,groups,Input{bytes:16,extend:None},other)}
                }
            }
        }
        match (wide, self.input.extend, self.kind) {
            (false, None, _) => ordinary!(
                VI_PADDB, VI_PADDW, VI_PADDD, VI_PADDQ, VI_PMINUB, VI_PMAXUB, VI_PMINUW, VI_PMAXUW,
                VI_PMINUD, VI_PMAXUD, VI_PMINSB, VI_PMAXSB, VI_PMINSW, VI_PMAXSW, VI_PMINSD,
                VI_PMAXSD
            ),
            (false, Some(5), Binary::Int(VI_PADDQ)) if self.input.bytes == 2 => unsafe {
                narrow(
                    &mut sums,
                    p,
                    groups,
                    Input {
                        bytes: 2,
                        extend: Some(5),
                    },
                    Binary::Int(VI_PADDQ),
                )
            },
            (false, Some(3), Binary::Int(VI_PADDD)) if self.input.bytes == 4 => unsafe {
                narrow(
                    &mut sums,
                    p,
                    groups,
                    Input {
                        bytes: 4,
                        extend: Some(3),
                    },
                    Binary::Int(VI_PADDD),
                )
            },
            (false, _, _) => unsafe { narrow(&mut sums, p, groups, self.input, self.kind) },
            (true, _, _) => {
                for _ in 0..groups {
                    for sum in &mut sums {
                        let (lo, hi) = unsafe { self.input.read(p, true) };
                        p += usize::from(self.input.bytes);
                        sum.0 = self.kind.combine(sum.0, lo);
                        sum.1 = self.kind.combine(sum.1, hi);
                    }
                }
            }
        }
        for (i, (lo, hi)) in sums.into_iter().enumerate() {
            vector::put(cpu, self.regs[i], self.mode, lo, hi);
        }
    }
}
