//! Packed conditional sums over adjacent comparison masks. Prove which
//! input vector each mask belongs to, including the carry from the final
//! input of the preceding iteration. No assumption about the initial
//! carry, per-lane thresholds or XOR mask is needed.

use super::control::{Step, Stop};
use super::packed::Input;
use super::*;
use crate::emu::simd_kernels as sk;
use core::arch::aarch64::{uint8x16_t, vandq_u8, veorq_u8, vextq_u8};

// Keep the sliding window in NEON. Expressing a 96-bit shift on u128
// otherwise makes LLVM shuffle the lanes through scalar registers.
#[inline(always)]
fn gated(bits: u128, carry: u128, align: u8, xor: u128, mask: u128) -> u128 {
    if align != 12 {
        return (sk::palignr(bits, carry, align) ^ xor) & mask;
    }
    let bytes = |v| unsafe { core::mem::transmute::<u128, uint8x16_t>(v) };
    unsafe {
        let window = vextq_u8::<12>(bytes(carry), bytes(bits));
        let gated = vandq_u8(veorq_u8(window, bytes(xor)), bytes(mask));
        core::mem::transmute::<uint8x16_t, u128>(gated)
    }
}

#[derive(Clone, Copy)]
enum Value {
    Entry(u8),
    Data(u8),
    Mask(u8),
    Bits(u8),
    // VPERM2I128 0x21 constructs [previous.high, current.low]
    // before the two independent 128-bit PALIGNR operations.
    WindowMask(u8),
    WindowBits(u8),
    Aligned(u8),
    Mixed(u8),
    Gated(u8),
    Sum(u8, u8),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Relation {
    Greater,
    Less,
    Equal,
}

#[derive(Default)]
struct Proof {
    relation: Option<(Relation, u8)>,
    shift: Option<u8>,
    align: Option<u8>,
    carry: Option<u8>,
    xor: Option<u8>,
}

fn consistent<T: Copy + Eq>(slot: &mut Option<T>, next: T) -> Option<()> {
    if slot.replace(next).is_some_and(|x| x != next) {
        None
    } else {
        Some(())
    }
}

impl Proof {
    fn compute(&mut self, op: &FastOp, a: Value, b: Value, wide: bool) -> Option<Value> {
        use Value::*;
        let imm = op.imm as u8;
        match (op.kind, op.x, a, b) {
            (K_VSHUF_RR, VS_MOV, _, _) => Some(b),
            (K_VINT_RR, VI_PCMPGTD | VI_PCMPEQD, Data(i), Entry(r))
            | (K_VINT_RR, VI_PCMPGTD | VI_PCMPEQD, Entry(r), Data(i)) => {
                let relation = if op.x == VI_PCMPEQD {
                    Relation::Equal
                } else if matches!(a, Data(_)) {
                    Relation::Greater
                } else {
                    Relation::Less
                };
                consistent(&mut self.relation, (relation, r))?;
                Some(Mask(i))
            }
            (K_VSHUF_RR, VS_PSRLD_I, _, Mask(i)) if imm < 32 => {
                consistent(&mut self.shift, imm)?;
                Some(Bits(i))
            }
            (K_YMM_LANE, 2, Mask(j), Mask(i)) if imm == 0x21 && i == j + 1 => Some(WindowMask(i)),
            (K_YMM_LANE, 2, Bits(j), Bits(i)) if imm == 0x21 && i == j + 1 => Some(WindowBits(i)),
            (K_YMM_LANE, 2, Entry(reg), Bits(0)) if imm == 0x21 => {
                consistent(&mut self.carry, reg)?;
                Some(WindowBits(0))
            }
            (K_VSHUF_RR, VS_PSRLD_I, _, WindowMask(i)) if imm < 32 => {
                consistent(&mut self.shift, imm)?;
                Some(WindowBits(i))
            }
            (K_VSHUF_RR, VS_PALIGNR, Bits(i), prior) if imm < 16 => {
                match prior {
                    WindowBits(j) if wide && j == i => {}
                    Entry(reg) if !wide && i == 0 => consistent(&mut self.carry, reg)?,
                    Bits(j) if !wide && i == j + 1 => {}
                    _ => return None,
                }
                consistent(&mut self.align, imm)?;
                Some(Aligned(i))
            }
            (K_VSHUF_RR, VS_XOR, Aligned(i), Entry(reg))
            | (K_VSHUF_RR, VS_XOR, Entry(reg), Aligned(i)) => {
                consistent(&mut self.xor, reg)?;
                Some(Mixed(i))
            }
            (K_VSHUF_RR, VS_AND, Mixed(i), Mask(j)) | (K_VSHUF_RR, VS_AND, Mask(j), Mixed(i))
                if i == j =>
            {
                Some(Gated(i))
            }
            (K_VINT_RR, VI_PADDD, Gated(i), Entry(reg))
            | (K_VINT_RR, VI_PADDD, Entry(reg), Gated(i)) => Some(Sum(reg, i)),
            _ => None,
        }
    }
}

pub(super) struct Masks {
    addr: Address,
    step: Step,
    stop: Stop,
    input: Input,
    mode: u8,
    relation: Relation,
    threshold: u8,
    xor: u8,
    carry: u8,
    shift: u8,
    align: u8,
    sums: [u8; 4],
    lanes: u8,
    tail: Box<[FastOp]>,
}

impl Masks {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (test, rest) = body.split_last()?;
        if !rest
            .iter()
            .any(|op| op.kind == K_VSHUF_RR && op.x == VS_PALIGNR)
        {
            return None;
        }
        let (at, step) = rest
            .iter()
            .enumerate()
            .find_map(|(i, op)| Some((i, Step::parse(op)?)))?;
        let stop = Stop::parse(test, cc, step)?;
        let first = rest.first()?;
        let addr = Address::new(first)?;
        let input = Input::parse(first)?;
        let mode = first.w & 3;
        if mode > VM_V256 || stop.changed(addr.base) || stop.changed(addr.index) {
            return None;
        }
        let mut proof = Proof::default();
        let mut regs: [Value; 16] = core::array::from_fn(|i| Value::Entry(i as u8));
        let (mut lanes, mut writes, mut live) = (0u8, 0u16, 0u16);
        for (pos, op) in rest.iter().enumerate() {
            if pos == at {
                continue;
            }
            // The lane permute format uses w for register vs memory.
            let permute = op.kind == K_YMM_LANE && op.x == 2 && op.w == 0 && mode == VM_V256;
            if (!permute && op.w & 3 != mode) || op.r0 >= 16 {
                return None;
            }
            let value = if op.kind == K_PMOVX || op.kind == K_VSHUF_RM && op.x & 63 == VS_MOV {
                if pos > at
                    || lanes >= 4
                    || Input::parse(op)? != input
                    || !Address::new(op)?.follows(&addr, u64::from(lanes) * u64::from(input.bytes))
                {
                    return None;
                }
                lanes += 1;
                Value::Data(lanes - 1)
            } else {
                if (!permute && !matches!(op.kind, K_VINT_RR | K_VSHUF_RR)) || op.r1 >= 16 {
                    return None;
                }
                let left = (op.imm >> 8) as usize & 15;
                live |= (1 << op.r1) & !writes;
                if !(op.kind == K_VSHUF_RR && matches!(op.x, VS_MOV | VS_PSRLD_I)) {
                    live |= (1 << left) & !writes;
                }
                proof.compute(op, regs[left], regs[op.r1 as usize], mode == VM_V256)?
            };
            writes |= 1 << op.r0;
            regs[op.r0 as usize] = value;
        }
        let (relation, threshold) = proof.relation?;
        let (xor, carry) = (proof.xor?, proof.carry?);
        if !matches!(lanes, 1 | 2 | 4)
            || addr.scale(step.reg) * step.delta != u64::from(input.bytes * lanes)
            || writes & ((1 << threshold) | (1 << xor)) != 0
            || !matches!(regs[carry as usize], Value::Bits(i) if i + 1 == lanes)
        {
            return None;
        }
        let mut sums = [RNONE; 4];
        let mut carried = 1u16 << carry;
        for (r, &value) in regs.iter().enumerate() {
            if let Value::Sum(reg, i) = value {
                if reg as usize == r {
                    if sums[i as usize] != RNONE {
                        return None;
                    }
                    sums[i as usize] = reg;
                    carried |= 1 << reg;
                }
            }
        }
        if sums[..lanes as usize].contains(&RNONE) || live & writes != carried {
            return None;
        }
        // All loads precede the only GPR update. No vector op consumes
        // arithmetic flags. The update can move past the remaining copies.
        let tail = rest[..at].iter().chain(&rest[at + 1..]).copied().collect();
        Some(Self {
            addr,
            step,
            stop,
            input,
            mode,
            relation,
            threshold,
            xor,
            carry,
            shift: proof.shift?,
            align: proof.align?,
            sums,
            lanes,
            tail,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.tail)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let start = self.addr.at(cpu);
        let size = usize::from(self.input.bytes);
        if n == 0
            || !mem::tso_vec()
            || !is_valid_guest_range(start, n as usize * size * usize::from(self.lanes))
        {
            return 0;
        }
        if n > 1 {
            let start = start as usize;
            unsafe {
                match (self.mode == VM_V256, self.lanes) {
                    (false, 1) => self.reduce::<1, false>(cpu, start, n - 1),
                    (false, 2) => self.reduce::<2, false>(cpu, start, n - 1),
                    (false, 4) => self.reduce::<4, false>(cpu, start, n - 1),
                    (true, 1) => self.reduce::<1, true>(cpu, start, n - 1),
                    (true, 2) => self.reduce::<2, true>(cpu, start, n - 1),
                    (true, 4) => self.reduce::<4, true>(cpu, start, n - 1),
                    _ => unreachable!(),
                }
            }
            self.stop.finish(cpu, self.step, n - 1);
        }
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.stop.finish(cpu, self.step, 1);
        n
    }

