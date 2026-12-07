//! A branch to another scalar block need not write the guest's flags to
//! memory. Keep the saved operands live until a consumer, guard or side
//! exit requires them. No branch speculates through a guest memory access.
use super::*;

#[derive(Default)]
pub(super) struct Pending {
    // IMUL writes CF/OF, bit scans write ZF and sometimes CF. A tagged
    // producer has overrides in `partial`. A full producer replaces the
    // pointer, dropping the tag and invalidating all previous overrides.
    // A tagged null uses CPU flags as its base.
    pub(super) tagged: *const FastOp,
    pub(super) lhs: u64,
    pub(super) rhs: u64,
    // Two bits per flag, from low to high: CF, ZF, OF. 00 preserves the
    // base, 10 clears and 11 sets. Ignore stale bits on untagged entries.
    pub(super) partial: u16,
}

impl Pending {
    #[inline(always)]
    pub(super) fn clear(&mut self) {
        self.tagged = core::ptr::null();
    }

    // The only writer is the dispatcher. Strip the tag before inspecting
    // an operation in the immutable decode arena, even for an empty base.
    #[inline]
    pub(super) unsafe fn commit(&mut self, cpu: &mut Cpu) {
        let tag = self.tagged.addr() & 1;
        let base = self.tagged.map_addr(|addr| addr & !1);
        if let Some(op) = unsafe { base.as_ref() } {
            if matches!(op.kind, K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM) {
                cpu.cmp_or_test(op.x & 63, self.lhs, self.rhs, op.w as u32);
            } else {
                flags(cpu, op, self.lhs, self.rhs);
            }
        }
        if tag != 0 {
            if self.partial & 2 != 0 {
                cpu.cf = self.partial & 1 != 0;
            }
            if self.partial & 8 != 0 {
                cpu.zf = self.partial & 4 != 0;
            }
            if self.partial & 32 != 0 {
                cpu.of = self.partial & 16 != 0;
            }
        }
        self.clear();
    }

    #[inline(always)]
    pub(super) unsafe fn taken(&mut self, cpu: &mut Cpu, cc: u8) -> bool {
        if self.tagged.addr() & 1 != 0 {
            unsafe { self.commit(cpu) };
        } else if let Some(op) = unsafe { self.tagged.as_ref() } {
            if matches!(op.kind, K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM) {
                return compare(op.x & 63, op.w, self.lhs, self.rhs, cc & 63);
            }
            unsafe { self.commit(cpu) };
        }
        cpu.eval_cc_u8(cc)
    }
}

// Left-align the operands so signed and unsigned comparisons use exactly
// the guest width, including AL/AX. TEST is a comparison of (a & b) to 0.
#[inline(always)]
fn compare(sub: u8, width: u8, a: u64, b: u64, cc: u8) -> bool {
    let (a, b) = if sub == A_TEST { (a & b, 0) } else { (a, b) };
    let shift = 64 - width;
    let (x, y) = (a << shift, b << shift);
    let result = x.wrapping_sub(y);
    let yes = match cc.wrapping_sub(1) >> 1 {
        0 => ((x ^ y) & (x ^ result)) >> 63 != 0,
        1 => x < y,
        2 => x == y,
        3 => x <= y,
        4 => result >> 63 != 0,
        5 => (a.wrapping_sub(b) as u8).count_ones() & 1 == 0,
        6 => (x as i64) < y as i64,
        7 => (x as i64) <= y as i64,
        _ => return false,
    };
    yes ^ (cc & 1 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_operands_match_all_conditions_across_guest_widths() {
        let mut cpu = Cpu::new_zeroed();
        for width in [8, 16, 32, 64] {
            let sign = 1u64 << (width - 1);
            let values = [
                0,
                1,
                2,
                0x80,
                sign - 1,
                sign,
                sign + 1,
                !sign,
                u64::MAX,
                0x8fa3_75bc_2810_34c5,
                0xb971_ac27_c104_2782,
            ];
            for a in values {
                for b in values {
                    for op in [A_CMP, A_TEST] {
                        cpu.cmp_or_test(op, a, b, u32::from(width));
                        for cc in 1..=16 {
                            assert_eq!(
                                compare(op, width, a, b, cc),
                                cpu.eval_cc_u8(cc),
                                "width={width} a={a:x} b={b:x} op={op} cc={cc}"
                            );
                        }
                    }
                }
            }
        }
    }
}
