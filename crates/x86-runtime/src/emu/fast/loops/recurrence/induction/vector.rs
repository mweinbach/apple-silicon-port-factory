//! Packed wrapping sums over a second vector that changes by a fixed
//! amount every trip. Keep each shuffle, saturation and comparison in
//! order. Only the modular sum may be accumulated separately.

use super::*;
mod progression;
use crate::emu::fast::loops::recurrence::packed::add_scaled;
use crate::emu::fast::loops::recurrence::packed::{lhs, xmm};
use crate::emu::simd_kernels as sk;
use progression::Progression;

pub(super) struct Series {
    expr: Box<[FastOp]>,
    work: Work,
}

enum Work {
    Shuffle(u128),
    Accumulate { map: Map, rhs: u8, sum: Sum },
}

/// A single transforming operation followed by an independent
/// accumulation and a step. Its proof is shared with native emission.
pub(in crate::emu) struct PackedSeries {
    pub step: FastOp,
    pub transform: FastOp,
    pub sum: Sum,
    map: Map,
}

fn split_step(expr: &[FastOp]) -> Option<(&FastOp, &[FastOp])> {
    let (step, prefix) = expr.split_last()?;
    if !xmm(step)
        || step.kind != K_VINT_RR
        || step.x & 63 > VI_PSUBQ
        || lhs(step) != step.r0
        || step.r1 == step.r0
    {
        return None;
    }
    Some((step, prefix))
}

impl PackedSeries {
    pub(in crate::emu) fn parse(expr: &[FastOp], count: u8) -> Option<Self> {
        let (step, prefix) = split_step(expr)?;
        // Packed proves the use-def chain up to the accumulator and
        // any trailing copies. Resolve the one changing input through
        // leading copies. Neither invariant source may be overwritten.
        let p = Packed::parse(prefix, count)?;
        let (ops, src, size) = match p.sum {
            Sum::Lanes { src, size, .. } => (&prefix[..p.slot], src, size),
            Sum::Mask { .. } => {
                let (mask, ops) = prefix[..p.slot].split_last()?;
                if mask.x != 0 {
                    return None;
                }
                (ops, mask.r1, 4)
            }
        };
        let (transform, copies) = ops.split_last()?;
        if transform.r0 != src || transform.r1 == step.r0 {
            return None;
        }
        let mut input = lhs(transform);
        for op in copies.iter().rev() {
            if op.kind != K_VSHUF_RR || op.x & 63 != VS_MOV || op.r0 != input {
                return None;
            }
            input = op.r1;
        }
        if input != step.r0
            || prefix
                .iter()
                .any(|o| xmm(o) && [step.r0, step.r1, transform.r1].contains(&o.r0))
        {
            return None;
        }
        let map = Map::parse(transform, size)?;
        Some(Self {
            step: *step,
            transform: *transform,
            sum: p.sum,
            map,
        })
    }
}

