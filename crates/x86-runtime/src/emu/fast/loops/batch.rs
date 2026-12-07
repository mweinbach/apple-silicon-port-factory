//! Batch pure 128-bit integer maps across independent loop trips. Each
//! operation runs over one column of values, so instruction dispatch is
//! amortized even when no specialized expression pattern matches.
//!
//! All guest reads stay in (trip, instruction) order. They precede only
//! non-faulting integer arithmetic and never cross a store. Carried values
//! must be isolated accumulators. Every other register is either invariant
//! or defined before use, so its final value comes from the last active row.

use super::control::Cursor;
use super::*;
use crate::emu::simd_kernels as sk;

mod fusion;

const TRIPS: usize = 4;
const READS: usize = 8;
const ZERO: u8 = 16 + READS as u8;
type Column = [u128; TRIPS];
type Bank = [Column; ZERO as usize + 1];

struct Read {
    address: Address,
    stride: u64,
    bits: u8,
}

#[derive(Clone, Copy)]
struct Inst {
    dst: u8,
    a: u8,
    b: u8,
    op: Op,
}

#[derive(Clone, Copy)]
enum Op {
    Binary(Binary),
    Move,
    Extend(u8),
    Shift(u8, u8),
    Shuffle(u8),
    Blend(u8),
    Reduce(Binary),
}

// Keep admission and the SIMD implementation in the same table. Dispatch
// once for a column, outside the loop over its lanes.
macro_rules! binary_ops {
    ($($name:ident: $kind:ident, $code:ident => $handler:path;)+) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Binary { $($name,)+ }
        impl Binary {
            fn parse(kind: u8, code: u8) -> Option<Self> {
                match (kind, code) {
                    $(($kind, $code) => Some(Self::$name),)+
                    _ => None,
                }
            }

            fn apply(self, ins: &Inst, bank: &mut Bank) {
                match self {
                    $(Self::$name => ins.map(bank, $handler),)+
                }
            }
        }
    }
}

binary_ops! {
    AddB: K_VINT_RR, VI_PADDB => sk::paddb;
    AddW: K_VINT_RR, VI_PADDW => sk::paddw;
    AddD: K_VINT_RR, VI_PADDD => sk::paddd;
    AddQ: K_VINT_RR, VI_PADDQ => sk::paddq;
    SubB: K_VINT_RR, VI_PSUBB => sk::psubb;
    SubW: K_VINT_RR, VI_PSUBW => sk::psubw;
    SubD: K_VINT_RR, VI_PSUBD => sk::psubd;
    SubQ: K_VINT_RR, VI_PSUBQ => sk::psubq;
    MulD: K_VINT_RR, VI_PMULLD => sk::pmulld;
    MulW: K_VINT_RR, VI_PMULLW => sk::pmullw;
    MaddW: K_VINT_RR, VI_PMADDWD => sk::pmaddwd;
    MaddB: K_VINT_RR, VI_PMADDUBSW => sk::pmaddubsw;
    Or: K_VSHUF_RR, VS_OR => sk::v_or;
    And: K_VSHUF_RR, VS_AND => sk::v_and;
    AndNot: K_VSHUF_RR, VS_ANDN => sk::v_andn;
    Xor: K_VSHUF_RR, VS_XOR => core::ops::BitXor::bitxor;
    UnpackB: K_VSHUF_RR, VS_UNPCKLBW => sk::punpcklbw;
    UnpackW: K_VSHUF_RR, VS_UNPCKLWD => sk::punpcklwd;
    UnpackD: K_VSHUF_RR, VS_UNPCKLDQ => sk::punpckldq;
    UnpackQ: K_VSHUF_RR, VS_UNPCKLQDQ => sk::punpcklqdq;
    PackUW: K_VSHUF_RR, VS_PACKUSDW => sk::packusdw;
    PackUB: K_VSHUF_RR, VS_PACKUSWB => sk::packuswb;
    PackW: K_VSHUF_RR, VS_PACKSSDW => sk::packssdw;
    PackB: K_VSHUF_RR, VS_PACKSSWB => sk::packsswb;
}

