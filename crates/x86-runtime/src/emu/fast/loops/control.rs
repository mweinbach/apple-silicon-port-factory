//! Counted loops and pointer-end loops share the same trip and flag rules.
//! Prove an invariant endpoint before pulling it out of the loop.

use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Step {
    pub reg: u8,
    pub delta: u64,
}

impl Step {
    pub fn parse(op: &FastOp) -> Option<Self> {
        if op.w != 64 || !writable(op.r0) {
            return None;
        }
        let delta = match op.kind {
            K_INC_R => 1,
            K_ALU_RI if op.x == A_ADD => op.imm,
            K_LEA if op.base == op.r0 && op.index == RNONE => op.disp as u64,
            _ => return None,
        };
        // A small positive stride keeps all span and index arithmetic
        // representable even at the largest permitted burst budget.
        (1..=u16::MAX as u64)
            .contains(&delta)
            .then_some(Self { reg: op.r0, delta })
    }

    #[inline]
    pub fn finish(self, cpu: &mut Cpu, trips: u32) {
        let new = cpu.gpr[self.reg as usize].wrapping_add(self.delta * u64::from(trips));
        cpu.rset(self.reg, 64, new);
    }
}

/// A counter whose nonzero result takes the backedge. Keep the
/// original opcode, since ADD -k and SUB k disagree on CF.
#[derive(Clone, Copy)]
pub(super) struct Count {
    pub reg: u8,
    pub width: u8,
    add: bool,
    carry: Carry,
    amount: i32,
}

#[derive(Clone, Copy)]
enum Carry {
    Arithmetic,
    FromEntry,
    Clear,
}

impl Count {
    /// INC/DEC preserve CF. Kernels that leave flags untouched until
    /// finish() can admit these counters if the last writer of carry is
    /// known, or no instruction in the body changes the incoming carry.
    pub fn after(op: &FastOp, cc: u8, body: &[FastOp]) -> Option<Self> {
        if !matches!(op.kind, K_INC_R | K_DEC_R) {
            return Self::parse(op, cc);
        }
        if cc != 6 || !matches!(op.w, 32 | 64) || !writable(op.r0) {
            return None;
        }
        let mut carry = Carry::FromEntry;
        for ins in body.iter().rev() {
            match ins.kind {
                K_MOV_RR | K_MOV_RM | K_MOV_RI | K_MOV_MR | K_MOV_MI | K_MOVZX_RM | K_MOVSX_RM
                | K_LEA | K_INC_R | K_DEC_R => continue,
                K_ALU_RR | K_ALU_RM | K_ALU_RI if matches!(ins.x & 63, A_AND | A_XOR | A_OR) => {
                    carry = Carry::Clear;
                    break;
                }
                _ => return None,
            }
        }
        Some(Self {
            reg: op.r0,
            width: op.w,
            add: op.kind == K_INC_R,
            amount: 1,
            carry,
        })
    }

    pub fn parse(op: &FastOp, cc: u8) -> Option<Self> {
        if cc != 6
            || op.kind != K_ALU_RI
            || !matches!(op.x, A_ADD | A_SUB)
            || !matches!(op.w, 32 | 64)
            || !writable(op.r0)
        {
            return None;
        }
        let imm = if op.w == 32 {
            op.imm as i32 as i64
        } else {
            op.imm as i64
        };
        if !(1..=u16::MAX as u64).contains(&imm.unsigned_abs()) {
            return None;
        }
        Some(Self {
            reg: op.r0,
            width: op.w,
            add: op.x == A_ADD,
            carry: Carry::Arithmetic,
            amount: imm as i32,
        })
    }

    #[inline]
    pub(super) fn delta(self) -> i64 {
        if self.add {
            self.amount as i64
        } else {
            -(self.amount as i64)
        }
    }

    #[inline]
    pub fn trips(self, cpu: &Cpu, limit: u32) -> u32 {
        let start = cpu.rget(self.reg, self.width);
        let delta = self.delta();
        let distance = if delta < 0 {
            start
        } else {
            start.wrapping_neg() & W_MASK[(self.width >> 4) as usize]
        };
        // Neither a zero initial count nor an unreachable residue can
        // encounter zero in this burst. The two 16-bit bounds ensure the
        // total index change is less than 2^32 even for the narrow form.
        debug_assert!(limit <= u32::from(u16::MAX));
        trips_to(distance, delta.unsigned_abs(), limit)
    }

    #[inline]
    pub fn finish(self, cpu: &mut Cpu, trips: u32) {
        let penultimate = cpu
            .rget(self.reg, self.width)
            .wrapping_add_signed(self.delta() * i64::from(trips - 1));
        let imm = self.amount as i64 as u64;
        let incoming = cpu.cf;
        let value = if self.add {
            cpu.update_flags_add(penultimate, imm, u32::from(self.width))
        } else {
            cpu.update_flags_sub(penultimate, imm, u32::from(self.width))
        };
        match self.carry {
            Carry::Arithmetic => {}
            Carry::FromEntry => cpu.cf = incoming,
            Carry::Clear => cpu.cf = false,
        }
        cpu.rset(self.reg, self.width, value);
    }
}

