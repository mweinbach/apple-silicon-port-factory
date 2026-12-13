//! Exact sums over a descending integer counter. The final ordinary
//! iteration overwrites all transient results before the next exit.

use super::*;

const _: () = assert!(WINDOW == 256);

impl Tr<'_> {
    pub(super) fn counter_series(&mut self, end: usize, index: u8, wide: bool) -> bool {
        let c = g(index);
        let writable = |r: u8| r < RNONE && r != 4 && r != index;
        let op = self.ops[0];
        let x = op.w == 64;
        match end {
            1 if op.kind == K_BMI_RR
                && op.x == 13
                && op.w == 8
                && op.r1 == index
                && writable(op.r0)
                && host().has(HostFeatures::CRC32) =>
            {
                self.fixed_window(wide, c, false, |tr| crc_bytes(&mut tr.a, g(op.r0), c));
            }
            2 if matches!(op.w, 32 | 64) && writable(op.r0) => {
                let next = self.ops[1];
                if next.w != op.w || !writable(next.r0) {
                    return false;
                }
                let d = g(next.r0);
                let t = g(op.r0);
                if op.kind == K_SHIFT_RI
                    && matches!(op.x, SHIFT_SHL | SHIFT_SHR)
                    && (1..u64::from(op.w)).contains(&op.imm)
                    && next.kind == K_ALU_RR
                    && next.x == A_XOR
                    && next.r1 == index
                    && d == t
                {
                    self.composed_window(wide, c, x, 64, |tr, trips| {
                        shift_xor(&mut tr.a, x, d, c, op.x == SHIFT_SHR, op.imm as u32, trips)
                    });
                } else if matches!(op.kind, K_BSR_RR | K_POPCNT_RR)
                    && op.r1 == index
                    && next.kind == K_ALU_RR
                    && next.x == A_ADD
                    && next.r1 == op.r0
                    && d != t
                    && (!wide || x)
                {
                    // The scanned values must all be nonzero at the
                    // operand width. Reject a truncated 64-bit counter.
                    self.composed_window(wide, c, x, 64, |tr, trips| {
                        if op.kind == K_BSR_RR {
                            bsr_sum(&mut tr.a, x, d, c, trips);
                        } else {
                            population_sum(&mut tr.a, x, d, c, trips);
                        }
                    });
                } else if op.kind == K_ALU_RR
                    && op.x == A_ADD
                    && next.kind == K_ALU_RI
                    && next.x == A_ADC
                    && d != t
                    && op.r1 < RNONE
                    && ![index, op.r0, next.r0].contains(&op.r1)
                {
                    self.composed_window(wide, c, false, 64, |tr, trips| {
                        let bits = trips.trailing_zeros();
                        // One double-width integer add with a loop-invariant
                        // addend. Include the bits shifted out of its low half.
                        let a = &mut tr.a;
                        a.lsr_i(x, T0, g(op.r1), u32::from(op.w) - bits);
                        a.add_imm(x, T0, T0, (next.imm << bits) as i64);
                        a.addsub_rr(x, false, true, t, t, g(op.r1), bits);
                        a.adcs(x, false, d, d, T0);
                    });
                } else {
                    return false;
                }
            }
            3 if op.kind == K_ALU_RI
                && op.x == A_TEST
                && op.r0 == index
                && matches!(op.w, 8 | 16 | 32 | 64)
                && op.imm < u64::from(WINDOW) =>
            {
                let select = self.ops[1];
                let sum = self.ops[2];
                if !writable(select.r0)
                    || !matches!(select.x, 5 | 6)
                    || !writable(sum.r0)
                    || sum.r0 == select.r0
                    || sum.kind != K_ALU_RR
                    || sum.x != A_ADD
                    || sum.r1 != select.r0
                    || !matches!(sum.w, 32 | 64)
                {
                    return false;
                }
                let x = sum.w == 64;
                let d = g(sum.r0);
                let t = g(select.r0);
                let nz = select.x == 6;
                if select.kind == K_SETCC_R {
                    // A complete byte period is necessary for the mask.
                    // SETcc leaves the other bytes of the source intact.
                    self.composed_window(wide, c, false, WINDOW, |tr, trips| {
                        let bits = trips.trailing_zeros();
                        let zeros = trips >> op.imm.count_ones();
                        let ones = if nz { trips - zeros } else { zeros };
                        let a = &mut tr.a;
                        a.logic_ri(x, 0, T0, t, enc_logic_imm(!255, x).unwrap());
                        a.addsub_rr(x, false, false, d, d, T0, bits);
                        a.addsub_ri(x, false, false, d, d, ones, false);
                    });
                } else if select.kind == K_CMOV_RR
                    && select.r1 == index
                    && select.w == sum.w
                    && op.imm == 1
                {
                    self.composed_window(wide, c, x, 64, |tr, trips| {
                        alternating_select(&mut tr.a, x, d, t, c, nz, trips)
                    });
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }
}

fn alternating_select(a: &mut Asm, x: bool, d: u32, t: u32, c: u32, nz: bool, trips: u32) {
    let bits = trips.trailing_zeros();
    // A match on the first trip gives pairs c,c,c-2,c-2,... .
    // A miss uses the old destination once, then c-1,c-1,c-3,c-3,...
    // and an unpaired c-trips+1. The two sums differ by t-c-1.
    a.addsub_rr(x, false, false, d, d, c, bits);
    a.add_imm(x, d, d, -i64::from(trips * (trips / 2 - 1)));
    a.addsub_ri(x, true, false, T0, c, trips - 2, false);
    a.logic_ri(false, 3, ZR, c, enc_logic_imm(1, false).unwrap());
    let paired = a.bcond(if nz { NE } else { EQ });
    a.addsub_rr(x, true, false, T1, t, c, 0);
    a.addsub_ri(x, true, false, T1, T1, 1, false);
    a.addsub_rr(x, false, false, d, d, T1, 0);
    a.addsub_ri(x, true, false, T0, T0, 1, false);
    a.bind(paired);
    a.mov_rr(x, t, T0);
}

fn population_sum(a: &mut Asm, x: bool, d: u32, c: u32, trips: u32) {
    let bits = trips.trailing_zeros();
    // Each low residue occurs once. The quotient h = c / trips occurs
    // (c % trips) + 1 times and h-1 fills the rest. Subtracting one
    // changes its population by trailing_zeros(h) - 1, since h != 0.
    a.lsr_i(x, T0, c, bits);
    a.fmov_gf(true, 0, T0);
    a.v_cnt_8b(0, 0);
    a.v_addv_8b(0, 0);
    a.fmov_fg(false, T1, 0);
    a.rbit(x, T0, T0);
    a.clz(x, T0, T0);
    a.addsub_ri(false, true, false, T0, T0, 1, false);
    a.ubfx(T2, c, 0, bits);
    a.mov_imm(false, T3, u64::from(trips - 1));
    a.addsub_rr(false, true, false, T2, T3, T2, 0);
    a.lsl_i(false, T1, T1, bits);
    a.madd(false, T0, T0, T2, T1);
    a.addsub_ri(false, false, false, T0, T0, trips * bits / 2, false);
    a.addsub_rr(x, false, false, d, d, T0, 0);
}

fn bsr_sum(a: &mut Asm, x: bool, d: u32, c: u32, trips: u32) {
    // Sum floor(log2 i) from 1 to n by counting the powers of two
    // reached. F(n) = (n+1)*h - 2*2^h + 2, h=floor(log2 n).
    // Both endpoints are positive. The constant cancels in F(c)-F(c-W).
    a.addsub_ri(x, true, false, T4, c, trips, false);
    for (n, subtract) in [(c, false), (T4, true)] {
        a.clz(x, T0, n);
        a.mov_imm(false, T1, if x { 63 } else { 31 });
        a.addsub_rr(false, true, false, T0, T1, T0, 0);
        a.mov_imm(false, T2, 2);
        a.shiftv(x, 8, T2, T2, T0);
        a.madd(x, T1, T0, n, T0);
        a.addsub_rr(x, true, false, T1, T1, T2, 0);
        a.addsub_rr(x, subtract, false, d, d, T1, 0);
    }
}

fn shift_xor(a: &mut Asm, x: bool, d: u32, c: u32, right: bool, shift: u32, trips: u32) {
    // All earlier bits shift out. Replay only the suffix that survives.
    let steps = (if x { 64u32 } else { 32 }).div_ceil(shift);
    a.addsub_ri(x, true, false, T0, c, trips - steps, false);
    a.mov_imm(false, T1, steps.into());
    let top = a.pos;
    a.logic_rr(x, 2, d, T0, d, right.into(), shift);
    a.addsub_ri(x, true, false, T0, T0, 1, false);
    a.addsub_ri(false, true, true, T1, T1, 1, false);
    let again = a.bcond(NE);
    a.patch(again, top);
}

fn crc_bytes(a: &mut Asm, d: u32, c: u32) {
    // CRC32CX consumes eight consecutive bytes, least significant first.
    // Generate those bytes with independent wrapping lane subtraction.
    a.mov_imm(true, T0, 0x0706_0504_0302_0100);
    a.fmov_gf(true, 0, T0);
    a.v_dup(0, 1, c);
    a.neon_3same(true, 0, 16, 1, 1, 0);
    a.mov_imm(false, T0, 8);
    a.v_dup(0, 2, T0);
    a.mov_imm(false, T1, u64::from(WINDOW / 8));
    let top = a.pos;
    a.fmov_fg(true, T0, 1);
    a.neon_3same(true, 0, 16, 1, 1, 2);
    a.crc32c(64, d, d, T0);
    a.addsub_ri(false, true, true, T1, T1, 1, false);
    let again = a.bcond(NE);
    a.patch(again, top);
}
