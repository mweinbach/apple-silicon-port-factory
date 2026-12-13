//! Closed forms for independent integer recurrences in counted self-loops.
//! The ordinary final trip still runs, including the arithmetic flag writer.

mod series;

use super::*;
use crate::emu::fast::loops::recurrence::WINDOW;
use fast::*;
use std::num::Wrapping as W;

const _: () = assert!(WINDOW.is_power_of_two() && WINDOW >= 64);

/// One destination, optionally with one other input. All calculations
/// wrap modulo 2^w, so we can truncate the coefficients at emission.
#[derive(Clone, Copy)]
struct Affine {
    dst: u8,
    width: u8,
    src: u8,
    // The current value is a * entry + b * src + k.
    a: W<u64>,
    b: W<u64>,
    k: W<u64>,
}

impl Affine {
    fn new(dst: u8, width: u8) -> Self {
        Self {
            dst,
            width,
            src: RNONE,
            a: W(1),
            b: W(0),
            k: W(0),
        }
    }

    fn scale(&mut self, factor: W<u64>) {
        self.a *= factor;
        self.b *= factor;
        self.k *= factor;
    }

    fn input(&mut self, reg: u8, factor: W<u64>) -> Option<()> {
        if reg >= RNONE || (self.src != RNONE && self.src != reg) {
            return None;
        }
        self.src = reg;
        self.b += factor;
        Some(())
    }

    fn append(&mut self, op: &FastOp) -> Option<()> {
        if op.w != self.width {
            return None;
        }
        match op.kind {
            K_ALU_RR | K_ALU_RI if matches!(op.x, A_ADD | A_SUB) => {
                let sign = if op.x == A_ADD { W(1) } else { -W(1u64) };
                if op.kind == K_ALU_RI {
                    self.k += sign * W(op.imm);
                } else if op.r1 == self.dst {
                    self.scale(W(1) + sign);
                } else {
                    self.input(op.r1, sign)?;
                }
            }
            K_IMUL_RRI if op.r1 == self.dst => self.scale(W(op.imm)),
            K_LEA if op.base == self.dst => {
                let factor = W(1 << (op.x >> 6));
                if op.index == self.dst {
                    self.scale(W(1) + factor);
                } else if op.index != RNONE {
                    self.input(op.index, factor)?;
                }
                self.k += W(op.disp as u64);
            }
            _ => return None,
        }
        Some(())
    }

    fn window(mut self, counter: u8, trips: u32) -> Self {
        // Compose two adjacent n-trip runs. The second sees counter - n.
        // Repeated squaring needs no division, even for an even multiplier.
        for i in 0..trips.trailing_zeros() {
            let delta = if self.src == counter {
                self.b * W(1 << i)
            } else {
                W(0)
            };
            self.k = (self.a + W(1)) * self.k - delta;
            self.b *= self.a + W(1);
            self.a *= self.a;
        }
        self
    }

    fn emit(self, asm: &mut Asm) {
        let x = self.width == 64;
        let d = g(self.dst);
        if self.a != W(1) {
            asm.mov_imm(x, T0, self.a.0);
            asm.mul(x, d, d, T0);
        }
        if self.b != W(0) {
            if self.b.0.is_power_of_two() && self.b.0.trailing_zeros() < self.width.into() {
                asm.addsub_rr(
                    x,
                    false,
                    false,
                    d,
                    d,
                    g(self.src),
                    self.b.0.trailing_zeros(),
                );
            } else {
                asm.mov_imm(x, T0, self.b.0);
                asm.madd(x, d, g(self.src), T0, d);
            }
        }
        if self.k != W(0) {
            asm.add_imm(x, d, d, self.k.0 as i64);
        }
    }
}