#[inline]
fn trips_to(distance: u64, delta: u64, limit: u32) -> u32 {
    if distance == 0 || distance > delta * u64::from(limit) || distance % delta != 0 {
        limit
    } else {
        (distance / delta) as u32
    }
}

/// A branch controlled either by a separate count or by the incremented
/// address. The caller must prove that `other()` is not written in the body.
#[derive(Clone, Copy)]
pub(super) enum Stop {
    Count(Count),
    Compare {
        end: u8,
        imm: u64,
        cc: u8,
        width: u8,
        reverse: bool,
    },
    Remaining {
        count: Count,
        bound: u64,
        last: u64,
    },
}

impl Stop {
    pub fn parse(op: &FastOp, cc: u8, step: Step) -> Option<Self> {
        if let Some(count) = Count::parse(op, cc) {
            return (count.reg != step.reg).then_some(Self::Count(count));
        }
        if op.x != A_CMP || (op.w != 64 && !(op.w == 32 && cc == 6)) {
            return None;
        }
        let (end, reverse) = match op.kind {
            K_CMPJ_RI if op.r0 == step.reg => (RNONE, false),
            K_CMPJ_RR if op.r0 == step.reg && op.r1 < 16 && op.r1 != step.reg => (op.r1, false),
            K_CMPJ_RR if op.r1 == step.reg && op.r0 < 16 && op.r0 != step.reg => (op.r0, true),
            _ => return None,
        };
        // Normalize the trip calculation to cursor <[=] end. Retain the
        // original operand order for the guest's final arithmetic flags.
        let cc = match (reverse, cc) {
            (_, 6) | (false, 3 | 7 | 13 | 15) => cc,
            (true, 8) => 3,
            (true, 4) => 7,
            (true, 16) => 13,
            (true, 14) => 15,
            _ => return None,
        };
        Some(Self::Compare {
            end,
            imm: op.imm,
            cc,
            width: op.w,
            reverse,
        })
    }

    /// A distinct counter decreases before the body. JA/JAE keeps taking
    /// whole chunks while enough elements remain. Require an exit interval
    /// at least one decrement wide so a second wrap cannot skip it.
    pub fn remaining(dec: &FastOp, test: &FastOp, cc: u8, step: Step) -> Option<Self> {
        let count = Count::parse(dec, 6)?;
        if count.reg == step.reg
            || count.delta() >= 0
            || (test.kind, test.x, test.w, test.r0) != (K_CMPJ_RI, A_CMP, count.width, count.reg)
        {
            return None;
        }
        let bound = test.imm & W_MASK[(count.width >> 4) as usize];
        let last = match cc {
            8 => bound,
            4 => bound.checked_sub(1)?,
            _ => return None,
        };
        (last >= count.delta().unsigned_abs() - 1).then_some(Self::Remaining { count, bound, last })
    }

    pub fn other(self) -> u8 {
        match self {
            Self::Count(down) | Self::Remaining { count: down, .. } => down.reg,
            Self::Compare { end, .. } => end,
        }
    }

    pub fn changed(self, r: u8) -> bool {
        matches!(self, Self::Count(down) | Self::Remaining { count: down, .. } if down.reg == r)
    }

    #[inline]
    pub fn trips(self, cpu: &Cpu, step: Step, limit: u32) -> u32 {
        self.trips_from(cpu, cpu.gpr[step.reg as usize], step.delta, limit)
    }

    /// A comparison may use a recomputed address instead of an induction
    /// register. In that case the incoming value of the scratch register
    /// is unrelated to the first comparison.
    #[inline]
    pub fn trips_from(self, cpu: &Cpu, start: u64, delta: u64, limit: u32) -> u32 {
        match self {
            Self::Count(count) => count.trips(cpu, limit),
            Self::Remaining { count, last, .. } => {
                let amount = count.delta().unsigned_abs();
                let after = cpu.rget(count.reg, count.width).wrapping_sub(amount)
                    & W_MASK[(count.width >> 4) as usize];
                let more = after.saturating_sub(last).div_ceil(amount);
                more.saturating_add(1).min(u64::from(limit)) as u32
            }
            Self::Compare {
                end,
                imm,
                cc,
                width,
                ..
            } => {
                let end = if end == RNONE {
                    imm
                } else {
                    cpu.gpr[end as usize]
                };
                if cc != 6 {
                    // Map JL to the same order as JB. Check for wrap in
                    // that order, including signed overflow at i64::MAX.
                    let sign = if matches!(cc, 13 | 15) { 1 << 63 } else { 0 };
                    let (start, end) = (start ^ sign, end ^ sign);
                    if start.checked_add(delta * u64::from(limit)).is_none() {
                        return 0;
                    }
                    let distance = end.saturating_sub(start);
                    let trips = if matches!(cc, 7 | 15) {
                        // An exact hit still takes the branch. A maximum
                        // endpoint may have no representable successor.
                        (distance / delta).saturating_add(1)
                    } else {
                        distance.div_ceil(delta).max(1)
                    };
                    trips.min(u64::from(limit)) as u32
                } else {
                    trips_to(
                        end.wrapping_sub(start) & W_MASK[(width >> 4) as usize],
                        delta,
                        limit,
                    )
                }
            }
        }
    }

