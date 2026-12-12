//! Multi-block interpreter loops. Require every edge, including the untaken
//! side of a diamond, to lead to an independently decoded and stamped entry.
//! No lookup decodes code or speculatively reads guest memory. Recheck on
//! every burst so an index collision cannot leave an interior edge live.

use super::control::Count;
use super::*;
use crate::emu::block_cache::{BlkEntry, BlockCache};

mod expand;
mod filter;
mod rows;
mod split;
pub(in crate::emu) mod streams;

pub(in crate::emu) const TAG: u8 = super::TAG - 1;

/// A caller can enter a loop by falling through a straight-line setup
/// in the same decoder block. Remember just the instruction boundary.
/// The burst must find the independently stamped loop at execution time.
pub(in crate::emu) fn entry_prefix(ops: &[FastOp]) -> Option<u16> {
    let (branch, body) = ops.split_last()?;
    if branch.kind != K_JCC || branch.imm <= body.first()?.ip || branch.imm >= branch.ip {
        return None;
    }
    let prefix = body.iter().position(|op| op.ip == branch.imm)?;
    if body.len() - prefix < 2 || body[..prefix].iter().any(|op| op.kind == K_GENERIC) {
        return None;
    }
    // Only reserve this entry for a loop that can use a single-block
    // plan. Otherwise the whole sequence is eligible for prefix dispatch.
    // The actual plan still belongs to the independently routed head.
    Kernel::compile(&ops[prefix..])?;
    Some(prefix as u16)
}

pub(in crate::emu) fn candidate(ops: &[FastOp]) -> bool {
    match ops {
        [call] => matches!(call.kind, K_CALL | K_CALL_R),
        [test, branch] => {
            matches!(test.kind, K_CMPJ_RR | K_CMPJ_RI)
                && matches!(test.x, A_CMP | A_TEST)
                && branch.kind == K_JCC
                && matches!(branch.x, 5 | 6)
                && (1..=15).contains(&branch.imm.wrapping_sub(next(branch)))
        }
        [_, _, _] => filter::candidate(ops),
        _ => rows::candidate(ops) || expand::candidate(ops),
    }
}

fn next(op: &FastOp) -> u64 {
    op.ip.wrapping_add(u64::from(op.len))
}

/// The burst executes the last conditional branch itself. An unexpected
/// return has already consumed the return address and must not reload it.
pub(in crate::emu) enum Resume {
    Branch(usize),
    /// Resume in a stamped block after an observable cursor store.
    /// The second field counts instructions after the pending load.
    Before(usize, usize),
    Returned(u64),
}

pub(in crate::emu) struct Progress {
    pub steps: u32,
    #[cfg(test)]
    pub chains: u32,
    pub resume: Resume,
}

fn progress(counter: &'static Counter, steps: u32, _chains: u32, resume: Resume) -> Progress {
    counter.record(u64::from(steps));
    Progress {
        steps,
        #[cfg(test)]
        chains: _chains,
        resume,
    }
}

struct Blocks<'a> {
    index: &'a [BlkEntry],
    arena: &'a [FastOp],
    epoch: u32,
}

impl<'a> Blocks<'a> {
    fn get(&self, ip: u64) -> Option<(usize, &'a [FastOp])> {
        let slot = BlockCache::slot(ip);
        let e = self.index.get(slot)?;
        if e.ip != ip || e.fast_gen != self.epoch || e.gen != 0 {
            return None;
        }
        let start = e.off as usize;
        let ops = self.arena.get(start..start + usize::from(e.len))?;
        (ops.first()?.ip == ip).then_some((slot, ops))
    }
}

/// A pure update with invariant operands and dead flags. Evaluation is
/// modulo the destination width. Repeated XOR still counts as a write when
/// the even number of applications restores the low bits.
struct Update {
    dst: u8,
    width: u8,
    op: u8,
    value: u64,
}

impl Update {
    fn parse(cpu: &Cpu, op: &FastOp, count: Count) -> Option<Self> {
        if !writable(op.r0) || op.r0 == count.reg || !matches!(op.w, 32 | 64) {
            return None;
        }
        let (kind, value) = match op.kind {
            K_INC_R => (A_ADD, 1),
            K_DEC_R => (A_SUB, 1),
            K_LEA if op.base == op.r0 && op.index == RNONE => (A_ADD, op.disp as u64),
            K_ALU_RI => (op.x, op.imm),
            K_ALU_RR if op.r1 < 16 && ![4, count.reg, op.r0].contains(&op.r1) => {
                (op.x, cpu.rget(op.r1, op.w))
            }
            _ => return None,
        };
        if !matches!(kind, A_ADD | A_SUB | A_XOR | A_AND | A_OR) {
            return None;
        }
        Some(Self {
            dst: op.r0,
            width: op.w,
            op: kind,
            value,
        })
    }

