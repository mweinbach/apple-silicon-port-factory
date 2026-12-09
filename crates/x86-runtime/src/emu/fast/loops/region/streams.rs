//! Unrolled, interleaved table decoders. The fixed-width path consumes the high
//! bits of a register, shifts by CL from the loaded word, and emits CH.
//! Keep the actual table reads and byte stores in program order, including
//! when an output aliases a later input. The final compare kills all flags
//! produced by the shifts. No prefix of this recipe may execute on its own.

use super::*;

mod cycle;
mod projected;

pub(in crate::emu) const TAG: u8 = prefix::FIRST - 1;
const BLOCKS: usize = 6;
const SITES: usize = 4;
const _: () = assert!(BLOCKS * BLK_MAX_INSNS <= u8::MAX as usize);
const LANES: usize = 4;
const _: () = {
    assert!(TAG > scalar::LAST);
    assert!(
        SLOT_BYTES * MAX_PLANS + core::mem::size_of::<Cache>() + SITES * projected::MAX_BYTES
            <= TABLE_BYTES
    );
};

fn copy(op: &FastOp) -> bool {
    op.kind == K_MOV_RR && op.w == 64 && writable(op.r0) && op.r0 != 1 && op.r1 < 16 && op.r1 != 1
}

fn lookup(ops: &[FastOp]) -> bool {
    let [mov, shr, load, shl, ..] = ops else {
        return false;
    };
    (mov.kind, mov.w, mov.r0) == (K_MOV_RR, 64, 1)
        && writable(mov.r1)
        && mov.r1 != 1
        && (shr.kind, shr.w, shr.r0, shr.x) == (K_SHIFT_RI, 64, 1, S_SHR)
        && (48..64).contains(&shr.imm)
        && (load.kind, load.r0, load.x, load.index) == (K_MOVZX_RM, 1, (1 << 6) | 16, 1)
        && matches!(load.w, 32 | 64)
        && load.base < 16
        && load.base != 1
        && (shl.kind, shl.w, shl.r0, shl.x) == (K_SHIFT_RCL, 64, mov.r1, S_SHL)
}

fn output(op: &FastOp) -> bool {
    (op.kind, op.r0, op.r1, op.w, op.x) == (K_HI8, 0x40, 0x81, 8, 0)
        && op.index == RNONE
        && op.base < 16
        && op.base != 1
}

// The complete proof requires all blocks to have acquired their own
// stamps. Only reserve a head with two consecutive complete groups.
pub(in crate::emu) fn candidate(ops: &[FastOp]) -> bool {
    if ops.len() != BLK_MAX_INSNS {
        return false;
    }
    let start = ops.iter().take(8).take_while(|op| copy(op)).count();
    let body = &ops[start..];
    (lookup(body) && output(&body[4]) && lookup(&body[5..]) && output(&body[9]))
        || projected::candidate(ops)
}

#[derive(Clone, Copy, Default)]
struct Lane {
    stream: u8,
    dest: u8,
    disp: u64,
}

#[derive(Default)]
struct Recipe {
    lanes: [Lane; LANES],
    count: u8,
    rounds: u8,
    shift: u8,
    table: u8,
    disp: u64,
    copies: [(u8, u8); 8],
    ncopy: u8,
}

