// SPDX-License-Identifier: LGPL-2.1-or-later
// Instruction encoding and arithmetic adapted from Wine 12
// dlls/d3dx9_36/preshader.c, Copyright 2016 Paul Gofman.
//! Decode the complete TX_1 program before locking any texture. The
//! evaluator has no device side effects. It shares the same sample
//! coordinates, format conversion and lock handling as D3DXFillTexture.

use super::constants::Table;

pub(super) const TX_1: u32 = 0x54580100;
const CTAB: u32 = u32::from_le_bytes(*b"CTAB");
const CLIT: u32 = u32::from_le_bytes(*b"CLIT");
const FXLC: u32 = u32::from_le_bytes(*b"FXLC");
const LIMIT: usize = 16_384;

#[derive(Clone, Copy)]
struct Register {
    file: usize,
    offset: usize,
}
#[derive(Clone, Copy)]
struct Operand {
    reg: Register,
    index: Option<Register>,
}
struct Instruction {
    op: u32,
    scalar: bool,
    width: usize,
    args: Vec<Operand>,
    dst: Register,
}

pub(super) struct Code {
    pub table: Table,
    literals: Vec<f64>,
    instructions: Vec<Instruction>,
    limits: [usize; 8],
}

struct Words<'a>(&'a [u32]);

impl<'a> Words<'a> {
    fn next(&mut self) -> Option<u32> {
        let (&v, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(v)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u32]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn register(&mut self) -> Option<Register> {
        let file = self.next()? as usize;
        if !(1..=7).contains(&file) {
            return None;
        }
        let offset = self.next()? as usize;
        Some(Register {
            file,
            offset: if file == 5 { offset / 4 } else { offset },
        })
    }
    fn operand(&mut self) -> Option<Operand> {
        let index = match self.next()? {
            0 => None,
            1 => Some(self.register()?),
            _ => return None,
        };
        Some(Operand {
            reg: self.register()?,
            index,
        })
    }
    fn instruction(&mut self, limits: &mut [usize; 8]) -> Option<Instruction> {
        let token = self.next()?;
        let op = (token >> 20) & 0x7ff;
        let scalar = token & 0x80000000 != 0;
        let width = (token & 0xffff) as usize;
        let n = self.next()? as usize;
        if !(1..=4).contains(&width)
            || !matches!(
                (op, n),
                (0x100 | 0x101 | 0x103..=0x10c, 1)
                    | (0x200..=0x206 | 0x208 | 0x500, 2)
                    | (0x300, 3)
                    | (0x70e, 6 | 8)
            )
        {
            return None;
        }
        let mut args = Vec::with_capacity(n);
        for i in 0..n {
            let arg = self.operand()?;
            let reg = arg.reg;
            if let Some(idx) = arg.index {
                if idx.offset >= limits[idx.file] || limits[reg.file] == 0 {
                    return None;
                }
            } else {
                let needed = if scalar && i == 0 { 1 } else { width };
                if reg.offset + needed > limits[reg.file] {
                    return None;
                }
            }
            args.push(arg);
        }
        let output = self.operand()?;
        let dst = output.reg;
        let width_out = if op == 0x500 { 1 } else { width };
        let stride = if dst.file == 5 { 1 } else { 4 };
        if output.index.is_some()
            || dst.file < 4
            || dst.offset >= LIMIT
            || dst.offset % stride + width_out > stride
        {
            return None;
        }
        limits[dst.file] = limits[dst.file].max((dst.offset / stride + 1) * stride);
        Some(Instruction {
            op,
            scalar,
            width,
            args,
            dst,
        })
    }
}

impl Code {
    pub fn parse(stream: &[u32]) -> Option<Self> {
        let mut w = Words(stream);
        if w.next()? != TX_1 {
            return None;
        }
        let mut table = None;
        let mut literals = None;
        let mut program = None;
        loop {
            let token = w.next()?;
            if token == 0xffff {
                break;
            }
            if token & 0xffff != 0xfffe {
                return None;
            }
            let mut section = Words(w.take(((token >> 16) & 0x7fff) as usize)?);
            match section.next()? {
                CTAB => {
                    if table.is_some() {
                        return None;
                    }
                    let data: Vec<u8> = section.0.iter().flat_map(|w| w.to_le_bytes()).collect();
                    table = Some(Table::parse(&data)?);
                }
                CLIT => {
                    let len = section.next()? as usize;
                    if literals.is_some() || len % 4 != 0 || len > LIMIT {
                        return None;
                    }
                    let words = section.take(len * 2)?;
                    literals = Some(
                        words
                            .chunks_exact(2)
                            .map(|v| f64::from_bits((v[1] as u64) << 32 | v[0] as u64))
                            .collect::<Vec<_>>(),
                    );
                }
                FXLC => {
                    if program.replace(section.0).is_some() {
                        return None;
                    }
                }
                _ => (),
            }
        }
        if !w.0.is_empty() {
            return None;
        }
        let table = table.unwrap_or_default();
        let literals = literals.unwrap_or_default();
        let mut limits = [0, literals.len(), table.defaults.len(), 8, 0, 0, 0, 0];
        let mut opcodes = Words(program?);
        let count = opcodes.next()? as usize;
        if count > 4096 {
            return None;
        }
        let mut instructions = Vec::with_capacity(count);
        for _ in 0..count {
            instructions.push(opcodes.instruction(&mut limits)?);
        }
        if limits[4] < 4 {
            return None;
        }
        Some(Self {
            table,
            literals,
            instructions,
            limits,
        })
    }
    pub fn evaluator(&self, constants: Vec<f32>) -> Evaluator<'_> {
        let mut banks = self.limits.map(|n| vec![0.0; n]);
        banks[1].copy_from_slice(&self.literals);
        for (dst, value) in banks[2].iter_mut().zip(constants) {
            *dst = f64::from(value);
        }
        Evaluator { code: self, banks }
    }
}

