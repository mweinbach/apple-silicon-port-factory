//! Pairwise stream products with independent scalar or packed accumulators.
//! Labels follow register renaming, so load order does not have to match
//! multiplication or addition order. Validate the complete schedule before
//! replacing any work. The final trip restores every original temporary.

use super::control::Cursor;
use super::*;
use crate::emu::simd_kernels as sk;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Scalar { width: u8, bits: u8 },
    Bytes(u8),
    Words(u8),
    Vector(u8),
}

impl Input {
    fn parse(op: &FastOp) -> Option<Self> {
        let mode = op.w & 3;
        match op.kind {
            K_MOV_RM | K_MOVZX_RM if matches!(op.w, 32 | 64) => {
                let bits = if op.kind == K_MOV_RM { op.w } else { op.x & 63 };
                (matches!(bits, 8 | 16 | 32 | 64) && bits <= op.w)
                    .then_some(Self::Scalar { width: op.w, bits })
            }
            K_PMOVX if op.x & 0x20 != 0 && op.w >> 2 == 3 && op.imm == 32 && mode <= VM_V128 => {
                Some(Self::Bytes(mode))
            }
            K_PMOVX if op.x & 0x20 != 0 && op.w >> 2 == 1 && op.imm == 64 && mode <= VM_V128 => {
                Some(Self::Words(mode))
            }
            K_VSHUF_RM if op.x & 63 == VS_MOV && vector::full_width(op) && mode <= VM_V128 => {
                Some(Self::Vector(mode))
            }
            _ => None,
        }
    }

    fn bytes(self) -> u64 {
        match self {
            Self::Scalar { bits, .. } => u64::from(bits / 8),
            Self::Bytes(_) => 4,
            Self::Words(_) => 8,
            Self::Vector(_) => 16,
        }
    }