impl Inst {
    fn lower(op: &FastOp, cursor: Cursor, reads: &mut Vec<Read>) -> Option<Self> {
        if op.r0 >= 16 || op.w & 3 > VM_V128 {
            return None;
        }
        let code = op.x & 63;
        let imm = op.imm as u8;
        let mut a = (op.imm >> 8) as u8 & 15;
        let (kind, memory_bits) = match op.kind {
            K_PMOVX if op.w >> 2 < 12 => {
                let bits = if op.x & 32 == 0 {
                    0
                } else {
                    u8::try_from(op.imm).ok()?
                };
                if op.x & 32 != 0 && !matches!(bits, 16 | 32 | 64 | 128) {
                    return None;
                }
                (K_PMOVX, bits)
            }
            K_VSHUF_RM | K_VINT_RM => {
                let bits = match op.w >> 4 {
                    2 => 32,
                    3 => 64,
                    4 => 128,
                    _ => return None,
                };
                (
                    if op.kind == K_VINT_RM {
                        K_VINT_RR
                    } else {
                        K_VSHUF_RR
                    },
                    bits,
                )
            }
            K_VSHUF_RR | K_VINT_RR => (op.kind, 0),
            _ => return None,
        };
        let mut b = if memory_bits != 0 {
            let address = Address::new(op)?;
            if !cursor.valid_address(address) || reads.len() == READS {
                return None;
            }
            let id = 16 + reads.len() as u8;
            let stride = address.scale(cursor.step.reg) * cursor.step.delta;
            reads.push(Read {
                address,
                stride,
                bits: memory_bits,
            });
            id
        } else {
            if op.r1 >= 16 {
                return None;
            }
            op.r1
        };
        let apply = match (kind, code) {
            (K_PMOVX, _) => Op::Extend(op.w >> 2),
            (K_VSHUF_RR, VS_MOV) => Op::Move,
            (K_VSHUF_RR, VS_ZX32 | VS_ZX64)
                if (memory_bits, code) == (32, VS_ZX32) || (memory_bits, code) == (64, VS_ZX64) =>
            {
                Op::Move
            }
            (K_VSHUF_RR, VS_XOR) if a == b => {
                b = ZERO;
                Op::Move
            }
            (K_VSHUF_RR, VS_PSHUFD) => Op::Shuffle(imm),
            (K_VSHUF_RR, VS_PBLENDW) => Op::Blend(imm),
            (
                K_VSHUF_RR,
                VS_PSRLD_I | VS_PSLLD_I | VS_PSRAD_I | VS_PSLLW_I | VS_PSRLW_I | VS_PSRAW_I,
            ) => Op::Shift(code, imm),
            _ => Op::Binary(Binary::parse(kind, code)?),
        };
        if !matches!(apply, Op::Binary(_) | Op::Blend(_)) {
            a = ZERO;
        }
        Some(Self {
            dst: op.r0,
            a,
            b,
            op: apply,
        })
    }

    fn inputs(self) -> u16 {
        ((1u32 << self.a) | (1u32 << self.b)) as u16
    }

    #[inline(always)]
    fn map(self, bank: &mut Bank, f: impl Fn(u128, u128) -> u128) {
        for i in 0..TRIPS {
            let a = bank[usize::from(self.a)][i];
            let b = bank[usize::from(self.b)][i];
            bank[usize::from(self.dst)][i] = f(a, b);
        }
    }

