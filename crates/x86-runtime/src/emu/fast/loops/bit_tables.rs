//! Compile integer copies, extracts and masks into the ordered memory
//! operations they feed. Each new memory result gets its own value number.
//! In particular, a reload never aliases the value of a previous store in
//! the compiler, even if the addresses are syntactically identical.

use super::control::{Count, Step};
use super::*;

mod slices;

const ZERO: u8 = 16;
const FIRST: usize = ZERO as usize + 1;
const LIMIT: usize = 48;
type Values = [u64; FIRST + LIMIT];

// A projected value is (slot >> shift) & mask. Copies are aliases until
// either name is defined again. Only full-width results may be pointers.
#[derive(Clone, Copy)]
struct Value {
    slot: u8,
    shift: u8,
    mask: u64,
}

impl Value {
    fn full(slot: u8) -> Self {
        Self {
            slot,
            shift: 0,
            mask: u64::MAX,
        }
    }

    fn narrow(mut self, mask: u64) -> Self {
        self.mask &= mask;
        self
    }

    fn right(mut self, by: u8) -> Self {
        self.shift = (self.shift + by).min(63);
        self.mask >>= by;
        self
    }

    fn plain(self, bits: u8) -> Option<u8> {
        let required = W_MASK[(bits >> 4) as usize];
        (self.shift == 0 && self.mask & required == required).then_some(self.slot)
    }

    #[inline(always)]
    fn get(self, values: &Values) -> u64 {
        (values[self.slot as usize] >> self.shift) & self.mask
    }
}

#[derive(Clone, Copy)]
enum Action {
    Load,
    Save,
    SaveLow,
    Data,
    Table,
    ByteSlices,
}

#[derive(Clone, Copy)]
struct Access {
    kind: Action,
    run: u8,
    base: u8,
    arg: u8,
    mix: u8,
    rotate: u8,
    mask: u32,
    disp: u64,
}

impl Access {
    fn new(addr: Address, kind: Action, arg: u8) -> Self {
        Self {
            kind,
            run: 1,
            base: addr.base,
            arg,
            mix: ZERO,
            rotate: 0,
            mask: 0,
            disp: addr.disp,
        }
    }

    fn load(mut addr: Address, op: &FastOp, regs: &[Value; 16], writes: u16) -> Option<Self> {
        let fixed = |r: u8| r == RNONE || writes & (1u16 << r) == 0;
        if addr.index == RNONE && op.w == 64 && fixed(addr.base) && op.kind == K_MOV_RM {
            return Some(Self::new(addr, Action::Load, ZERO));
        }
        if op.w != 32 || !(op.kind == K_MOV_RM || op.kind == K_ALU_RM && op.x & 63 == A_XOR) {
            return None;
        }
        let mix = if op.kind == K_MOV_RM {
            ZERO
        } else {
            regs[op.r0 as usize].plain(32)?
        };
        if addr.index == RNONE && addr.base < 16 {
            let ptr = regs[addr.base as usize].plain(64)?;
            return Some(Self {
                mix,
                ..Self::new(addr, Action::Data, ptr)
            });
        }
        // SIB terms of scale one are interchangeable. A bounded index and
        // an invariant table base permit a single numeric span check.
        if !fixed(addr.base) && fixed(addr.index) && addr.shift == 0 {
            core::mem::swap(&mut addr.base, &mut addr.index);
        }
        if !fixed(addr.base) {
            return None;
        }
        let index = *regs.get(addr.index as usize)?;
        if index.mask > 0xffff || index.shift as u32 + (64 - index.mask.leading_zeros()) > 32 {
            return None;
        }
        // Fold both the index extraction and address scaling into a word
        // rotate and mask. No bit can wrap into the selected window.
        let rotate = index.shift.wrapping_sub(addr.shift) & 31;
        let mask = (index.mask << addr.shift) as u32;
        Some(Self {
            mix,
            rotate,
            mask,
            ..Self::new(addr, Action::Table, index.slot)
        })
    }

