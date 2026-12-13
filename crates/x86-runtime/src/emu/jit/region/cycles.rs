//! Whole periods of a predicated register update. Keep the ordinary
//! conditional block and both successors as independent entry points.
//! A short counter or a possible budget exit reaches the original code.

use super::bounded::{successor, Block};
use super::*;
use crate::emu::fast::loops::recurrence::{countdown, WINDOW};
use crate::emu::jit::{budget_light_enabled, g, translate::Tr, LS, LT, T0, XBUD, ZR};

pub(in crate::emu::jit) struct Cycle {
    counter: u8,
    wide: bool,
    dst: u8,
    dst64: bool,
    delta: u64,
    charge: u32,
    reserve: u32,
}

pub(in crate::emu::jit) unsafe fn analyze(
    bc: *mut BlockCache,
    p: &Prep,
    text: &[(usize, usize)],
) -> Option<Cycle> {
    if p.host || p.target_host || p.k != 2 {
        return None;
    }
    let Term::Jcc {
        cc: cc @ (5 | 6),
        target,
        fall,
        ..
    } = p.term
    else {
        return None;
    };
    let test = p.ops[0];
    if target <= fall
        || end_ip(p)? != fall
        || test.kind != fast::K_CMPJ_RI
        || test.x != A_TEST
        || !matches!(test.w, 32 | 64)
        || !(1..u64::from(WINDOW)).contains(&test.imm)
    {
        return None;
    }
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
        if counter != test.r0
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
        // A unit decrement visits each low-byte residue exactly once. Each
        // set bit of the mask halves the population that satisfies ZF.
        let zeros = WINDOW >> test.imm.count_ones();
        let updates = if cc == 5 { WINDOW - zeros } else { zeros };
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
            delta: step.wrapping_mul(u64::from(updates)),
            charge: WINDOW * (head + tail.k as u32) + updates * (body.k - tail.k) as u32,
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
        // Always execute at least one ordinary iteration. Its TEST kills
        // incoming flags before they can be read, even on a budget exit.
        let counter = g(self.counter);
        tr.a.addsub_ri(self.wide, true, true, ZR, counter, WINDOW, false);
        let short = tr.a.bcond(LS);
        tr.a.mov_imm(true, T0, u64::from(self.charge + self.reserve) * 8);
        tr.a.addsub_rr(true, true, true, ZR, XBUD, T0, 0);
        let low = tr.a.bcond(LT);
        tr.a.add_imm(true, XBUD, XBUD, -i64::from(self.charge) * 8);
        tr.a.add_imm(self.dst64, g(self.dst), g(self.dst), self.delta as i64);
        tr.a.add_imm(self.wide, counter, counter, -i64::from(WINDOW));
        // Both paths occur at least once. Publish full-width writes only
        // along the accelerated path, including zero net deltas on a W reg.
        for reg in [self.counter, self.dst] {
            tr.lb_store_now(reg, 64);
        }
        tr.a.bind(short);
        tr.a.bind(low);
    }
}
