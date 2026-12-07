//! Known bits and copies along one successful path. Each bit is either
//! definitely set, possibly set, or definitely clear. A branch proof must hold
//! for all values represented by the operands, including wraparound.

use super::super::{cc_reads, FC, FO};
use super::{mask, region_op, writes, A_ADD, A_AND, A_CMP, A_OR, A_SUB, A_TEST, A_XOR};
use crate::emu::fast::*;
use crate::emu::Cpu;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bits {
    ones: u64,
    possible: u64,
}

impl Bits {
    const UNKNOWN: Self = Self {
        ones: 0,
        possible: !0,
    };

    fn constant(x: u64) -> Self {
        Self {
            ones: x,
            possible: x,
        }
    }

    fn exact(self) -> Option<u64> {
        (self.ones == self.possible).then_some(self.ones)
    }

    fn and(self, rhs: Self) -> Self {
        Self {
            ones: self.ones & rhs.ones,
            possible: self.possible & rhs.possible,
        }
    }

    fn or(self, rhs: Self) -> Self {
        Self {
            ones: self.ones | rhs.ones,
            possible: self.possible | rhs.possible,
        }
    }

    fn invert(self) -> Self {
        Self {
            ones: !self.possible,
            possible: !self.ones,
        }
    }

    fn xor(self, rhs: Self) -> Self {
        self.and(rhs.invert()).or(self.invert().and(rhs))
    }

    /// The carry entering bit k is monotone in both low k-bit operands.
    /// Adding the lower and upper completions gives both extremes of
    /// every carry at once. A sum bit is fixed when both input bits and
    /// its incoming carry agree. The top carry is deliberately discarded.
    fn sum(self, rhs: Self, carry: u64) -> Self {
        let low = self.ones.wrapping_add(rhs.ones).wrapping_add(carry);
        let high = self.possible.wrapping_add(rhs.possible).wrapping_add(carry);
        let carry_low = low ^ self.ones ^ rhs.ones;
        let carry_high = high ^ self.possible ^ rhs.possible;
        let unknown =
            (self.ones ^ self.possible) | (rhs.ones ^ rhs.possible) | (carry_low ^ carry_high);
        Self {
            ones: low & !unknown,
            possible: low | unknown,
        }
    }

    fn add(self, rhs: Self) -> Self {
        self.sum(rhs, 0)
    }

    fn sub(self, rhs: Self) -> Self {
        self.sum(rhs.invert(), 1)
    }

    fn restrict(self, m: u64) -> Self {
        self.and(Self::constant(m))
    }

    /// For operations that only copy, permute, replicate or clear input bits.
    fn project(self, f: impl Fn(u64) -> u64) -> Self {
        Self {
            ones: f(self.ones),
            possible: f(self.possible),
        }
    }

    fn equal(self, rhs: Self) -> Option<bool> {
        if self.ones & !rhs.possible != 0 || rhs.ones & !self.possible != 0 {
            Some(false)
        } else {
            Some(self.exact()? == rhs.exact()?)
        }
    }

