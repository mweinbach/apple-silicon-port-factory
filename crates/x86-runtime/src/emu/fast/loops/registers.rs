//! Allocate the written GPRs of a counted integer recurrence to fixed
//! ARM64 registers. Other inputs are invariant because the entire body is
//! proven to contain only the operations below and the final SUB/ADD
//! overwrites all arithmetic flags before they can be consumed.

use super::control::Count;
use super::*;

mod bits;
mod dispatch;

const SLOTS: usize = 3;
const COLUMNS: usize = 10;
const END: u8 = 240;
const MOV: u8 = 5;
const MUL: u8 = 6;
const SHIFT: u8 = 84;
const SCALED: u8 = 93;
const WIDE: u8 = 120;

const _: () = {
    assert!(A_ADD == 0 && A_SUB == 1 && A_AND == 2 && A_OR == 3 && A_XOR == 4);
    assert!(S_SHL == 0 && S_SHR == 1 && S_SAR == 2);
    assert!(W_LAST[2] == 64 && W_LAST[4] == 64);
};

pub(super) struct Registers(Selected);

enum Selected {
    ClearLow(bits::ClearLow),
    Fused(bits::Bits),
    Encoded(Program),
}

struct Program {
    count: Count,
    regs: [u8; SLOTS],
    rows: [u8; COLUMNS],
    args: [u64; COLUMNS],
    inputs: [u8; COLUMNS],
    dynamic: u16,
}

#[derive(Clone, Copy)]
enum Operand {
    Reg(u8),
    Imm(u64),
}

struct Encoder {
    plan: Program,
    column: usize,
}

impl Registers {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        if let Some(clear) = bits::ClearLow::compile(body, cc) {
            return Some(Self(Selected::ClearLow(clear)));
        }
        let (test, arithmetic) = body.split_last()?;
        let count = Count::after(test, cc, arithmetic)?;
        if let Some(fused) = bits::Bits::compile(arithmetic, count) {
            return Some(Self(Selected::Fused(fused)));
        }
        Program::compile(arithmetic, count).map(|p| Self(Selected::Encoded(p)))
    }

    pub(super) fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        match &self.0 {
            Selected::ClearLow(k) => k.run(cpu, limit),
            Selected::Fused(k) => k.run(cpu, limit),
            Selected::Encoded(k) => k.run(cpu, limit),
        }
    }
}

impl Program {
    fn compile(arithmetic: &[FastOp], count: Count) -> Option<Self> {
        if arithmetic.is_empty() || arithmetic.len() > COLUMNS {
            return None;
        }
        let mut regs = [RNONE; SLOTS];
        for op in arithmetic {
            if !matches!(op.w, 32 | 64) || !writable(op.r0) || op.r0 == count.reg {
                return None;
            }
            if !regs.contains(&op.r0) {
                *regs.iter_mut().find(|r| **r == RNONE)? = op.r0;
            }
        }
        let mut encoder = Encoder {
            plan: Program {
                count,
                regs,
                rows: [END; COLUMNS],
                args: [0; COLUMNS],
                inputs: [RNONE; COLUMNS],
                dynamic: 0,
            },
            column: 0,
        };
        for op in arithmetic {
            encoder.lower(op)?;
        }
        Some(encoder.plan)
    }

    fn slot(&self, r: u8) -> Option<u8> {
        self.regs.iter().position(|&v| v == r).map(|s| s as u8)
    }

    fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.count.trips(cpu, limit);
        let mut values = self.regs.map(|r| cpu.gpr[r as usize & 15]);
        let mut args;
        let operands = if self.dynamic == 0 {
            &self.args
        } else {
            args = self.args;
            let mut pending = self.dynamic;
            while pending != 0 {
                let i = pending.trailing_zeros() as usize;
                args[i] = cpu.gpr[self.inputs[i] as usize];
                pending &= pending - 1;
            }
            &args
        };
        dispatch::run(&mut values, operands, &self.rows, n);
        for (&r, &v) in self.regs.iter().zip(&values) {
            if r != RNONE {
                // Both 32- and 64-bit writes define the entire ABI value.
                cpu.rset(r, 64, v);
            }
        }
        self.count.finish(cpu, n);
        n
    }
}

impl Encoder {
    fn emit(&mut self, slot: u8, arg: Option<Operand>) -> Option<()> {
        debug_assert!(slot < END);
        let i = self.column;
        *self.plan.rows.get_mut(i)? = slot;
        match arg {
            Some(Operand::Imm(value)) => self.plan.args[i] = value,
            Some(Operand::Reg(r)) => {
                if r >= RNONE || r == self.plan.count.reg || self.plan.regs.contains(&r) {
                    return None;
                }
                self.plan.inputs[i] = r;
                self.plan.dynamic |= 1 << i;
            }
            None => {}
        }
        self.column += 1;
        Some(())
    }

    fn binary(&mut self, w: u8, kind: u8, dst: u8, rhs: Operand) -> Option<()> {
        let (src, arg) = match rhs {
            Operand::Reg(r) if r >= RNONE => return None,
            Operand::Reg(r) if self.plan.regs.contains(&r) => (self.plan.slot(r)?, None),
            _ => (3, Some(rhs)),
        };
        self.emit(w + kind * 12 + dst * 4 + src, arg)
    }

