//! Widen both halves of an existing u32. Neither the source load nor
//! users of the original integer extracts move.
use super::*;
use crate::native_dxil::{math::HalfWiden, Optimization};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
enum Site {
    Low { word: Id, high: Id, quiet: bool },
    High,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::native_dxil) struct HalfPairs(BTreeMap<Id, Site>);

impl HalfPairs {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let pairs = Self::find(ir, plan);
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if let Some(Site::Low { word, high, quiet }) = i.result.and_then(|id| pairs.0.get(&id))
            {
                changes.push(Optimization::inst(
                    if *quiet {
                        "quiet_draw_pair"
                    } else {
                        "draw_half_pairs"
                    },
                    i,
                    if *quiet {
                        format!(
                            "quiet both halves of v{word} before arithmetic discards NaN payloads"
                        )
                    } else {
                        format!("share exponent repair of v{word} with high half v{high}")
                    },
                ));
            }
        }
        pairs
    }

    fn find(ir: &Shader, plan: &Plan) -> Self {
        let mut pairs = Self::default();
        if ir.disable_optimizations || plan.half_widen != HalfWiden::Carry {
            return pairs;
        }
        let safe = plan
            .quiet_pairs
            .then(|| crate::native_dxil::optimize::ObservedHalves::sites(ir, plan));
        let available = |id| !plan.memory.omitted_value(id) && plan.load_lanes.get(&id) != Some(&0);
        for b in &ir.blocks {
            let mut masks = BTreeMap::new();
            let mut shifts = BTreeMap::new();
            let mut low = None;
            for i in &b.code {
                match (&i.op, i.result, i.args.as_slice()) {
                    (Op::Binary { code: 10, .. }, Some(id), &[x, mask])
                        if ir.values[id].ty == UINT
                            && matches!(ir.values[mask].data, Data::Bits(65535)) =>
                    {
                        masks.insert(id, x);
                        low = None;
                    }
                    (Op::Binary { code: 8, .. }, Some(id), &[x, count])
                        if ir.values[id].ty == UINT
                            && matches!(ir.values[count].data, Data::Bits(16)) =>
                    {
                        shifts.insert(id, x);
                    }
                    (Op::Cast(11), _, _) => {}
                    (Op::Dx { opcode: 131, .. }, Some(id), &[input]) if available(id) => {
                        if let (Some((first, bits)), Some(&word)) = (low, shifts.get(&input)) {
                            if (bits == word || masks.get(&bits) == Some(&word))
                                && matches!(ir.values[word].data, Data::Result)
                                && available(word)
                            {
                                let quiet = safe.as_ref().is_some_and(|s| {
                                    s.contains(Some(first)) && s.contains(Some(id))
                                });
                                pairs.0.insert(
                                    first,
                                    Site::Low {
                                        word,
                                        high: id,
                                        quiet,
                                    },
                                );
                                pairs.0.insert(id, Site::High);
                                low = None;
                                continue;
                            }
                        }
                        // Only cross a bitcast or a logical half extraction.
                        // Either form of the low input already has its word.
                        low = Some((id, input));
                    }
                    _ => low = None,
                }
            }
        }
        pairs
    }

    pub(super) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if !self.0.is_empty() && *self != Self::find(ir, plan) {
            return Err(invalid("lost packed half operands"));
        }
        Ok(())
    }

    pub(super) fn declare(&self, s: &mut String) {
        if !self.0.is_empty() {
            // Each isolated exponent plus one fits its own 16-bit lane.
            // Remove the low carry before restoring the high exponent.
            s.push_str(include_str!("half_pairs.metal"));
            if self
                .0
                .values()
                .any(|site| matches!(site, Site::Low { quiet: true, .. }))
            {
                s.push_str(include_str!("quiet_pair.metal"));
            }
        }
    }

    pub(super) fn emit(&self, s: &mut String, id: Option<Id>) -> bool {
        let Some(id) = id else { return false };
        match self.0.get(&id) {
            Some(Site::Low { word, high, quiet }) => {
                let helper = if *quiet {
                    "pf_quiet_pair"
                } else {
                    "pf_unpack_pair"
                };
                writeln!(
                    s,
                    "{{ float2 pair = {helper}(v{word}); v{id} = pair.x; v{high} = pair.y; }}"
                )
                .unwrap();
            }
            Some(Site::High) => {}
            None => return false,
        }
        true
    }
}
