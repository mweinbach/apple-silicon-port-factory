//! Bounded AOT regions. Each external entry still has its own translation. Interior
//! jumps keep their original slot (IP, length and budget) but emit no transfer.
//! No guest memory access, call, fault or flag user is moved across an edge.

use super::cache::{prep_block_with, Prep};
use super::translate::{op_flags, Term};
use super::{budget_backedge_enabled, A_ADD, A_AND, A_CMP, A_OR, A_SUB, A_TEST, A_XOR, FALL};
use crate::emu::fast::{self, FastOp};
use crate::emu::{mem, to_mapped_addr, BlockCache, BLK_MAX_INSNS};

const MAX_BLOCKS: usize = 4;
// Bound code growth even for a tail shared by many different predecessors.
const MAX_CLONED_OPS: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::emu) struct OptStats {
    pub regions: usize,
    pub joins: usize,
    /// Guest slots in forward-only predecessors, uncharged in light-budget mode.
    pub forward_slots: usize,
    pub folded: usize,
    pub removed: usize,
}

impl OptStats {
    pub(in crate::emu) fn add(&mut self, b: Self) {
        self.regions += b.regions;
        self.joins += b.joins;
        self.forward_slots += b.forward_slots;
        self.folded += b.folded;
        self.removed += b.removed;
    }
}

