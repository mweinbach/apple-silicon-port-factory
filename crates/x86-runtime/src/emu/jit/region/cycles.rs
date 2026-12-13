//! Bounded windows of a predicated register update. Keep the ordinary
//! conditional block and both successors as independent entry points.
//! A short counter or a possible budget exit reaches the original code.

use super::bounded::{successor, Block};
use super::*;
use crate::emu::fast::loops::recurrence::{countdown, WINDOW};
use crate::emu::jit::{budget_light_enabled, g, translate::Tr, LS, LT, T0, T1, T2, T3, XBUD, ZR};

pub(in crate::emu::jit) struct Cycle {
    counter: u8,
    wide: bool,
    dst: u8,
    dst64: bool,
    step: u64,
    predicate: Predicate,
    unconditional: u32,
    conditional: u32,
    reserve: u32,
}

enum Predicate {
    Mask {
        updates: u32,
    },
    Sign {
        reg: u8,
        wide: bool,
        mul: u64,
        add: u64,
        negative: bool,
    },
}

impl Predicate {
    fn parse(p: &Prep, cc: u8) -> Option<Self> {
        let first = p.ops[0];
        match (cc, p.k) {
            (5 | 6, 2)
                if first.kind == fast::K_CMPJ_RI
                    && first.x == A_TEST
                    && matches!(first.w, 32 | 64)
                    && (1..u64::from(WINDOW)).contains(&first.imm) =>
            {
                // A unit decrement visits each low-byte residue exactly once.
                // Each set bit halves the population satisfying ZF.
                let zeros = WINDOW >> first.imm.count_ones();
                Some(Self::Mask {
                    updates: if cc == 5 { WINDOW - zeros } else { zeros },
                })
            }
            (9 | 10, 3) => {
                let add = p.ops[1];
                if first.kind != fast::K_IMUL_RRI
                    || first.r1 != first.r0
                    || first.r0 >= 16
                    || first.r0 == 4
                    || !matches!(first.w, 32 | 64)
                    || add.kind != fast::K_ALU_RI
                    || add.r0 != first.r0
                    || add.w != first.w
                    || !matches!(add.x, A_ADD | A_SUB)
                {
                    return None;
                }
                Some(Self::Sign {
                    reg: first.r0,
                    wide: first.w == 64,
                    mul: first.imm,
                    add: if add.x == A_ADD {
                        add.imm
                    } else {
                        add.imm.wrapping_neg()
                    },
                    negative: cc == 10,
                })
            }
            _ => None,
        }
    }

    fn trips(&self) -> u32 {
        match self {
            Self::Mask { .. } => WINDOW,
            // Limit native code size. Every multiply and sign bit is evaluated.
            Self::Sign { .. } => 16,
        }
    }
}

pub(in crate::emu::jit) unsafe fn analyze(
    bc: *mut BlockCache,
    p: &Prep,
    text: &[(usize, usize)],
) -> Option<Cycle> {
    if p.host || p.target_host {
        return None;
    }
    let Term::Jcc {
        cc, target, fall, ..
    } = p.term
    else {
        return None;
    };
    let test = p.ops[0];
    if target <= fall || end_ip(p)? != fall {
        return None;
    }
    let predicate = Predicate::parse(p, cc)?;
    let start = RESOLVE_REC.with(|r| r.borrow().as_ref().map_or(0, Vec::len));
    let plan = (|| {
        // SAFETY: only read successors in the region owner's text domain.
        let body = unsafe { successor(bc, test.ip, fall, text) }?;
        let tail = unsafe { successor(bc, test.ip, target, text) }?;
        let back =
            |b: &Block| matches!(b.term, Term::Jcc { cc: 6, target, .. } if target == test.ip);
        if tail.k != 2
            || !(3..=6).contains(&body.k)
            || !back(&body)
            || !back(&tail)
            || body.ops[body.k - 2..body.k] != tail.ops[..2]
        {
            return None;
        }
        let (counter, wide) = countdown(&tail.ops[0])?;
        let first = body.ops[0];
        let alias = match predicate {
            Predicate::Mask { .. } => counter != test.r0,
            Predicate::Sign { reg, .. } => counter == reg || first.r0 == reg,
        };
        if alias
            || !matches!(first.w, 32 | 64)
            || first.r0 == counter
            || first.r0 == 4
            || first.r0 >= 16
        {
            return None;
        }
        let mut step = 0u64;
        for op in &body.ops[..body.k - 2] {
            if op.kind != fast::K_ALU_RI || op.r0 != first.r0 || op.w != first.w {
                return None;
            }
            step = match op.x {
                A_ADD => step.wrapping_add(op.imm),
                A_SUB => step.wrapping_sub(op.imm),
                _ => return None,
            };
        }
        let head = if budget_light_enabled() {
            0
        } else {
            p.k as u32
        };
        Some(Cycle {
            counter,
            wide,
            dst: first.r0,
            dst64: first.w == 64,
            step,
            predicate,
            unconditional: head + tail.k as u32,
            conditional: (body.k - tail.k) as u32,
            reserve: head + body.k as u32,
        })
    })();
    if plan.is_none() {
        RESOLVE_REC.with(|r| {
            if let Some(a) = r.borrow_mut().as_mut() {
                a.truncate(start);
            }
        });
    }
    plan
}

