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

#[derive(Clone, Copy)]
pub(super) struct Down {
    pub reg: u8,
    pub width: u8,
    add: bool,
}

impl Down {
    pub fn parse(op: &FastOp, cc: u8) -> Option<Self> {
        (cc == 6
            && op.kind == K_ALU_RI
            && ((op.x == A_SUB && op.imm == 1)
                || (op.x == A_ADD
                    && op.imm
                        == if op.w == 32 {
                            u32::MAX as u64
                        } else {
                            u64::MAX
                        }))
            && matches!(op.w, 32 | 64)
            && writable(op.r0))
        .then_some(Self {
            reg: op.r0,
            width: op.w,
            add: op.x == A_ADD,
        })
    }

    #[inline]
    pub fn trips(self, cpu: &Cpu, limit: u32) -> u32 {
        let start = cpu.rget(self.reg, self.width);
        // A do-while loop starting at zero executes through the wrap.
        if start == 0 {
            limit
        } else {
            start.min(u64::from(limit)) as u32
        }
    }

    #[inline]
    pub fn finish(self, cpu: &mut Cpu, trips: u32) {
        let penultimate = cpu
            .rget(self.reg, self.width)
            .wrapping_sub(u64::from(trips - 1));
        // ADD -1 and SUB 1 disagree on CF even when the result is identical.
        let value = if self.add {
            cpu.update_flags_add(penultimate, u64::MAX, u32::from(self.width))
        } else {
            cpu.update_flags_sub(penultimate, 1, u32::from(self.width))
        };
        cpu.rset(self.reg, self.width, value);
    }
}

/// A branch controlled either by a separate count or by the incremented
/// address. The caller must prove that `other()` is not written in the body.
#[derive(Clone, Copy)]
pub(super) enum Stop {
    Count(Down),
    Compare { end: u8, below: bool },
}

impl Stop {
    pub fn parse(op: &FastOp, cc: u8, step: Step) -> Option<Self> {
        if let Some(count) = Down::parse(op, cc) {
            return (count.reg != step.reg).then_some(Self::Count(count));
        }
        if op.kind == K_CMPJ_RR
            && op.x == A_CMP
            && op.w == 64
            && op.r0 == step.reg
            && op.r1 < 16
            && op.r1 != step.reg
            && matches!(cc, 3 | 6)
        {
            return Some(Self::Compare {
                end: op.r1,
                below: cc == 3,
            });
        }
        None
    }

    pub fn other(self) -> u8 {
        match self {
            Self::Count(down) => down.reg,
            Self::Compare { end, .. } => end,
        }
    }

    pub fn changed(self, r: u8) -> bool {
        matches!(self, Self::Count(down) if down.reg == r)
    }

    #[inline]
    pub fn trips(self, cpu: &Cpu, step: Step, limit: u32) -> u32 {
        match self {
            Self::Count(count) => count.trips(cpu, limit),
            Self::Compare { end, below } => {
                let start = cpu.gpr[step.reg as usize];
                let end = cpu.gpr[end as usize];
                if below {
                    // Do not reason about unsigned ordering across a wrap.
                    if start.checked_add(step.delta * u64::from(limit)).is_none() {
                        return 0;
                    }
                    let distance = end.saturating_sub(start);
                    distance.div_ceil(step.delta).max(1).min(u64::from(limit)) as u32
                } else {
                    let distance = end.wrapping_sub(start);
                    // The maximum total increment is strictly less than 2^64.
                    // A residue or equality on entry cannot hit this end in-budget.
                    if distance != 0 && distance % step.delta == 0 {
                        (distance / step.delta).min(u64::from(limit)) as u32
                    } else {
                        limit
                    }
                }
            }
        }
    }

    #[inline]
    pub fn finish(self, cpu: &mut Cpu, step: Step, trips: u32) {
        step.finish(cpu, trips);
        match self {
            Self::Count(count) => count.finish(cpu, trips),
            Self::Compare { end, .. } => {
                cpu.update_flags_sub(cpu.gpr[step.reg as usize], cpu.gpr[end as usize], 64);
            }
        }
    }
}
