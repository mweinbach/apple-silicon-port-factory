//! Bounded AOT regions. Each external entry still has its own translation. Interior
//! jumps keep their original slot (IP, length and budget) but emit no transfer.
//! No guest memory access, call, fault or flag user is moved across an edge.

mod bounded;
pub(super) mod cycles;
mod facts;
pub(super) mod leaf;

use super::cache::{prep_block_with, resolved_host, Prep, RESOLVE_REC};
use super::translate::{op_flags, Term};
use super::{budget_backedge_enabled, A_ADD, A_AND, A_CMP, A_OR, A_SUB, A_TEST, A_XOR, FALL};
use crate::emu::fast::{self, FastOp};
use crate::emu::{mem, to_mapped_addr, BlockCache, BLK_MAX_INSNS};

const MAX_BLOCKS: usize = 4;
// Bound code growth even for a tail shared by many different predecessors.
const MAX_CLONED_OPS: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::emu) struct OptStats<T = usize> {
    pub regions: T,
    pub joins: T,
    /// Joins whose second comparison executes only on fallthrough.
    pub decisions: T,
    /// Guest slots in forward-only predecessors, uncharged in light-budget mode.
    pub forward_slots: T,
    pub folded: T,
    pub removed: T,
    pub branches: T,
}

// Only seven bytes per translated block, even when millions are waiting for assembly.
impl OptStats {
    pub(in crate::emu) fn add(&mut self, b: OptStats<u8>) {
        self.regions += usize::from(b.regions);
        self.joins += usize::from(b.joins);
        self.decisions += usize::from(b.decisions);
        self.forward_slots += usize::from(b.forward_slots);
        self.folded += usize::from(b.folded);
        self.removed += usize::from(b.removed);
        self.branches += usize::from(b.branches);
    }
}

// Total register operations. The only other admitted effects are the
// independently guarded memory accesses checked by region_op.
fn pure(op: &FastOp) -> bool {
    use fast::*;
    if op.kind == K_NOP {
        return true;
    }
    // Register CMP and TEST only read their operands. A byte or word
    // comparison needs no partial-write model. Never interpret a high
    // byte selector as an index into the low-register facts.
    if matches!(op.w, 8 | 16) && matches!(op.x & 63, A_CMP | A_TEST) {
        return op.r0 < 16
            && match op.kind {
                K_ALU_RR | K_CMPJ_RR => op.r1 < 16,
                K_ALU_RI | K_CMPJ_RI => true,
                _ => false,
            };
    }
    if !matches!(op.w, 32 | 64) || op.r0 >= 16 || op.r0 == 4 {
        return false;
    }
    match op.kind {
        K_MOV_RI | K_INC_R | K_DEC_R | K_NEG_R | K_NOT_R | K_BSWAP_R => true,
        K_MOV_RR => op.r1 < 16,
        K_MOVZX_RR => op.r1 < 16 && matches!(op.x & 63, 8 | 16),
        K_MOVSX_RR => op.r1 < 16 && matches!(op.x & 63, 8 | 16 | 32),
        K_LEA => op.base <= RNONE && op.index <= RNONE,
        K_SHIFT_RI => {
            matches!(op.x, SHIFT_SHL | SHIFT_SHR | SHIFT_SAR)
                && (1..u64::from(op.w)).contains(&op.imm)
        }
        K_ALU_RR | K_CMPJ_RR if op.r1 >= 16 => false,
        K_ALU_RR | K_ALU_RI | K_CMPJ_RR | K_CMPJ_RI => {
            matches!(
                op.x & 63,
                A_ADD | A_SUB | A_AND | A_OR | A_XOR | A_CMP | A_TEST
            )
        }
        _ => false,
    }
}

fn guarded_memory(op: &FastOp) -> bool {
    matches!(
        op.kind,
        fast::K_MOV_RM
            | fast::K_MOVZX_RM
            | fast::K_MOVSX_RM
            | fast::K_MOV_MR
            | fast::K_MOV_MI
            | fast::K_ALU_RM
            | fast::K_CMPJ_RM
            | fast::K_ALU_MI
            | fast::K_ALU_MR
    )
}

/// The read and its guard must stay live. Only admit these forms as a
/// complete, dynamic comparison tail whose branch consumes the flags.
fn memory_comparison(p: &Prep) -> bool {
    use fast::*;
    let op = &p.ops[0];
    p.k == 2
        && matches!(p.term, Term::Jcc { cc: 1..=16, .. })
        && matches!(op.x & 63, A_CMP | A_TEST)
        && matches!(op.w, 8 | 16 | 32 | 64)
        && op.base <= RNONE
        && op.index <= RNONE
        && match op.kind {
            K_CMPJ_RM => op.r0 < 16,
            K_ALU_MR => op.r1 < 16,
            K_ALU_MI => true,
            _ => false,
        }
}

fn region_body(p: &Prep) -> bool {
    memory_comparison(p)
        || (matches!(p.term, Term::Jmp(_) | Term::Jcc { .. } | Term::Ret)
            && p.ops[..p.k - 1].iter().all(joinable))
}

/// A fixed frame adjustment can stay at its original slot inside a
/// region. Keep it outside region_op: it must end the simplifier's run,
/// retain any flags and invalidate register facts before the next run.
/// No register-dependent stack pivots or implicit stack accesses.
fn joinable(op: &FastOp) -> bool {
    use fast::*;
    region_op(op)
        || (op.w == 64
            && op.r0 == 4
            && match op.kind {
                K_ALU_RI => matches!(op.x, A_ADD | A_SUB),
                K_LEA => op.base == 4 && op.index == RNONE,
                _ => false,
            })
}

/// A successor already admitted by region_body may spend one extra
/// slot loading or copying the value it tests. Keep unrelated work
/// shared, even when a nearby branch happens to have the same shape.
fn short_comparison(p: &Prep) -> bool {
    use fast::*;
    match &p.ops[..p.k - 1] {
        [cmp] => matches!(cmp.kind, K_CMPJ_RR | K_CMPJ_RI) || memory_comparison(p),
        [value, cmp] => {
            matches!(
                value.kind,
                K_MOV_RM | K_MOVSX_RM | K_MOVZX_RM | K_MOV_RR | K_MOVSX_RR | K_MOVZX_RR
            ) && matches!(cmp.kind, K_CMPJ_RR | K_CMPJ_RI)
                && inputs(cmp) & (1 << value.r0) != 0
        }
        _ => false,
    }
}

/// Each access stays at its exact guest slot. The guard can leave before
/// a load or store, so earlier writes must remain observable and no
/// operation can move across it. The side exit refunds the unexecuted debit.
fn region_op(op: &FastOp) -> bool {
    use fast::*;
    if pure(op) {
        return true;
    }
    if op.base > RNONE || op.index > RNONE {
        return false;
    }
    // Ordinary MOV stores never change register facts. Never forward a
    // stored value to a later load, even at the same address.
    if matches!(op.kind, K_MOV_MR | K_MOV_MI) {
        return matches!(op.w, 8 | 16 | 32 | 64) && (op.kind == K_MOV_MI || op.r1 < 16);
    }
    if !matches!(op.w, 32 | 64) || op.r0 >= 16 || op.r0 == 4 {
        return false;
    }
    match op.kind {
        K_MOV_RM => true,
        K_ALU_RM => matches!(op.x & 63, A_ADD | A_SUB | A_AND | A_OR | A_XOR),
        K_MOVZX_RM => matches!(op.x & 63, 8 | 16),
        K_MOVSX_RM => matches!(op.x & 63, 8 | 16 | 32),
        _ => false,
    }
}

/// With lazy ABI widths, a standalone forward edge omits a width store
/// if the next block overwrites that register before any ABI reader.
/// A guard inside that successor must see the same metadata. Mark each
/// entry so the emitter keeps its range checks independent. Track which
/// full-width writes would already have reached Cpu at previous edges and
/// which have executed in the current original block. Only joined blocks
/// use this temporary table. No additional data is serialized.
#[derive(Clone, Default)]
pub(super) struct GuardPlan {
    pub(super) defer: [u16; BLK_MAX_INSNS],
    pub(super) starts: u32,
    pub(super) decision: Option<Decision>,
    /// Initially the standalone live-out set at each removed jump. After
    /// finish_flags, extra demands at guards and any unavoidable edge stores.
    pub(super) flags: [u8; BLK_MAX_INSNS],
    materialized: u16,
    current: u16,
}

impl GuardPlan {
    fn enter(&mut self, p: &Prep, q: &Prep, first: bool) {
        const { assert!(BLK_MAX_INSNS <= u32::BITS as usize) }
        self.starts |= 1 << p.k;
        self.flags[p.k - 1] = p.live_out;
        let write = |op: &FastOp| {
            if writes(op) {
                1u16 << op.r0
            } else {
                0
            }
        };
        // All admitted writers, including the guarded loads, are full
        // writes for ABI purposes. Use the original successor definitions
        // even if the region later proves a repeated write redundant.
        if first {
            self.current = p.ops[..p.k - 1].iter().map(write).fold(0, |a, b| a | b);
        }
        let kill = p.edge.kill[0];
        self.materialized |= self.current & !kill;
        self.current = 0;
        for (i, op) in q.ops[..q.k - 1].iter().enumerate() {
            if guarded_memory(op) {
                self.defer[p.k + i] = kill & !(self.materialized | self.current);
            }
            self.current |= write(op);
        }
    }