pub(super) struct Evaluator<'a> {
    code: &'a Code,
    banks: [Vec<f64>; 8],
}

impl Evaluator<'_> {
    fn input(&self, arg: &Operand, lane: usize) -> f64 {
        let reg = arg.reg;
        let bank = &self.banks[reg.file];
        if let Some(index) = arg.index {
            let base = self.banks[index.file][index.offset].round_ties_even() as i64;
            let stride = if reg.file == 5 { 1 } else { 4 };
            let limit = if reg.file == 2 {
                bank.len().next_power_of_two()
            } else {
                bank.len()
            };
            let offset = (base as u32)
                .wrapping_mul(stride)
                .wrapping_add(reg.offset as u32)
                .wrapping_add(lane as u32);
            bank.get(offset as usize % limit).copied().unwrap_or(0.)
        } else {
            bank[reg.offset + lane]
        }
    }
    pub fn sample(&mut self, p: [f32; 3], step: [f32; 3]) -> [f32; 4] {
        for i in 0..3 {
            self.banks[3][i] = p[i] as f64;
            self.banks[3][4 + i] = step[i] as f64;
        }
        for b in &mut self.banks[4..] {
            b.fill(0.);
        }
        for ins in &self.code.instructions {
            let lanes = if ins.op == 0x500 { 1 } else { ins.width };
            for lane in 0..lanes {
                let result = if ins.op == 0x500 {
                    (0..ins.width)
                        .map(|j| {
                            self.input(&ins.args[0], if ins.scalar { 0 } else { j })
                                * self.input(&ins.args[1], j)
                        })
                        .sum()
                } else {
                    let mut args = [0.; 8];
                    for (j, arg) in ins.args.iter().enumerate() {
                        args[j] = self.input(arg, if j == 0 && ins.scalar { 0 } else { lane });
                    }
                    evaluate(ins.op, &args[..ins.args.len()])
                };
                self.banks[ins.dst.file][ins.dst.offset + lane] = match ins.dst.file {
                    5 => f64::from(u8::from(result != 0.)),
                    6 => result.round_ties_even() as i32 as f64,
                    _ => result as f32 as f64,
                };
            }
        }
        std::array::from_fn(|i| self.banks[4][i] as f32)
    }
}