    fn bind(&self, cpu: &Cpu) -> Option<u64> {
        if matches!(self.kind, Action::Data) {
            // A pointer loaded earlier in this trip can only be checked
            // immediately before use. Check entry pointers before any store.
            if self.arg < ZERO {
                let p = cpu.gpr[self.arg as usize].wrapping_add(self.disp);
                if !is_valid_guest_range(p, 4) {
                    return None;
                }
            }
            return Some(self.disp);
        }
        let base = if self.base == RNONE {
            0
        } else {
            cpu.gpr[self.base as usize]
        };
        let p = base.wrapping_add(self.disp);
        let bytes = if matches!(self.kind, Action::Table | Action::ByteSlices) {
            self.mask as usize + 4
        } else {
            8
        };
        is_valid_guest_range(p, bytes).then_some(p)
    }

    // Some word-at-a-time loops interleave independent table chains.
    // Prove one group of hi/lo byte pairs followed by a third-byte round.
    // The tables may alias or have unrelated bases and displacements.
    fn byte_slices(ops: &[Self], start: usize) -> bool {
        let lanes = ops.len() / 3;
        if lanes < 2 || ops.len() != lanes * 3 {
            return false;
        }
        let same = |a: &Self, b: &Self, rotate| {
            matches!(a.kind, Action::Table)
                && a.mask == 0x3fc
                && a.rotate == rotate
                && a.base == b.base
                && a.disp == b.disp
        };
        for j in 0..lanes {
            let a = &ops[j * 2];
            let b = &ops[j * 2 + 1];
            let c = &ops[lanes * 2 + j];
            if !same(a, &ops[0], 6)
                || !same(b, &ops[1], 30)
                || !same(c, &ops[lanes * 2], 14)
                || a.arg as usize >= FIRST + start
                || a.arg != b.arg
                || a.arg != c.arg
                || a.mix != ZERO
                || b.mix as usize != FIRST + start + j * 2
                || c.mix as usize != FIRST + start + j * 2 + 1
            {
                return false;
            }
        }
        true
    }
}

pub(super) struct BitTables {
    round_lanes: u8,
    accesses: Box<[Access]>,
    outputs: Box<[(u8, Value)]>,
    carried: usize,
    pointer: Value,
    counter: Value,
    body: Box<[FastOp]>,
    count: Count,
    step: Step,
}

impl BitTables {
    #[cfg(test)]
    pub(super) fn scheduled_lanes(&self) -> usize {
        usize::from(self.round_lanes)
    }