    /// A later block can kill flags the standalone emitter had already
    /// published. Keep those values available to intervening side exits.
    /// Where the value reaches the last guard, only its cold exit needs a
    /// store. Otherwise preserve the original publication before clobbering.
    fn finish_flags(&mut self, p: &Prep) {
        let mut standalone = p.live_out;
        let mut last_guard: Option<usize> = None;
        let mut clobbered = 0;
        for k in (0..p.k).rev() {
            let op = &p.ops[k];
            if (self.starts >> 1) & (1 << k) != 0 {
                debug_assert_eq!(op.kind, fast::K_NOP);
                standalone = self.flags[k];
                self.flags[k] = 0;
                if let Some(last) = last_guard {
                    self.flags[last] |= standalone & !clobbered;
                    self.flags[k] = standalone & clobbered;
                }
            }
            let (read, kill) = op_flags(op);
            standalone = (standalone & !kill) | read;
            if last_guard.is_some() {
                clobbered |= kill;
            }
            if guarded_memory(op) {
                // A memory ALU instruction guards before defining flags.
                self.flags[k] |= standalone;
                last_guard.get_or_insert(k);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Decision {
    pub(super) slot: usize,
    pub(super) kill: u16,
    /// ARM condition under which the second comparison must run.
    pub(super) condition: u32,
    /// Flags to select when the first branch already decided the result.
    pub(super) nzcv: u32,
    /// None selects the guest register in the second comparison.
    pub(super) immediate: Option<u32>,
}

/// Forward edges are uncharged only in light mode. Full accounting
/// would need an extra conditional debit on the critical path. Neither
/// successor may observe the first comparison's flags. Both edges must
/// also agree on every pending argument-width write.
fn decision_head(p: &Prep) -> bool {
    use fast::*;
    if !super::budget_light_enabled()
        || p.k < 2
        || p.k + 2 > BLK_MAX_INSNS
        || p.live_out != 0
        || !matches!(p.term, Term::Jcc {cc: 1..=10 | 13..=16, target, fall, ..} if target > fall)
    {
        return false;
    }
    let split = p.edge.kill[0] ^ p.edge.kill[1];
    if split != 0
        && p.ops[..p.k - 2]
            .iter()
            .any(|op| writes(op) && (op.r0 >= 16 || split & (1 << op.r0) != 0))
    {
        return false;
    }
    let cmp = p.ops[p.k - 2];
    (matches!(cmp.kind, K_CMPJ_RR | K_CMPJ_RI)
        && matches!(cmp.x & 63, A_CMP | A_TEST)
        && p.ops[..p.k - 1].iter().all(joinable))
        || memory_comparison(p)
}

/// Admit only a shared exit and a register-only comparison that CCMP
/// can encode directly. Keep the independent entry and both successors.
/// The second comparison may neither fault nor publish any flags.
fn decision_tail(p: &Prep, q: &Prep) -> Option<Decision> {
    use super::translate::{compare_condition, Cond};
    let Term::Jcc {
        cc: first,
        target,
        fall,
        ..
    } = p.term
    else {
        return None;
    };
    let Term::Jcc {
        cc,
        target: dst,
        fall: end,
        ..
    } = q.term
    else {
        return None;
    };
    let cmp = q.ops[0];
    if q.k != 2
        || q.live_out != 0
        || cmp.ip != fall
        || end <= fall
        || dst < end
        || !matches!(cc,1..=10|13..=16)
        || !matches!(cmp.w, 32 | 64)
        || !pure(&cmp)
    {
        return None;
    }
    let Cond::Host(cond) = compare_condition(p.ops[p.k - 2].x & 63 == A_TEST, first) else {
        return None;
    };
    let immediate = match (cmp.kind, cmp.x & 63) {
        (fast::K_CMPJ_RR, A_CMP) => None,
        (fast::K_CMPJ_RI, A_CMP) if cmp.imm <= 31 => Some(cmp.imm as u32),
        // TEST r,r and CMP r,0 agree on every non-parity condition.
        (fast::K_CMPJ_RR, A_TEST) if cmp.r0 == cmp.r1 => Some(0),
        _ => return None,
    };
    let taken = if target == dst {
        cc
    } else if target == end {
        ((cc - 1) ^ 1) + 1
    } else {
        return None;
    };
    // Pick NZCV for a true x86 condition after SUB (C is inverse borrow).
    let nzcv = match taken {
        1 => 1,      // overflow
        4 | 8 => 2,  // no borrow and a nonzero result
        5 | 15 => 4, // equal
        9 | 13 => 8, // negative without overflow
        2 | 3 | 6 | 7 | 10 | 14 | 16 => 0,
        _ => return None,
    };
    Some(Decision {
        slot: p.k - 1,
        kill: p.edge.kill[0],
        condition: cond ^ 1,
        nzcv,
        immediate,
    })
}

fn end_ip(p: &Prep) -> Option<u64> {
    let end = p.ops[p.k - 1];
    end.ip.checked_add(end.len as u64)
}

/// The domain is supplied by the owner of the mapped PE and is covered by its
/// cache identity. Never infer permission to read a jump target from the branch.
unsafe fn join(
    bc: *mut BlockCache,
    p: &mut Prep,
    text: &[(usize, usize)],
    factory: &mut iced_x86::InstructionInfoFactory,
    stats: &mut OptStats<u8>,
    guards: &mut GuardPlan,
) {
    if !budget_backedge_enabled()
        || p.host
        || p.target_host
        || !match p.term {
            Term::Jmp(_) => p.ops[..p.k - 1].iter().all(joinable),
            Term::Jcc { .. } => decision_head(p),
            _ => false,
        }
    {
        return;
    }
    let root = p.ops[0].ip;
    let mapped = to_mapped_addr(root);
    let Some(&(_, hi)) = text.iter().find(|&&(lo, hi)| (lo..hi).contains(&mapped)) else {
        return;
    };
    let Some(limit) = root.checked_add((hi - mapped) as u64) else {
        return;
    };
    let max_len = BLK_MAX_INSNS.min(p.k + MAX_CLONED_OPS);
    // An unprofitable speculative tail must not introduce dependencies on host
    // hooks that the final region never consults.
    let assumption_count = || RESOLVE_REC.with(|r| r.borrow().as_ref().map_or(0, Vec::len));
    let mut accepted = assumption_count();
    for _ in 1..MAX_BLOCKS {
        let t = match p.term {
            Term::Jmp(t) => t,
            Term::Jcc { fall, .. } if stats.joins == 0 => fall,
            _ => break,
        };
        // A forward edge has no budget exit. Backward edges, overlaps and wraps
        // must retain their original budget check and exact restart point.
        if p.target_host || p.k == max_len || !end_ip(p).is_some_and(|end| end <= t) || t >= limit {
            break;
        }
        let addr = to_mapped_addr(t);
        let span = BLK_MAX_INSNS * 15;
        if addr != mapped + (t - root) as usize
            || hi - addr < span
            || !win32_rt::kernel32::memory::is_speculative_read_safe(addr, span)
            || mem::jit_overlaps(mapped, addr + span)
        {
            break;
        }
        // prep_block_with records host resolution in RESOLVE_REC, including the
        // internal entry. A later hook on that address invalidates the whole region.
        let Some(q) = (unsafe { prep_block_with(bc, t, factory) }) else {
            break;
        };
        if q.host || q.k + p.k > max_len || !region_body(&q) || q.target_host {
            break;
        }
        if matches!(p.term, Term::Jcc { .. }) {
            let Some(decision) = decision_tail(p, &q) else {
                break;
            };
            // Preserve the first Jcc as a flag reader. Its guest slot emits
            // CCMP, consuming the next comparison without moving a guard.
            guards.decision = Some(decision);
            stats.forward_slots = p.k as u8;
            stats.joins = 1;
            stats.decisions = 1;
            p.ops[p.k..p.k + q.k].copy_from_slice(&q.ops[..q.k]);
            p.wr[p.k..p.k + q.k].copy_from_slice(&q.wr[..q.k]);
            p.k += q.k;
            p.term = q.term;
            p.edge = q.edge;
            p.live_out = q.live_out;
            accepted = assumption_count();
            break;
        }
        // term_tests_budget compares against the region's entry. Do not move the
        // source of a backedge past its destination and change that comparison.
        if matches!(q.term, Term::Jmp(dst) | Term::Jcc { target: dst, .. } if dst > root && dst <= t)
        {
            break;
        }
        // Share conditional backedges by default. A small tail which closes a
        // simplified loop at its own entry saves a taken branch on every trip.
        // Interior entries still link to the shared tail, bounding duplication
        // to one additional copy per loop header.
        let closes_loop = matches!(q.term, Term::Jcc { target, .. } if target == root)
            && (stats.removed != 0 || stats.branches != 0)
            && q.k <= 4;
        if !closes_loop && matches!(q.term, Term::Jcc { target, .. } if target <= t) {
            break;
        }
        let mut candidate = p.clone();
        candidate.ops[p.k - 1].kind = fast::K_NOP;
        candidate.ops[p.k..p.k + q.k].copy_from_slice(&q.ops[..q.k]);
        candidate.wr[p.k..p.k + q.k].copy_from_slice(&q.wr[..q.k]);
        candidate.k += q.k;
        candidate.term = q.term;
        candidate.target_host = q.target_host;
        candidate.edge = q.edge;
        candidate.live_out = q.live_out;
        let mut delta = OptStats::default();
        // A future successor may introduce a guard after flags have been
        // clobbered. Keep the values published at every original jump until
        // the final guard locations are known.
        let mut published = guards.flags;
        published[p.k - 1] = p.live_out;
        simplify_runs(&mut candidate, &mut delta, &published);
        // Values from a predecessor can prove the next conditional even if
        // the independently compiled entry still needs both successors.
        unsafe { fold_branch(bc, &mut candidate, &mut delta) };
        if delta.branches != 0 && candidate.live_out == 0 {
            simplify_runs(&mut candidate, &mut delta, &published);
        }

        // Keep both dynamic exits, the independent entry and any read
        // and guard, even when the successful path can share state.
        let comparison = matches!(candidate.term, Term::Jcc { .. }) && short_comparison(&q);
        // Charge a second link for Jcc and a return dispatch for RET. Permit
        // short jump trampolines and comparisons. Require other clones to
        // remove work before accepting their extra code. A proved branch
        // also eliminates the second link even if an eager flag store
        // has to remain for a later side exit.
        let extra = match candidate.term {
            Term::Jmp(_) => 0,
            Term::Jcc { .. } => 1,
            _ => 2,
        };
        let cloned = q.ops[..q.k - 1]
            .iter()
            .filter(|op| op.kind != fast::K_NOP)
            .count();
        let profitable = |removed: u8| {
            if closes_loop {
                return stats.removed != 0 || removed != 0;
            }
            comparison
                || (cloned + extra <= usize::from(removed) + 2
                    && (removed != 0 || delta.branches != 0 || (extra == 0 && cloned <= 1)))
        };
        if !profitable(delta.removed) {
            if stats.branches == 0 {
                break;
            }
            // A folded Jcc can retain an eager flag store provisionally.
            // Price the region as if it ended here, without deleting any
            // values a further extension could expose at a new guard.
            let mut end = candidate.clone();
            let mut plan = guards.clone();
            plan.enter(p, &q, stats.joins == 0);
            plan.finish_flags(&end);
            let mut cost = delta;
            simplify_runs(&mut end, &mut cost, &plan.flags);
            if !profitable(cost.removed) {
                break;
            }
        }
        guards.enter(p, &q, stats.joins == 0);
        stats.forward_slots = p.k as u8;
        stats.removed += delta.removed;
        stats.folded += delta.folded;
        stats.branches += delta.branches;
        stats.joins += 1;
        *p = candidate;
        accepted = assumption_count();
    }
    RESOLVE_REC.with(|r| {
        if let Some(a) = r.borrow_mut().as_mut() {
            a.truncate(accepted);
        }
    });
    stats.regions = u8::from(stats.joins != 0);
    if stats.joins != 0 && guards.decision.is_none() {
        guards.finish_flags(p);
        // Drop provisional demands that no guard can observe.
        simplify_runs(p, stats, &guards.flags);
    }
}

fn mask(w: u8) -> u64 {
    debug_assert!(matches!(w, 8 | 16 | 32 | 64));
    u64::MAX >> (64 - w)
}

fn single_move(v: u64, w: u8) -> bool {
    // MOVZ or MOVN, including negative constants represented by a 32-bit write.
    let fits = |x: u64| {
        let s = x.trailing_zeros() & 48;
        (x >> s) <= 0xffff
    };
    fits(v) || fits(!v & mask(w))
}

fn writes(op: &FastOp) -> bool {
    use fast::*;
    matches!(
        op.kind,
        K_MOV_RR
            | K_MOV_RI
            | K_MOVZX_RR
            | K_MOVSX_RR
            | K_LEA
            | K_INC_R
            | K_DEC_R
            | K_NEG_R
            | K_NOT_R
            | K_BSWAP_R
            | K_SHIFT_RI
            | K_MOV_RM
            | K_MOVZX_RM
            | K_MOVSX_RM
    ) || (matches!(op.kind, K_ALU_RR | K_ALU_RI | K_ALU_RM) && !matches!(op.x & 63, A_CMP | A_TEST))
}

fn inputs(op: &FastOp) -> u16 {
    use fast::*;
    match op.kind {
        K_MOV_RI | K_NOP => 0,
        K_MOV_RR | K_MOVZX_RR | K_MOVSX_RR => 1 << op.r1,
        K_LEA => {
            let bit = |r| if r == RNONE { 0 } else { 1u16 << r };
            bit(op.base) | bit(op.index)
        }
        K_ALU_RR | K_CMPJ_RR => (1 << op.r0) | (1 << op.r1),
        _ => 1 << op.r0,
    }
}

/// A guard observes all state before its memory access. Only the successful
/// path can define a loaded value or publish a store. Neither
/// backward pass may elide a definition visible on the guard's side exit.
/// A 32-bit write zeroes the high half, so even MOV r32,r32 cannot just disappear.
fn simplify(
    ops: &mut [FastOp],
    wr: &mut [u16],
    mut live: u8,
    stats: &mut OptStats<u8>,
    published: &[u8],
) {
    use fast::*;
    if ops.len() < 2 {
        return;
    }
    let mut flags_needed = [true; BLK_MAX_INSNS];
    for (i, op) in ops.iter().enumerate().rev() {
        if guarded_memory(op) {
            live = FALL;
            continue;
        }
        if op.kind == K_NOP {
            live |= published.get(i).copied().unwrap_or(0);
            continue;
        }
        let (reads, kills) = op_flags(op);
        flags_needed[i] = live & kills != 0;
        live = (live & !kills) | reads;
    }
    let mut known = facts::Values::new();
    for (i, op) in ops.iter_mut().enumerate() {
        if !writes(op) {
            continue;
        }
        let (value, repeated) = known.assign(op, i);
        if guarded_memory(op) {
            continue;
        }
        if !flags_needed[i] && repeated {
            op.kind = K_NOP;
            wr[i] = 0;
            stats.removed += 1;
            continue;
        }
        if op.kind != K_MOV_RI && !flags_needed[i] {
            if let Some(v) = value.filter(|&v| single_move(v, op.w)) {
                op.kind = K_MOV_RI;
                op.imm = v;
                op.x = 0;
                stats.folded += 1;
            }
        }
    }
    let mut used = u16::MAX;
    for (i, op) in ops.iter_mut().enumerate().rev() {
        if guarded_memory(op) {
            used = u16::MAX;
            continue;
        }
        if op.kind == K_NOP {
            continue;
        }
        let dst = 1u16 << op.r0;
        let defines = writes(op);
        if !flags_needed[i] && (!defines || used & dst == 0) {
            op.kind = K_NOP;
            wr[i] = 0;
            stats.removed += 1;
            continue;
        }
        if defines {
            used &= !dst;
        }
        used |= inputs(op);
    }
}

fn simplify_runs(p: &mut Prep, stats: &mut OptStats<u8>, published: &[u8]) {
    let mut start = 0;
    for i in 0..=p.k {
        if i == p.k || !region_op(&p.ops[i]) {
            // At an unconditional forward transfer, use the liveness proof already
            // used by the emitter. Keep all flags observable at unsupported operations,
            // conditional edges, faults, host calls and possible budget exits.
            let live = if i + 1 == p.k
                && !p.target_host
                && matches!(p.term, Term::Jmp(t) if t > p.ops[0].ip)
            {
                p.live_out
            } else {
                FALL
            };
            simplify(
                &mut p.ops[start..i],
                &mut p.wr[start..i],
                live,
                stats,
                published.get(start..i).unwrap_or_default(),
            );
            start = i + 1;
        }
    }
}

/// A branch may consume an earlier producer across flag-neutral register
/// operations. Stop at any unknown effect or intervening fault boundary.
unsafe fn fold_branch(bc: *mut BlockCache, p: &mut Prep, stats: &mut OptStats<u8>) {
    use fast::*;
    let Term::Jcc {
        cc, target, fall, ..
    } = p.term
    else {
        return;
    };
    if p.k < 2 || p.host || p.target_host || target <= p.ops[0].ip || !(1..=16).contains(&cc) {
        return;
    }
    // A partial writer can be transparent to this condition (INC
    // before JB). A mixed condition such as JBE still needs one
    // producer that supplies every flag it reads.
    let needed = super::cc_reads(cc);
    let Some(i) = p.ops[..p.k - 1]
        .iter()
        .rposition(|op| !pure(op) || op_flags(op).1 & needed != 0)
    else {
        return;
    };
    let producer = p.ops[i];
    let (reads, kills) = op_flags(&producer);
    if !region_op(&producer) || reads != 0 || kills & needed != needed {
        return;
    }
    let Some(taken) = facts::predicate(&p.ops[..i], &producer, cc) else {
        return;
    };
    let dst = if taken { target } else { fall };
    if dst == 0 || super::is_chkstk(dst) || unsafe { resolved_host(bc, dst) } {
        return;
    }
    let edge = usize::from(!taken);
    p.live_out = published_flags(p, edge, i, needed);
    p.edge.live = [p.live_out; 2];
    p.edge.kill = [p.edge.kill[edge]; 2];
    p.term = Term::Jmp(dst);
    p.ops[p.k - 1].kind = K_JMP;
    p.ops[p.k - 1].imm = dst;
    // Only a pure comparison may disappear here. An arithmetic instruction
    // also defines its destination. A guarded input must still be read.
    if p.live_out == 0 && pure(&producer) && !writes(&producer) {
        p.ops[i].kind = K_NOP;
        stats.removed += 1;
    }
    stats.branches += 1;
}

/// Include stores performed *before* the old Jcc chose an edge. A guard
/// in the successor can expose them even if a later operation on the
/// successful path would overwrite all flags.
fn published_flags(p: &Prep, edge: usize, producer: usize, needed: u8) -> u8 {
    use super::{FC, FP};
    use fast::*;
    let mut selected = if p.lazy {
        p.edge.live[edge]
    } else {
        p.live_out
    };
    let demanded = p.live_out | needed;
    let tail = &p.ops[producer..p.k - 1];
    // The last producer also supplies parity, unless an intervening
    // INC or DEC wrote it while passing an earlier carry to JB/JAE.
    let last = tail
        .iter()
        .rposition(|op| op_flags(op).1 & FP != 0)
        .unwrap();
    let op = &tail[last];
    if op.kind == K_SHIFT_RI {
        // shift_flags writes directly to Cpu, including the Jcc input.
        return selected | demanded;
    }
    if matches!(op.kind, K_INC_R | K_DEC_R) {
        // incdec saves a live carry before changing NZCV.
        selected |= demanded & FC;
    }
    // Reading parity flushes even a deferred value. Comparisons use
    // a temporary and NEG never defers. Keep the whitelist in sync
    // with Tr::pf_defer for the remaining full-width results.
    let deferred = p.lazy
        && writes(op)
        && op.kind != K_NEG_R
        && p.ops[producer + last + 1..p.k]
            .iter()
            .all(|o| super::lazy::pf_keeps(o, op.r0));
    if !deferred || needed & FP != 0 {
        selected |= demanded & FP;
    }
    selected
}

pub(super) unsafe fn optimize(
    bc: *mut BlockCache,
    p: &mut Prep,
    text: &[(usize, usize)],
    factory: &mut iced_x86::InstructionInfoFactory,
    guards: &mut GuardPlan,
) -> OptStats<u8> {
    let mut stats = OptStats::default();
    simplify_runs(p, &mut stats, &[]);
    // SAFETY: both passes borrow the caller's cache sequentially. Any
    // references into the decode arena are copied before the next lookup.
    unsafe {
        fold_branch(bc, p, &mut stats);
        if stats.branches != 0 && p.live_out == 0 {
            // Once the selected edge no longer observes the flags, the
            // producer may become a move or an overwritten definition.
            simplify_runs(p, &mut stats, &[]);
        }
        join(bc, p, text, factory, &mut stats, guards);
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emu::fast::*;
    use crate::emu::jit::{self, TestKnobs};
    use crate::emu::Cpu;

    #[test]
    fn register_runs_preserve_state_at_every_guard_and_exit() {
        let mut seed = 0xa4ed_2be5_95e4_83f7u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut stats = OptStats::default();
        let mut bytes = [0u8; 24];
        let mut guards = 0;
        let mut stores = 0;
        let mut arithmetic_reads = 0;
        for trial in 0..81920 {
            let mut a = Cpu::new_zeroed();
            let mut b = Cpu::new_zeroed();
            for i in 0..16 {
                a.gpr[i] = next();
                a.last_bits[i] = [8, 16, 32, 64][(next() & 3) as usize];
            }
            a.gpr[15] = bytes.as_mut_ptr() as u64;
            b.gpr = a.gpr;
            b.last_bits = a.last_bits;
            a.jx.lb_on = 1;
            b.jx.lb_on = 1;
            a.cf = true;
            b.cf = true;
            let mut ops = [FastOp::default(); BLK_MAX_INSNS];
            let n = 2 + next() as usize % (BLK_MAX_INSNS - 1);
            let ops = &mut ops[..n];
            for op in &mut *ops {
                op.r0 = (next() % 4) as u8;
                op.r1 = (next() % 4) as u8;
                let kinds = [
                    K_MOV_RI, K_MOV_RR, K_ALU_RR, K_ALU_RI, K_MOV_RI, K_MOVSX_RR, K_MOVZX_RR,
                    K_LEA, K_MOV_RI, K_SHIFT_RI, K_INC_R, K_DEC_R, K_NEG_R, K_NOT_R, K_BSWAP_R,
                    K_MOV_RM, K_MOVZX_RM, K_MOVSX_RM, K_MOV_MR, K_MOV_MI, K_ALU_RM,
                ];
                let limit = match trial {
                    0..4096 => 4,
                    4096..32768 => kinds.len() - 6,
                    32768..49152 => kinds.len() - 3,
                    49152..65536 => kinds.len() - 1,
                    _ => kinds.len(),
                };
                op.kind = kinds[next() as usize % limit];
                op.w = if next() & 1 == 0 { 32 } else { 64 };
                op.x = (next() % 7) as u8;
                op.imm = [next(), next() & 0xffff, 0, !0, u32::MAX as u64, 1]
                    [(next() % 6) as usize]
                    & mask(op.w);
                match op.kind {
                    K_ALU_RM => {
                        op.x = [A_ADD, A_SUB, A_AND, A_OR, A_XOR][next() as usize % 5];
                        arithmetic_reads += 1;
                    }
                    K_MOV_MR | K_MOV_MI => op.w = [8, 16, 32, 64][next() as usize & 3],
                    K_MOVZX_RR | K_MOVZX_RM => op.x = [8, 16][next() as usize & 1],
                    K_MOVSX_RR | K_MOVSX_RM => op.x = [8, 16, 32][next() as usize % 3],
                    K_LEA => {
                        let regs = [0, 1, 2, 3, 4, RNONE];
                        op.base = regs[next() as usize % regs.len()];
                        op.index = regs[next() as usize % regs.len()];
                        op.disp = next() as i32 as i64;
                        op.x = ((next() & 3) << 6) as u8;
                    }
                    K_SHIFT_RI => {
                        op.x = [SHIFT_SHL, SHIFT_SHR, SHIFT_SAR][next() as usize % 3];
                        op.imm = 1 + next() % (u64::from(op.w) - 1);
                    }
                    _ => {}
                }
                if guarded_memory(op) {
                    op.base = 15;
                    op.index = RNONE;
                    op.disp = (next() & 15) as i64;
                }
                assert!(region_op(op));
            }
            let mut original = [FastOp::default(); BLK_MAX_INSNS];
            original[..n].copy_from_slice(ops);
            let mut delta = OptStats::default();
            simplify(ops, &mut [0; BLK_MAX_INSNS], FALL, &mut delta, &[]);
            stats.add(delta);
            let mut values = facts::Values::new();
            let same = |a: &Cpu, b: &Cpu, slot: usize| {
                assert_eq!(a.gpr, b.gpr, "registers at trial {trial} slot {slot}");
                assert_eq!(
                    a.last_bits, b.last_bits,
                    "argument widths at trial {trial} slot {slot}"
                );
                let flags = |c: &Cpu| (c.sf, c.zf, c.cf, c.of, c.pfv);
                assert_eq!(flags(a), flags(b), "flags at trial {trial} slot {slot}");
            };
            for (slot, (op, optimized)) in original.iter().zip(ops).enumerate() {
                if guarded_memory(op) {
                    // Any access can exit before it executes. Let a later
                    // load observe either our store or a concurrent update.
                    same(&a, &b, slot);
                    guards += 1;
                    assert_eq!(op.kind, optimized.kind);
                    if matches!(op.kind, K_MOV_MR | K_MOV_MI) {
                        stores += 1;
                        let original = bytes;
                        unsafe { fast::exec(&mut a, op) };
                        let expected = bytes;
                        bytes = original;
                        unsafe { fast::exec(&mut b, optimized) };
                        assert_eq!(bytes, expected, "store at {slot} in trial {trial}");
                        continue;
                    }
                    if trial < 49152 || next() & 1 != 0 {
                        let i = op.disp as usize;
                        bytes[i..i + 8].copy_from_slice(&next().to_le_bytes());
                    }
                }
                unsafe {
                    fast::exec(&mut a, op);
                    fast::exec(&mut b, optimized);
                }
                if writes(op) {
                    values.assign(op, slot);
                    values.check(&a.gpr[..4]);
                }
            }
            same(&a, &b, n);
        }
        assert!(guards > 48_000, "{guards}");
        assert!(stores > 16_000, "{stores}");
        assert!(arithmetic_reads > 12_000, "{arithmetic_reads}");
        assert!(stats.folded > 1000 && stats.removed > 1000, "{stats:?}");
    }

    #[test]
    fn address_operands_stay_live_and_dynamic_or_partial_forms_end_runs() {
        let lea = FastOp {
            kind: K_LEA,
            w: 64,
            r0: 7,
            base: 3,
            index: 8,
            x: 3 << 6,
            disp: -1,
            ..FastOp::default()
        };
        let mut known = facts::Values::new();
        for (r0, imm) in [(3, u64::MAX), (8, 2)] {
            known.assign(
                &FastOp {
                    kind: K_MOV_RI,
                    r0,
                    imm,
                    w: 64,
                    ..FastOp::default()
                },
                r0 as usize,
            );
        }
        assert_eq!(inputs(&lea), (1 << 3) | (1 << 8));
        assert_eq!(known.assign(&lea, 9).0, Some(14));
        for op in [
            FastOp {
                base: B_GS | 3,
                ..lea
            },
            FastOp {
                base: B_ADDR32 | 3,
                ..lea
            },
            FastOp {
                index: RNONE + 1,
                ..lea
            },
            FastOp { w: 16, ..lea },
            FastOp { r0: 4, ..lea },
            FastOp {
                kind: K_SHIFT_RCL,
                x: SHIFT_SHL,
                ..lea
            },
            FastOp {
                kind: K_SHIFT_RI,
                x: SHIFT_SHR,
                imm: 0,
                ..lea
            },
            FastOp {
                kind: K_SHIFT_RI,
                x: SHIFT_SHR,
                imm: 32,
                w: 32,
                ..lea
            },
            FastOp {
                kind: K_MOVSX_RR,
                r1: 0x81,
                x: 8,
                ..lea
            },
            FastOp {
                kind: K_MOVZX_RR,
                r1: 2,
                x: 32,
                ..lea
            },
            FastOp {
                kind: K_CMPJ_RR,
                x: A_TEST,
                w: 8,
                r0: 0x80,
                r1: 0,
                ..lea
            },
            FastOp {
                kind: K_CMPJ_RR,
                x: A_CMP,
                w: 8,
                r0: 0,
                r1: 0x81,
                ..lea
            },
            FastOp {
                kind: K_ALU_RI,
                x: A_ADD,
                w: 16,
                r0: 0,
                ..lea
            },
        ] {
            assert!(!pure(&op));
        }
    }

    fn build(bytes: &[u8], len: usize, budget: bool) -> (Prep, OptStats<u8>) {
        let mut mem = [0xccu8; 1024];
        mem[..bytes.len()].copy_from_slice(bytes);
        let ip = mem.as_ptr() as usize;
        let mut bc = Box::new(BlockCache::new());
        let mut f = iced_x86::InstructionInfoFactory::new();
        jit::test_set_knobs(TestKnobs {
            budget_be: Some(budget),
            ..TestKnobs::NONE
        });
        let mut p = unsafe { prep_block_with(&mut *bc, ip as u64, &mut f) }.unwrap();
        let stats = unsafe {
            optimize(
                &mut *bc,
                &mut p,
                &[(ip, ip + len)],
                &mut f,
                &mut GuardPlan::default(),
            )
        };
        jit::test_set_knobs(TestKnobs::NONE);
        (p, stats)
    }

    #[test]
    fn constant_condition_folding_keeps_both_edge_semantics() {
        // MOV eax, a / CMP eax, b / Jcc +1 / RET / RET. Check all predicates
        // against independent arithmetic, including signed overflow and parity.
        for (a, b) in [
            (0u32, 0u32),
            (0, 1),
            (0x8000_0000, 1),
            (0x7fff_ffff, 0xffff_ffff),
            (3, 1),
        ] {
            let d = a.wrapping_sub(b);
            let c = a < b;
            let z = d == 0;
            let s = d >> 31 != 0;
            let o = ((a ^ b) & (a ^ d)) >> 31 != 0;
            let even = (d as u8).count_ones() & 1 == 0;
            for (cc, taken) in [
                o,
                !o,
                c,
                !c,
                z,
                !z,
                c || z,
                !c && !z,
                s,
                !s,
                even,
                !even,
                s != o,
                s == o,
                z || s != o,
                !z && s == o,
            ]
            .into_iter()
            .enumerate()
            {
                let mut code = vec![0xb8];
                code.extend(a.to_le_bytes());
                code.push(0x3d);
                code.extend(b.to_le_bytes());
                code.extend([0x70 + cc as u8, 1, 0xc3, 0xc3]);
                let (p, stats) = build(&code, 1024, true);
                assert_eq!(stats.branches, 1, "{code:x?}");
                let expected = p.ops[0].ip + 12 + u64::from(taken);
                assert!(matches!(p.term, Term::Jmp(t) if t == expected), "{code:x?}");
            }
        }
        let (p, stats) = build(&[0x48, 0x39, 0xc9, 0x75, 1, 0xc3, 0xc3], 1024, true);
        assert_eq!(stats.branches, 1);
        assert!(matches!(p.term, Term::Jmp(t) if t==p.ops[0].ip+5));
        for code in [
            &[0x85, 0xc9, 0x74, 1, 0xc3, 0xc3][..], // unknown input
            &[0x39, 0xc9, 0x74, 0xfc],              // would remove a backedge
            &[
                0xb8, 0, 0, 0, 0, 0x89, 0xc8, 0x85, 0xc0, 0x74, 1, 0xc3, 0xc3,
            ], // clobber
            &[
                0xb8, 0, 0, 0, 0, 0x65, 0x8b, 0x0a, 0x85, 0xc0, 0x74, 1, 0xc3, 0xc3,
            ], // GS-relative access ends the proof
        ] {
            assert_eq!(build(code, 1024, true).1.branches, 0, "{code:x?}");
        }
    }

    #[test]
    fn arithmetic_branches_keep_the_value_and_use_the_producers_inputs() {
        for (body, cc, expected) in [
            (&[0x31, 0xc0][..], 0x74, Some(true)),    // xor eax,eax / jz
            (&[0x29, 0xc0], 0x72, Some(false)),       // sub eax,eax / jc
            (&[0x83, 0xe0, 0x7f], 0x78, Some(false)), // and eax,127 / js
            (&[0x83, 0xc8, 1], 0x74, Some(false)),    // or eax,1 / jz
            (&[0xb8, 1, 0, 0, 0, 0xf7, 0xd8], 0x72, Some(true)), // neg eax / jc
            (
                &[0xb8, 0xff, 0xff, 0xff, 0x7f, 0x83, 0xc0, 1, 0x89, 0xc8],
                0x70,
                Some(true),
            ),
            (
                &[0x48, 0xc7, 0xc0, 255, 255, 255, 255, 0x48, 0x83, 0xc0, 1],
                0x72,
                Some(true),
            ),
            (&[0x0f, 0xb6, 0xc3, 0x01, 0xc0], 0x72, Some(false)), // add eax,eax / jc
            (&[0x31, 0xc0, 0x23, 0x02], 0x74, Some(true)),        // and eax,[rdx] / jz
            (&[0x31, 0xc0, 0x89, 0xc8], 0x74, Some(true)),        // MOV preserves ZF
            (&[0x31, 0xc0, 0x89, 0x02], 0x74, None),              // intervening fault boundary
            (&[0x31, 0xc0, 0x11, 0xc8], 0x74, None),              // ADC
            (&[0x01, 0xc0], 0x72, None),                          // carry varies
            (&[0x09, 0xc0], 0x74, None),                          // zero varies
            (&[0x83, 0xc0, 1], 0x70, None),                       // overflow varies
        ] {
            let mut code = body.to_vec();
            code.extend([cc, 1, 0xcc, 0xcc]);
            let (p, stats) = build(&code, 1024, true);
            assert_eq!(stats.branches, u8::from(expected.is_some()), "{body:x?}");
            if let Some(taken) = expected {
                let dst = p.ops[0].ip + body.len() as u64 + 2 + u64::from(taken);
                assert!(matches!(p.term, Term::Jmp(t) if t == dst), "{body:x?}");
                assert!(p.ops[..p.k - 1].iter().any(writes), "{body:x?}");
                if body.ends_with(&[0x23, 2]) {
                    assert_eq!(p.ops[p.k - 2].kind, K_ALU_RM);
                }
            }
        }
    }

    #[test]
    fn counter_and_shift_branches_require_every_flag_read_by_the_condition() {
        for (body, opcode, taken) in [
            (&[0x0f, 0xb6, 0xc1, 0xff, 0xc0][..], 0x74, Some(false)), // movzx eax,cl / inc eax / jz
            (&[0x0f, 0xb6, 0xc1, 0xff, 0xc8], 0x74, None),            // dec may produce zero
            (&[0x31, 0xc0, 0xff, 0xc8], 0x78, Some(true)),            // xor eax,eax / dec eax / js
            (&[0x39, 0xd2, 0xff, 0xc0], 0x72, Some(false)),           // carry from cmp edx,edx
            (&[0x39, 0xd2, 0xff, 0xc8], 0x76, None),                  // JBE also reads the new ZF
            (&[0xb8, 0, 0, 0, 0, 0xff, 0xc8], 0x72, None),            // incoming CF
            (&[0x0f, 0xb6, 0xc1, 0xc1, 0xe8, 8], 0x74, Some(true)),   // shr eax,8 / jz
            (&[0x0f, 0xb6, 0xc1, 0xc1, 0xf8, 2], 0x78, Some(false)),  // sar eax,2 / js
            (&[0x0f, 0xb6, 0xc1, 0xd1, 0xe0], 0x72, Some(false)),     // shl eax,1 / jc
            (&[0xb8, 0, 0, 0, 0x80, 0xd1, 0xe8], 0x70, Some(true)),   // shr eax,1 / jo
            (&[0xb8, 0, 0, 0, 0x80, 0xc1, 0xe8, 2], 0x70, None),      // undefined OF
            (&[0xb8, 0, 0, 0, 0, 0xc1, 0xe0, 2], 0x7e, None),         // JLE reads OF too
            (&[0x31, 0xc0, 0xd3, 0xe0], 0x74, None),                  // variable shift
        ] {
            let mut code = body.to_vec();
            code.extend([opcode, 1, 0xc3, 0xc3]);
            let (p, stats) = build(&code, 1024, true);
            assert_eq!(stats.branches, u8::from(taken.is_some()), "{code:x?}");
            if let Some(yes) = taken {
                let dst = p.ops[0].ip + body.len() as u64 + 2 + u64::from(yes);
                assert!(matches!(p.term, Term::Jmp(t) if t == dst), "{code:x?}");
            } else {
                assert!(matches!(p.term, Term::Jcc { .. }), "{code:x?}");
            }
        }
    }

    #[test]
    fn folded_branches_expose_dead_arithmetic_but_keep_live_values_and_reads() {
        for (body, kind) in [
            (&[0xb8, 13, 0, 0, 0, 0x83, 0xe8, 13][..], K_MOV_RI), // mov eax,13 / sub eax,13
            (&[0x31, 0xc0, 0x23, 0x02], K_ALU_RM),                // and eax,[rdx] must read
        ] {
            let mut code = body.to_vec();
            code.extend([0x74, 1, 0xcc, 0x31, 0xd2, 0xcc]); // jz taken / trap / xor edx,edx
            let (p, stats) = build(&code, 1024, true);
            assert_eq!(stats.branches, 1);
            assert_eq!(p.ops[p.k - 2].kind, kind);
            if kind == K_MOV_RI {
                assert_eq!(p.ops[0].kind, K_NOP);
                assert_eq!(p.ops[p.k - 2].imm, 0);
            }
        }
    }

    #[test]
    fn bit_masks_widths_and_copies_prove_only_invariant_conditions() {
        for (body, taken) in [
            // movzx eax,cl / cmp eax,256 / jb
            (&[0x0f, 0xb6, 0xc1, 0x3d, 0, 1, 0, 0, 0x72][..], Some(true)),
            // Adding 256 after a byte extension cannot carry into bit 9.
            (
                &[0x0f, 0xb6, 0xc1, 0x05, 0, 1, 0, 0, 0x3d, 0, 2, 0, 0, 0x72],
                Some(true),
            ),
            // A one-byte change to the constant makes the carry possible.
            (
                &[0x0f, 0xb6, 0xc1, 0x05, 1, 1, 0, 0, 0x3d, 0, 2, 0, 0, 0x72],
                None,
            ),
            // Scaled LEA includes both the shift and the displacement.
            (
                &[
                    0x0f, 0xb6, 0xc1, 0x8d, 4, 0x85, 0, 4, 0, 0, 0x3d, 0, 8, 0, 0, 0x72,
                ],
                Some(true),
            ),
            // A guaranteed borrow sets the high bits of the difference.
            (
                &[0x83, 0xe0, 0x7f, 0x2d, 0x80, 0, 0, 0, 0x85, 0xc0, 0x78],
                Some(true),
            ),
            (
                &[0x83, 0xe0, 0x7f, 0x2d, 0x7f, 0, 0, 0, 0x85, 0xc0, 0x78],
                None,
            ),
            // CMP sets SF, PF and OF from the truncated subtraction.
            (&[0x83, 0xe0, 0x7f, 0x3d, 0x80, 0, 0, 0, 0x78], Some(true)),
            (&[0xc1, 0xe0, 8, 0x83, 0xf8, 1, 0x7a], Some(true)),
            (&[0xc1, 0xe0, 7, 0x83, 0xf8, 1, 0x7a], None),
            (&[0x83, 0xe0, 0x7f, 0x3d, 0, 0, 0, 0x80, 0x70], Some(true)),
            (&[0x83, 0xe0, 0x7f, 0x3d, 0x80, 0, 0, 0, 0x70], Some(false)),
            // movsx may introduce a negative value, which is unsigned above 256.
            (&[0x0f, 0xbe, 0xc1, 0x3d, 0, 1, 0, 0, 0x72], None),
            // A byte load only exposes the high zeros of its successful result.
            (&[0x0f, 0xb6, 0x01, 0x3d, 0, 1, 0, 0, 0x73], Some(false)),
            (&[0x0f, 0xb6, 0x01, 0x3d, 0xff, 0, 0, 0, 0x73], None),
            // A 32-bit copy says nothing about the high half of the source.
            (&[0x89, 0xc8, 0x38, 0xc8, 0x74], Some(true)), // cmp al,cl
            (&[0x89, 0xc8, 0x66, 0x39, 0xc8, 0x74], Some(true)), // cmp ax,cx
            (&[0x89, 0xc8, 0x39, 0xc8, 0x74], Some(true)),
            (&[0x89, 0xc8, 0x48, 0x39, 0xc8, 0x74], None),
            (&[0x48, 0x89, 0xc8, 0x48, 0x39, 0xc8, 0x74], Some(true)),
            (&[0x89, 0xc8, 0x89, 0xd1, 0x39, 0xc8, 0x74], None), // clobber
            // or eax,0x40 / test eax,eax / jz
            (&[0x83, 0xc8, 0x40, 0x85, 0xc0, 0x74], Some(false)),
            // and eax,0x7f / test eax,0xffffff80 / jz
            (
                &[0x83, 0xe0, 0x7f, 0xa9, 0x80, 0xff, 0xff, 0xff, 0x74],
                Some(true),
            ),
            // A zero low byte has even parity regardless of the other bits.
            (&[0xc1, 0xe0, 8, 0x84, 0xc0, 0x74], Some(true)),
            (&[0xc1, 0xe0, 8, 0x66, 0x85, 0xc0, 0x74], None),
            // The signed predicate must use the narrow sign bit.
            (&[0x0d, 0x80, 0, 0, 0, 0x3c, 0, 0x7c], Some(true)),
            (&[0x0d, 0x80, 0, 0, 0, 0x66, 0x3d, 0, 0, 0x7c], None),
            // A partial write ends the proof, even after a full zeroing idiom.
            (&[0x31, 0xc0, 0x88, 0xc8, 0x84, 0xc0, 0x74], None),
            (&[0xc1, 0xe0, 8, 0x85, 0xc0, 0x7a], Some(true)),
            (&[0xc1, 0xe0, 7, 0x85, 0xc0, 0x7a], None),
        ] {
            let mut code = body.to_vec();
            code.extend([1, 0xc3, 0xc3]);
            let (p, stats) = build(&code, 1024, false);
            assert_eq!(stats.branches, u8::from(taken.is_some()), "{code:x?}");
            if let Some(taken) = taken {
                let expected = p.ops[0].ip + code.len() as u64 - 2 + u64::from(taken);
                assert!(
                    matches!(p.term, Term::Jmp(dst) if dst == expected),
                    "{code:x?}"
                );
            } else {
                assert!(matches!(p.term, Term::Jcc { .. }), "{code:x?}");
            }
        }
    }

    #[test]
    fn guarded_loads_can_precede_a_join_but_replace_the_destination() {
        for load in [
            &[0x8b, 0x01][..],   // mov eax,[rcx]
            &[0x0f, 0xb6, 0x01], // movzx eax,byte [rcx]
            &[0x48, 0x63, 0x01], // movsxd rax,dword [rcx]
            &[0x03, 0x01],       // add eax,[rcx]
            &[0x48, 0x33, 0x01], // xor rax,[rcx]
        ] {
            let mut code = vec![0xb8, 42, 0, 0, 0];
            code.extend(load);
            code.extend([0xeb, 1, 0xcc, 0x85, 0xc0, 0x74, 1, 0xc3, 0xc3]);
            let (p, stats) = build(&code, 1024, true);
            // The tail may join, but the load replaces the known constant.
            // Keep the dynamic comparison and its two original targets.
            assert_eq!((stats.joins, stats.branches, p.k), (1, 0, 5));
            assert_eq!(p.ops[3].kind, K_CMPJ_RR);
            let exit = p.ops[0].ip + code.len() as u64 - 2;
            assert!(matches!(p.term, Term::Jcc { cc: 5, fall, target, .. }
                if fall == exit && target == exit + 1));
            assert!(!pure(&p.ops[1]) && region_op(&p.ops[1]));
            assert_eq!(p.ops[0].kind, K_MOV_RI);
            code.truncate(5 + load.len());
            code.extend([0xeb, 1, 0xcc, 0x89, 0xc2, 0xeb, 1, 0xcc, 0xcc]);
            let (p, stats) = build(&code, 1024, true);
            assert_eq!((stats.joins, stats.folded), (1, 0));
            assert_eq!(p.ops[3].kind, K_MOV_RR);
        }
        for op in [
            &[0x01, 0x01][..],   // memory read-modify-write
            &[0x13, 0x01],       // adc eax,[rcx]
            &[0x3b, 0x01],       // cmp eax,[rcx]
            &[0x66, 0x03, 1],    // partial add ax,[rcx]
            &[0x65, 0x89, 0x01], // GS store
            &[0x67, 0x89, 0x01], // store with address override
            &[0x8b, 0x21],       // mov esp,[rcx]
            &[0x66, 0x8b, 0x01], // partial register
            &[0x65, 0x8b, 0x01], // GS
            &[0x67, 0x8b, 0x01], // address override
        ] {
            let mut code = op.to_vec();
            code.extend([0xeb, 1, 0xcc, 0x89, 0xc2, 0xeb, 1, 0xcc, 0xcc]);
            assert_eq!(build(&code, 1024, true).1.joins, 0, "{code:x?}");
            let mut successor = vec![0xeb, 1, 0xcc];
            successor.extend(op);
            successor.extend([0xeb, 1, 0xcc, 0xcc]);
            assert_eq!(build(&successor, 1024, true).1.joins, 0, "{successor:x?}");
        }
        // A single guarded load followed by a direct jump fits the
        // trampoline budget. RET still carries a separate dispatch cost.
        let code = [0xeb, 1, 0xcc, 0x8b, 1, 0xeb, 1, 0xcc, 0xcc];
        let (p, stats) = build(&code, 1024, true);
        assert_eq!((stats.joins, p.k), (1, 3));
        assert_eq!((p.ops[1].ip, p.ops[1].kind), (p.ops[0].ip + 3, K_MOV_RM));
        assert_eq!(build(&code, 3, true).1.joins, 0);
        assert_eq!(build(&code, 1024, false).1.joins, 0);
    }

    #[test]
    fn fixed_frame_adjustments_join_without_moving_or_simplifying_the_stack_write() {
        for (body, accept) in [
            (&[0x48, 0x83, 0xec, 40][..], true),     // sub rsp,40
            (&[0x48, 0x83, 0xc4, 8], true),          // add rsp,8
            (&[0x48, 0x8d, 0x64, 0x24, 0xf8], true), // lea rsp,[rsp-8]
            (&[0x83, 0xec, 40], false),              // sub esp,40
            (&[0x48, 0x83, 0xe4, 0xf0], false),      // and rsp,-16
            (&[0x48, 0x29, 0xc4], false),            // sub rsp,rax
            (&[0x48, 0x8d, 0x24, 0x04], false),      // lea rsp,[rsp+rax]
            (&[0x48, 0x8d, 0x65, 0xf8], false),      // lea rsp,[rbp-8]
            (&[0x48, 0x89, 0xc4], false),            // mov rsp,rax
            (&[0x48, 0x8b, 0x20], false),            // mov rsp,[rax]
            (&[0x54], false),                        // push rsp
            (&[0x5c], false),                        // pop rsp
        ] {
            for first in [false, true] {
                let mut code = vec![0xeb, 1, 0xcc];
                if first {
                    code.splice(..0, body.iter().copied());
                } else {
                    code.extend_from_slice(body);
                }
                code.extend([0xeb, 1, 0xcc, 0xcc]);
                let (p, stats) = build(&code, 1024, true);
                assert_eq!(stats.joins, u8::from(accept), "{code:x?}");
                if accept {
                    let op = p.ops[usize::from(!first)];
                    assert!(joinable(&op) && !region_op(&op));
                    assert_eq!(op.ip, p.ops[0].ip + if first { 0 } else { 3 });
                    assert_eq!(op.r0, 4);
                    assert_eq!((stats.removed, stats.folded), (0, 0));
                    assert_eq!(build(&code, 1024, false).1.joins, 0);
                }
            }
        }
    }

    #[test]
    fn a_join_retains_the_successors_own_range_check() {
        // A predecessor may both give a register a stack-relative value
        // and access a nearby address. Neither may suppress the successor's
        // independent side exit, or move that check ahead of an earlier store.
        for predecessor in [
            &[0x48, 0x89, 0xe2][..], // mov rdx,rsp
            &[0x88, 2],              // mov [rdx],al
            &[0x0f, 0xb6, 2],        // movzx eax,byte [rdx]
        ] {
            let mut mem = [0xccu8; 1024];
            let ip = mem.as_ptr() as usize;
            let prefix = predecessor.len();
            mem[..prefix].copy_from_slice(predecessor);
            mem[prefix..prefix + 9].copy_from_slice(&[
                0xeb, 1, 0xcc, 0x0f, 0xb6, 0x4a, 0xff, // movzx ecx,byte [rdx-1]
                0xeb, 1,
            ]);
            let base = 0x1000_0000;
            let mut stubs = vec![0u32; jit::AOT_STUBS_BYTES / 4];
            let mut bc = Box::new(BlockCache::new());
            let mut scratch = jit::TrScratch::new();
            scratch.aot_text.push((ip, ip + mem.len()));
            jit::test_set_knobs(TestKnobs {
                aot_opt: Some(true),
                budget_be: Some(true),
                memchk: Some(15),
                hw_range: Some(false),
                ..TestKnobs::NONE
            });
            let (block, spans) = unsafe {
                let offs = jit::aot_emit_stubs(stubs.as_mut_ptr(), base).unwrap();
                jit::aot_translate_with_spans(
                    &mut *bc,
                    ip as u64,
                    base + jit::AOT_STUBS_BYTES,
                    base,
                    &offs,
                    &mut Vec::new(),
                    &mut scratch,
                )
            }
            .unwrap();
            jit::test_set_knobs(TestKnobs::NONE);
            assert_eq!(block.guest, 4);
            assert!(
                spans.iter().any(|s| s.kind == jit::NativeSpanKind::ColdPath
                    && s.op_index == 2
                    && s.guest_count == 1),
                "lost successor check after {predecessor:x?}: {spans:?}"
            );
        }
    }

    #[test]
    fn conditional_clone_credit_requires_a_direct_dependency_on_the_setup() {
        for (body, admitted) in [
            (&[0x85, 0xc0][..], true),                   // test eax,eax
            (&[0x80, 0xf9, 5], true),                    // cmp cl,5
            (&[0x48, 0x39, 0xc8], true),                 // cmp rax,rcx
            (&[0x8b, 0x03, 0x85, 0xc0], true),           // load then test
            (&[0x89, 0xd0, 0x85, 0xc0], true),           // copy then test
            (&[0x8b, 0x03, 0x39, 0xc1], true),           // load feeds the right operand
            (&[0x0f, 0xb6, 3, 0x3c, 1], true),           // byte extension then cmp al,1
            (&[0x0f, 0xbf, 3, 0x85, 0xc0], true),        // word extension then test
            (&[0x8b, 0x03, 0x85, 0xc9], false),          // load unused by the comparison
            (&[0x89, 0xd0, 0x85, 0xc9], false),          // unrelated copy
            (&[0x8b, 0x03, 0x39, 0x01], false),          // second memory access
            (&[0x65, 0x8b, 3, 0x85, 0xc0], false),       // GS-relative load
            (&[0x67, 0x8b, 3, 0x85, 0xc0], false),       // address-size override
            (&[0x8b, 0x23, 0x85, 0xe4], false),          // load into ESP
            (&[0x8b, 3, 0x89, 0xc1, 0x85, 0xc9], false), // two setup ops
            (&[0x03, 0x03], false),                      // add eax,[rbx]
            (&[0x39, 0x03], true),                       // cmp [rbx],eax
            (&[0x3b, 0x03], true),                       // cmp eax,[rbx]
            (&[0x80, 0x3b, 1], true),                    // cmp byte [rbx],1
            (&[0x65, 0x39, 3], false),                   // GS comparison
            (&[0x67, 0x39, 3], false),                   // address override
            (&[0x38, 0x23], false),                      // cmp [rbx],ah
            (&[0x01, 3], false),                         // add [rbx],eax
            (&[0x83, 3, 1], false),                      // add dword [rbx],1
            (&[0x01, 0xc8], false),                      // add eax,ecx
        ] {
            let mut code = vec![0xeb, 1, 0xcc];
            code.extend(body);
            code.extend([0x74, 1, 0xc3, 0xc3]);
            let (plan, stats) = build(&code, 1024, true);
            assert_eq!(stats.joins, u8::from(admitted), "{code:x?}");
            assert_eq!(stats.branches, 0);
            assert_eq!(matches!(plan.term, Term::Jcc { .. }), admitted);
        }
    }

    #[test]
    fn loads_define_fresh_values_but_preserve_other_register_facts() {
        for (body, cc, expected) in [
            // A plain MOV load to ECX leaves EAX known on the successful path.
            (
                &[0xb8, 0, 0, 0, 0, 0x8b, 0x0a, 0x85, 0xc0][..],
                0x74,
                Some(true),
            ),
            // The second read cannot change the first one's known high bits.
            (
                &[0x41, 0x0f, 0xb6, 0x00, 0x41, 0x8b, 0x19, 0x3d, 0, 1, 0, 0][..],
                0x72,
                Some(true),
            ),
            // EAX and ECX still alias across an unrelated load.
            (
                &[0x41, 0x8b, 0x00, 0x89, 0xc1, 0x41, 0x8b, 0x19, 0x39, 0xc8],
                0x75,
                Some(false),
            ),
            // Two separate reads at the same address can disagree.
            (
                &[0x41, 0x8b, 0x00, 0x41, 0x8b, 0x08, 0x39, 0xc8],
                0x74,
                None,
            ),
            // Reloading the source destroys the old copy relationship.
            (&[0x89, 0xc1, 0x41, 0x8b, 0x00, 0x39, 0xc8], 0x74, None),
            // A successful sign extension may set the sign bit.
            (
                &[0x49, 0x63, 0x00, 0x41, 0x8b, 0x19, 0x48, 0x85, 0xc0],
                0x78,
                None,
            ),
            // Publishing a value leaves register facts intact.
            (
                &[0xb8, 7, 0, 0, 0, 0x41, 0x89, 0x18, 0x83, 0xf8, 7],
                0x74,
                Some(true),
            ),
            // A reload must still observe intervening writes by other threads.
            (&[0x89, 2, 0x8b, 0x1a, 0x39, 0xd8], 0x74, None),
            // AND can only clear bits and OR can only set them.
            (
                &[0xb8, 7, 0, 0, 0, 0x23, 2, 0x83, 0xf8, 8],
                0x72,
                Some(true),
            ),
            (
                &[0xb8, 8, 0, 0, 0, 0x0b, 2, 0x83, 0xf8, 8],
                0x72,
                Some(false),
            ),
            (&[0xb8, 8, 0, 0, 0, 0x03, 2, 0x83, 0xf8, 8], 0x72, None),
        ] {
            let mut code = body.to_vec();
            code.extend([cc, 1, 0xc3, 0xc3]);
            let (p, stats) = build(&code, 1024, true);
            assert_eq!(stats.branches, u8::from(expected.is_some()), "{body:x?}");
            if let Some(taken) = expected {
                let dst = p.ops[0].ip + body.len() as u64 + 2 + u64::from(taken);
                assert!(matches!(p.term, Term::Jmp(t) if t == dst), "{body:x?}");
            }
        }
    }

    #[test]
    fn a_guard_retains_all_earlier_writes_even_when_the_success_path_overwrites_them() {
        let code = [
            0x41, 0xba, 9, 0, 0, 0, // mov r10d,9
            0x31, 0xc9, // xor ecx,ecx
            0x41, 0x8b, 0x00, // mov eax,[r8]
            0x41, 0x83, 0xc2, 3, // add r10d,3
            0xb9, 23, 0, 0, 0, // mov ecx,23
            0x44, 0x01, 0xd2, // add edx,r10d
            0xc3,
        ];
        let (p, stats) = build(&code, 1024, true);
        assert_eq!(stats.folded, 1);
        assert_eq!((p.ops[0].kind, p.ops[0].imm), (K_MOV_RI, 9));
        assert_eq!((p.ops[1].kind, p.ops[1].x), (K_ALU_RR, A_XOR));
        assert_eq!((p.ops[2].kind, p.ops[2].ip), (K_MOV_RM, p.ops[0].ip + 8));
        assert_eq!((p.ops[3].kind, p.ops[3].imm), (K_MOV_RI, 12));
    }

    #[test]
    fn a_proved_taken_edge_can_feed_a_proved_fallthrough() {
        let code = [
            0xb8, 1, 0, 0, 0, 0x83, 0xf8, 1, 0x74, 1, 0xc3, // eax=1, cmp 1, je add, ret
            0x83, 0xc0, 1, 0x83, 0xf8, 2, 0x75, 7, // add 1, cmp 2, jne ret
            0x8d, 0x40, 1, 0x85, 0xc9, 0x74, 1, 0xc3,
            0xc3, // lea eax,[rax+1], test ecx,ecx, jz
        ];
        let (p, stats) = build(&code, 1024, true);
        assert_eq!((stats.joins, stats.branches), (2, 2), "{stats:?}");
        assert_eq!((stats.forward_slots, p.k), (6, 9));
        assert!(p.ops[..6].iter().all(|op| op.kind == K_NOP));
        assert_eq!((p.ops[6].kind, p.ops[6].imm), (K_MOV_RI, 3));
        assert_eq!(p.ops[3].ip, p.ops[0].ip + 11);
        assert_eq!(p.ops[6].ip, p.ops[0].ip + 19);
        assert!(matches!(p.term, Term::Jcc { .. }));
        // Independent entries have no proof about EAX. The same bytes must
        // still take either branch when entered directly.
        let (q, independent) = build(&code[11..], 1024, true);
        assert_eq!((independent.joins, independent.branches), (0, 0));
        assert!(matches!(q.term, Term::Jcc { .. }));
        for (len, budget) in [(11, true), (1024, false)] {
            let (p, stats) = build(&code, len, budget);
            assert_eq!((stats.joins, stats.branches), (0, 1));
            assert!(matches!(p.term, Term::Jmp(dst) if dst == p.ops[0].ip + 11));
        }
    }

    #[test]
    fn extensions_and_address_math_collapse_across_a_jump() {
        for (imm, ops, expected) in [
            (
                0x1122_3344u32,
                &[
                    0x0f, 0xb6, 0xc0, // movzx eax, al
                    0x8d, 0x44, 0x40, 0x03, // lea eax, [rax + rax*2 + 3]
                    0xc1, 0xe0, 0x02, // shl eax, 2
                    0xf7, 0xd0, // not eax
                ][..],
                0xffff_fcc3,
            ),
            (
                0x8000,
                &[
                    0x0f, 0xbf, 0xc0, // movsx eax, ax
                    0xf7, 0xd8, // neg eax
                    0x0f, 0xc8, // bswap eax
                    0xc1, 0xf8, 0x08, // sar eax, 8
                ][..],
                0x8000,
            ),
        ] {
            let mut code = vec![0xb8];
            code.extend(imm.to_le_bytes());
            code.extend([0xeb, 1, 0xcc]);
            code.extend(ops);
            code.extend([0x85, 0xc9, 0x74, 1, 0xc3, 0xc3]); // test ecx, ecx / jz
            let (p, stats) = build(&code, 1024, true);
            assert_eq!((stats.joins, stats.forward_slots), (1, 2), "{stats:?}");
            assert_eq!((p.k, stats.removed, stats.folded), (8, 4, 4));
            assert!(p.ops[..5].iter().all(|op| op.kind == K_NOP));
            assert_eq!((p.ops[5].kind, p.ops[5].imm), (K_MOV_RI, expected));
            assert_eq!(p.ops[2].ip, p.ops[0].ip + 8);
            assert_eq!(p.ops[6].ip, p.ops[2].ip + ops.len() as u64);
        }
    }

    #[test]
    fn join_keeps_guest_ips_and_rejects_unproved_edges() {
        let code = [
            0xb8, 0xff, 0xff, 0xff, 0xff, // mov eax, -1
            0xeb, 0x01, 0xcc, // forward jump, skipping trap
            0x83, 0xc0, 0x02, // add eax, 2
            0x85, 0xc9, 0x74, 0x01, // test ecx, ecx / jz
            0xc3, 0xc3,
        ];
        let (p, stats) = build(&code, 1024, true);
        assert_eq!(
            stats,
            OptStats {
                regions: 1,
                joins: 1,
                decisions: 0,
                forward_slots: 2,
                folded: 1,
                removed: 1,
                branches: 0,
            }
        );
        assert_eq!(p.k, 5);
        assert_eq!(p.ops[0].kind, K_NOP);
        assert_eq!(p.ops[1].kind, K_NOP);
        assert_eq!(p.ops[2].ip, p.ops[0].ip + 8);
        assert_eq!((p.ops[2].kind, p.ops[2].imm), (K_MOV_RI, 1));
        assert_eq!(build(&code, 1024, false).1.joins, 0);
        assert_eq!(build(&code, 8, true).1.joins, 0);
        for code in [
            &[0xeb, 0xfe][..],                           // self loop
            &[0xeb, 0x00, 0xeb, 0xfe],                   // tail loops to its own entry
            &[0xeb, 0x00, 0x8b, 1, 0xc3],                // unprofitable load + return
            &[0xeb, 0x00, 0x88, 1, 0xc3],                // unprofitable store + return
            &[0xeb, 0x00, 0x10, 0xc8, 0xc3],             // partial write + carry
            &[0xeb, 0x00, 0x11, 0xc8, 0xc3],             // adc
            &[0xeb, 0x00, 0x89, 0xcc, 0xc3],             // writes ESP
            &[0xeb, 0x00, 0xff, 0xd0],                   // indirect call
            &[0xeb, 0x00, 0xff, 0xe0],                   // indirect jump
            &[0xeb, 0x00, 0xf3, 0x0f, 0x58, 0xc1, 0xc3], // floating point
        ] {
            assert_eq!(build(code, 1024, true).1.joins, 0, "{code:x?}");
        }
    }
}
