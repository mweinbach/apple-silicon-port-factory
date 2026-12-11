//! Replace three ordered extrema only along a closed mip computation.
//! The raw result is allowed to preserve a negative zero or the original
//! bits of a flushed input. Neither can escape through the verified
//! unsigned level and fractional weight. An extra use invalidates the proof.
use super::{bits, CoordinateCast, Fact, Optimization, Plan};
use crate::native_dxil::ir::*;

#[derive(Default)]
struct Use {
    count: usize,
    levels: usize,
    weights: usize,
}

impl Use {
    fn closed(&self) -> bool {
        self.levels == 1 && self.weights == 1 && self.count == 2
    }
}

struct Graph<'a> {
    defs: Vec<Option<&'a Inst>>,
    uses: Vec<Use>,
}

impl<'a> Graph<'a> {
    fn new(ir: &'a Shader, plan: &Plan) -> Self {
        let mut defs = vec![None; ir.values.len()];
        let mut uses: Vec<_> = (0..ir.values.len()).map(|_| Use::default()).collect();
        for block in &ir.blocks {
            for i in &block.code {
                for &arg in &i.args {
                    uses[arg].count += 1;
                }
                let Some(id) = i.result else { continue };
                defs[id] = Some(i);
                // A mere opcode match is insufficient. The separate extent
                // analysis must already have certified both conversions.
                if let [input] = i.args[..] {
                    match i.op {
                        Op::Cast(3)
                            if matches!(
                                plan.coordinate_casts.get(&id),
                                Some(CoordinateCast::Direct)
                            ) =>
                        {
                            uses[input].levels += 1;
                        }
                        Op::Dx { opcode: 22, .. } if plan.coordinate_fractions.contains(&id) => {
                            uses[input].weights += 1;
                        }
                        _ => {}
                    }
                }
            }
            if let Some(value) = block.exit.operand() {
                uses[value].count += 1;
            }
        }
        Self { defs, uses }
    }

    fn sole(&self, id: Id) -> Option<&Inst> {
        (self.uses[id].count == 1).then_some(self.defs[id])?
    }

    fn single_dx(&self, id: Id, opcode: u32) -> Option<&[Id]> {
        let i = self.sole(id)?;
        matches!(i.op, Op::Dx { opcode: op, .. } if op == opcode).then_some(&i.args)
    }

    fn squared_length(&self, id: Id) -> bool {
        let Some(i) = self.defs[id] else { return false };
        matches!(i.op, Op::Dx { opcode: 54, .. }) && matches!(i.args[..], [x,y,a,b] if (x,y)==(a,b))
    }

    fn chain(&self, ir: &Shader, facts: &[Fact], top: &Inst) -> Option<[Id; 3]> {
        let result = top.result?;
        if !self.uses[result].closed() || !matches!(top.op, Op::Dx { opcode: 36, .. }) {
            return None;
        }
        let [low, cap] = top.args[..] else {
            return None;
        };
        let bound = self.defs[cap]?;
        // Only a direct dimension-to-float conversion gives this finite,
        // nonnegative, integral ceiling. A scaled coordinate is insufficient.
        if !matches!(bound.op, Op::Cast(5)) || !matches!(facts[bound.args[0]], Fact::UnsignedExtent)
        {
            return None;
        }
        let &[lod, zero] = self.single_dx(low, 35)? else {
            return None;
        };
        if bits(&ir.values, zero) != Some(0) {
            return None;
        }
        let &[scaled] = self.single_dx(lod, 23)? else {
            return None;
        };
        let product = self.sole(scaled)?;
        let [root, half] = product.args[..] else {
            return None;
        };
        if !matches!(product.op, Op::Binary { code: 2, .. })
            || bits(&ir.values, half) != Some(0.5f32.to_bits())
        {
            return None;
        }
        let &[length] = self.single_dx(root, 24)? else {
            return None;
        };
        let &[x, y] = self.single_dx(length, 35)? else {
            return None;
        };
        // Squares have no opposite-sign zero tie. Both extrema choose
        // the numeric length on one NaN. Two NaNs flow through sqrt and
        // log2 to the positive-zero floor before either observable use.
        if !self.squared_length(x) || !self.squared_length(y) {
            return None;
        }
        Some([length, low, result])
    }
}

pub(super) fn derive(
    ir: &Shader,
    plan: &mut Plan,
    facts: &[Fact],
    changes: &mut Vec<Optimization>,
) {
    let g = Graph::new(ir, plan);
    for i in ir.blocks.iter().flat_map(|block| &block.code) {
        if let Some(ids) = g.chain(ir, facts, i) {
            plan.numeric_extrema.extend(ids);
            changes.push(Optimization::inst(
                "mip_extrema",
                i,
                "only the bounded integer level and fractional weight observe these extrema",
            ));
        }
    }
}