    fn execute(self, bank: &mut Bank, result: &mut [u128; 16], active: usize) {
        match self.op {
            Op::Binary(op) => op.apply(&self, bank),
            Op::Move => bank[self.dst as usize] = bank[self.b as usize],
            Op::Extend(code) => {
                macro_rules! extend {
                    ($($k:literal),*) => {
                        match code {
                            $($k => self.map(bank, |_, b| sk::pmovsx_zx(b, $k, false).0),)*
                            _ => unreachable!(),
                        }
                    }
                }
                extend!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11)
            }
            Op::Shuffle(imm) => self.map(bank, |_, b| sk::pshufd(b, imm)),
            Op::Blend(imm) => self.map(bank, |a, b| sk::pblendw_imm(a, b, imm)),
            Op::Shift(kind, imm) => {
                let bits = u64::from(imm);
                match kind {
                    VS_PSRLD_I => self.map(bank, |_, b| sk::pshift_d(b, bits, 1)),
                    VS_PSRAD_I => self.map(bank, |_, b| sk::pshift_d(b, bits, 2)),
                    VS_PSLLD_I => self.map(bank, |_, b| sk::pshift_d(b, bits, 0)),
                    VS_PSRLW_I => self.map(bank, |_, b| sk::pshift_w(b, bits, 1)),
                    VS_PSRAW_I => self.map(bank, |_, b| sk::pshift_w(b, bits, 2)),
                    VS_PSLLW_I => self.map(bank, |_, b| sk::pshift_w(b, bits, 0)),
                    _ => unreachable!(),
                }
            }
            Op::Reduce(op) => {
                let values = &bank[self.b as usize][..active];
                let acc = &mut result[self.dst as usize];
                *acc = match op {
                    Binary::AddB => values.iter().copied().fold(*acc, sk::paddb),
                    Binary::AddW => values.iter().copied().fold(*acc, sk::paddw),
                    Binary::AddD => values.iter().copied().fold(*acc, sk::paddd),
                    Binary::AddQ => values.iter().copied().fold(*acc, sk::paddq),
                    Binary::Xor => values.iter().copied().fold(*acc, |a, b| a ^ b),
                    _ => unreachable!(),
                };
            }
        }
    }
}

pub(super) struct Batch {
    cursor: Cursor,
    reads: Box<[Read]>,
    ops: Box<[Inst]>,
    reductions: Box<[fusion::Reduction]>,
    invariant: u16,
    written: u16,
    carried: u16,
    clear: u16,
}

impl Batch {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (body, cursor) = Cursor::split(body, cc)?;
        if body.len() < 4 || !matches!(body[0].kind, K_VSHUF_RM | K_VINT_RM | K_PMOVX) {
            return None;
        }
        let mut reads = Vec::new();
        let mut ops = Vec::with_capacity(body.len());
        let (mut written, mut live, mut clear) = (0u16, 0u16, 0u16);
        for raw in body {
            let ins = Inst::lower(raw, cursor, &mut reads)?;
            live |= ins.inputs() & !written;
            written |= 1 << ins.dst;
            if raw.w & 3 == VM_V128 {
                clear |= 1 << ins.dst;
            }
            ops.push(ins);
        }
        let carried = written & live;
        if carried == 0 || reads.is_empty() {
            return None;
        }
        let mut reductions = 0u16;
        for ins in &mut ops {
            let dest = 1 << ins.dst;
            if dest & carried == 0 {
                if ins.inputs() & carried != 0 {
                    return None;
                }
                continue;
            }
            // A carried register must appear exactly once, as both the
            // input and destination of a commutative reduction. A use by
            // any other operation would make different trips dependent.
            let Op::Binary(
                bin @ (Binary::AddB | Binary::AddW | Binary::AddD | Binary::AddQ | Binary::Xor),
            ) = ins.op
            else {
                return None;
            };
            if reductions & dest != 0 || ins.inputs() & carried != dest || ins.a == ins.b {
                return None;
            }
            if ins.b == ins.dst {
                core::mem::swap(&mut ins.a, &mut ins.b);
            }
            reductions |= dest;
            ins.op = Op::Reduce(bin);
        }
        let invariant = live & !written;
        let reductions = fusion::compile(&ops, &reads, invariant).unwrap_or_default();
        Some(Self {
            cursor,
            reads: reads.into(),
            ops: ops.into(),
            reductions,
            invariant,
            written,
            carried,
            clear,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.reads)
            + core::mem::size_of_val(&*self.ops)
            + core::mem::size_of_val(&*self.reductions)
    }

