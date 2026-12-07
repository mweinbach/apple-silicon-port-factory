//! A guarded continuation for variable-width table readers. Unlike a
//! converged diamond, a trace contains only the arm it actually follows.
//! On any other outcome the actual conditional branch remains unexecuted.
use super::*;

#[derive(Clone, Copy, Default)]
enum Setup {
    #[default]
    Empty,
    Copy(u8, u8, u8),
    Add(u8, u8),
    Shr(u8, u8),
    Load(u8, i32),
    Accumulate(u8, i32),
    LoadSum(u8, i32, i32),
    ShrAdd(u8, u8, u8),
    Extract(u8, u8, u8),
    ShiftPair(u8, u8, u8, u8, u8),
    AddCopy(u8, u8, u8),
}

impl Setup {
    fn then(self, next: Self) -> Option<Self> {
        match (self, next) {
            (Self::Load(r, a), Self::Accumulate(d, b)) if d == r => Some(Self::LoadSum(r, a, b)),
            (Self::Shr(r, by), Self::Add(d, other)) if d == r && other != r => {
                Some(Self::ShrAdd(r, by, other))
            }
            (Self::Copy(r, src, _), Self::Shr(d, by)) if d == r => Some(Self::Extract(r, src, by)),
            (Self::Shr(r, by), Self::Extract(d, src, n)) => Some(Self::ShiftPair(r, by, d, src, n)),
            (Self::Add(r, src), Self::Copy(d, base, 64)) if r == base => {
                Some(Self::AddCopy(r, src, d))
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Moves {
    ops: [Setup; 16],
    n: usize,
}

impl Moves {
    fn compile(&mut self, input: &[FastOp], frame: &mut Frame) -> Option<()> {
        for op in input {
            if !writable(op.r0) || op.r0 == 1 {
                return None;
            }
            let dst = op.r0;
            let mut step = match (op.kind, op.w) {
                (K_MOV_RR, 32 | 64) if op.r1 < 16 => Setup::Copy(dst, op.r1, op.w),
                (K_ALU_RR, 64) if op.r1 < 16 && op.x == A_ADD => Setup::Add(dst, op.r1),
                (K_SHIFT_RI, 32) if op.x == S_SHR && (1..32).contains(&op.imm) => {
                    Setup::Shr(dst, op.imm as u8)
                }
                (K_MOV_RM, 64) => Setup::Load(dst, frame.offset(op)?),
                (K_ALU_RM, 64) if op.x == A_ADD => Setup::Accumulate(dst, frame.offset(op)?),
                _ => return None,
            };
            // Only register results survive until the next cursor subtraction
            // or compare. Keep frame reads in their original order. An
            // extraction can itself pair with a preceding shift.
            while self.n != 0 {
                let Some(pair) = self.ops[self.n - 1].then(step) else {
                    break;
                };
                self.n -= 1;
                step = pair;
            }
            *self.ops.get_mut(self.n)? = step;
            self.n += 1;
        }
        Some(())
    }

    // Every frame access has already passed the numeric range check.
    // The next cursor subtraction or comparison overwrites these flags.
    #[inline(always)]
    unsafe fn run<const TRACK: bool>(&self, cpu: &mut Cpu, base: u64) {
        for &op in &self.ops[..self.n] {
            match op {
                Setup::Copy(dst, src, w) => cpu.rset_mode(TRACK, dst, w, cpu.rget(src, w)),
                Setup::Add(dst, src) => cpu.rset_mode(
                    TRACK,
                    dst,
                    64,
                    cpu.rget(dst, 64).wrapping_add(cpu.rget(src, 64)),
                ),
                Setup::Shr(dst, amount) => {
                    cpu.rset_mode(TRACK, dst, 32, cpu.rget(dst, 32) >> amount)
                }
                Setup::Load(dst, off) => cpu.rset_mode(TRACK, dst, 64, unsafe { read(base, off) }),
                Setup::Accumulate(dst, off) => cpu.rset_mode(
                    TRACK,
                    dst,
                    64,
                    cpu.rget(dst, 64).wrapping_add(unsafe { read(base, off) }),
                ),
                Setup::LoadSum(d, a, b) => {
                    let x = unsafe { read(base, a) };
                    let y = unsafe { read(base, b) };
                    cpu.rset_mode(TRACK, d, 64, x.wrapping_add(y));
                }
                Setup::ShrAdd(d, by, other) => {
                    let x = cpu.rget(d, 32) >> by;
                    cpu.rset_mode(TRACK, d, 64, x.wrapping_add(cpu.rget(other, 64)));
                }
                Setup::Extract(d, src, by) => cpu.rset_mode(TRACK, d, 32, cpu.rget(src, 32) >> by),
                Setup::ShiftPair(r, by, d, src, n) => {
                    // The second shift can consume the first result.
                    cpu.rset_mode(TRACK, r, 32, cpu.rget(r, 32) >> by);
                    cpu.rset_mode(TRACK, d, 32, cpu.rget(src, 32) >> n);
                }
                Setup::AddCopy(r, src, d) => {
                    let sum = cpu.rget(r, 64).wrapping_add(cpu.rget(src, 64));
                    cpu.rset_mode(TRACK, r, 64, sum);
                    cpu.rset_mode(TRACK, d, 64, sum);
                }
                Setup::Empty => unreachable!(),
            }
        }
    }
}

#[inline(always)]
unsafe fn read(base: u64, off: i32) -> u64 {
    unsafe { mem::load_acq(base.wrapping_add_signed(i64::from(off)) as usize, 64) }
}

// All frame addresses are relative to one register that the suffix
// never writes. Check the numeric range again *after* each table pass.
// Reload even immediately after a store, since the two may alias.
#[derive(Default)]
struct Frame {
    bounds: Option<(u8, i32, i32)>,
}

impl Frame {
    fn offset(&mut self, op: &FastOp) -> Option<i32> {
        let d = i32::try_from(op.disp).ok()?;
        let (base, lo, hi) = self.bounds.get_or_insert((op.base, d, d));
        if op.base >= RNONE || op.base != *base || op.index != RNONE {
            return None;
        }
        *lo = (*lo).min(d);
        *hi = (*hi).max(d);
        Some(d)
    }
}

#[derive(Default)]
struct Emit {
    dest: u8,
    delta: u8,
    stream: u8,
    shift: u8,
    table: u8,
    table_disp: i64,
    word: u8,
    output_disp: i64,
    reload: Option<(u8, i32)>,
    left: usize,
}

impl Emit {
    fn compile<'a>(ops: &'a [FastOp], frame: &mut Frame) -> Option<(Self, &'a FastOp)> {
        let [add, copy, shift, load, store, move_count, extract, consume, test, extra @ .., _] =
            ops
        else {
            return None;
        };
        let (dest, bits, word) = (add.r0, copy.r1, load.r0);
        if !writable(dest)
            || !writable(bits)
            || !writable(word)
            || [dest, bits, word].contains(&1)
            || dest == word
            || bits == word
            || add.r1 >= RNONE
            || (add.kind, add.w, add.x) != (K_ALU_RR, 64, A_ADD)
            || (copy.kind, copy.w, copy.r0) != (K_MOV_RR, 64, 1)
            || (shift.kind, shift.w, shift.r0, shift.x) != (K_SHIFT_RI, 64, 1, S_SHR)
            || !(48..64).contains(&shift.imm)
            || (load.kind, load.w, load.index, load.x >> 6) != (K_MOV_RM, 32, 1, 2)
            || load.base >= RNONE
            || load.base == 1
            || (store.kind, store.w, store.base, store.index, store.r1)
                != (K_MOV_MR, 16, dest, RNONE, word)
            || (move_count.kind, move_count.w, move_count.r0, move_count.r1)
                != (K_MOV_RR, 32, 1, word)
            || (extract.kind, extract.w, extract.r0, extract.x, extract.imm)
                != (K_SHIFT_RI, 32, 1, S_SHR, 16)
            || (consume.kind, consume.w, consume.r0, consume.x) != (K_SHIFT_RCL, 64, bits, S_SHL)
            || !matches!(test.kind, K_ALU_RR | K_CMPJ_RR)
            || (test.w, test.x, test.r1) != (32, A_TEST, test.r0)
            || !writable(test.r0)
            || test.r0 == 1
        {
            return None;
        }
        let reload = match extra {
            [] => None,
            [op] if (op.kind, op.w) == (K_MOV_RM, 64) && writable(op.r0) && op.r0 != test.r0 => {
                Some((op.r0, frame.offset(op)?))
            }
            _ => return None,
        };
        Some((
            Self {
                dest,
                delta: add.r1,
                stream: bits,
                shift: shift.imm as u8,
                table: load.base,
                table_disp: load.disp,
                word,
                output_disp: store.disp,
                reload,
                left: ops.len() - 2,
            },
            test,
        ))
    }

    #[inline(always)]
    unsafe fn run<const TRACK: bool>(&self, cpu: &mut Cpu, base: u64) -> Result<(), usize> {
        let (a, b) = (cpu.rget(self.dest, 64), cpu.rget(self.delta, 64));
        let out = a.wrapping_add(b);
        cpu.rset_mode(TRACK, self.dest, 64, out);
        let bits = cpu.rget(self.stream, 64);
        let table = cpu
            .rget(self.table, 64)
            .wrapping_add_signed(self.table_disp)
            .wrapping_add((bits >> self.shift) * 4);
        let output = out.wrapping_add_signed(self.output_disp);
        // Nothing after ADD has happened yet. A refused lookup or
        // output leaves the original MOV and both accesses to FastOp.
        if !is_valid_guest_range(table, 4) || !is_valid_guest_range(output, 2) {
            cpu.update_flags_add(a, b, 64);
            return Err(self.left);
        }
        let word = unsafe { mem::load_acq(table as usize, 32) };
        unsafe { mem::store_rel(output as usize, 16, word) };
        cpu.rset_mode(TRACK, self.word, 32, word);
        cpu.rset_mode(TRACK, 1, 32, word >> 16);
        // A zero count preserves the previous width and register value.
        let amount = (word >> 16) & 63;
        if amount != 0 {
            cpu.rset_mode(TRACK, self.stream, 64, bits << amount);
        }
        if let Some((dst, off)) = self.reload {
            cpu.rset_mode(TRACK, dst, 64, unsafe { read(base, off) });
        }
        Ok(())
    }
}

#[derive(Default)]
struct Stage {
    path: Path,
    source: u8,
    cursor: u8,
    offset: i32,
    delta: u8,
    setup: Moves,
    left: usize,
    emit: Option<Emit>,
}

#[derive(Default)]
pub(super) struct Guarded {
    frame: Frame,
    stages: [Stage; LANES],
    len: usize,
    end: Moves,
    lhs: u8,
    limit: i32,
    pub(super) cc: u8,
    pub(super) cost: u32,
}

impl Guarded {
    #[cold]
    pub(super) fn compile<'a>(
        proof: &mut Proof,
        blocks: &Blocks<'a>,
        head: u64,
        mut test: &'a FastOp,
        mut branch: &'a FastOp,
    ) -> Option<Self> {
        if !self_test(test) {
            return None;
        }
        let mut g = Self::default();
        let mut writes = 1u16 << 1;
        for i in 0..LANES {
            if branch.kind != K_JCC || !matches!(branch.x, 5 | 6) {
                return None;
            }
            let source = test.r0;
            // Only the high-word arm is admitted. A nonzero low word
            // resumes at TEST's branch, even if the other arm is warm.
            let (path, body) = proof.arm(blocks, branch, source, true)?;
            let pos = body
                .iter()
                .position(|op| op.kind == K_ALU_RR && op.x == A_SUB)?
                .checked_sub(1)?;
            let (setup, rest) = body.split_at(pos);
            let [old, sub, spill, load, set, mask, left, after @ ..] = rest else {
                return None;
            };
            let ptr = old.r0;
            if !writable(ptr)
                || ptr == 1
                || sub.r1 >= RNONE
                || (old.kind, old.w) != (K_MOV_RM, 64)
                || (sub.kind, sub.w, sub.r0, sub.x) != (K_ALU_RR, 64, ptr, A_SUB)
                || (
                    spill.kind,
                    spill.w,
                    spill.r1,
                    spill.base,
                    spill.index,
                    spill.disp,
                ) != (K_MOV_MR, 64, ptr, old.base, RNONE, old.disp)
                || (load.kind, load.w, load.r0, load.base, load.index, load.disp)
                    != (K_MOV_RM, 64, source, ptr, RNONE, 0)
                || (set.kind, set.w, set.r0, set.x, set.imm) != (K_ALU_RI, 64, source, A_OR, 1)
                || (mask.kind, mask.w, mask.r0, mask.x, mask.imm) != (K_ALU_RI, 8, 1, A_AND, 7)
                || (left.kind, left.w, left.r0, left.x) != (K_SHIFT_RCL, 64, source, S_SHL)
            {
                return None;
            }
            writes |= 1 << source;
            for op in body {
                if !matches!(op.kind, K_MOV_MR | K_JCC | K_CMPJ_RR | K_CMPJ_RM) {
                    writes |= 1u16.checked_shl(u32::from(op.r0))?;
                }
            }
            let stage = &mut g.stages[i];
            stage.path = path;
            stage.source = source;
            stage.cursor = ptr;
            stage.delta = sub.r1;
            stage.offset = g.frame.offset(old)?;
            stage.setup.compile(setup, &mut g.frame)?;
            // A refused word read is after three committed cursor ops.
            // Resume::Before counts following ops, including the branch.
            stage.left = rest.len() - 4;
            g.len += 1;
            g.cost += path.steps;
            let [finish @ .., cmp, jcc] = after else {
                return None;
            };
            branch = jcc;
            if (cmp.kind, cmp.w, cmp.x) == (K_CMPJ_RM, 64, A_CMP) {
                if cmp.r0 >= RNONE
                    || jcc.kind != K_JCC
                    || !(1..=16).contains(&jcc.x)
                    || next(jcc) != head
                {
                    return None;
                }
                g.end.compile(finish, &mut g.frame)?;
                g.lhs = cmp.r0;
                g.limit = g.frame.offset(cmp)?;
                g.cc = jcc.x;
                if writes & (1 << g.frame.bounds?.0) != 0 {
                    return None;
                }
                return Some(g);
            }
            let (emit, next_test) = Emit::compile(after, &mut g.frame)?;
            stage.emit = Some(emit);
            test = next_test;
        }
        None
    }

    #[inline(never)]
    pub(super) unsafe fn advance(
        &self,
        cpu: &mut Cpu,
        steps: &mut u32,
        links: &mut u32,
        tail: &mut usize,
    ) -> Result<(), usize> {
        // Every stage executes without host callbacks. Choose the mode
        // once instead of testing it for each guest register write.
        if cpu.jx.lb_on != 0 {
            unsafe { self.advance_inner::<true>(cpu, steps, links, tail) }
        } else {
            unsafe { self.advance_inner::<false>(cpu, steps, links, tail) }
        }
    }

    #[inline(never)]
    unsafe fn advance_inner<const TRACK: bool>(
        &self,
        cpu: &mut Cpu,
        steps: &mut u32,
        links: &mut u32,
        tail: &mut usize,
    ) -> Result<(), usize> {
        let (frame, lo, hi) = self.frame.bounds.unwrap();
        let base = cpu.rget(frame, 64);
        let valid = is_valid_guest_range(base.wrapping_add_signed(i64::from(lo)), 8)
            && is_valid_guest_range(base.wrapping_add_signed(i64::from(hi)), 8);
        for stage in &self.stages[..self.len] {
            let bits = cpu.rget(stage.source, 64);
            if bits as u32 != 0 || !valid {
                cpu.update_flags_logic(bits, 32);
                return Err(0);
            }
            *steps += stage.path.steps;
            *links += stage.path.links;
            *tail = stage.path.slot;
            let hi = bits >> 32;
            let count = (hi as u32).trailing_zeros() | 32;
            cpu.rset_mode(TRACK, stage.source, 64, hi);
            cpu.rset_mode(TRACK, 1, 32, u64::from(count));
            unsafe { stage.setup.run::<TRACK>(cpu, base) };
            let old = unsafe { read(base, stage.offset) };
            cpu.rset_mode(TRACK, stage.cursor, 64, old);
            let delta = cpu.rget(stage.delta, 64);
            let ptr = old.wrapping_sub(delta);
            cpu.rset_mode(TRACK, stage.cursor, 64, ptr);
            let at = base.wrapping_add_signed(i64::from(stage.offset));
            unsafe { mem::store_rel(at as usize, 64, ptr) };
            if !is_valid_guest_range(ptr, 8) {
                cpu.update_flags_sub(old, delta, 64);
                return Err(stage.left);
            }
            let word = unsafe { mem::load_acq(ptr as usize, 64) };
            cpu.rset_mode(TRACK, 1, 8, u64::from(count & 7));
            cpu.rset_mode(TRACK, stage.source, 64, (word | 1) << (count & 7));
            if let Some(emit) = &stage.emit {
                unsafe { emit.run::<TRACK>(cpu, base) }?;
            }
        }
        unsafe { self.end.run::<TRACK>(cpu, base) };
        let rhs = unsafe { read(base, self.limit) };
        cpu.cmp_or_test(A_CMP, cpu.rget(self.lhs, 64), rhs, 64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check<const TRACK: bool>(ops: &[FastOp]) {
        let mut moves = Moves::default();
        moves.compile(ops, &mut Frame::default()).unwrap();
        assert_eq!(moves.n, 1);
        for seed in [0u64, 1, 0x8000_0001_ffff_fff0, u64::MAX] {
            let mut cpu = Cpu::new_zeroed();
            cpu.gpr = core::array::from_fn(|r| seed.wrapping_add(13 * r as u64));
            cpu.last_bits = [8; 16];
            cpu.jx.lb_on = u8::from(TRACK);
            let mut expected = cpu.clone();
            for op in ops {
                assert!(matches!(unsafe { exec(&mut expected, op) }, Fx::Done));
            }
            unsafe { moves.run::<TRACK>(&mut cpu, 0) };
            // The next subtraction or comparison supplies every flag.
            assert_eq!(cpu.gpr, expected.gpr);
            assert_eq!(cpu.last_bits, expected.last_bits);
        }
    }

    #[test]
    fn folded_setup_moves_preserve_overlaps_and_width_tracking() {
        for r in [2, 8, 15] {
            for src in [1, 2, 8, 15] {
                for dst in [2, 8, 15] {
                    let add = FastOp {
                        kind: K_ALU_RR,
                        x: A_ADD,
                        w: 64,
                        r0: r,
                        r1: src,
                        ..Default::default()
                    };
                    let copy = FastOp {
                        kind: K_MOV_RR,
                        w: 64,
                        r0: dst,
                        r1: r,
                        ..Default::default()
                    };
                    check::<false>(&[add, copy]);
                    check::<true>(&[add, copy]);
                    for w in [32, 64] {
                        let shift = FastOp {
                            kind: K_SHIFT_RI,
                            x: S_SHR,
                            w: 32,
                            imm: 24,
                            r0: r,
                            ..Default::default()
                        };
                        let pair = [
                            shift,
                            FastOp { r1: src, w, ..copy },
                            FastOp {
                                r0: dst,
                                imm: 3,
                                ..shift
                            },
                        ];
                        check::<false>(&pair);
                        check::<true>(&pair);
                    }
                }
            }
        }
        let add = Setup::Add(2, 3);
        assert!(add.then(Setup::Copy(5, 2, 32)).is_none());
        assert!(add.then(Setup::Copy(5, 3, 64)).is_none());
    }
}