// A deliberately small set of total operations. Partial writes, RSP changes,
// memory and any operation with implicit register/flag inputs fence both passes.
fn pure(op: &FastOp) -> bool {
    use fast::*;
    if op.kind == K_NOP {
        return true;
    }
    if !matches!(op.w, 32 | 64) || op.r0 >= 16 || op.r0 == 4 {
        return false;
    }
    match op.kind {
        K_MOV_RI => true,
        K_MOV_RR => op.r1 < 16,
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

fn pure_body(p: &Prep) -> bool {
    matches!(p.term, Term::Jmp(_) | Term::Jcc { .. } | Term::Ret)
        && p.ops[..p.k - 1].iter().all(pure)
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
    stats: &mut OptStats,
) {
    if !budget_backedge_enabled()
        || p.host
        || p.target_host
        || !matches!(p.term, Term::Jmp(_))
        || !pure_body(p)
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
    for _ in 1..MAX_BLOCKS {
        let Term::Jmp(t) = p.term else { break };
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
        let Some(q) = prep_block_with(bc, t, factory) else {
            break;
        };
        if q.host || q.k + p.k > max_len || !pure_body(&q) || q.target_host {
            break;
        }
        // term_tests_budget compares against the region's entry. Do not move the
        // source of a backedge past its destination and change that comparison.
        if matches!(q.term, Term::Jmp(dst) | Term::Jcc { target: dst, .. } if dst > root && dst <= t)
        {
            break;
        }
        p.ops[p.k - 1].kind = fast::K_NOP;
        p.ops[p.k..p.k + q.k].copy_from_slice(&q.ops[..q.k]);
        p.wr[p.k..p.k + q.k].copy_from_slice(&q.wr[..q.k]);
        stats.forward_slots = p.k;
        p.k += q.k;
        p.term = q.term;
        p.target_host = q.target_host;
        p.edge = q.edge;
        p.live_out = q.live_out;
        stats.joins += 1;
    }
    stats.regions = usize::from(stats.joins != 0);
}

fn mask(w: u8) -> u64 {
    if w == 32 {
        u32::MAX as u64
    } else {
        u64::MAX
    }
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
    matches!(op.kind, K_MOV_RR | K_MOV_RI)
        || (matches!(op.kind, K_ALU_RR | K_ALU_RI) && !matches!(op.x & 63, A_CMP | A_TEST))
}

fn result(op: &FastOp, known: &[Option<u64>; 16]) -> Option<u64> {
    use fast::*;
    let val = match op.kind {
        K_MOV_RI => op.imm,
        K_MOV_RR => known[op.r1 as usize]?,
        K_ALU_RR if op.r0 == op.r1 && matches!(op.x & 63, A_SUB | A_XOR) => 0,
        K_ALU_RR | K_ALU_RI => {
            let a = known[op.r0 as usize]?;
            let b = if op.kind == K_ALU_RR {
                known[op.r1 as usize]?
            } else {
                op.imm
            };
            match op.x & 63 {
                A_ADD => a.wrapping_add(b),
                A_SUB => a.wrapping_sub(b),
                A_AND => a & b,
                A_OR => a | b,
                A_XOR => a ^ b,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(val & mask(op.w))
}

/// A register-only run is bounded by fully observable state on both sides. First
/// prove flag kills, then fold cheap constants and remove overwritten definitions.
/// A 32-bit write zeroes the high half, so even MOV r32,r32 cannot just disappear.
fn simplify(ops: &mut [FastOp], wr: &mut [u16], stats: &mut OptStats) {
    use fast::*;
    if ops.len() < 2 {
        return;
    }
    let mut flags_needed = [true; BLK_MAX_INSNS];
    let mut live = FALL;
    for (i, op) in ops.iter().enumerate().rev() {
        let (reads, kills) = op_flags(op);
        flags_needed[i] = live & kills != 0;
        live = (live & !kills) | reads;
    }
    let mut known = [None; 16];
    for (i, op) in ops.iter_mut().enumerate() {
        if !writes(op) {
            continue;
        }
        let value = result(op, &known);
        known[op.r0 as usize] = value;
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
        if !matches!(op.kind, K_MOV_RR | K_MOV_RI) {
            used |= dst;
        }
        if matches!(op.kind, K_MOV_RR | K_ALU_RR | K_CMPJ_RR) {
            used |= 1u16 << op.r1;
        }
    }
}

pub(super) unsafe fn optimize(
    bc: *mut BlockCache,
    p: &mut Prep,
    text: &[(usize, usize)],
    factory: &mut iced_x86::InstructionInfoFactory,
) -> OptStats {
    let mut stats = OptStats::default();
    join(bc, p, text, factory, &mut stats);
    let mut start = 0;
    for i in 0..=p.k {
        if i == p.k || !pure(&p.ops[i]) {
            simplify(&mut p.ops[start..i], &mut p.wr[start..i], &mut stats);
            start = i + 1;
        }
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
    fn register_runs_preserve_state_across_widths_flags_aliases_and_wraps() {
        let mut seed = 0xa4ed_2be5_95e4_83f7u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut stats = OptStats::default();
        for trial in 0..4096 {
            let mut a = Cpu::new_zeroed();
            let mut b = Cpu::new_zeroed();
            for i in 0..16 {
                a.gpr[i] = next();
                a.last_bits[i] = [8, 16, 32, 64][(next() & 3) as usize];
            }
            b.gpr = a.gpr;
            b.last_bits = a.last_bits;
            a.jx.lb_on = 1;
            b.jx.lb_on = 1;
            a.cf = true;
            b.cf = true;
            let mut ops = [FastOp::default(); BLK_MAX_INSNS];
            let n = 2 + next() as usize % (BLK_MAX_INSNS - 1);
            let ops = &mut ops[..n];
            for op in ops.iter_mut() {
                op.r0 = (next() % 4) as u8;
                op.r1 = (next() % 4) as u8;
                op.kind = [K_MOV_RI, K_MOV_RR, K_ALU_RR, K_ALU_RI][(next() % 4) as usize];
                op.w = if next() & 1 == 0 { 32 } else { 64 };
                op.x = (next() % 7) as u8;
                op.imm = [next(), next() & 0xffff, 0, !0, u32::MAX as u64, 1]
                    [(next() % 6) as usize]
                    & mask(op.w);
                assert!(pure(op));
                unsafe {
                    fast::exec(&mut a, op);
                }
            }
            simplify(ops, &mut [0; BLK_MAX_INSNS], &mut stats);
            for op in ops {
                unsafe {
                    fast::exec(&mut b, op);
                }
            }
            assert_eq!(a.gpr, b.gpr, "registers at trial {trial}");
            assert_eq!(a.last_bits, b.last_bits, "argument widths at trial {trial}");
            let flags = |c: &Cpu| (c.sf, c.zf, c.cf, c.of, c.pfv);
            assert_eq!(flags(&a), flags(&b), "flags at trial {trial}");
        }
        assert!(stats.folded > 1000 && stats.removed > 1000, "{stats:?}");
    }

    fn build(bytes: &[u8], len: usize, budget: bool) -> (Prep, OptStats) {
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
        let stats = unsafe { optimize(&mut *bc, &mut p, &[(ip, ip + len)], &mut f) };
        jit::test_set_knobs(TestKnobs::NONE);
        (p, stats)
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
                forward_slots: 2,
                folded: 1,
                removed: 1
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
            &[0xeb, 0x00, 0x8b, 1, 0xc3],                // load
            &[0xeb, 0x00, 0x88, 1, 0xc3],                // store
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
