//! A legacy half conversion can keep the output of the native widener
//! when no use observes a NaN's payload. This proof preserves zero signs.
use super::*;
use std::collections::BTreeSet;

#[derive(Default, PartialEq, Eq)]
pub(in crate::native_dxil) struct ObservedHalves(BTreeSet<Id>);

impl ObservedHalves {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let sites = Self::sites(ir, plan);
        if !sites.0.is_empty() {
            for i in ir.blocks.iter().flat_map(|b| &b.code) {
                if sites.contains(i.result) {
                    changes.push(Optimization::inst(
                        "observed_halves",
                        i,
                        "quiet and widen a half whose only arithmetic chain discards NaN bits",
                    ));
                }
            }
        }
        sites
    }

    pub(in crate::native_dxil) fn contains(&self, id: Option<Id>) -> bool {
        id.is_some_and(|v| self.0.contains(&v))
    }

    pub(in crate::native_dxil) fn active(&self) -> bool {
        !self.0.is_empty()
    }

    pub(in crate::native_dxil) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if self.active() && *self != Self::sites(ir, plan) {
            return Err(invalid("lost half NaN observation proof"));
        }
        Ok(())
    }

    pub(in crate::native_dxil) fn sites(ir: &Shader, plan: &Plan) -> Self {
        let mut sites = Self::default();
        if ir.disable_optimizations
            || !ir
                .blocks
                .iter()
                .flat_map(|b| &b.code)
                .any(|i| matches!(i.op, Op::Dx { opcode: 131, .. }))
        {
            return sites;
        }
        // Count edges before walking backwards, including phi uses and
        // terminators. An extra use anywhere can expose the original bits.
        let mut uses = vec![0u8; ir.values.len()];
        for block in &ir.blocks {
            for id in block
                .code
                .iter()
                .flat_map(|i| i.args.iter().copied())
                .chain(block.exit.operand())
            {
                uses[id] = uses[id].saturating_add(1);
            }
        }
        for block in &ir.blocks {
            // Stopping at block boundaries also excludes phis and cyclic
            // proofs. Ordinary binary32 +, - and * propagate a NaN. With
            // strict floating point, pf_max(x, +0) returns +0 for any NaN.
            // Do not cross a bitcast, another consumer or a rewritten sink.
            let mut chain = BTreeMap::new();
            for i in block.code.iter().rev() {
                let Some(id) = i.result else { continue };
                if ir.values[id].ty != FLOAT {
                    continue;
                }
                match (&i.op, i.args.as_slice()) {
                    (Op::Dx { opcode: 35, .. }, &[x, z])
                        if uses[x] == 1
                            && matches!(ir.values[z].data, Data::Zero | Data::Bits(0))
                            && !plan.numeric_extrema.contains(&id)
                            && !plan.coordinate_clamps.contains_key(&id) =>
                    {
                        chain.insert(x, false);
                    }
                    (Op::Binary { code: 0..=2, .. }, &[a, b]) if chain.remove(&id).is_some() => {
                        for arg in [a, b] {
                            if uses[arg] == 1 {
                                chain.insert(arg, true);
                            }
                        }
                    }
                    (Op::Dx { opcode: 131, .. }, &[_]) if chain.get(&id) == Some(&true) => {
                        sites.0.insert(id);
                    }
                    _ => {}
                }
            }
        }
        sites
    }
}