impl Cycle {
    pub(in crate::emu::jit) fn emit(self, tr: &mut Tr<'_>) {
        // Reserve enough budget for every possible path plus one
        // ordinary iteration, which overwrites the skipped flags.
        let counter = g(self.counter);
        let trips = self.predicate.trips();
        let mut fixed = trips * self.unconditional;
        let required = match self.predicate {
            Predicate::Mask { updates } => {
                fixed += updates * self.conditional;
                fixed
            }
            Predicate::Sign { .. } => fixed + trips * self.conditional,
        };
        tr.a.addsub_ri(self.wide, true, true, ZR, counter, trips, false);
        let short = tr.a.bcond(LS);
        tr.a.mov_imm(true, T0, u64::from(required + self.reserve) * 8);
        tr.a.addsub_rr(true, true, true, ZR, XBUD, T0, 0);
        let low = tr.a.bcond(LT);
        tr.a.add_imm(true, XBUD, XBUD, -i64::from(fixed) * 8);
        let d = g(self.dst);
        match self.predicate {
            Predicate::Mask { updates } => {
                let delta = self.step.wrapping_mul(u64::from(updates));
                tr.a.add_imm(self.dst64, d, d, delta as i64);
                tr.lb_store_now(self.dst, 64);
            }
            Predicate::Sign {
                reg,
                wide,
                mul,
                add,
                negative,
            } => {
                // x86 IMUL truncates before the addition. The low product
                // and the final sign therefore agree with a wrapping MADD.
                tr.a.mov_imm(wide, T0, mul);
                tr.a.mov_imm(wide, T1, add);
                tr.a.movz(false, T2, 0, 0);
                for _ in 0..trips {
                    tr.a.madd(wide, g(reg), g(reg), T0, T1);
                    tr.a.lsr_i(wide, T3, g(reg), if wide { 63 } else { 31 });
                    tr.a.addsub_rr(false, false, false, T2, T2, T3, 0);
                }
                tr.lb_store_now(reg, 64);
                if !negative {
                    tr.a.movz(false, T3, trips, 0);
                    tr.a.addsub_rr(false, true, false, T2, T3, T2, 0);
                }
                // With no taken updates even a W destination must retain
                // its original upper bits and argument-width metadata.
                let skip = tr.a.cbz(false, T2);
                tr.a.movz(false, T3, self.conditional * 8, 0);
                tr.a.msub(true, XBUD, T2, T3, XBUD);
                tr.a.mov_imm(self.dst64, T3, self.step);
                tr.a.madd(self.dst64, d, T2, T3, d);
                tr.lb_store_now(self.dst, 64);
                tr.a.bind(skip);
            }
        }
        tr.a.add_imm(self.wide, counter, counter, -i64::from(trips));
        tr.lb_store_now(self.counter, 64);
        tr.a.bind(short);
        tr.a.bind(low);
    }
}