    #[inline(always)]
    fn apply(&self, cpu: &mut Cpu, n: u32) {
        if n == 0 {
            return;
        }
        let x = cpu.rget(self.dst, self.width);
        let rhs = self.value;
        let result = match self.op {
            A_ADD => x.wrapping_add(rhs.wrapping_mul(u64::from(n))),
            A_SUB => x.wrapping_sub(rhs.wrapping_mul(u64::from(n))),
            A_XOR if n & 1 != 0 => x ^ rhs,
            A_XOR => x,
            A_AND => x & rhs,
            A_OR => x | rhs,
            _ => unreachable!(),
        };
        cpu.rset(self.dst, self.width, result);
    }
}

fn latch(ops: &[FastOp], head: u64) -> Option<Count> {
    let [advance, branch] = ops else {
        return None;
    };
    if branch.kind != K_JCC || branch.imm != head {
        return None;
    }
    Count::parse(advance, branch.x)
}

fn diamond(
    cpu: &mut Cpu,
    blocks: &Blocks<'_>,
    test: &FastOp,
    branch: &FastOp,
    limit: u32,
) -> Option<Progress> {
    let (skip, tail) = blocks.get(branch.imm)?;
    let (fall, body) = blocks.get(next(branch))?;
    let (op, suffix) = body.split_first()?;
    // Require the shared suffix to agree byte-for-byte as decoded FastOps.
    // The taken and fallthrough paths have separate cache entries.
    if suffix != tail || next(op) != branch.imm {
        return None;
    }
    let count = latch(tail, test.ip)?;
    let update = Update::parse(cpu, op, count)?;
    if test.r0 != count.reg || !matches!(test.w, 8 | 16 | 32 | 64) || test.w > count.width {
        return None;
    }
    let mask = W_MASK[(test.w >> 4) as usize];
    let rhs = match test.kind {
        K_CMPJ_RI => test.imm & mask,
        K_CMPJ_RR if test.r1 < 16 && test.r1 != update.dst && test.r1 != count.reg => {
            cpu.rget(test.r1, test.w)
        }
        _ => return None,
    };
    let n = count.trips(cpu, limit);
    let start = cpu.rget(count.reg, count.width);
    let delta = count.delta();
    let applied = |i: u32| {
        let x = start.wrapping_add_signed(delta * i64::from(i)) & mask;
        let zero = if test.x == A_TEST {
            x & rhs == 0
        } else {
            x == rhs
        };
        zero != (branch.x == 5)
    };
    let changes = (0..n).map(|i| u32::from(applied(i))).sum::<u32>();
    let slot = if applied(n - 1) { fall } else { skip };
    update.apply(cpu, changes);
    count.finish(cpu, n);
    Some(progress(
        &DIAMOND,
        4 * n + changes - 1,
        2 * n - 1,
        Resume::Branch(slot),
    ))
}

// Keep the push/pop loop separate from register and flag recovery so
// the host can keep the trip count and current destination in registers.
#[inline(never)]
unsafe fn check_returns(
    rsp: usize,
    ret_ip: u64,
    n: u32,
    mut read_return: impl FnMut(usize) -> u64,
) -> Option<(u32, u64)> {
    for i in 0..n {
        unsafe { mem::store_rel(rsp, 64, ret_ip) };
        let destination = read_return(rsp);
        if destination != ret_ip {
            return Some((i, destination));
        }
    }
    None
}

unsafe fn calls(
    cpu: &mut Cpu,
    blocks: &Blocks<'_>,
    call: &FastOp,
    limit: u32,
    read_return: impl FnMut(usize) -> u64,
) -> Option<Progress> {
    if !mem::tso() {
        return None;
    }
    let ret_ip = next(call);
    let (latch_slot, tail) = blocks.get(ret_ip)?;
    let count = latch(tail, call.ip)?;
    let target = match call.kind {
        K_CALL => call.imm,
        K_CALL_R if call.r0 < 16 && ![4, count.reg].contains(&call.r0) => cpu.gpr[call.r0 as usize],
        _ => return None,
    };
    let (_, leaf) = blocks.get(target)?;
    let [action, ret] = leaf else {
        return None;
    };
    let update = Update::parse(cpu, action, count)?;
    if ret.kind != K_RET || ret.imm != 0 || (call.kind == K_CALL_R && call.r0 == update.dst) {
        return None;
    }
    let rsp = cpu.gpr[4].wrapping_sub(8);
    if !is_valid_guest_range(rsp, 8) {
        return None;
    }
    let n = count.trips(cpu, limit);
    // The leaf cannot read or write RSP or memory. Still perform each real
    // stack push and pop, preserving order with any external stack observer.
    if let Some((i, destination)) = unsafe { check_returns(rsp as usize, ret_ip, n, read_return) } {
        // Complete earlier trips, then recover the interrupted leaf's
        // exact flag producer, including preserved CF for INC and DEC.
        if i != 0 {
            update.apply(cpu, i);
            count.finish(cpu, i);
        }
        let fx = unsafe { exec(cpu, action) };
        debug_assert!(matches!(fx, Fx::Done));
        cpu.rip = destination;
        return Some(progress(
            &LEAF,
            5 * i + 3,
            3 * i + 1,
            Resume::Returned(ret.ip),
        ));
    }
    update.apply(cpu, n);
    count.finish(cpu, n);
    Some(progress(
        &LEAF,
        5 * n - 1,
        3 * n - 1,
        Resume::Branch(latch_slot),
    ))
}