    #[cfg(test)]
    pub(super) fn fused(&self) -> usize {
        self.reductions.len()
    }

    // Resolve width and alignment for uniform groups before starting
    // the program. The nested loops still visit each scalar read in
    // original order, including repeated and overlapping addresses.
    #[inline(always)]
    unsafe fn gather<const N: usize, const W: u32>(
        &self,
        bank: &mut Bank,
        addresses: &mut [u64; READS],
        active: usize,
    ) {
        debug_assert_eq!(self.reads.len(), N);
        for i in 0..active {
            for r in 0..N {
                bank[16 + r][i] =
                    unsafe { mem::load_acq_aligned(addresses[r] as usize, W) as u128 };
                addresses[r] += self.reads[r].stride;
            }
        }
    }

    #[inline(never)]
    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursor.trips(cpu, limit);
        if n == 0 || !mem::tso_vec() {
            return 0;
        }
        let mut addresses = [0u64; READS];
        for (addr, read) in addresses.iter_mut().zip(&self.reads) {
            *addr = read.address.at(cpu);
            if !span(*addr, read.stride, usize::from(read.bits / 8), n) {
                return 0;
            }
        }

        let bits = self.reads[0].bits;
        let mask = u64::from(bits / 8 - 1);
        let uniform = self
            .reads
            .iter()
            .zip(addresses)
            .all(|(r, addr)| r.bits == bits && (addr | r.stride) & mask == 0);
        let group = (if uniform { bits } else { 0 }, self.reads.len());
        let mut bank: Bank = [[0; TRIPS]; ZERO as usize + 1];
        let mut pending = self.invariant;
        while pending != 0 {
            let reg = pending.trailing_zeros() as usize;
            bank[reg].fill(cpu.xmm[reg]);
            pending &= pending - 1;
        }
        let mut result = cpu.xmm;
        let mut left = n as usize;
        while left != 0 {
            let active = left.min(TRIPS);
            match group {
                (32, 2) => unsafe { self.gather::<2, 32>(&mut bank, &mut addresses, active) },
                (32, 4) => unsafe { self.gather::<4, 32>(&mut bank, &mut addresses, active) },
                (64, 2) => unsafe { self.gather::<2, 64>(&mut bank, &mut addresses, active) },
                (64, 4) => unsafe { self.gather::<4, 64>(&mut bank, &mut addresses, active) },
                _ => {
                    for i in 0..active {
                        for (r, read) in self.reads.iter().enumerate() {
                            let p = addresses[r] as usize;
                            bank[r + 16][i] = if read.bits == 128 {
                                unsafe { mem::load128_acq(p) }
                            } else {
                                unsafe { mem::load_acq(p, u32::from(read.bits)) as u128 }
                            };
                            addresses[r] += read.stride;
                        }
                    }
                }
            }
            // Only reductions escape a non-final packet. Execute the
            // original schedule once at the end for every live temporary.
            if left > TRIPS && !self.reductions.is_empty() {
                for reduction in &self.reductions {
                    reduction.run(&bank, &mut result);
                }
            } else {
                // Inactive rows are initialized scratch. Only pure maps
                // may touch them, and reductions ignore them.
                for ins in &self.ops {
                    ins.execute(&mut bank, &mut result, active);
                }
            }
            left -= active;
        }
        let mut written = self.written;
        while written != 0 {
            let r = written.trailing_zeros() as usize;
            let value = if self.carried & (1 << r) != 0 {
                result[r]
            } else {
                bank[r][(n as usize - 1) % TRIPS]
            };
            let mode = if self.clear & (1 << r) != 0 {
                VM_V128
            } else {
                VM_LEG
            };
            vector::put(cpu, r as u8, mode, value, 0);
            written &= written - 1;
        }
        self.cursor.finish(cpu, n);
        n
    }
}