    #[cfg(test)]
    pub(super) fn slice_lanes(&self) -> usize {
        self.accesses
            .iter()
            .filter(|a| matches!(a.kind, Action::ByteSlices))
            .map(|a| usize::from(a.run) / 3)
            .sum()
    }

    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [ops @ .., advance, test] = body else {
            return None;
        };
        if ops.len() < 6 || !matches!(ops[0].kind, K_MOV_MR | K_ALU_RM) {
            return None;
        }
        let step = Step::parse(advance)?;
        let count = Count::parse(test, cc)?;
        if step.reg == count.reg {
            return None;
        }
        let mut writes = 0u16;
        for op in ops.iter().filter(|op| op.kind != K_MOV_MR) {
            if !matches!(op.w, 32 | 64) || !writable(op.r0) {
                return None;
            }
            writes |= 1 << op.r0;
        }
        let changed = writes | (1 << step.reg) | (1 << count.reg);
        let mut regs: [Value; 16] = core::array::from_fn(|i| Value::full(i as u8));
        let mut accesses = Vec::new();
        let mut tables = 0;
        for op in ops {
            let read = |r: u8| regs.get(r as usize).copied();
            let value = match op.kind {
                K_MOV_RR => read(op.r1)?,
                K_MOVZX_RR if matches!(op.x, 8 | 16) => {
                    read(op.r1)?.narrow(W_MASK[(op.x >> 4) as usize])
                }
                K_HI8 if op.x == 1 && (0x80..=0x83).contains(&op.r1) => {
                    read(op.r1 & 15)?.right(8).narrow(255)
                }
                K_ALU_RI if op.x == A_AND => read(op.r0)?.narrow(op.imm),
                K_SHIFT_RI if op.x == S_SHR && op.imm < u64::from(op.w) => read(op.r0)?
                    .narrow(W_MASK[(op.w >> 4) as usize])
                    .right(op.imm as u8),
                K_MOV_MR if op.w == 64 && accesses.len() < LIMIT => {
                    let addr = Address::new(op)?;
                    if addr.index != RNONE || addr.base != RNONE && changed & (1 << addr.base) != 0
                    {
                        return None;
                    }
                    let input = read(op.r1)?;
                    let kind = if input.plain(64).is_some() {
                        Action::Save
                    } else {
                        if input.shift != 0 || input.mask != u64::from(u32::MAX) {
                            return None;
                        }
                        Action::SaveLow
                    };
                    accesses.push(Access::new(addr, kind, input.slot));
                    continue;
                }
                K_MOV_RM | K_ALU_RM if accesses.len() < LIMIT => {
                    let load = Access::load(Address::new(op)?, op, &regs, changed)?;
                    tables += usize::from(matches!(load.kind, Action::Table));
                    let slot = (FIRST + accesses.len()) as u8;
                    accesses.push(load);
                    Value::full(slot)
                }
                _ => return None,
            };
            regs[op.r0 as usize] = value.narrow(W_MASK[(op.w >> 4) as usize]);
        }
        if tables < 2 {
            return None;
        }
        // Carry only values read on the backedge. Keep the other final
        // definitions for the last iteration or a slow continuation.
        let mut live = 0u16;
        for slot in accesses
            .iter()
            .flat_map(|op| [op.arg, op.mix])
            .chain(regs.iter().map(|value| value.slot))
        {
            if slot < ZERO {
                live |= 1 << slot;
            }
        }
        let mut run = 0;
        for access in accesses.iter_mut().rev() {
            if matches!(access.kind, Action::Table) {
                run += 1;
                access.run = run;
            } else {
                run = 0;
            }
        }
        let mut i = 0;
        while i < accesses.len() {
            let end = i + usize::from(accesses[i].run);
            if Access::byte_slices(&accesses[i..end], i) {
                accesses[i].kind = Action::ByteSlices;
            }
            i = end;
        }
        let mut outputs: Vec<_> = regs
            .into_iter()
            .enumerate()
            .filter(|(i, _)| writes & (1 << i) != 0)
            .map(|(i, value)| (i as u8, value))
            .collect();
        let carried = |r: u8| r != step.reg && r != count.reg && live & (1 << r) != 0;
        outputs.sort_by_key(|&(r, _)| !carried(r));
        let carried = outputs.iter().take_while(|(r, _)| carried(*r)).count();
        Some(Self {
            round_lanes: Self::round_lanes(&accesses),
            accesses: accesses.into(),
            outputs: outputs.into(),
            carried,
            pointer: regs[step.reg as usize],
            counter: regs[count.reg as usize],
            body: ops.into(),
            step,
            count,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.accesses)
            + core::mem::size_of_val(&*self.outputs)
            + core::mem::size_of_val(&*self.body)
    }