fn evaluate(op: u32, args: &[f64]) -> f64 {
    let x = args[0];
    let y = args.get(1).copied().unwrap_or(0.);
    let signed_nan = |v: f64| {
        if v.is_nan() {
            f64::from_bits(0xfff8000000000000)
        } else {
            v
        }
    };
    match op {
        0x100 => x,
        0x101 => -x,
        0x103 => x.recip(),
        0x104 => x - x.floor(),
        0x105 => x.exp2(),
        0x106 => {
            if x == 0. {
                0.
            } else {
                x.abs().log2()
            }
        }
        0x107 => x.abs().sqrt().recip(),
        0x108 => x.sin(),
        0x109 => x.cos(),
        0x10a => signed_nan(x.asin()),
        0x10b => signed_nan(x.acos()),
        0x10c => x.atan(),
        0x200 => x.min(y),
        0x201 => x.max(y),
        0x202 => u8::from(x < y) as f64,
        0x203 => u8::from(x >= y) as f64,
        0x204 => x + y,
        0x205 => x * y,
        0x206 => x.atan2(y),
        // Native D3DX treats DIV as zero. FXC uses RCP followed by MUL.
        0x208 => 0.,
        0x300 => {
            if x >= 0. {
                y
            } else {
                args[2]
            }
        }
        0x70e => {
            let (a, b) = args.split_at(args.len() / 2);
            a.iter().zip(b).map(|(x, y)| x * y).sum()
        }
        _ => unreachable!("validated opcode and arity"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Construct a shader with a single float parameter in c0.x.
    // mov oc0.xyz, v0.xyz ; mov oc0.w, c0.x
    fn fixture() -> Vec<u32> {
        vec![
            TX_1,
            0x0017fffe,
            CTAB,
            28,
            48,
            TX_1,
            1,
            28,
            0,
            0,
            52,
            2,
            1,
            56,
            72,
            u32::from_le_bytes(*b"src\0"),
            b'x' as u32,
            0x30000,
            0x10001,
            1,
            0,
            0.625f32.to_bits(),
            0,
            0,
            0,
            0x0012fffe,
            FXLC,
            2,
            0x10000003,
            1,
            0,
            3,
            0,
            0,
            4,
            0,
            0x10000001,
            1,
            0,
            2,
            0,
            0,
            4,
            3,
            0xffff,
        ]
    }

    #[test]
    fn ctab_default_and_external_constant_change_alpha() {
        let stream = fixture();
        let shader = Code::parse(&stream).unwrap();
        let table = &shader.table;
        assert_eq!(table.lookup(None, b"x"), Some(table.roots[0]));
        assert_eq!(table.defaults, [0.625, 0., 0., 0.]);
        let coord = [0.5, 0.1, -0.5];
        let mut eval = shader.evaluator(table.defaults.clone());
        assert_eq!(eval.sample(coord, [1.; 3]), [0.5, 0.1, -0.5, 0.625]);
        let mut eval = shader.evaluator(vec![0.25, 0., 0., 0.]);
        assert_eq!(eval.sample(coord, [1.; 3]), [0.5, 0.1, -0.5, 0.25]);
    }
    #[test]
    fn truncated_sections_and_out_of_range_registers_fail_closed() {
        let mut words = fixture();
        for n in 0..words.len() {
            assert!(Code::parse(&words[..n]).is_none());
        }
        let last = words.len() - 2;
        words[last] = u32::MAX;
        assert!(Code::parse(&words).is_none());
        words[last] = 3;
        words[last - 3] = 4;
        assert!(Code::parse(&words).is_none());
    }
}