impl Series {
    pub(super) fn parse(expr: &[FastOp], count: u8) -> Option<Self> {
        let (step, prefix) = split_step(expr)?;
        let work = if let Some(shuffle) = Shuffle::parse(prefix) {
            if shuffle.dst != step.r0 {
                return None;
            }
            Work::Shuffle(shuffle.folded_indices(1)?)
        } else {
            let p = PackedSeries::parse(expr, count)?;
            Work::Accumulate {
                map: p.map,
                rhs: p.transform.r1,
                sum: p.sum,
            }
        };
        Some(Self {
            expr: expr.into(),
            work,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.expr)
    }

    pub(super) fn run(&self, cpu: &mut Cpu, trips: u32) {
        let step = self.expr.last().unwrap();
        let index = step.r0 as usize;
        let mut x = cpu.xmm[index];
        let size = step.x & 3;
        let mut inc = cpu.xmm[step.r1 as usize];
        if step.x & 63 >= VI_PSUBB {
            inc = negate(size, inc);
        }
        let n = trips - 1;
        match self.work {
            Work::Shuffle(mask) => {
                macro_rules! evolve {
                    ($add:ident) => {
                        for _ in 0..n {
                            x = sk::$add(sk::pshufb(x, mask), inc);
                        }
                    };
                }
                match size {
                    0 => evolve!(paddb),
                    1 => evolve!(paddw),
                    2 => evolve!(paddd),
                    _ => evolve!(paddq),
                }
            }
            Work::Accumulate { map, rhs, sum } => {
                let total = map.reduce(&mut x, cpu.xmm[rhs as usize], inc, size, n);
                match sum {
                    Sum::Lanes { dst, size, sub, .. } => {
                        let acc = &mut cpu.xmm[dst as usize];
                        let value = if sub { negate(size, total) } else { total };
                        *acc = match size {
                            0 => sk::paddb(*acc, value),
                            1 => sk::paddw(*acc, value),
                            2 => sk::paddd(*acc, value),
                            _ => sk::paddq(*acc, value),
                        };
                    }
                    Sum::Mask { dst, wide, sub, .. } => {
                        let value = total as u64;
                        let acc = cpu.gpr[dst as usize];
                        let next = if sub {
                            acc.wrapping_sub(value)
                        } else {
                            acc.wrapping_add(value)
                        };
                        cpu.rset(dst, if wide { 64 } else { 32 }, next);
                    }
                }
            }
        }
        cpu.xmm[index] = x;
        // All temporaries and VEX upper halves come from the original
        // final iteration. No expression here can fault or leave early.
        for op in &self.expr {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
    }
}

fn negate(size: u8, value: u128) -> u128 {
    match size {
        0 => sk::psubb(0, value),
        1 => sk::psubw(0, value),
        2 => sk::psubd(0, value),
        _ => sk::psubq(0, value),
    }
}

/// Keep a compact enum in the plan. Match the operation and the two lane
/// sizes outside the inner loop. No pointers to executable code are cached.
macro_rules! mappings {
    ($( $name:ident : $kind:ident $opcode:ident $size:literal => $map:ident $sum:ident; )*) => {
        #[derive(Clone, Copy)]
        enum Map {
            $( $name, )*
            Blend(u8),
            Horizontal(Horizontal),
        }

        impl Map {
            fn parse(op: &FastOp, size: u8) -> Option<Self> {
                match (op.kind, op.x & 63, size) {
                    $( ($kind, $opcode, $size) => Some(Self::$name), )*
                    (K_VSHUF_RR, VS_PACKSSWB, 0) => Some(Self::Horizontal(Horizontal::SignedBytes)),
                    (K_VSHUF_RR, VS_PACKUSWB, 0) => Some(Self::Horizontal(Horizontal::UnsignedBytes)),
                    (K_VSHUF_RR, VS_PACKSSDW, 1) => Some(Self::Horizontal(Horizontal::SignedWords)),
                    (K_VSHUF_RR, VS_PACKUSDW, 1) => Some(Self::Horizontal(Horizontal::UnsignedWords)),
                    (K_VINT_RR, VI_PMADDWD, 2) => Some(Self::Horizontal(Horizontal::Words)),
                    (K_VINT_RR, VI_PMADDUBSW, 1) => Some(Self::Horizontal(Horizontal::Bytes)),
                    (K_VINT_RR, VI_PSADBW, 3) => Some(Self::Horizontal(Horizontal::Distance)),
                    (K_VINT_RR, VI_PCMPEQB, 4) => Some(Self::Horizontal(Horizontal::Equal)),
                    (K_VINT_RR, VI_PCMPGTB, 4) => Some(Self::Horizontal(Horizontal::Greater)),
                    (K_VSHUF_RR, VS_PBLENDW, 1) => Some(Self::Blend(op.imm as u8)),
                    _ => None,
                }
            }

            fn reduce(self, x: &mut u128, b: u128, inc: u128, size: u8, n: u32) -> u128 {
                match self {
                    // Unpack and blend are wiring between whole accumulator
                    // lanes. A low product is linear in the changing input.
                    // Use the direct loop for short mixed-width sequences.
                    $( Self::$name if n >= 1024 || size == $size => {
                        let progression = Progression::new(x, inc, size, n);
                        let lhs = progression.lanes($size);
                        let rhs = if $kind == K_VINT_RR {
                            b
                        } else {
                            add_scaled($size, 0, b, n.into())
                        };
                        $map(lhs, rhs)
                    }
                    Self::$name => accumulate(x, inc, size, n, |s, a| $sum(s, $map(a,b))), )*
                    Self::Horizontal(Horizontal::Words) if n >= 1024 => {
                        Progression::new(x, inc, size, n).dot_pairs(b)
                    }
                    Self::Blend(i) if n >= 1024 || size == 1 => {
                        let lhs = Progression::new(x, inc, size, n).lanes(1);
                        sk::pblendw_imm(lhs, add_scaled(1, 0, b, n.into()), i)
                    }
                    Self::Horizontal(op) => match size {
                        0 => op.reduce::<0>(x, b, inc, n),
                        1 => op.reduce::<1>(x, b, inc, n),
                        2 => op.reduce::<2>(x, b, inc, n),
                        _ => op.reduce::<3>(x, b, inc, n),
                    },
                    Self::Blend(i) => {
                        let mask = sk::pblendw_imm(0, u128::MAX, i);
                        accumulate(x, inc, size, n, |s, a| sk::paddw(s, (a & !mask) | (b & mask)))
                    }
                }
            }
        }
    }
}

use sk::{
    paddb, paddd, paddq, paddw, pmulld, pmullw, punpckhbw, punpckhdq, punpckhqdq, punpckhwd,
    punpcklbw, punpckldq, punpcklqdq, punpcklwd,
};

mappings! {
    UnpackLowBytes: K_VSHUF_RR VS_UNPCKLBW 0 => punpcklbw paddb;
    UnpackHighBytes: K_VSHUF_RR VS_UNPCKHBW 0 => punpckhbw paddb;
    UnpackLowWords: K_VSHUF_RR VS_UNPCKLWD 1 => punpcklwd paddw;
    UnpackHighWords: K_VSHUF_RR VS_UNPCKHWD 1 => punpckhwd paddw;
    UnpackLowDwords: K_VSHUF_RR VS_UNPCKLDQ 2 => punpckldq paddd;
    UnpackHighDwords: K_VSHUF_RR VS_UNPCKHDQ 2 => punpckhdq paddd;
    UnpackLowQwords: K_VSHUF_RR VS_UNPCKLQDQ 3 => punpcklqdq paddq;
    UnpackHighQwords: K_VSHUF_RR VS_UNPCKHQDQ 3 => punpckhqdq paddq;
    MultiplyWords: K_VINT_RR VI_PMULLW 1 => pmullw paddw;
    MultiplyDwords: K_VINT_RR VI_PMULLD 2 => pmulld paddd;

}

#[inline(always)]
fn accumulate(x: &mut u128, inc: u128, size: u8, n: u32, f: impl Fn(u128, u128) -> u128) -> u128 {
    let mut s = 0;
    macro_rules! run {
        ($add:ident) => {
            for _ in 0..n {
                s = f(s, *x);
                *x = sk::$add(*x, inc);
            }
        };
    }
    match size {
        0 => run!(paddb),
        1 => run!(paddw),
        2 => run!(paddd),
        _ => run!(paddq),
    }
    s
}

#[derive(Clone, Copy)]
enum Horizontal {
    SignedBytes,
    UnsignedBytes,
    SignedWords,
    UnsignedWords,
    Words,
    Bytes,
    Distance,
    Equal,
    Greater,
}

impl Horizontal {
    /// Delay horizontal reductions across the independent inputs. In
    /// contrast, PMADDUBSW must saturate *each* pair before any addition.
    fn reduce<const SIZE: u8>(self, index: &mut u128, b: u128, step: u128, n: u32) -> u128 {
        use core::arch::aarch64::*;
        use core::mem::transmute;
        // SAFETY: baseline AArch64 NEON on register values only. Every
        // transmute converts 128 bits between types with no invalid bit
        // patterns. SIZE is the log2 of the step's lane width in bytes.
        unsafe {
            let mut a = transmute::<u128, uint8x16_t>(*index);
            let b = transmute::<u128, uint8x16_t>(b);
            let d = transmute::<u128, uint8x16_t>(step);
            let advance = |a| match SIZE {
                0 => vaddq_u8(a, d),
                1 => vreinterpretq_u8_u16(vaddq_u16(
                    vreinterpretq_u16_u8(a),
                    vreinterpretq_u16_u8(d),
                )),
                2 => vreinterpretq_u8_u32(vaddq_u32(
                    vreinterpretq_u32_u8(a),
                    vreinterpretq_u32_u8(d),
                )),
                _ => vreinterpretq_u8_u64(vaddq_u64(
                    vreinterpretq_u64_u8(a),
                    vreinterpretq_u64_u8(d),
                )),
            };
            // The invariant half is narrowed once. Each varying input
            // saturates independently before the modular addition.
            macro_rules! narrow {
                ($narrow:ident, $cast:ident, $add:ident, $combine:ident, $ty:ty, $high:expr) => {{
                    let mut low = core::mem::zeroed();
                    for _ in 0..n {
                        low = $add(low, $narrow($cast(a)));
                        a = advance(a);
                    }
                    let high = ($high)($narrow($cast(b)));
                    transmute::<$ty, u128>($combine(low, high))
                }};
            }
            let result = match self {
                Self::UnsignedBytes => narrow!(
                    vqmovun_s16,
                    vreinterpretq_s16_u8,
                    vadd_u8,
                    vcombine_u8,
                    uint8x16_t,
                    |h| vmul_u8(h, vdup_n_u8(n as u8))
                ),
                Self::SignedBytes => narrow!(
                    vqmovn_s16,
                    vreinterpretq_s16_u8,
                    vadd_s8,
                    vcombine_s8,
                    int8x16_t,
                    |h| vmul_s8(h, vdup_n_s8(n as i8))
                ),
                Self::UnsignedWords => narrow!(
                    vqmovun_s32,
                    vreinterpretq_s32_u8,
                    vadd_u16,
                    vcombine_u16,
                    uint16x8_t,
                    |h| vmul_n_u16(h, n as u16)
                ),
                Self::SignedWords => narrow!(
                    vqmovn_s32,
                    vreinterpretq_s32_u8,
                    vadd_s16,
                    vcombine_s16,
                    int16x8_t,
                    |h| vmul_n_s16(h, n as i16)
                ),
                Self::Words => {
                    // Signed products accumulate modulo 2^32, including
                    // the double MIN * MIN case. Pair only at the end.
                    let b = vreinterpretq_s16_u8(b);
                    let mut lo = vdupq_n_s32(0);
                    let mut hi = lo;
                    for _ in 0..n {
                        let x = vreinterpretq_s16_u8(a);
                        lo = vmlal_s16(lo, vget_low_s16(x), vget_low_s16(b));
                        hi = vmlal_high_s16(hi, x, b);
                        a = advance(a);
                    }
                    transmute::<int32x4_t, u128>(vpaddq_s32(lo, hi))
                }
                Self::Bytes => {
                    let coeff = vreinterpretq_s16_u8(b);
                    let even = vshrq_n_s16::<8>(vshlq_n_s16::<8>(coeff));
                    let odd = vshrq_n_s16::<8>(coeff);
                    let mut sum = vdupq_n_s16(0);
                    for _ in 0..n {
                        let x = vreinterpretq_u16_u8(a);
                        let e = vreinterpretq_s16_u16(vandq_u16(x, vdupq_n_u16(255)));
                        let o = vreinterpretq_s16_u16(vshrq_n_u16::<8>(x));
                        let pair = vqaddq_s16(vmulq_s16(e, even), vmulq_s16(o, odd));
                        sum = vaddq_s16(sum, pair);
                        a = advance(a);
                    }
                    transmute::<int16x8_t, u128>(sum)
                }
                Self::Distance => {
                    // Each pair adds at most 510. Sum groups of 128
                    // into words before widening into the two halves.
                    let mut sum = vdupq_n_u64(0);
                    let mut left = n;
                    while left != 0 {
                        let len = left.min(128);
                        let mut pairs = vdupq_n_u16(0);
                        for _ in 0..len {
                            pairs = vpadalq_u8(pairs, vabdq_u8(a, b));
                            a = advance(a);
                        }
                        sum = vpadalq_u32(sum, vpaddlq_u16(pairs));
                        left -= len;
                    }
                    transmute::<uint64x2_t, u128>(sum)
                }
                Self::Equal | Self::Greater => {
                    // A true compare contributes one to its lane's
                    // population count. Weight each lane once per 255
                    // inputs to obtain exactly the sum of PMOVMSKBs.
                    let weights = vcreate_u8(0x8040_2010_0804_0201);
                    let mut sum = 0u64;
                    let mut left = n;
                    while left != 0 {
                        let len = left.min(255);
                        let mut counts = vdupq_n_u8(0);
                        for _ in 0..len {
                            let cmp = if matches!(self, Self::Equal) {
                                vceqq_u8(a, b)
                            } else {
                                vcgtq_s8(vreinterpretq_s8_u8(a), vreinterpretq_s8_u8(b))
                            };
                            counts = vsubq_u8(counts, cmp);
                            a = advance(a);
                        }
                        let weighted = |v| u64::from(vaddlvq_u16(vmull_u8(v, weights)));
                        sum +=
                            weighted(vget_low_u8(counts)) + (weighted(vget_high_u8(counts)) << 8);
                        left -= len;
                    }
                    u128::from(sum)
                }
            };
            *index = transmute::<uint8x16_t, u128>(a);
            result
        }
    }
}
