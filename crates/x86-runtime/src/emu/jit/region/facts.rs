//! Known bits and copies for one register-only run. Each bit is either
//! definitely set, possibly set, or definitely clear. A branch proof must hold
//! for all values represented by the operands, including wraparound.

use super::{mask, predecessor_op, pure, writes, A_ADD, A_AND, A_OR, A_SUB, A_TEST, A_XOR};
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
        let arithmetic = |v: Option<u64>| v.map_or(fresh(Bits::UNKNOWN), constant);
        let v = match op.kind {
            K_MOV_RI => constant(op.imm),
            K_MOV_RR => self.get(op.r1),
            K_MOVZX_RR => fresh(self.get(op.r1).bits.restrict((1 << (op.x & 63)) - 1)),
            K_MOVSX_RR => fresh(self.get(op.r1).bits.project(|x| sext(x, op.x & 63))),
            K_LEA => {
                if op.index == RNONE && op.disp == 0 && op.base != RNONE {
                    self.get(op.base)
                } else {
                    let value = |r| {
                        if r == RNONE {
                            Some(0)
                        } else {
                            self.get(r).bits.exact()
                        }
                    };
                    arithmetic(value(op.base).zip(value(op.index)).map(|(base, index)| {
                        base.wrapping_add(index << (op.x >> 6))
                            .wrapping_add_signed(op.disp)
                    }))
                }
            }
            K_NEG_R => arithmetic(a.bits.exact().map(u64::wrapping_neg)),
            K_NOT_R => fresh(a.bits.invert()),
            K_BSWAP_R => fresh(a.bits.project(|x| {
                if op.w == 32 {
                    u64::from((x as u32).swap_bytes())
                } else {
                    x.swap_bytes()
                }
            })),
            K_SHIFT_RI => fresh(a.bits.project(|x| match op.x {
                SHIFT_SHL => x << op.imm,
                SHIFT_SHR => (x & m) >> op.imm,
                SHIFT_SAR => ((sext(x, op.w) as i64) >> op.imm) as u64,
                _ => unreachable!(),
            })),
            K_ALU_RR | K_ALU_RI => {
                let a = a.narrow(m);
                let b = if op.kind == K_ALU_RR {
                    self.get(op.r1)
                } else {
                    constant(op.imm)
                }
                .narrow(m);
                let sub = op.x & 63;
                let exact = || a.bits.exact().zip(b.bits.exact());
                match sub {
                    A_SUB | A_XOR if a.same(b) => constant(0),
                    A_AND | A_OR if a.same(b) => a,
                    A_SUB | A_ADD | A_OR | A_XOR if b.bits.possible == 0 => a,
                    A_AND if b.bits.ones == m => a,
                    A_ADD => arithmetic(exact().map(|(x, y)| x.wrapping_add(y))),
                    A_SUB => arithmetic(exact().map(|(x, y)| x.wrapping_sub(y))),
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

/// Start at the last effect boundary. A successful load can expose its result
/// width but never its contents or facts about other registers across the load.
pub(super) fn predicate(body: &[FastOp], cmp: &FastOp, cc: u8) -> Option<bool> {
    let mut state = Values::new();
    let mut start = 0;
    if let Some(i) = body.iter().rposition(|op| !pure(op)) {
        let load = &body[i];
        if predecessor_op(load) {
            let w = if load.kind == K_MOVZX_RM {
                load.x & 63
            } else {
                load.w
            };
            state.regs[load.r0 as usize].bits.possible = u64::MAX >> (64 - w);
        }
        start = i + 1;
    }
    for (i, op) in body.iter().enumerate().skip(start) {
        if writes(op) {
            state.assign(op, i);
        }
    }
    let m = mask(cmp.w);
    let a = state.get(cmp.r0).narrow(m);
    let b = if cmp.kind == K_CMPJ_RR {
        state.get(cmp.r1).narrow(m)
    } else {
        Value {
            bits: Bits::constant(cmp.imm & m),
            origin: u8::MAX,
        }
    };
    prove(cmp.x & 63, a.bits, b.bits, a.same(b), cmp.w, cc)
}

fn prove(sub: u8, a: Bits, b: Bits, same: bool, w: u8, cc: u8) -> Option<bool> {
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
        match odd {
            3 => a.less(b)?,
            5 => a.equal(b)?,
            7 => !b.less(a)?,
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
    use crate::emu::jit::A_CMP;

    fn classes(w: u8) -> Vec<(Bits, Vec<u64>)> {
        let mut classes = Vec::new();
        for mut code in 0..3usize.pow(4) {
            let mut bits = Bits::constant(0);
            for bit in [0, 7, w - 2, w - 1] {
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
    fn every_proved_predicate_holds_for_every_member_of_small_bit_classes() {
        let mut cpu = Cpu::new_zeroed();
        for w in [32, 64] {
            let states = classes(w);
            for sub in [A_CMP, A_TEST] {
                let mut proofs = 0;
                let mut unknown = 0;
                for (a, xs) in &states {
                    for (b, ys) in &states {
                        let predicates: [_; 16] =
                            std::array::from_fn(|i| prove(sub, *a, *b, false, w, i as u8 + 1));
                        for &x in xs {
                            for &y in ys {
                                cpu.cmp_or_test(sub, x, y, u32::from(w));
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