fn independent(ops: &[FastOp], counter: u8) -> Option<([Affine; 8], usize)> {
    let mut lanes = [Affine::new(RNONE, 0); 8];
    let mut len = 0;
    let mut writes = 0u16;
    for op in ops {
        if !matches!(op.w, 32 | 64) || op.r0 >= RNONE || op.r0 == 4 || op.r0 == counter {
            return None;
        }
        let slot = lanes[..len]
            .iter()
            .position(|p| p.dst == op.r0)
            .unwrap_or_else(|| {
                lanes[len] = Affine::new(op.r0, op.w);
                len += 1;
                len - 1
            });
        lanes[slot].append(op)?;
        writes |= 1 << op.r0;
    }
    for lane in &lanes[..len] {
        // Reject cross-destination dependencies regardless of order or
        // width, including a later 32-bit write to a 64-bit source.
        if lane.src != RNONE && writes & (1 << lane.src) != 0 {
            return None;
        }
    }
    Some((lanes, len))
}

impl Tr<'_> {
    pub(super) fn batch_integer(&mut self, end: usize, counter: u8, wide: bool) -> bool {
        if self.counter_series(end, counter, wide) {
            return true;
        }
        let body = &self.ops[..end];
        let c = g(counter);
        if let [op] = body {
            if matches!(op.w, 32 | 64) && op.r0 < RNONE && op.r0 != 4 && op.r0 != counter {
                let d = g(op.r0);
                let x = op.w == 64;
                match op.kind {
                    // An even number of byte reversals, or a multiple of the bit
                    // width of fixed rotates, are the identity. The final
                    // ordinary 32-bit write zero extends the result.
                    K_BSWAP_R | K_ROT_RI if op.kind == K_BSWAP_R || op.x <= 1 => {
                        self.composed_window(wide, c, false, 64, |_, _| {});
                        return true;
                    }
                    K_ALU_RR if op.x == A_XOR && op.r1 == counter => {
                        self.composed_window(wide, c, x, 64, |tr, trips| {
                            // XOR of each aligned group of four is zero.
                            // For c odd the two edge pairs also cancel.
                            // For c even only c and c - trips survive.
                            let odd = tr.a.tbnz(c, 0);
                            tr.a.addsub_ri(x, true, false, T0, c, trips, false);
                            tr.a.logic_rr(x, 2, T0, T0, c, 0, 0);
                            tr.a.logic_rr(x, 2, d, d, T0, 0, 0);
                            tr.a.bind(odd);
                        });
                        return true;
                    }
                    _ => {}
                }
            }
        }
        // Inside a closed, non-faulting register recurrence there are no
        // intermediate guest memory events, clock reads or side exits to
        // separate. Admit exactly one trailing memory fence, never SERIALIZE.
        // The ordinary trip and every short or partial path retain the fence.
        let fenced = body.len() > 1 && body[end - 1].kind == K_FLAG_OP && body[end - 1].x == 5;
        let arithmetic = &body[..end - usize::from(fenced)];
        let Some((lanes, len)) = independent(arithmetic, counter) else {
            return false;
        };
        let reads_high = lanes[..len]
            .iter()
            .any(|p| p.src == counter && p.width == 64);
        let apply = |tr: &mut Self, trips| {
            // The decoder groups LFENCE with MFENCE and SFENCE. Preserve
            // execution ordering as well as data ordering on both sides
            // of the combined arithmetic, even for a load fence.
            if fenced {
                tr.a.dsb_ish();
                tr.a.isb();
            }
            for lane in &lanes[..len] {
                lane.window(counter, trips).emit(&mut tr.a);
            }
            if fenced {
                tr.a.dsb_ish();
                tr.a.isb();
            }
        };
        // A plain sum folds to one shifted add plus a constant. Keep a
        // compact block for linear updates and for the serializing case.
        // Duplicate the transform only to shorten multiplication chains.
        if fenced || lanes[..len].iter().all(|p| p.a == W(1)) {
            self.fixed_window(wide, c, reads_high, |tr| apply(tr, WINDOW));
        } else {
            self.composed_window(wide, c, reads_high, 64, apply);
        }
        true
    }
}
