//! Sufficient conditions for a particular store at DispatchThreadID zero.
//! Only follow a branch after proving its direction. In particular a
//! conditionally executed texture read cannot become an unconditional probe.
//! The parent proof already requires forward, terminating paths, singleton
//! bindings, write-only destinations and whole stores at the dispatch XY.
use super::{Class, Exit, Graph, Id, ImageOffset, ImageStore, Kind, Op, UINT};
use crate::native_dxil::ir::FLOAT;

/// Exact binary32 bits from the shader or a live, aligned CBV word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Literal(u32),
    Word(ImageOffset),
}

/// At most one binary32 multiplication by a normal literal. The evaluator
/// must bound both the source and emitted results before comparing them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scalar {
    pub input: Input,
    pub multiplier: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    Scalar(Scalar),
    /// Exact stored component of a whole, identity 2D SRV at mip zero.
    /// A coordinate is zero directly (None) or by truncating zero divided
    /// by the given scalar, subject to live normal and reciprocal bounds.
    Texel {
        row: usize,
        channel: u32,
        divisors: [Option<Scalar>; 2],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Test {
    /// DXIL EQ, GT, GE, LT, LE or NE (1 through 6). Ordered and unordered
    /// variants coincide only after both inputs are proved finite.
    pub predicate: u32,
    pub operands: [Value; 2],
    pub otherwise: u32,
}

/// Start at the last step, number steps from one and stop at zero. Reaching
/// the step proves its store bits (indices in ImageStores::stores) before
/// the test. Take next for true or no test, otherwise for false. Stop with
/// only the existing bits if a test is indeterminate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub stores: u64,
    pub next: u32,
    pub test: Option<Test>,
}

impl Graph<'_> {
    fn scalar(&self, id: Id) -> Option<Scalar> {
        if self.ir.ty(id).ok()? != FLOAT {
            return None;
        }
        let (base, multiplier) = match self.defs[id] {
            Some(i) if matches!(i.op, Op::Binary { code: 2, .. }) => {
                let (k, other) = match self.ir.uint(i.args[0]) {
                    Ok(k) => (k, i.args[1]),
                    Err(_) => (self.ir.uint(i.args[1]).ok()?, i.args[0]),
                };
                if !f32::from_bits(k).is_normal() {
                    return None;
                }
                (other, Some(k))
            }
            _ => (id, None),
        };
        let input = match self.ir.uint(base) {
            Ok(bits) if f32::from_bits(bits).is_finite() => Input::Literal(bits),
            _ => Input::Word(self.word(base)?),
        };
        Some(Scalar { input, multiplier })
    }

    fn integer_zero(&self, id: Id) -> bool {
        self.ir.ty(id) == Ok(UINT)
            && (self.ir.uint(id) == Ok(0) || (0..3).any(|axis| self.axis(id, axis)))
    }

    fn divisor(&self, coord: Id) -> Option<Option<Scalar>> {
        if self.integer_zero(coord) {
            return Some(None);
        }
        let cast = self.defs[coord]?;
        if !matches!(cast.op, Op::Cast(3 | 4)) {
            return None;
        }
        let div = self.defs[cast.args[0]]?;
        if !matches!(div.op, Op::Binary { code: 4, .. }) {
            return None;
        }
        let num = div.args[0];
        let zero = self.ir.uint(num).is_ok_and(|x| x & 0x7fff_ffff == 0)
            || self.defs[num]
                .is_some_and(|i| matches!(i.op, Op::Cast(5 | 6)) && self.integer_zero(i.args[0]));
        if !zero {
            return None;
        }
        Some(Some(self.scalar(div.args[1])?))
    }

    fn value(&self, id: Id) -> Option<Value> {
        if let Some(s) = self.scalar(id) {
            return Some(Value::Scalar(s));
        }
        let extract = self.defs[id]?;
        let Op::Extract(channel @ 0..=3) = extract.op else {
            return None;
        };
        let load = self.defs[extract.args[0]]?;
        let a = &load.args;
        if !matches!(load.op, Op::Dx { opcode: 66, .. })
            || self.ir.ty(id).ok()? != FLOAT
            || self.ir.uint(a[1]).ok()? != 0
            || a[4..]
                .iter()
                .any(|&v| !self.ir.undef(v) && self.ir.uint(v) != Ok(0))
        {
            return None;
        }
        let row = *self.plan.handles.get(&a[0])?;
        let r = &self.plan.access[row];
        if r.class != Class::Srv || r.kind != (Kind::Texture2d { component: 9 }) || !r.texel_load {
            return None;
        }
        Some(Value::Texel {
            row,
            channel,
            divisors: [self.divisor(a[2])?, self.divisor(a[3])?],
        })
    }

    fn test(&self, cond: Id, otherwise: u32) -> Option<Test> {
        let cmp = self.defs[cond]?;
        let Op::Compare { predicate, .. } = cmp.op else {
            return None;
        };
        let predicate = match predicate {
            1..=6 => predicate,
            9..=14 => predicate - 8,
            _ => return None,
        };
        Some(Test {
            predicate,
            operands: [self.value(cmp.args[0])?, self.value(cmp.args[1])?],
            otherwise,
        })
    }

    pub(super) fn witness(&self, stores: &[ImageStore]) -> Option<Vec<Step>> {
        if self.volume || stores.iter().all(|s| s.unconditional) || self.ir.blocks.len() > 64 {
            return None;
        }
        // Reverse topological order. Contract jumps and ignore suffixes
        // that cannot reach another conditional store. Do not inspect a
        // payload, sample, phi or unrelated post-store computation to guess
        // an edge. A necessary unsupported predicate declines this proof.
        let mut entry = vec![0; self.ir.blocks.len()];
        let mut steps = Vec::new();
        for (b, block) in self.ir.blocks.iter().enumerate().rev() {
            let mut bits = 0;
            for i in &block.code {
                if matches!(i.op, Op::Dx { opcode: 67, .. }) {
                    let dest = *self.plan.handles.get(&i.args[0])?;
                    let n = stores.iter().position(|s| s.destination == dest)?;
                    if !stores[n].unconditional {
                        bits |= 1u64 << n;
                    }
                }
            }
            let (next, test) = match block.exit {
                Exit::Return => (0, None),
                Exit::Jump(to) => (entry[to], None),
                Exit::Branch { yes, no, .. } if entry[yes] == entry[no] => (entry[yes], None),
                Exit::Branch { cond, yes, no } => (entry[yes], Some(self.test(cond, entry[no])?)),
                _ => return None,
            };
            entry[b] = if bits == 0 && test.is_none() {
                next
            } else {
                steps.push(Step {
                    stores: bits,
                    next,
                    test,
                });
                steps.len() as u32
            };
        }
        (entry[0] != 0 && entry[0] as usize == steps.len()).then_some(steps)
    }
}

#[cfg(test)]
mod tests;
