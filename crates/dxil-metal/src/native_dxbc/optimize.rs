//! Local facts for bit-preserving simplification and checking programmable
//! gather offsets. A fact holds on every path to the next instruction. Drop
//! facts at each control-flow boundary instead of guessing how branches merge.
use super::alu::Alu;
use super::ir::{Dest, Op, Program, Step};
use super::memory::{Action, Sample};
use super::operand::{Index, IndexReg, Local, Modifier, Operand, Reg, Select};
use super::signature::lanes;
use super::Error;
use std::collections::{BTreeMap, HashMap};

/// Source transformations and proofs. These counts do not predict GPU time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Optimizations {
    pub folded_instructions: usize,
    pub removed_instructions: usize,
    /// Redundant static constant-buffer vector reads replaced with a local.
    pub reused_constant_loads: usize,
    pub proven_gather_offsets: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Value {
    #[default]
    Unknown,
    Bits(u32),
    /// Every possible signed low-six-bit value fits Metal's [-8,7] offset.
    GatherOffset,
}

impl Value {
    fn fits_gather(self) -> bool {
        match self {
            Self::Unknown => false,
            Self::GatherOffset => true,
            Self::Bits(v) => (-8..=7).contains(&(((v & 63) as i32 ^ 32) - 32)),
        }
    }
    fn join(self, other: Self) -> Self {
        if self == other {
            self
        } else if self.fits_gather() && other.fits_gather() {
            Self::GatherOffset
        } else {
            Self::Unknown
        }
    }
}

#[derive(Default)]
struct Facts(HashMap<u32, [Value; 4]>);

impl Facts {
    fn read(&self, a: Operand, lane: u8) -> Value {
        if a.modifier != Modifier::None {
            return Value::Unknown;
        }
        let i = a.lanes().expect("validated source")[lane as usize] as usize;
        match a.reg {
            Reg::Literal(v) => Value::Bits(v[i]),
            Reg::Local(Local::Temp(n)) => self.0.get(&n).map_or(Value::Unknown, |v| v[i]),
            _ => Value::Unknown,
        }
    }
    fn write(&mut self, d: Dest, values: [Value; 4]) {
        if let Local::Temp(n) = d.local {
            let reg = self.0.entry(n).or_default();
            for i in lanes(d.mask) {
                reg[i as usize] = values[i as usize];
            }
        }
    }
    fn eval(&self, op: Alu, args: &[Operand], i: u8) -> Value {
        use Value::{Bits, Unknown};
        let arg = |j: usize| self.read(args[j], i);
        if op == Alu::Mov {
            return arg(0);
        }
        if op == Alu::Movc {
            return match arg(0) {
                Bits(0) => arg(2),
                Bits(_) => arg(1),
                _ => arg(1).join(arg(2)),
            };
        }
        if op == Alu::And
            && (0..2).any(|j| matches!(arg(j),Bits(v) if v&56==0))
            && !(matches!(arg(0), Bits(_)) && matches!(arg(1), Bits(_)))
        {
            return Value::GatherOffset;
        }
        // No host float folding. Preserve NaN payloads, denormal behavior,
        // rounding and the original contraction boundaries.
        let Bits(a) = arg(0) else {
            return Unknown;
        };
        if args.len() == 1 {
            return match op {
                Alu::Not => Bits(!a),
                Alu::Ineg => Bits(a.wrapping_neg()),
                Alu::CountBits => Bits(a.count_ones()),
                Alu::Reverse => Bits(a.reverse_bits()),
                _ => Unknown,
            };
        }
        let Bits(b) = arg(1) else {
            return Unknown;
        };
        Bits(match op {
            Alu::And => a & b,
            Alu::Or => a | b,
            Alu::Xor => a ^ b,
            Alu::Iadd => a.wrapping_add(b),
            Alu::Ishl => a.wrapping_shl(b),
            Alu::Ushr => a.wrapping_shr(b),
            Alu::Ishr => (a as i32).wrapping_shr(b) as u32,
            Alu::Umin => a.min(b),
            Alu::Umax => a.max(b),
            Alu::Imad | Alu::Umad => {
                let Bits(c) = arg(2) else {
                    return Unknown;
                };
                a.wrapping_mul(b).wrapping_add(c)
            }
            _ => return Unknown,
        })
    }
}

pub(super) fn run(p: &mut Program) -> Result<Optimizations, Error> {
    if p.stage == crate::ShaderStage::Hull {
        let mut total = Optimizations::default();
        for phase in &mut p.phases {
            let s = run_block(&mut phase.code, &mut phase.locals)?;
            total.folded_instructions += s.folded_instructions;
            total.removed_instructions += s.removed_instructions;
            total.reused_constant_loads += s.reused_constant_loads;
            total.proven_gather_offsets += s.proven_gather_offsets;
        }
        return Ok(total);
    }
    run_block(&mut p.code, &mut p.locals)
}