impl Recipe {
    // Keep track of which entry register supplies each address. Moves
    // may reuse a base after its last access. Queue their register effects
    // in order and reject any dependence on a changing stream or RCX.
    fn copies<'a>(
        &mut self,
        mut ops: &'a [FastOp],
        sources: &mut [u8; 16],
    ) -> Option<&'a [FastOp]> {
        while let [op, rest @ ..] = ops {
            if !copy(op) {
                break;
            }
            *self.copies.get_mut(self.ncopy as usize)? = (op.r0, op.r1);
            self.ncopy += 1;
            sources[op.r0 as usize] = sources[op.r1 as usize];
            ops = rest;
        }
        Some(ops)
    }

    fn compile(mut body: &[FastOp]) -> Option<Self> {
        let mut recipe = Self::default();
        let mut sources: [u8; 16] = core::array::from_fn(|i| i as u8);
        let mut live = 0u16;
        let mut groups = 0;
        let mut period = None;
        while !body.is_empty() {
            body = recipe.copies(body, &mut sources)?;
            if body.is_empty() {
                break;
            }
            if !lookup(body) {
                return None;
            }
            let stream = body[0].r1;
            let shift = body[1].imm as u8;
            let table = sources[body[2].base as usize];
            let disp = body[2].disp as u64;
            if groups == 0 {
                (recipe.shift, recipe.table, recipe.disp) = (shift, table, disp);
            } else if (recipe.shift, recipe.table, recipe.disp) != (shift, table, disp) {
                return None;
            }
            let (store, rest) = recipe.copies(&body[4..], &mut sources)?.split_first()?;
            if !output(store) {
                return None;
            }
            let dest = sources[store.base as usize];
            let disp = store.disp as u64;
            if groups > 0 && stream == recipe.lanes[0].stream && period.is_none() {
                period = Some(groups);
            }
            if let Some(width) = period {
                let lane = recipe.lanes[groups % width];
                if stream != lane.stream
                    || dest != lane.dest
                    || disp != lane.disp.wrapping_add((groups / width) as u64)
                {
                    return None;
                }
            } else {
                if live & (1 << stream) != 0 {
                    return None;
                }
                live |= 1 << stream;
                *recipe.lanes.get_mut(groups)? = Lane { stream, dest, disp };
            }
            groups += 1;
            body = rest;
        }
        let width = period?;
        if groups % width != 0
            || live & (1 << recipe.table) != 0
            || recipe.lanes[..width]
                .iter()
                .any(|lane| live & (1 << lane.dest) != 0)
            || recipe.copies[..recipe.ncopy as usize]
                .iter()
                .any(|&(d, s)| live & ((1 << d) | (1 << s)) != 0)
        {
            return None;
        }
        recipe.count = width as u8;
        recipe.rounds = (groups / width) as u8;
        Some(recipe)
    }

    // Verify the entire numeric footprint before the first load. Nothing
    // is prefetched or widened. Zero shift counts preserve the old width.
    #[inline(always)]
    unsafe fn execute<const N: usize>(&self, cpu: &mut Cpu) -> Option<()> {
        debug_assert_eq!(N, self.count as usize);
        let table = cpu.gpr[self.table as usize].wrapping_add(self.disp);
        if table & 1 != 0 || !is_valid_guest_range(table, 2 << (64 - self.shift)) {
            return None;
        }
        let mut words = [0u64; N];
        let mut dest = [0u64; N];
        let mut writes = [0u32; N];
        for i in 0..N {
            let lane = self.lanes[i];
            words[i] = cpu.gpr[lane.stream as usize];
            dest[i] = cpu.gpr[lane.dest as usize].wrapping_add(lane.disp);
            if !is_valid_guest_range(dest[i], self.rounds as usize) {
                return None;
            }
        }
        let mut last = 0;
        for round in 0..u64::from(self.rounds) {
            for i in 0..N {
                let p = table + 2 * (words[i] >> self.shift);
                last = unsafe { mem::load_acq_aligned(p as usize, 16) };
                let bits = last as u32 & 63;
                words[i] <<= bits;
                writes[i] |= bits;
                unsafe { mem::store_rel_aligned((dest[i] + round) as usize, 8, last >> 8) };
            }
        }
        for i in 0..N {
            if writes[i] != 0 {
                cpu.rset(self.lanes[i].stream, 64, words[i]);
            }
        }
        for &(d, s) in &self.copies[..self.ncopy as usize] {
            cpu.rset(d, 64, cpu.gpr[s as usize]);
        }
        cpu.rset(1, 64, last);
        Some(())
    }
}

// These two-byte outputs often straddle a natural boundary. Keep both
// forms of mem::store_rel inline, with exactly one access at guest width.
#[inline(always)]
unsafe fn emit_pair(addr: u64, word: u64) {
    if addr & 1 == 0 {
        unsafe { mem::store_rel_aligned(addr as usize, 16, word) };
    } else {
        unsafe { mem::store_rel_misaligned(addr as usize, 16, word) };
    }
}

enum Plan {
    Fixed(Recipe),
    Projected(projected::Program),
}

impl Plan {
    #[inline(always)]
    unsafe fn execute(
        &self,
        cpu: &mut Cpu,
        parts: &[&[FastOp]],
        scratch: &mut projected::Scratch,
    ) -> Option<()> {
        unsafe {
            match self {
                Self::Projected(program) => program.execute(cpu, parts, scratch),
                Self::Fixed(plan) => match plan.count {
                    1 => plan.execute::<1>(cpu),
                    2 => plan.execute::<2>(cpu),
                    3 => plan.execute::<3>(cpu),
                    4 => plan.execute::<4>(cpu),
                    _ => None,
                },
            }
        }
    }