    fn binary(self, op: &FastOp) -> Option<(u8, u8, u8)> {
        match self {
            Self::Scalar { width, .. } if op.w == width => {
                let kind = match op.kind {
                    K_IMUL_RR => VI_PMULLD,
                    K_ALU_RR if op.x == A_ADD => VI_PADDD,
                    _ => return None,
                };
                Some((kind, op.r0, op.r1))
            }
            Self::Bytes(mode) | Self::Words(mode) | Self::Vector(mode) if op.kind == K_VINT_RR => {
                // A VEX.128 multiply clears its upper half. A subsequent
                // YMM add therefore preserves the high accumulator lanes.
                // Legacy SSE would retain unrelated high product bits.
                if op.w & 3 != mode
                    && !(mode == VM_V128 && op.w & 3 == VM_V256 && op.x & 63 == VI_PADDD)
                {
                    return None;
                }
                Some((op.x & 63, (op.imm >> 8) as u8 & 15, op.r1))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Term {
    Entry(u8),
    Load(u8),
    Product(u8, u8),
    Sum(u8, u8, u8),
}

enum Last {
    // The final scalar addition can supply carry to the loop control.
    Scalar(Box<[FastOp]>),
    // Only the last definition of a temporary is observable. Slots
    // 0..8 name loads in guest order and 8..12 name products by lane.
    Vectors { mode: u8, dst: [u8; 12] },
}

impl Last {
    fn new(input: Input, ops: &[FastOp], terms: &[Term; 16], split: bool) -> Self {
        let mode = match input {
            Input::Scalar { .. } => return Self::Scalar(ops.into()),
            Input::Bytes(m) | Input::Words(m) | Input::Vector(m) => m,
        };
        let mut dst = [RNONE; 12];
        for (r, &term) in terms.iter().enumerate() {
            let slot = match term {
                Term::Entry(_) | Term::Sum(..) => continue,
                Term::Load(i) => i,
                // Each proven pair has a distinct lower-numbered load.
                Term::Product(x, _) => 8 + if split { x } else { x / 2 },
            };
            dst[slot as usize] = r as u8;
        }
        Self::Vectors { mode, dst }
    }
}

pub(super) struct Product {
    cursor: Cursor,
    starts: [Address; 2],
    input: Input,
    mul: u8,
    sum_mode: u8,
    regs: [u8; 4],
    lanes: u8,
    split: bool,
    tail: Last,
}

impl Product {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (ops, cursor) = Cursor::split(body, cc)?;
        if !matches!(ops.len(), 4 | 8 | 16) {
            return None;
        }
        let input = Input::parse(&ops[0])?;
        let scalar = matches!(input, Input::Scalar { .. });
        let lanes = ops.len() / 4;
        let mut loads = Vec::with_capacity(lanes * 2);
        let mut values: [Term; 16] = core::array::from_fn(|i| Term::Entry(i as u8));
        let (mut live, mut written, mut mul) = (0u16, 0u16, None);
        let mut sum_mode = None;
        for op in ops {
            let reg = op.r0;
            if reg >= 16 || scalar && (!writable(reg) || cursor.protected(reg)) {
                return None;
            }
            let term = if let Some(source) = Input::parse(op) {
                if input != source || loads.len() >= lanes * 2 {
                    return None;
                }
                loads.push(Address::new(op)?);
                Term::Load((loads.len() - 1) as u8)
            } else {
                let (kind, left, right) = input.binary(op)?;
                let a = *values.get(left as usize)?;
                let b = *values.get(right as usize)?;
                live |= ((1 << left) | (1 << right)) & !written;
                match (a, b, kind) {
                    (Term::Load(x), Term::Load(y), VI_PMADDWD | VI_PMULLD) if x != y => {
                        if mul.replace(kind).is_some_and(|old| old != kind)
                            || matches!(input, Input::Words(_)) && kind != VI_PMADDWD
                        {
                            return None;
                        }
                        Term::Product(x.min(y), x.max(y))
                    }
                    (Term::Product(x, y), Term::Entry(acc), VI_PADDD)
                    | (Term::Entry(acc), Term::Product(x, y), VI_PADDD) => {
                        let mode = op.w & 3;
                        if sum_mode.replace(mode).is_some_and(|old| old != mode) {
                            return None;
                        }
                        Term::Sum(acc, x, y)
                    }
                    _ => return None,
                }
            };
            values[reg as usize] = term;
            written |= 1 << reg;
        }
        if loads.len() != lanes * 2 || live.count_ones() as usize != lanes {
            return None;
        }
        // Allow A0 B0 A1 B1 or A0 A1 B0 B1, including their four-lane
        // versions. No reordering of the original memory reads is allowed.
        for split in [false, true] {
            let index = |lane: usize, stream: usize| {
                if split {
                    lane + stream * lanes
                } else {
                    lane * 2 + stream
                }
            };
            let starts = [loads[0], loads[index(0, 1)]];
            let valid = starts.iter().enumerate().all(|(stream, &addr)| {
                cursor.valid_address(addr)
                    && addr.scale(cursor.step.reg) * cursor.step.delta
                        == lanes as u64 * input.bytes()
                    && (!scalar
                        || [addr.base, addr.index]
                            .into_iter()
                            .all(|r| r == RNONE || written & (1 << r) == 0))
                    && (0..lanes)
                        .all(|i| loads[index(i, stream)].follows(&addr, i as u64 * input.bytes()))
            });
            if !valid {
                continue;
            }
            let mut regs = [RNONE; 4];
            let mut used = 0u16;
            for i in 0..lanes {
                for (r, &term) in values.iter().enumerate() {
                    if let Term::Sum(acc, x, y) = term {
                        if acc as usize == r
                            && x as usize == index(i, 0)
                            && y as usize == index(i, 1)
                        {
                            regs[i] = acc;
                            used |= 1 << acc;
                        }
                    }
                }
            }
            if used == live && !regs[..lanes].contains(&RNONE) {
                return Some(Self {
                    cursor,
                    starts,
                    input,
                    mul: mul?,
                    sum_mode: sum_mode?,
                    regs,
                    lanes: lanes as u8,
                    split,
                    tail: Last::new(input, ops, &values, split),
                });
            }
        }
        None
    }

    pub(super) fn heap_bytes(&self) -> usize {
        match &self.tail {
            Last::Scalar(ops) => core::mem::size_of_val(&**ops),
            Last::Vectors { .. } => 0,
        }
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursor.trips(cpu, limit);
        let [a, b] = self.starts.map(|addr| addr.at(cpu));
        let bytes = n as usize * self.lanes as usize * self.input.bytes() as usize;
        if n == 0
            || !is_valid_guest_range(a, bytes)
            || !is_valid_guest_range(b, bytes)
            || !matches!(self.input, Input::Scalar { .. }) && !mem::tso_vec()
        {
            return 0;
        }
        if n > 1 {
            let starts = [a as usize, b as usize];
            unsafe {
                match self.lanes {
                    1 => self.accumulate::<1>(cpu, starts, n - 1),
                    2 => self.accumulate::<2>(cpu, starts, n - 1),
                    4 => self.accumulate::<4>(cpu, starts, n - 1),
                    _ => unreachable!(),
                }
            }
            self.cursor.finish(cpu, n - 1);
        }
        match &self.tail {
            Last::Scalar(ops) => {
                for op in ops {
                    let fx = unsafe { exec(cpu, op) };
                    debug_assert!(matches!(fx, Fx::Done));
                }
            }
            Last::Vectors { mode, dst } => {
                let off = (n - 1) as usize * self.lanes as usize * self.input.bytes() as usize;
                let starts = [a as usize + off, b as usize + off];
                unsafe { self.last_vectors(cpu, starts, *mode, dst) };
            }
        }
        self.cursor.finish(cpu, 1);
        n
    }

    // Both ranges have been checked through the last load. The proof
    // consumed exactly two loads, one product and one distinct accumulator
    // update per lane. Publish the surviving temporaries from these reads,
    // even if a later multiply reused an earlier load's destination.
    unsafe fn last_vectors(&self, cpu: &mut Cpu, [a, b]: [usize; 2], mode: u8, dst: &[u8; 12]) {
        let n = self.lanes as usize;
        let bytes = self.input.bytes() as usize;
        let read = |p| unsafe {
            match self.input {
                Input::Bytes(_) => sk::pmovsx_zx(mem::load_acq(p, 32) as u128, 3, false).0,
                Input::Words(_) => sk::pmovsx_zx(mem::load_acq(p, 64) as u128, 1, false).0,
                Input::Vector(_) => mem::load128_acq(p),
                Input::Scalar { .. } => unreachable!(),
            }
        };
        let mut inputs = [0u128; 8];
        if self.split {
            for i in 0..n {
                inputs[i] = read(a + i * bytes);
            }
            for i in 0..n {
                inputs[n + i] = read(b + i * bytes);
            }
        } else {
            for i in 0..n {
                inputs[i * 2] = read(a + i * bytes);
                inputs[i * 2 + 1] = read(b + i * bytes);
            }
        }
        for i in 0..n * 2 {
            if dst[i] != RNONE {
                vector::put(cpu, dst[i], mode, inputs[i], 0);
            }
        }
        for i in 0..n {
            let (x, y) = if self.split {
                (inputs[i], inputs[i + n])
            } else {
                (inputs[i * 2], inputs[i * 2 + 1])
            };
            let product = if self.mul == VI_PMADDWD {
                sk::pmaddwd(x, y)
            } else {
                sk::pmulld(x, y)
            };
            if dst[8 + i] != RNONE {
                vector::put(cpu, dst[8 + i], mode, product, 0);
            }
            let acc = self.regs[i];
            let sum = sk::paddd(cpu.xmm[acc as usize], product);
            vector::put(cpu, acc, self.sum_mode, sum, cpu.ymm_hi[acc as usize]);
        }
    }

    unsafe fn accumulate<const N: usize>(&self, cpu: &mut Cpu, starts: [usize; 2], n: u32) {
        let regs = &self.regs[..N];
        match self.input {
            Input::Scalar { width, bits } => {
                let mut sums: [u64; N] = core::array::from_fn(|i| cpu.rget(regs[i], width));
                let mut run = |bits| {
                    let read = |p| unsafe { mem::load_acq(p, bits) };
                    fold(
                        &mut sums,
                        starts,
                        n,
                        bits as usize / 8,
                        self.split,
                        read,
                        |v, x, y| v.wrapping_add(x.wrapping_mul(y)),
                    );
                };
                match bits {
                    8 => run(8),
                    16 => run(16),
                    32 => run(32),
                    64 => run(64),
                    _ => unreachable!(),
                }
                for (&r, v) in regs.iter().zip(sums) {
                    cpu.rset(r, width, v);
                }
            }
            Input::Vector(_) | Input::Bytes(_) | Input::Words(_) => {
                let mut sums: [u128; N] = core::array::from_fn(|i| cpu.xmm[regs[i] as usize]);
                if matches!(self.input, Input::Words(_)) {
                    // Each widened word lies in 0..=255. The pairwise
                    // sum of unsigned byte products equals signed PMADDWD
                    // here, even when the accumulator wraps.
                    use core::arch::aarch64::{uint32x4_t, vcreate_u8, vmull_u8, vpadalq_u16};
                    let read = |p| unsafe { mem::load_acq(p, 64) as u128 };
                    fold(
                        &mut sums,
                        starts,
                        n,
                        8,
                        self.split,
                        read,
                        |v, x, y| unsafe {
                            let pairs = vmull_u8(vcreate_u8(x as u64), vcreate_u8(y as u64));
                            let acc = core::mem::transmute::<u128, uint32x4_t>(v);
                            core::mem::transmute::<uint32x4_t, u128>(vpadalq_u16(acc, pairs))
                        },
                    );
                } else if matches!(self.input, Input::Bytes(_)) {
                    // PMOVZXBD leaves the upper word of every dword zero
                    // and the lower word nonnegative: PMADDWD and PMULLD
                    // are identical for this proven input.
                    let read =
                        |p| sk::pmovsx_zx(unsafe { mem::load_acq(p, 32) } as u128, 3, false).0;
                    fold(&mut sums, starts, n, 4, self.split, read, |v, x, y| {
                        sk::paddd(v, sk::pmulld(x, y))
                    });
                } else {
                    let read = |p| unsafe { mem::load128_acq(p) };
                    if self.mul == VI_PMADDWD {
                        fold(&mut sums, starts, n, 16, self.split, read, |v, x, y| {
                            sk::paddd(v, sk::pmaddwd(x, y))
                        });
                    } else {
                        fold(&mut sums, starts, n, 16, self.split, read, |v, x, y| {
                            sk::paddd(v, sk::pmulld(x, y))
                        });
                    }
                }
                for (&r, v) in regs.iter().zip(sums) {
                    vector::put(cpu, r, self.sum_mode, v, cpu.ymm_hi[r as usize]);
                }
            }
        }
    }
}

#[inline(always)]
pub(super) fn fold<const N: usize, T: Copy>(
    sums: &mut [T; N],
    [a, b]: [usize; 2],
    n: u32,
    bytes: usize,
    split: bool,
    read: impl Fn(usize) -> T,
    mac: impl Fn(T, T, T) -> T,
) {
    if split {
        for i in 0..n as usize {
            let off = i * N * bytes;
            let lhs: [T; N] = core::array::from_fn(|j| read(a + off + j * bytes));
            for (j, sum) in sums.iter_mut().enumerate() {
                *sum = mac(*sum, lhs[j], read(b + off + j * bytes));
            }
        }
    } else {
        for i in 0..n as usize {
            for (j, sum) in sums.iter_mut().enumerate() {
                let off = (i * N + j) * bytes;
                *sum = mac(*sum, read(a + off), read(b + off));
            }
        }
    }
}