fn run_block(code: &mut Vec<Step>, locals: &mut BTreeMap<Local, u8>) -> Result<Optimizations, Error> {
    let mut stats = Optimizations::default();
    let mut facts = Facts::default();
    for step in code.iter_mut() {
        match &mut step.op {
            Op::Alu { op, dst, args, saturate } => {
                if *saturate || op.second().is_some() {
                    for &d in dst.iter().flatten() {
                        facts.write(d, [Value::Unknown; 4]);
                    }
                    continue;
                }
                let d = dst[0].expect("single-result instruction");
                let mut values = [Value::Unknown; 4];
                let mut bits = [0; 4];
                let mut fold = *op != Alu::Mov && !args.iter().any(|a| matches!(a.reg, Reg::Constant(..)));
                for i in lanes(d.mask) {
                    let v = facts.eval(*op, args, i);
                    values[i as usize] = v;
                    if let Value::Bits(b) = v {
                        bits[i as usize] = b;
                    } else {
                        fold = false;
                    }
                }
                facts.write(d, values);
                if fold {
                    *op = Alu::Mov;
                    *args = vec![Operand {
                        reg: Reg::Literal(bits),
                        select: Select::Swizzle([0, 1, 2, 3]),
                        modifier: Modifier::None,
                    }];
                    stats.folded_instructions += 1;
                }
            }
            Op::Memory(m) => {
                if let Action::Sample {
                    mode: Sample::Gather(_, Some(offset)) | Sample::GatherCompare { offset: Some(offset), .. },
                    ..
                } = &m.action
                {
                    for i in 0..2 {
                        let v = facts.read(*offset, i);
                        if !v.fits_gather() {
                            return Err(Error::Unsupported(format!(
                                "gather4_po offset lane {i} is not proven in Metal range [-8,7] ({v:?})"
                            ))
                            .at(step.word, step.opcode));
                        }
                    }
                    stats.proven_gather_offsets += 1;
                }
                if let Some((d, _)) = m.result {
                    facts.write(d, [Value::Unknown; 4]);
                }
            }
            _ => facts.0.clear(),
        }
    }
    // Backwards within each uninterrupted ALU run. A lane is dead only
    // after a later overwrite with no intervening read. Include address
    // operands and read all sources before changing either destination.
    let mut dead = HashMap::<u32, u8>::new();
    code.reverse();
    code.retain(|step| {
        let Op::Alu { op, dst, args, .. } = &step.op else {
            dead.clear();
            return true;
        };
        let overwritten = dst.iter().flatten().all(|d| {
            matches!(d.local,Local::Temp(n)
            if dead.get(&n).copied().unwrap_or(0)&d.mask==d.mask)
        });
        if overwritten && !args.iter().any(|a| matches!(a.reg, Reg::Constant(..))) {
            stats.removed_instructions += 1;
            return false;
        }
        let mut mask = 0;
        for d in dst.iter().flatten() {
            mask |= d.mask;
            match d.local {
                Local::Temp(n) => *dead.entry(n).or_default() |= d.mask,
                Local::IndexedOutput(_, IndexReg::Temp(n), i)
                | Local::IndexedTemp(_, Index { relative: Some((IndexReg::Temp(n), i)), .. }) => {
                    *dead.entry(n).or_default() &= !(1 << i);
                }
                _ => (),
            }
        }
        for a in args {
            match a.reg {
                Reg::Local(Local::Temp(n)) => {
                    let sw = a.lanes().expect("validated source");
                    for i in lanes(op.read_mask(mask)) {
                        *dead.entry(n).or_default() &= !(1 << sw[i as usize]);
                    }
                }
                Reg::Local(Local::IndexedTemp(_, idx))
                | Reg::Constant(_, idx)
                | Reg::ImmediateBuffer(idx)
                | Reg::InputControlPoint(idx, _)
                | Reg::OutputControlPoint(idx, _)
                | Reg::PatchConstant(idx) => {
                    if let Some((IndexReg::Temp(n), i)) = idx.relative {
                        *dead.entry(n).or_default() &= !(1 << i);
                    }
                }
                _ => (),
            }
        }
        true
    });
    code.reverse();
    stats.reused_constant_loads = reuse_constants(code, locals);
    Ok(stats)
}

/// Materialize a repeatedly used vector at its first read, before any swizzle
/// or modifier. Never speculate a load into an untaken path or reuse it across
/// a memory operation, barrier, loop back edge or caller-owned geometry hook.
fn reuse_constants(code: &mut Vec<Step>, locals: &mut BTreeMap<Local, u8>) -> usize {
    #[derive(Default)]
    struct Uses {
        count: usize,
        loaded: bool,
    }
    let fixed = |a: &Operand| match a.reg {
        Reg::Constant(slot, Index { base, relative: None }) => Some((slot, base)),
        _ => None,
    };
    let mut input = std::mem::take(code).into_iter().peekable();
    let mut run = Vec::new();
    let mut uses = HashMap::<(u32, u32), Uses>::new();
    let mut reused = 0;
    while input.peek().is_some() {
        uses.clear();
        while let Some(step) = input.next_if(|s| matches!(s.op, Op::Alu { .. })) {
            let Op::Alu { args, .. } = &step.op else { unreachable!() };
            for key in args.iter().filter_map(fixed) {
                uses.entry(key).or_default().count += 1;
            }
            run.push(step);
        }
        for mut step in run.drain(..) {
            let Op::Alu { args, .. } = &mut step.op else { unreachable!() };
            for arg in args {
                let Some(key) = fixed(arg) else { continue };
                let usage = uses.get_mut(&key).unwrap();
                if usage.count < 2 {
                    continue;
                }
                let local = Local::ConstantValue(key.0, key.1);
                if usage.loaded {
                    reused += 1;
                } else {
                    usage.loaded = true;
                    locals.insert(local, 15);
                    code.push(Step {
                        word: step.word,
                        opcode: step.opcode,
                        op: Op::Alu {
                            op: Alu::Mov,
                            dst: [Some(Dest { local, mask: 15 }), None],
                            args: vec![Operand {
                                reg: arg.reg,
                                select: Select::Swizzle([0, 1, 2, 3]),
                                modifier: Modifier::None,
                            }],
                            saturate: false,
                        },
                    });
                }
                arg.reg = Reg::Local(local);
            }
            code.push(step);
        }
        if let Some(boundary) = input.next() {
            code.push(boundary);
        }
    }
    reused
}