    #[cold]
    fn compile(parts: &[&[FastOp]]) -> Option<Self> {
        let mut joined = [FastOp::default(); BLOCKS * BLK_MAX_INSNS];
        let mut n = 0;
        for part in parts {
            joined.get_mut(n..n + part.len())?.copy_from_slice(part);
            n += part.len();
        }
        let [body @ .., test, branch] = &joined[..n] else {
            return None;
        };
        if !matches!(test.kind, K_CMPJ_RR | K_CMPJ_RI)
            || !matches!(test.x, A_TEST | A_CMP)
            || !matches!(test.w, 8 | 16 | 32 | 64)
            || test.r0 >= 16
            || (test.kind == K_CMPJ_RR && test.r1 >= 16)
            || branch.kind != K_JCC
        {
            return None;
        }
        Recipe::compile(body)
            .map(Self::Fixed)
            .or_else(|| projected::Program::compile(body).map(Self::Projected))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    head: u64,
    epoch: u32,
    offsets: [u32; BLOCKS],
    len: u8,
}

// Only metadata. Reusing decode storage clears this cache along with
// the other plans. A missing proof always falls back to normal execution.
#[derive(Default)]
pub(in crate::emu) struct Cache {
    entries: [Option<(Identity, Option<Plan>)>; SITES],
    cycle: Option<(Identity, cycle::Cycle)>,
    victim: usize,
}

impl Cache {
    #[cfg(test)]
    pub(in crate::emu) fn retained(&self, ip: u64) -> (bool, bool) {
        let plan = self
            .entries
            .iter()
            .flatten()
            .any(|(id, p)| id.head == ip && p.is_some());
        (plan, matches!(&self.cycle, Some((id, _)) if id.head == ip))
    }

    /// # Safety
    /// The calling burst has excluded observers and precise faults. It
    /// has exclusive access to this thread's cache and guest CPU.
    #[inline(never)]
    pub(in crate::emu) unsafe fn run(
        &mut self,
        cpu: &mut Cpu,
        index: &[BlkEntry],
        arena: &[FastOp],
        head: u64,
        epoch: u32,
        budget: u32,
    ) -> Option<Progress> {
        if epoch == 0 || budget <= BLK_MAX_INSNS as u32 || !mem::tso() {
            return None;
        }
        let blocks = Blocks {
            index,
            arena,
            epoch,
        };
        let mut parts = [&[][..]; BLOCKS];
        let mut key = Identity {
            head,
            epoch,
            offsets: [u32::MAX; BLOCKS],
            len: 0,
        };
        let mut ip = head;
        let mut i = 0;
        let (tail, test) = loop {
            let (slot, ops) = blocks.get(ip)?;
            if i == 0 && index[slot].burst_tag != TAG {
                return None;
            }
            if ops.len() > BLK_MAX_INSNS {
                return None;
            }
            *parts.get_mut(i)? = ops;
            key.offsets[i] = index[slot].off;
            key.len += ops.len() as u8;
            if budget < u32::from(key.len) {
                return None;
            }
            let end = ops.last()?;
            if end.kind == K_JCC {
                if i == 0 || ops.len() < 2 {
                    return None;
                }
                break (slot, &ops[ops.len() - 2]);
            }
            if ops.len() != BLK_MAX_INSNS {
                return None;
            }
            ip = next(end);
            i += 1;
        };
        // A burst may resume in the middle of an unrolled loop. Search
        // all four entries before replacing one, so two such heads that
        // hash to the same slot can retain independent proofs.
        let site = self
            .entries
            .iter()
            .position(|e| matches!(e, Some((id, _)) if *id == key))
            .unwrap_or_else(|| {
                let site = self.victim;
                self.victim = (site + 1) % SITES;
                site
            });
        let entry = &mut self.entries[site];
        if !matches!(entry, Some((old, _)) if *old == key) {
            *entry = Some((key, Plan::compile(&parts[..=i])));
        }
        let (key, recipe) = entry.as_ref()?;
        let plan = recipe.as_ref()?;
        // Every decoded path followed by this continuation must retain
        // its stamp and arena offset. A side entry owns its own plan.
        let valid = matches!(&self.cycle,
            Some((owner, cycle)) if owner == key && cycle.valid(&blocks)
        );
        // Only replace a proved continuation on a successful compile.
        // Most side entries share its suffix but cannot reach their own
        // head from the latch. Never run a saved proof for such an entry.
        let active = if valid {
            self.cycle.as_ref()
        } else if let Some(cycle) =
            cycle::Cycle::compile(plan, &blocks, head, test, parts[i].last()?)
        {
            self.cycle = Some((*key, cycle));
            self.cycle.as_ref()
        } else {
            None
        };
        if let Some((_, cycle)) = active {
            if let Some(done) =
                unsafe { cycle.run(cpu, plan, &parts[..=i], u32::from(key.len), tail, budget) }
            {
                return Some(done);
            }
        }
        unsafe { plan.execute(cpu, &parts[..=i], &mut projected::Scratch::default())? };
        // Plan::compile admitted only a fused register/immediate CMP or
        // TEST. All saved registers now hold their architected values.
        debug_assert!(matches!(test.kind, K_CMPJ_RR | K_CMPJ_RI));
        let rhs = if test.kind == K_CMPJ_RR {
            cpu.rget(test.r1, test.w)
        } else {
            test.imm
        };
        cpu.cmp_or_test(test.x, cpu.rget(test.r0, test.w), rhs, u32::from(test.w));
        Some(progress(
            &STREAMS,
            u32::from(key.len) - 1,
            i as u32,
            Resume::Branch(tail),
        ))
    }
}