    /// Complete a trip with a dynamically invalid address using ordinary
    /// FastOp fault handling. Reconstruct the already consumed prefix from
    /// its actual results, without repeating any load or store.
    #[cold]
    unsafe fn resume(&self, cpu: &mut Cpu, values: &Values, before: usize) {
        let mut issued = 0;
        let saved_ip = cpu.rip;
        for (i, &op) in self.body.iter().enumerate() {
            if i % BLK_MAX_INSNS == 0 {
                cpu.rip = op.ip;
            }
            if i % BLK_MAX_INSNS == BLK_MAX_INSNS - 1 {
                cpu.rip = op.ip.wrapping_add(u64::from(op.len));
            }
            let mut inst = op;
            if issued < before && matches!(op.kind, K_MOV_MR | K_MOV_RM | K_ALU_RM) {
                let value = values[FIRST + issued];
                issued += 1;
                if op.kind == K_MOV_MR {
                    continue;
                }
                // Only MOV and XOR load memory. Recover the operand of
                // each consumed XOR so its flags are restored too.
                if op.kind == K_ALU_RM {
                    inst.kind = K_ALU_RI;
                    inst.x &= 63;
                    inst.imm = value ^ cpu.rget(op.r0, 32);
                } else {
                    inst.kind = K_MOV_RI;
                    inst.imm = value;
                }
            }
            let fx = unsafe { exec(cpu, &inst) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        cpu.rip = saved_ip;
    }

    fn finish(&self, cpu: &mut Cpu, values: &Values) {
        // All guest writes are 32 or 64 bits. Both zero the unwritten
        // high part of the projection and report the full ABI width.
        for &(r, value) in &self.outputs {
            cpu.rset(r, 64, value.get(values));
        }
        // An unmodified cursor or count may have crossed many iterations.
        cpu.gpr[self.step.reg as usize] = self.pointer.get(values);
        cpu.gpr[self.count.reg as usize] = self.counter.get(values);
        self.step.finish(cpu, 1);
        self.count.finish(cpu, 1);
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let mut addresses = [0u64; LIMIT];
        let mut aligned = true;
        for (p, access) in addresses.iter_mut().zip(&self.accesses) {
            let Some(addr) = access.bind(cpu) else {
                return 0;
            };
            *p = addr;
            if matches!(access.kind, Action::Table | Action::ByteSlices) {
                aligned &= (addr | u64::from(access.mask)) & 3 == 0;
            }
        }
        if aligned {
            unsafe {
                match self.round_lanes {
                    5 => self.apply::<true, 5>(cpu, limit, &addresses),
                    4 => self.apply::<true, 4>(cpu, limit, &addresses),
                    _ => self.apply::<true, 0>(cpu, limit, &addresses),
                }
            }
        } else {
            unsafe { self.apply::<false, 0>(cpu, limit, &addresses) }
        }
    }

    /// # Safety
    /// `i` belongs to the current, already bound table run. The reverse
    /// run-length pass stops at the end of the access list (at most LIMIT).
    /// The compiler only assigns inputs from ZERO, the entry registers or
    /// a previously numbered result. Binding checked the entire masked
    /// address range and, for ALIGNED, the base and every possible offset.
    #[inline(always)]
    unsafe fn lookup<const ALIGNED: bool>(
        &self,
        values: &mut Values,
        addresses: &[u64; LIMIT],
        i: usize,
    ) {
        debug_assert!(i < self.accesses.len() && i < LIMIT);
        let access = unsafe { self.accesses.get_unchecked(i) };
        debug_assert!(matches!(access.kind, Action::Table));
        debug_assert!((access.arg as usize) < FIRST + i && (access.mix as usize) < FIRST + i);
        let key = unsafe { *values.get_unchecked(access.arg as usize) } as u32;
        let off = key.rotate_right(u32::from(access.rotate)) & access.mask;
        let p = unsafe { *addresses.get_unchecked(i) } as usize + off as usize;
        let x = if ALIGNED {
            unsafe { mem::load_acq_aligned(p, 32) }
        } else {
            unsafe { mem::load_acq(p, 32) }
        };
        let mix = unsafe { *values.get_unchecked(access.mix as usize) } as u32;
        unsafe { *values.get_unchecked_mut(FIRST + i) = x ^ u64::from(mix) };
    }

    /// # Safety
    /// The compiler proved the whole group with `Access::byte_slices`.
    /// All three address ranges passed binding for every selected offset.
    /// Keep *every* numbered result for live-outs and fault continuation.
    #[inline(always)]
    unsafe fn byte_slices<const ALIGNED: bool>(
        &self,
        values: &mut Values,
        addresses: &[u64; LIMIT],
        i: usize,
        lanes: usize,
    ) {
        let read = |base: u64, key: u32, rot| {
            let p = base as usize + (key.rotate_right(rot) & 0x3fc) as usize;
            if ALIGNED {
                unsafe { mem::load_acq_aligned(p, 32) }
            } else {
                unsafe { mem::load_acq(p, 32) }
            }
        };
        let pair_end = i + lanes * 2;
        let (hi, lo, next) = (addresses[i], addresses[i + 1], addresses[pair_end]);
        for j in 0..lanes {
            let k = i + j * 2;
            unsafe {
                let slot = self.accesses.get_unchecked(k).arg;
                let key = *values.get_unchecked(slot as usize) as u32;
                let x = read(hi, key, 6);
                let y = read(lo, key, 30);
                *values.get_unchecked_mut(FIRST + k) = x;
                *values.get_unchecked_mut(FIRST + k + 1) = x ^ y;
            }
        }
        for j in 0..lanes {
            let k = i + j * 2;
            unsafe {
                let slot = self.accesses.get_unchecked(k).arg;
                let key = *values.get_unchecked(slot as usize) as u32;
                let mix = *values.get_unchecked(FIRST + k + 1);
                *values.get_unchecked_mut(FIRST + pair_end + j) = read(next, key, 14) ^ mix;
            }
        }
    }

    #[inline(always)]
    unsafe fn ordered<const ALIGNED: bool>(
        &self,
        values: &mut Values,
        addresses: &[u64; LIMIT],
    ) -> Result<(), usize> {
        let mut i = 0;
        while i < self.accesses.len() {
            let access = &self.accesses[i];
            let addr = addresses[i];
            let arg = values[access.arg as usize];
            let value = unsafe {
                match access.kind {
                    Action::Load => mem::load_acq(addr as usize, 64),
                    Action::Save | Action::SaveLow => {
                        let x = if matches!(access.kind, Action::SaveLow) {
                            arg as u32 as u64
                        } else {
                            arg
                        };
                        mem::store_rel(addr as usize, 64, x);
                        i += 1;
                        continue;
                    }
                    Action::Data => {
                        let p = addr.wrapping_add(arg);
                        if !is_valid_guest_range(p, 4) {
                            return Err(i);
                        }
                        mem::load_acq(p as usize, 32)
                            ^ u64::from(values[access.mix as usize] as u32)
                    }
                    Action::ByteSlices => {
                        let n = usize::from(access.run);
                        match (ALIGNED, n / 3) {
                            (true, 4) => self.byte_slices::<true>(values, addresses, i, 4),
                            (true, 5) => self.byte_slices::<true>(values, addresses, i, 5),
                            (_, lanes) => self.byte_slices::<ALIGNED>(values, addresses, i, lanes),
                        }
                        i += n;
                        continue;
                    }
                    Action::Table => {
                        let end = i + access.run as usize;
                        debug_assert!(end <= self.accesses.len());
                        // Each step can depend on any preceding result.
                        // Keep the original read and write order when
                        // unrolling the inner loop.
                        while i + 4 <= end {
                            self.lookup::<ALIGNED>(values, addresses, i);
                            self.lookup::<ALIGNED>(values, addresses, i + 1);
                            self.lookup::<ALIGNED>(values, addresses, i + 2);
                            self.lookup::<ALIGNED>(values, addresses, i + 3);
                            i += 4;
                        }
                        while i < end {
                            self.lookup::<ALIGNED>(values, addresses, i);
                            i += 1;
                        }
                        continue;
                    }
                }
            };
            values[FIRST + i] = value;
            i += 1;
        }
        Ok(())
    }

    // N is zero for the general schedule. Only run() may select a nonzero
    // N, after validating alignment and matching the compiled lane count.
    unsafe fn apply<const ALIGNED: bool, const N: usize>(
        &self,
        cpu: &mut Cpu,
        limit: u32,
        addresses: &[u64; LIMIT],
    ) -> u32 {
        let mut banks = [[0u64; FIRST + LIMIT]; 2];
        let [mut values, mut previous] = banks.each_mut();
        values[..16].copy_from_slice(&cpu.gpr);
        previous[..16].copy_from_slice(&cpu.gpr);
        for trip in 0..limit {
            let executed = if N == 0 {
                unsafe { self.ordered::<ALIGNED>(values, addresses) }
            } else {
                unsafe { self.round::<N>(values, addresses) }
            };
            if let Err(i) = executed {
                // Only dynamic data addresses can fail after binding.
                // Reconstruct the prefix from this bank, preserving any
                // values left over from the last complete iteration.
                if trip != 0 {
                    self.finish(cpu, previous);
                }
                unsafe { self.resume(cpu, values, i) };
                self.step.finish(cpu, 1);
                self.count.finish(cpu, 1);
                return trip + 1;
            }
            let next = self
                .counter
                .get(values)
                .wrapping_add_signed(self.count.delta())
                & W_MASK[(self.count.width >> 4) as usize];
            if next == 0 || trip + 1 == limit {
                self.finish(cpu, values);
                return trip + 1;
            }
            // Alternate value banks. Full state for the last completed
            // trip remains available until this trip's final access.
            for &(r, value) in &self.outputs[..self.carried] {
                previous[r as usize] = value.get(values);
            }
            previous[self.count.reg as usize] = next;
            previous[self.step.reg as usize] =
                self.pointer.get(values).wrapping_add(self.step.delta);
            core::mem::swap(&mut values, &mut previous);
        }
        limit
    }
}