    unsafe fn reduce<const N: usize, const WIDE: bool>(
        &self,
        cpu: &mut Cpu,
        mut p: usize,
        trips: u32,
    ) {
        let pair = |reg: u8| (cpu.xmm[reg as usize], cpu.ymm_hi[reg as usize]);
        let threshold = pair(self.threshold);
        let xor = pair(self.xor);
        let mut carry = pair(self.carry);
        let mut sums: [(u128, u128); N] = core::array::from_fn(|i| pair(self.sums[i]));
        let mut run = |input: Input, relation: Relation, shift: u8, align: u8| {
            let half = |sum: &mut u128, data, threshold, prior, xor| {
                let mask = match relation {
                    Relation::Greater => sk::pcmpgtd(data, threshold),
                    Relation::Less => sk::pcmpgtd(threshold, data),
                    Relation::Equal => sk::pcmpeqd(data, threshold),
                };
                let bits = sk::pshift_d(mask, u64::from(shift), 1);
                *sum = sk::paddd(*sum, gated(bits, prior, align, xor, mask));
                bits
            };
            for _ in 0..trips {
                for sum in &mut sums {
                    let (lo, hi) = unsafe { input.read(p, WIDE) };
                    p += usize::from(input.bytes);
                    let prior = if WIDE { carry.1 } else { carry.0 };
                    carry.0 = half(&mut sum.0, lo, threshold.0, prior, xor.0);
                    if WIDE {
                        carry.1 = half(&mut sum.1, hi, threshold.1, carry.0, xor.1);
                    }
                }
            }
        };
        // A one-dword window over the sign bits of unsigned byte compares
        // maps directly to constant NEON lane shifts and extract.
        let bytes = Input {
            bytes: if WIDE { 8 } else { 4 },
            extend: Some(3),
        };
        if self.input == bytes && self.shift == 31 && self.align == 12 {
            match self.relation {
                Relation::Greater => run(bytes, Relation::Greater, 31, 12),
                Relation::Less => run(bytes, Relation::Less, 31, 12),
                Relation::Equal => run(bytes, Relation::Equal, 31, 12),
            }
        } else {
            run(self.input, self.relation, self.shift, self.align);
        }
        vector::put(cpu, self.carry, self.mode, carry.0, carry.1);
        for (&reg, (lo, hi)) in self.sums.iter().zip(sums) {
            vector::put(cpu, reg, self.mode, lo, hi);
        }
    }
}