    fn less(self, rhs: Self) -> Option<bool> {
        if self.possible < rhs.ones {
            Some(true)
        } else if self.ones >= rhs.possible {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Value {
    bits: Bits,
    // Input register or defining instruction. Only moves and exact identities
    // keep the origin. A 32-bit write may discard the upper half of a copy.
    origin: u8,
}

impl Value {
    fn narrow(self, m: u64) -> Self {
        Self {
            bits: self.bits.restrict(m),
            ..self
        }
    }

    fn same(self, other: Self) -> bool {
        self.bits == other.bits && (self.origin == other.origin || self.bits.exact().is_some())
    }
}

pub(super) struct Values {
    regs: [Value; 16],
    defined: u16,
}

impl Values {
    pub(super) fn new() -> Self {
        Self {
            regs: std::array::from_fn(|r| Value {
                bits: Bits::UNKNOWN,
                origin: r as u8,
            }),
            defined: 0,
        }
    }

    fn get(&self, r: u8) -> Value {
        self.regs[r as usize]
    }

    #[cfg(test)]
    pub(super) fn check(&self, concrete: &[u64]) {
        for (i, &value) in concrete.iter().enumerate() {
            let a = self.regs[i];
            assert_eq!(a.bits.ones & !value, 0, "unproved one in r{i}");
            assert_eq!(value & !a.bits.possible, 0, "unproved zero in r{i}");
            for (j, &other) in concrete.iter().take(i).enumerate() {
                for m in [u64::MAX, u64::from(u32::MAX)] {
                    if a.narrow(m).same(self.regs[j].narrow(m)) {
                        assert_eq!(value & m, other & m, "spurious alias of r{i} and r{j}");
                    }
                }
            }
        }
    }

    fn derive(&self, op: &FastOp, slot: usize) -> Value {
        let a = self.get(op.r0);
        let m = mask(op.w);
        let origin = 16 + slot as u8;
        let fresh = |bits| Value { bits, origin };
        let constant = |v| fresh(Bits::constant(v));
        let v = match op.kind {
            // Every read gets its own identity even at the same address. Only
            // the upper zero bits of the completed load are predictable.
            K_MOV_RM | K_MOVSX_RM => fresh(Bits::UNKNOWN),
            K_MOVZX_RM => fresh(Bits::UNKNOWN.restrict((1 << (op.x & 63)) - 1)),
            // The right-hand operand is a new, unconstrained value. A mask
            // on the left may still constrain the result after the guard.
            K_ALU_RM => fresh(match op.x & 63 {
                A_AND => a.bits.and(Bits::UNKNOWN),
                A_OR => a.bits.or(Bits::UNKNOWN),
                _ => Bits::UNKNOWN,
            }),
            K_MOV_RI => constant(op.imm),
            K_MOV_RR => self.get(op.r1),
            K_MOVZX_RR => self.get(op.r1).narrow((1 << (op.x & 63)) - 1),
            K_MOVSX_RR => fresh(self.get(op.r1).bits.project(|x| sext(x, op.x & 63))),
            K_LEA => {
                let term = |r| if r == RNONE { constant(0) } else { self.get(r) };
                let base = term(op.base);
                let index = term(op.index);
                let shift = op.x >> 6;
                if op.disp == 0 && index.bits.possible == 0 {
                    base
                } else if op.disp == 0 && base.bits.possible == 0 && shift == 0 {
                    index
                } else {
                    let scaled = index.bits.project(|x| x << shift);
                    fresh(base.bits.add(scaled).add(Bits::constant(op.disp as u64)))
                }
            }
            K_INC_R => fresh(a.bits.add(Bits::constant(1))),
            K_DEC_R => fresh(a.bits.sub(Bits::constant(1))),
            K_NEG_R => fresh(Bits::constant(0).sub(a.bits)),
            K_NOT_R => fresh(a.bits.invert()),
            K_BSWAP_R => fresh(a.bits.project(|x| {
                if op.w == 32 {
                    u64::from((x as u32).swap_bytes())
                } else {
                    x.swap_bytes()
                }
            })),
            K_SHIFT_RI => fresh(shift(a.bits, op)),
            K_ALU_RR | K_ALU_RI => {
                let a = a.narrow(m);
                let b = if op.kind == K_ALU_RR {
                    self.get(op.r1)
                } else {
                    constant(op.imm)
                }
                .narrow(m);
                let sub = op.x & 63;
                match sub {
                    A_SUB | A_XOR if a.same(b) => constant(0),
                    A_AND | A_OR if a.same(b) => a,
                    A_SUB | A_ADD | A_XOR if b.bits.possible == 0 => a,
                    A_ADD | A_XOR if a.bits.possible == 0 => b,
                    A_AND if a.bits.possible & !b.bits.ones == 0 => a,
                    A_AND if b.bits.possible & !a.bits.ones == 0 => b,
                    A_OR if b.bits.possible & !a.bits.ones == 0 => a,
                    A_OR if a.bits.possible & !b.bits.ones == 0 => b,
                    A_ADD if a.same(b) => fresh(a.bits.project(|x| x << 1)),
                    A_ADD => fresh(a.bits.add(b.bits)),
                    A_SUB => fresh(a.bits.sub(b.bits)),
                    A_AND => fresh(a.bits.and(b.bits)),
                    A_OR => fresh(a.bits.or(b.bits)),
                    A_XOR => fresh(a.bits.xor(b.bits)),
                    _ => unreachable!(),
                }
            }
            _ => unreachable!(),
        };
        v.narrow(m)
    }

    /// The second result means the whole architectural register, including the
    /// observed ABI argument width, already has this value on every path.
    pub(super) fn assign(&mut self, op: &FastOp, slot: usize) -> (Option<u64>, bool) {
        let value = self.derive(op, slot);
        let bit = 1 << op.r0;
        let repeated = self.defined & bit != 0 && value.same(self.get(op.r0));
        self.regs[op.r0 as usize] = value;
        self.defined |= bit;
        (value.bits.exact(), repeated)
    }
}

/// Start after the last operation whose register effects are not modeled.
pub(super) fn predicate(body: &[FastOp], producer: &FastOp, cc: u8) -> Option<bool> {
    let mut state = Values::new();
    let start = body
        .iter()
        .rposition(|op| !region_op(op))
        .map_or(0, |i| i + 1);
    for (i, op) in body.iter().enumerate().skip(start) {
        if writes(op) {
            state.assign(op, i);
        }
    }
    let m = mask(producer.w);
    let a = state.get(producer.r0).narrow(m);
    let b = match producer.kind {
        K_INC_R | K_DEC_R => {
            if cc_reads(cc) & FC != 0 {
                return None;
            }
            let sub = if producer.kind == K_INC_R {
                A_ADD
            } else {
                A_SUB
            };
            return prove(sub, a.bits, Bits::constant(1), false, producer.w, cc);
        }
        K_SHIFT_RI => return prove_shift(a.bits, producer, cc),
        K_NEG_R => return prove(A_SUB, Bits::constant(0), a.bits, false, producer.w, cc),
        K_CMPJ_RR | K_ALU_RR => state.get(producer.r1).narrow(m),
        K_CMPJ_RI | K_ALU_RI => Value {
            bits: Bits::constant(producer.imm & m),
            origin: u8::MAX,
        },
        K_ALU_RM => Value {
            bits: Bits::UNKNOWN.restrict(m),
            origin: u8::MAX,
        },
        _ => return None,
    };
    prove(producer.x & 63, a.bits, b.bits, a.same(b), producer.w, cc)
}

fn prove(sub: u8, a: Bits, b: Bits, same: bool, w: u8, cc: u8) -> Option<bool> {
    match sub {
        A_ADD => prove_add(a, b, same, w, cc),
        A_SUB | A_CMP => compare(A_CMP, a, b, same, w, cc),
        A_AND | A_TEST => compare(A_TEST, a, b, same, w, cc),
        A_OR | A_XOR => {
            let result = match sub {
                A_OR => a.or(b),
                _ if same => Bits::constant(0),
                _ => a.xor(b),
            };
            compare(A_TEST, result, result, true, w, cc)
        }
        _ => None,
    }
}

fn shift(a: Bits, op: &FastOp) -> Bits {
    let m = mask(op.w);
    a.project(|x| match op.x {
        SHIFT_SHL => x << op.imm,
        SHIFT_SHR => (x & m) >> op.imm,
        SHIFT_SAR => ((sext(x, op.w) as i64) >> op.imm) as u64,
        _ => unreachable!(),
    })
    .restrict(m)
}

fn prove_shift(a: Bits, op: &FastOp, cc: u8) -> Option<bool> {
    // Only nonzero immediate counts below the width reach this pass.
    // Guest overflow is defined only for a single-bit shift.
    if !(1..u64::from(op.w)).contains(&op.imm) || (op.imm != 1 && cc_reads(cc) & FO != 0) {
        return None;
    }
    let count = op.imm as u8;
    let result = shift(a, op);
    let bit = |value: Bits, i: u8| {
        let m = Bits::constant(1 << i);
        value.and(m).equal(m)
    };
    let carry = bit(
        a,
        if op.x == SHIFT_SHL {
            op.w - count
        } else {
            count - 1
        },
    );
    let overflow = || match op.x {
        SHIFT_SHL => Some(bit(result, op.w - 1)? != carry?),
        SHIFT_SHR => bit(a, op.w - 1),
        SHIFT_SAR => Some(false),
        _ => None,
    };
    prove_flags(
        result,
        result.equal(Bits::constant(0)),
        carry,
        overflow,
        op.w,
        cc,
    )
}

/// All completions must agree on the requested condition. Compare with
/// the space remaining in the word to test unsigned carry without wrapping.
fn prove_add(a: Bits, b: Bits, same: bool, w: u8, cc: u8) -> Option<bool> {
    let m = mask(w);
    let result = if same {
        a.project(|x| x << 1)
    } else {
        a.add(b)
    }
    .restrict(m);
    let sign = Bits::constant(1 << (w - 1));
    let carry = if a.possible <= m - b.possible {
        Some(false)
    } else if a.ones > m - b.ones {
        Some(true)
    } else {
        None
    };
    let overflow = || {
        let different = if same { Bits::constant(0) } else { a.xor(b) };
        different.invert().and(a.xor(result)).and(sign).equal(sign)
    };
    // With a constant addend, only its modular inverse can produce
    // zero. The individual sum bits can all be unknown even when this
    // input is impossible, as in incrementing a zero-extended byte.
    let zero = result.equal(Bits::constant(0)).or_else(|| {
        if let Some(y) = b.exact() {
            a.equal(Bits::constant(y.wrapping_neg() & m))
        } else {
            b.equal(Bits::constant(a.exact()?.wrapping_neg() & m))
        }
    });
    prove_flags(result, zero, carry, overflow, w, cc)
}

fn prove_flags(
    result: Bits,
    zero: Option<bool>,
    carry: Option<bool>,
    overflow: impl Fn() -> Option<bool>,
    w: u8,
    cc: u8,
) -> Option<bool> {
    let sign = Bits::constant(1 << (w - 1));
    let negative = result.and(sign).equal(sign);
    let less = || Some(negative? != overflow()?);
    let either = |x: Option<bool>, y: Option<bool>| match (x, y) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    };
    let yes = match (cc - 1) | 1 {
        1 => overflow()?,
        3 => carry?,
        5 => zero?,
        7 => either(carry, zero)?,
        9 => negative?,
        11 => result.restrict(255).exact()?.count_ones() & 1 == 0,
        13 => less()?,
        15 => either(less(), zero)?,
        _ => return None,
    };
    Some(yes ^ (cc & 1 == 0))
}

fn compare(sub: u8, a: Bits, b: Bits, same: bool, w: u8, cc: u8) -> Option<bool> {
    let test = sub == A_TEST;
    let result = a.and(b);
    let exact = if test {
        result.exact().map(|x| (x, x))
    } else if same {
        Some((0, 0))
    } else {
        a.exact().zip(b.exact())
    };
    if let Some((x, y)) = exact {
        let mut cpu = Cpu::new_zeroed();
        cpu.cmp_or_test(sub, x, y, u32::from(w));
        return Some(cpu.eval_cc_u8(cc));
    }
    // Adjacent pairs are opposite predicates in the decoder's 1-based order.
    let odd = (cc - 1) | 1;
    let sign = Bits::constant(1 << (w - 1));
    let yes = if test {
        let zero = result.equal(Bits::constant(0));
        let negative = result.and(sign).equal(sign);
        match odd {
            1 | 3 => false, // TEST clears OF and CF
            5 | 7 => zero?,
            9 | 13 => negative?,
            11 => result.restrict(255).exact()?.count_ones() & 1 == 0,
            15 if zero == Some(true) || negative == Some(true) => true,
            15 => zero? || negative?,
            _ => return None,
        }
    } else {
        // Flipping the sign bit maps signed order to unsigned order without
        // relying on the sign of a possibly overflowing subtraction.
        let difference = || a.sub(b);
        match odd {
            1 => a.xor(b).and(a.xor(difference())).and(sign).equal(sign)?,
            3 => a.less(b)?,
            5 => a.equal(b)?,
            7 => !b.less(a)?,
            9 => difference().and(sign).equal(sign)?,
            11 => difference().restrict(255).exact()?.count_ones() & 1 == 0,
            13 => a.xor(sign).less(b.xor(sign))?,
            15 => !b.xor(sign).less(a.xor(sign))?,
            _ => return None,
        }
    };
    Some(yes ^ (cc & 1 == 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(w: u8) -> Vec<(Bits, Vec<u64>)> {
        let mut classes = Vec::new();
        for mut code in 0..3usize.pow(4) {
            let mut bits = Bits::constant(0);
            for bit in [0, 7.min(w - 3), w - 2, w - 1] {
                match code % 3 {
                    1 => bits = bits.or(Bits::constant(1 << bit)),
                    2 => bits.possible |= 1 << bit,
                    _ => {}
                }
                code /= 3;
            }
            let free = bits.possible ^ bits.ones;
            let mut subset = free;
            let mut values = Vec::new();
            loop {
                values.push(bits.ones | subset);
                if subset == 0 {
                    break;
                }
                subset = (subset - 1) & free;
            }
            classes.push((bits, values));
        }
        classes
    }

    #[test]
    fn every_shift_count_is_sound_for_set_clear_and_unknown_input_bits() {
        let mut cpu = Cpu::new_zeroed();
        let mut checked = 0;
        for w in [32, 64] {
            let m = mask(w);
            let mut states = classes(w);
            for (bits, values) in states.clone() {
                states.push((
                    bits.invert().restrict(m),
                    values.into_iter().map(|x| !x & m).collect(),
                ));
            }
            for i in 0..w {
                let value = 1u64 << i;
                states.push((Bits::constant(value), vec![value]));
            }
            for x in [SHIFT_SHL, SHIFT_SHR, SHIFT_SAR] {
                for count in 1..w {
                    let op = FastOp {
                        kind: K_SHIFT_RI,
                        w,
                        x,
                        imm: count.into(),
                        ..FastOp::default()
                    };
                    for (bits, values) in &states {
                        let proof: [_; 16] =
                            core::array::from_fn(|i| prove_shift(*bits, &op, i as u8 + 1));
                        for &value in values {
                            let result = cpu.shift(x, value, u32::from(count), w);
                            let predicted = shift(*bits, &op);
                            assert_eq!(result & predicted.ones, predicted.ones);
                            assert_eq!(result & !predicted.possible, 0);
                            for (index, guess) in proof.into_iter().enumerate() {
                                let cc = index as u8 + 1;
                                if count != 1 && cc_reads(cc) & FO != 0 {
                                    assert!(guess.is_none());
                                } else if let Some(yes) = guess {
                                    assert_eq!(
                                        yes,
                                        cpu.eval_cc_u8(cc),
                                        "shift={x} w={w} count={count} value={value:x} cc={cc}"
                                    );
                                    checked += 1;
                                } else {
                                    assert!(bits.exact().is_none());
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 1_000_000, "only {checked} conditions proved");
    }

    #[test]
    fn sum_and_difference_match_all_completions_across_long_carries() {
        for width in [8, 16, 32, 64] {
            let mut states = classes(width);
            let m = mask(width);
            // Also fill the gaps with ones. A change to bit zero can
            // propagate all the way to either sign bit or wrap to zero.
            for (bits, choices) in states.clone() {
                states.push((
                    bits.invert().restrict(m),
                    choices.into_iter().map(|v| !v & m).collect(),
                ));
            }
            for (a, xs) in &states {
                for (b, ys) in &states {
                    let mut sums = Bits {
                        ones: m,
                        possible: 0,
                    };
                    let mut differences = sums;
                    for &x in xs {
                        for &y in ys {
                            let sum = x.wrapping_add(y) & m;
                            let diff = x.wrapping_sub(y) & m;
                            sums.ones &= sum;
                            sums.possible |= sum;
                            differences.ones &= diff;
                            differences.possible |= diff;
                        }
                    }
                    assert_eq!(a.add(*b).restrict(m), sums, "{a:?} + {b:?}");
                    assert_eq!(a.sub(*b).restrict(m), differences, "{a:?} - {b:?}");
                }
            }
        }
    }

    #[test]
    fn additions_of_the_same_value_keep_correlated_carries() {
        let mut cpu = Cpu::new_zeroed();
        for w in [8, 16, 32, 64] {
            for (a, xs) in classes(w) {
                for x in xs {
                    cpu.update_flags_add(x, x, u32::from(w));
                    for cc in 1..=16 {
                        if let Some(yes) = prove(A_ADD, a, a, true, w, cc) {
                            assert_eq!(yes, cpu.eval_cc_u8(cc), "w{w} {x:x} cc={cc}");
                        }
                        if let Some(yes) = prove(A_XOR, a, a, true, w, cc) {
                            let mut zero = Cpu::new_zeroed();
                            zero.update_flags_logic(0, u32::from(w));
                            assert_eq!(yes, zero.eval_cc_u8(cc));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn every_proved_predicate_holds_for_every_member_of_small_bit_classes() {
        let mut cpu = Cpu::new_zeroed();
        for w in [8, 16, 32, 64] {
            let states = classes(w);
            for sub in [A_ADD, A_SUB, A_AND, A_OR, A_XOR, A_CMP, A_TEST] {
                let mut proofs = 0;
                let mut unknown = 0;
                for (a, xs) in &states {
                    for (b, ys) in &states {
                        let predicates: [_; 16] =
                            std::array::from_fn(|i| prove(sub, *a, *b, false, w, i as u8 + 1));
                        for &x in xs {
                            for &y in ys {
                                match sub {
                                    A_ADD => {
                                        cpu.update_flags_add(x, y, u32::from(w));
                                    }
                                    A_SUB => {
                                        cpu.update_flags_sub(x, y, u32::from(w));
                                    }
                                    A_AND => cpu.update_flags_logic(x & y, u32::from(w)),
                                    A_OR => cpu.update_flags_logic(x | y, u32::from(w)),
                                    A_XOR => cpu.update_flags_logic(x ^ y, u32::from(w)),
                                    _ => cpu.cmp_or_test(sub, x, y, u32::from(w)),
                                }
                                for (i, &proof) in predicates.iter().enumerate() {
                                    if let Some(yes) = proof {
                                        let cc = i as u8 + 1;
                                        assert_eq!(
                                            yes,
                                            cpu.eval_cc_u8(cc),
                                            "{sub} w{w} {x:x} {y:x} cc={cc}"
                                        );
                                        proofs += 1;
                                    } else {
                                        unknown += 1;
                                    }
                                }
                            }
                        }
                    }
                }
                assert!(
                    proofs > 100_000 && unknown > 100_000,
                    "{sub} w{w}: {proofs} {unknown}"
                );
            }
        }
    }
}