    #[inline]
    pub fn finish(self, cpu: &mut Cpu, step: Step, trips: u32) {
        step.finish(cpu, trips);
        self.finish_test(cpu, step.reg, trips);
    }

    #[inline]
    pub fn finish_test(self, cpu: &mut Cpu, reg: u8, trips: u32) {
        match self {
            Self::Count(count) => count.finish(cpu, trips),
            Self::Remaining { count, bound, .. } => {
                count.finish(cpu, trips);
                cpu.update_flags_sub(
                    cpu.rget(count.reg, count.width),
                    bound,
                    u32::from(count.width),
                );
            }
            Self::Compare {
                end,
                imm,
                width,
                reverse,
                ..
            } => {
                let rhs = if end == RNONE {
                    imm & W_MASK[(width >> 4) as usize]
                } else {
                    cpu.rget(end, width)
                };
                let lhs = cpu.rget(reg, width);
                let (a, b) = if reverse { (rhs, lhs) } else { (lhs, rhs) };
                cpu.update_flags_sub(a, b, u32::from(width));
            }
        }
    }
}

/// The decoder has already classified padding and ignored cache hints
/// as no-ops. Such a loop may do nothing else but advance a register and
/// compare against an invariant. It still consumes the full guest budget.
pub(super) struct Advance {
    step: Step,
    stop: Stop,
}

impl Advance {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (test, ops) = body.split_last()?;
        let mut meaningful = ops.iter().filter(|op| op.kind != K_NOP);
        let step = Step::parse(meaningful.next()?)?;
        if meaningful.next().is_some() {
            return None;
        }
        let stop = Stop::parse(test, cc, step)?;
        Some(Self { step, stop })
    }

    pub(super) fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        if n != 0 {
            self.stop.finish(cpu, self.step, n);
        }
        n
    }
}

/// An induction variable with an optional separate compare or trip count.
/// Compilers also use a negative starting index and branch on the update's
/// own ZF. Only kernels that replay the last flag producer can use INC/JNE,
/// because INC preserves incoming carry.
#[derive(Clone, Copy)]
pub(super) struct Cursor {
    pub step: Step,
    end: End,
}

#[derive(Clone, Copy)]
enum End {
    Separate(Stop),
    Zero(Count),
    Increment,
}

impl Cursor {
    pub fn split(body: &[FastOp], cc: u8) -> Option<(&[FastOp], Self)> {
        let (test, rest) = body.split_last()?;
        if let Some((update, ops)) = rest.split_last() {
            if let Some(step) = Step::parse(update) {
                if let Some(stop) = Stop::parse(test, cc, step) {
                    return Some((
                        ops,
                        Self {
                            step,
                            end: End::Separate(stop),
                        },
                    ));
                }
            }
        }
        let step = Step::parse(test)?;
        let end = if test.kind == K_INC_R && cc == 6 {
            End::Increment
        } else {
            End::Zero(Count::parse(test, cc)?)
        };
        Some((rest, Self { step, end }))
    }

    /// The only varying address term may be the primary induction register.
    pub fn valid_address(self, addr: Address) -> bool {
        !matches!(self.end, End::Separate(stop) if stop.changed(addr.base) || stop.changed(addr.index))
    }

    pub fn protected(self, reg: u8) -> bool {
        self.step.reg == reg || matches!(self.end, End::Separate(stop) if stop.other() == reg)
    }

    pub fn trips(self, cpu: &Cpu, limit: u32) -> u32 {
        match self.end {
            End::Separate(stop) => stop.trips(cpu, self.step, limit),
            End::Zero(count) => count.trips(cpu, limit),
            End::Increment => trips_to(cpu.gpr[self.step.reg as usize].wrapping_neg(), 1, limit),
        }
    }

    pub fn finish(self, cpu: &mut Cpu, trips: u32) {
        match self.end {
            End::Separate(stop) => stop.finish(cpu, self.step, trips),
            End::Zero(count) => count.finish(cpu, trips),
            End::Increment => {
                let carry = cpu.cf;
                let previous = cpu.gpr[self.step.reg as usize].wrapping_add(u64::from(trips - 1));
                let value = cpu.update_flags_add(previous, 1, 64);
                cpu.rset(self.step.reg, 64, value);
                cpu.cf = carry;
            }
        }
    }
}
