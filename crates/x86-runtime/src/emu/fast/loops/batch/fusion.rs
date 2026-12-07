//! Follow values through the column program. A memory column is immutable
//! for one batch, even after a later instruction reuses its XMM destination.
//! Only a proven invariant or a memory column may feed a fused reduction.

use super::*;

#[derive(Clone, Copy)]
struct Dot {
    x: u8,
    y: u8,
    factors: u8,
    bias: u8,
    shift: u8,
}

#[derive(Clone, Copy)]
enum Value {
    Other,
    Fixed(u8),
    Raw(u8),
    ByteDwords(u8),
    LowByteWords(u8),
    Pairs(u8, u8),
    Product(Dot),
    Low(u8),
    High(u8),
    Diff(u8, u8),
    Square(u8, u8),
    Extended(u8, u8),
}

enum Map {
    Dot(Dot),
    Squares(u8, u8),
}

pub(super) struct Reduction {
    dst: u8,
    map: Map,
}

pub(super) fn compile(ops: &[Inst], reads: &[Read], invariant: u16) -> Option<Box<[Reduction]>> {
    use Value::*;
    let mut values: [Value; ZERO as usize + 1] = core::array::from_fn(|i| match i {
        0..16 if invariant & (1 << i) != 0 => Fixed(i as u8),
        0..16 => Other,
        _ if i == ZERO as usize => Fixed(ZERO),
        _ => Raw(i as u8),
    });
    let mut reductions = Vec::new();
    for &ins in ops {
        let a = values[ins.a as usize];
        let b = values[ins.b as usize];
        values[ins.dst as usize] = match (ins.op, a, b) {
            (Op::Move, _, v) => v,
            // Widening unsigned bytes and then saturating them to words
            // is exact. UNPCKLWD ignores the second half of each pack.
            (Op::Extend(3), _, Raw(x)) => ByteDwords(x),
            (Op::Extend(1), _, Raw(x)) => LowByteWords(x),
            (Op::Binary(Binary::PackUW), ByteDwords(x), _) => LowByteWords(x),
            (Op::Binary(Binary::UnpackW), LowByteWords(x), LowByteWords(y)) => Pairs(x, y),
            (Op::Binary(Binary::MaddW), Pairs(x, y), Fixed(factors))
            | (Op::Binary(Binary::MaddW), Fixed(factors), Pairs(x, y)) => Product(Dot {
                x,
                y,
                factors,
                bias: ZERO,
                shift: 0,
            }),
            (Op::Binary(Binary::AddD), Product(dot), Fixed(bias))
            | (Op::Binary(Binary::AddD), Fixed(bias), Product(dot))
                if dot.bias == ZERO && dot.shift == 0 =>
            {
                Product(Dot { bias, ..dot })
            }
            (Op::Shift(VS_PSRLD_I, shift), _, Product(dot)) if dot.shift == 0 => {
                Product(Dot { shift, ..dot })
            }
            // A 64-bit memory column has zeroes in its upper lanes.
            (Op::Blend(mask), Fixed(ZERO), Raw(x))
                if mask == 0x55 || mask == 5 && reads[(x - 16) as usize].bits == 64 =>
            {
                Low(x)
            }
            (Op::Shift(VS_PSRLD_I, 16), _, Raw(x)) => High(x),
            (Op::Binary(Binary::SubD), Low(x), High(y)) => Diff(x, y),
            (Op::Binary(Binary::MulD), Diff(x, y), Diff(u, v)) if x == u && y == v => Square(x, y),
            (Op::Extend(11), _, Square(x, y)) => Extended(x, y),
            (Op::Reduce(kind), _, value) => {
                let map = match (kind, value) {
                    (Binary::AddD, Product(dot)) => Map::Dot(dot),
                    (Binary::AddQ, Extended(x, y)) => Map::Squares(x, y),
                    _ => return None,
                };
                reductions.push(Reduction { dst: ins.dst, map });
                Other
            }
            _ => Other,
        };
    }
    Some(reductions.into())
}

impl Reduction {
    pub(super) fn run(&self, bank: &Bank, result: &mut [u128; 16]) {
        let mut acc = result[self.dst as usize];
        match self.map {
            Map::Dot(Dot {
                x,
                y,
                factors,
                bias,
                shift,
            }) => {
                acc = sum_products(
                    &bank[x as usize],
                    &bank[y as usize],
                    bank[factors as usize][0],
                    bank[bias as usize][0],
                    shift,
                    acc,
                );
            }
            Map::Squares(x, y) => {
                for i in 0..TRIPS {
                    let lo = bank[x as usize][i] & (u128::MAX / 0x10001);
                    let hi = sk::pshift_d(bank[y as usize][i], 16, 1);
                    let diff = sk::psubd(lo, hi);
                    let squares = sk::pmulld(diff, diff);
                    acc = sk::paddq(acc, sk::pmovsx_zx(squares, 11, false).0);
                }
            }
        }
        result[self.dst as usize] = acc;
    }
}

// Split even/odd signed coefficients once, then use two widening products
// instead of interleaving the byte inputs and pairing the products again.
// The unsigned bytes are valid positive i16 values. All additions wrap
// in 32 bits, including the bias before the logical shift.
#[inline(always)]
fn sum_products(
    x: &Column,
    y: &Column,
    factors: u128,
    bias: u128,
    shift: u8,
    initial: u128,
) -> u128 {
    use core::arch::aarch64::*;
    // SAFETY: this module is built only for AArch64. The conversions
    // reinterpret 128 bits as four words or eight halfwords.
    unsafe {
        let co: int16x8_t = core::mem::transmute(factors);
        let even = vget_low_s16(vuzp1q_s16(co, co));
        let odd = vget_low_s16(vuzp2q_s16(co, co));
        let offset: int32x4_t = core::mem::transmute(bias);
        let count = vdupq_n_s32(-i32::from(shift.min(32)));
        let mut sum: uint32x4_t = core::mem::transmute(initial);
        let words = |v: u128| vreinterpret_s16_u16(vget_low_u16(vmovl_u8(vcreate_u8(v as u64))));
        for i in 0..TRIPS {
            let a = vmlal_s16(offset, words(x[i]), even);
            let b = vmlal_s16(a, words(y[i]), odd);
            sum = vaddq_u32(sum, vshlq_u32(vreinterpretq_u32_s32(b), count));
        }
        core::mem::transmute(sum)
    }
}