/// # Safety
/// Same memory and epoch guarantees as the enclosing interpreter burst.
/// The caller must use the returned resume location within the same burst.
#[inline(never)]
pub(in crate::emu) unsafe fn run(
    cpu: &mut Cpu,
    index: &[BlkEntry],
    arena: &[FastOp],
    head: u64,
    epoch: u32,
    budget: u32,
) -> Option<Progress> {
    if epoch == 0 || budget < 4 {
        return None;
    }
    let blocks = Blocks {
        index,
        arena,
        epoch,
    };
    let (slot, ops) = blocks.get(head)?;
    if !candidate(ops) {
        return None;
    }
    // Leaf calls and diamonds cost at most five operations. Row scans
    // charge each path as it is encountered, including a partial last row.
    let limit = (budget / 5).min(u32::from(u16::MAX));
    match ops {
        [test, branch] if limit != 0 => diamond(cpu, &blocks, test, branch, limit),
        [call] if limit != 0 => unsafe {
            calls(cpu, &blocks, call, limit, |p| mem::load_acq(p, 64))
        },
        [_, _, _] => unsafe { filter::run(cpu, &blocks, slot, ops, budget) },
        [_, _, _, _, ..] if expand::candidate(ops) => unsafe {
            expand::run(cpu, &blocks, ops, budget)
        },
        [_, _, _, _, ..] => unsafe { rows::run(cpu, &blocks, slot, ops, budget) },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unexpected_return_uses_real_stack_value_and_recovers_last_flags() {
        let mut bc = Box::new(BlockCache::new());
        let head = 0x10000;
        let leaf = head + 0x200;
        let ret_ip = head + 5;
        let call = FastOp {
            kind: K_CALL,
            ip: head,
            len: 5,
            imm: leaf,
            ..Default::default()
        };
        let body = FastOp {
            kind: K_INC_R,
            ip: leaf,
            len: 2,
            w: 32,
            r0: 0,
            ..Default::default()
        };
        let ret = FastOp {
            kind: K_RET,
            ip: leaf + 2,
            len: 1,
            ..Default::default()
        };
        let advance = FastOp {
            kind: K_ALU_RI,
            x: A_ADD,
            ip: ret_ip,
            len: 3,
            r0: 8,
            w: 32,
            imm: u64::MAX,
            ..Default::default()
        };
        let back = FastOp {
            kind: K_JCC,
            x: 6,
            ip: ret_ip + 3,
            len: 2,
            imm: head,
            ..Default::default()
        };
        bc.ops[..4].copy_from_slice(&[body, ret, advance, back]);
        for (ip, off) in [(leaf, 0), (ret_ip, 2)] {
            bc.index[BlockCache::slot(ip)] = BlkEntry {
                ip,
                off,
                len: 2,
                fast_gen: 17,
                ..Default::default()
            };
        }
        let blocks = Blocks {
            index: &bc.index,
            arena: &bc.ops,
            epoch: 17,
        };
        for interrupted in [0, 1, 2, 9, 15] {
            let mut stack = [0x11u8; 24];
            let mut cpu = Cpu::new_zeroed();
            cpu.gpr[4] = stack.as_mut_ptr() as u64 + 11;
            cpu.gpr[0] = 0x7fff_fffe;
            cpu.gpr[8] = 16;
            cpu.jx.lb_on = 1;
            let mut reference = cpu.clone();
            for _ in 0..interrupted {
                unsafe {
                    exec(&mut reference, &body);
                    exec(&mut reference, &advance);
                }
            }
            unsafe { exec(&mut reference, &body) };
            let target = 0x23456;
            let mut pops = 0;
            let result = unsafe {
                calls(&mut cpu, &blocks, &call, 16, |p| {
                    assert_eq!(mem::load_acq(p, 64), ret_ip);
                    if pops == interrupted {
                        mem::store_rel(p, 64, target);
                    }
                    pops += 1;
                    mem::load_acq(p, 64)
                })
            }
            .unwrap();
            assert!(matches!(result.resume, Resume::Returned(ip) if ip==ret.ip));
            assert_eq!(result.steps, 5 * interrupted + 3);
            assert_eq!(result.chains, 3 * interrupted + 1);
            assert_eq!(pops, interrupted + 1);
            assert_eq!(cpu.rip, target);
            assert_eq!(cpu.gpr, reference.gpr);
            assert_eq!(cpu.last_bits, reference.last_bits);
            assert_eq!(cpu.rflags(), reference.rflags());
            assert_eq!(cpu.pfv, reference.pfv);
            assert_eq!(u64::from_le_bytes(stack[3..11].try_into().unwrap()), target);
        }
    }
}