    fn shift(&mut self, w: u8, dst: u8, kind: u8, n: u64) -> Option<()> {
        if kind > S_SAR || n >= if w == WIDE { 64 } else { 32 } {
            return None;
        }
        self.emit(w + SHIFT + 3 * kind + dst, Some(Operand::Imm(n)))
    }

    fn lower(&mut self, op: &FastOp) -> Option<()> {
        let w = if op.w == 64 { WIDE } else { 0 };
        let d = self.plan.slot(op.r0)?;
        use Operand::{Imm, Reg};
        match op.kind {
            K_MOV_RR => self.binary(w, MOV, d, Reg(op.r1)),
            K_MOV_RI => self.binary(w, MOV, d, Imm(op.imm)),
            K_ALU_RR if op.x <= A_XOR => self.binary(w, op.x, d, Reg(op.r1)),
            K_ALU_RI if op.x <= A_XOR => self.binary(w, op.x, d, Imm(op.imm)),
            K_INC_R => self.binary(w, A_ADD, d, Imm(1)),
            K_DEC_R => self.binary(w, A_SUB, d, Imm(1)),
            K_NOT_R => self.binary(w, A_XOR, d, Imm(u64::MAX)),
            K_NEG_R => self.binary(w, MUL, d, Imm(u64::MAX)),
            K_IMUL_RR => self.binary(w, MUL, d, Reg(op.r1)),
            K_IMUL_RRI => {
                if op.r0 != op.r1 {
                    self.binary(w, MOV, d, Reg(op.r1))?;
                }
                self.binary(w, MUL, d, Imm(op.imm))
            }
            K_SHIFT_RI => self.shift(w, d, op.x, op.imm),
            K_LEA => self.lea(w, d, op),
            _ => None,
        }
    }

    fn lea(&mut self, w: u8, d: u8, op: &FastOp) -> Option<()> {
        let addr = Address::new(op)?;
        let Address {
            base,
            index,
            shift,
            disp,
        } = addr;
        use Operand::{Imm, Reg};
        if index == RNONE {
            if base == RNONE {
                return self.binary(w, MOV, d, Imm(disp));
            }
            if base != op.r0 || disp == 0 {
                self.binary(w, MOV, d, Reg(base))?;
            }
        } else if base == RNONE || (index == op.r0 && base != op.r0) {
            // Consume the index before overwriting an aliased destination.
            if index != op.r0 || shift == 0 {
                self.binary(w, MOV, d, Reg(index))?;
            }
            if shift != 0 {
                self.shift(w, d, S_SHL, u64::from(shift))?;
            }
            if base != RNONE {
                self.binary(w, A_ADD, d, Reg(base))?;
            }
        } else {
            if base != op.r0 {
                self.binary(w, MOV, d, Reg(base))?;
            }
            if shift == 0 {
                self.binary(w, A_ADD, d, Reg(index))?;
            } else {
                let src = self.plan.slot(index)?;
                self.emit(w + SCALED + (shift - 1) * 9 + 3 * d + src, None)?;
            }
        }
        if disp != 0 {
            self.binary(w, A_ADD, d, Imm(disp))?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compute the scalar result independently from the assembler macros.
    fn emulate(row: u8, v: &mut [u64; 3], operand: u64) {
        let wide = row >= WIDE;
        let mask = if wide { u64::MAX } else { u32::MAX as u64 };
        let id = usize::from(row % WIDE);
        let d = if id < 84 {
            id % 12 / 4
        } else if id < 93 {
            id % 3
        } else {
            (id - 93) % 9 / 3
        };
        let lhs = v[d] & mask;
        let value = if id < 84 {
            let src = id % 4;
            let rhs = if src == 3 { operand } else { v[src] } & mask;
            match id / 12 {
                0 => lhs.wrapping_add(rhs),
                1 => lhs.wrapping_sub(rhs),
                2 => lhs & rhs,
                3 => lhs | rhs,
                4 => lhs ^ rhs,
                5 => rhs,
                _ => lhs.wrapping_mul(rhs),
            }
        } else if id < 93 {
            let shift = operand & if wide { 63 } else { 31 };
            match (id - 84) / 3 {
                0 => lhs << shift,
                1 => lhs >> shift,
                _ if wide => ((lhs as i64) >> shift) as u64,
                _ => ((lhs as i32) >> shift) as u64,
            }
        } else {
            let k = id - 93;
            lhs.wrapping_add(v[k % 3] << (1 + k / 9))
        };
        v[d] = value & mask;
    }

    #[test]
    fn every_register_handler_in_every_column_matches_reference() {
        let mut seed = 0x4bcd_1931_6725_47edu64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        // Force every row into each column and exercise each possible END
        // position. Random neighbors probe operand and handler clobbers.
        for row in 0..END {
            for col in 0..COLUMNS {
                for trips in [1, 2, 19] {
                    let mut got = core::array::from_fn(|_| next());
                    let args = core::array::from_fn(|_| next());
                    let mut tokens = core::array::from_fn(|_| (next() % 240) as u8);
                    tokens[col] = row;
                    let len = if trips == 1 { col + 1 } else { COLUMNS };
                    if len < COLUMNS {
                        tokens[len] = END;
                    }
                    let mut want = got;
                    for _ in 0..trips {
                        for i in 0..len {
                            emulate(tokens[i], &mut want, args[i]);
                        }
                    }
                    dispatch::run(&mut got, &args, &tokens, trips);
                    assert_eq!(
                        got, want,
                        "row={row} col={col} trips={trips} tokens={tokens:?}"
                    );
                }
            }
        }
    }
}
