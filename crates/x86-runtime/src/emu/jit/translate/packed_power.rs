//! Powers of a register-only packed operation with an invariant operand.
//! The original trip after each window publishes the VEX upper-lane state.

use super::*;
use crate::emu::fast::loops::recurrence::WINDOW;
use crate::emu::jit::xmm::{xh, yh};

const _: () = assert!(WINDOW.is_power_of_two() && WINDOW > 1);

impl Tr<'_> {
    pub(super) fn packed_power(&mut self, end: usize, wide: bool, c: u32) -> bool {
        use fast::*;
        if end != 1 {
            return false;
        }
        let op = self.ops[0];
        let dst = op.r0;
        let src = op.r1;
        let lhs = ((op.imm >> 8) & 15) as u8;
        if dst >= 16 || src >= 16 || lhs != dst {
            return false;
        }
        let sub = op.x & 63;
        if op.kind == K_YMM_LANE && op.w == 0 && sub == 2 && src == dst && op.imm & 0x88 == 0 {
            // Both VPERM2x128 operands name the running pair. Without
            // forced zeros the map either swaps, repeats one half, or is
            // the identity, so applying it an odd number of times equals one.
            self.composed_window(wide, c, false, 64, |_, _| {});
            return true;
        }
        let mode = op.w & 3;
        if src == dst
            || mode > VM_V256
            || mode == VM_V256 && (yh(src).is_none() || yh(dst).is_none())
            || mode != VM_LEG && self.zmm_clean & (1 << dst) == 0
            || mode == VM_V128 && self.ymm_clean & (1 << dst) == 0
        {
            return false;
        }
        let size = match (op.kind, sub) {
            (K_VINT_RR, VI_PMULLW) => Some(1),
            (K_VINT_RR, VI_PMULLD) => Some(2),
            (K_VSHUF_RR, VS_PSHUFB) => None,
            _ => return false,
        };
        self.composed_window(wide, c, false, 64, |tr, trips| {
            let a = &mut tr.a;
            let mut apply = |d, s| {
                if let Some(lane) = size {
                    // Multiplication modulo the lane width is associative.
                    a.neon_3same(false, lane, 19, 0, s, s);
                    for _ in 1..trips.trailing_zeros() {
                        a.neon_3same(false, lane, 19, 0, 0, 0);
                    }
                    a.neon_3same(false, lane, 19, d, d, 0);
                } else {
                    // Square the run-time selector map. A negative PSHUFB
                    // index denotes a zero byte. TBL would turn that into
                    // an index of zero when composing maps, so reinsert
                    // the out-of-range sentinel at every step.
                    a.mov_imm(false, T0, 0x8f);
                    a.v_dup(0, 0, T0);
                    a.v_and(0, s, 0);
                    for _ in 0..trips.trailing_zeros() {
                        a.v_cmlt0(0, 1, 0);
                        a.v_tbl1(0, 0, 0);
                        a.v_orr(0, 0, 1);
                    }
                    a.v_tbl1(d, d, 0);
                }
            };
            apply(xh(dst), xh(src));
            if mode == VM_V256 {
                apply(yh(dst).unwrap(), yh(src).unwrap());
            }
        });
        true
    }
}
