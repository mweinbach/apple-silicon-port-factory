//! Share a live floor check only on the direct branch of a paired sample region.
use super::*;

#[derive(Debug)]
pub(super) struct Hot {
    floor: Id,
    maxima: BTreeSet<Id>,
    ratios: BTreeSet<Id>,
}

impl PairedZero {
    pub(in crate::native_dxil) fn specialize(
        &mut self,
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) {
        if plan.unit_ratios.is_empty() || !self.active() {
            return;
        }
        for b in &ir.blocks {
            for (begin, head) in b.code.iter().enumerate() {
                let Some(id) = head.result else { continue };
                let Some(&(len, _)) = self.starts.get(&id) else {
                    continue;
                };
                let mut bounds = BTreeMap::<Id, Vec<(Id, Id)>>::new();
                for two in b.code[begin..begin + len].windows(2) {
                    let (m, d) = (&two[0], &two[1]);
                    let (Some(u), Some(v)) = (m.result, d.result) else {
                        continue;
                    };
                    if matches!(m.op, Op::Dx { opcode: 35, .. })
                        && plan.unit_ratios.contains(&v)
                        && d.args[1] == u
                        && !plan.memory.omitted_value(u)
                        && !plan.memory.omitted_value(v)
                        && plan.load_lanes.get(&u) != Some(&0)
                        && plan.load_lanes.get(&v) != Some(&0)
                    {
                        bounds.entry(m.args[1]).or_default().push((u, v));
                    }
                }
                // Read a materialized value from this visit before the branch.
                // A loop-local carry can shadow its seed.
                for (floor, sites) in bounds {
                    if sites.len() < 4
                        || self.schedule.as_ref().is_some_and(|s| s.carries(floor))
                        || matches!(
                            plan.fusions.get(&floor),
                            Some(fused::Action::Product | fused::Action::Intermediate)
                        )
                        || plan.memory.omitted_value(floor)
                        || plan.load_lanes.get(&floor) == Some(&0)
                        || !b.code[..begin]
                            .iter()
                            .any(|i| i.result == Some(floor) && scalar(ir, i))
                    {
                        continue;
                    }
                    let (maxima, ratios) = sites.into_iter().unzip();
                    let hot = Hot {
                        floor,
                        maxima,
                        ratios,
                    };
                    changes.push(Optimization::inst(
                        "paired_floor",
                        head,
                        format!(
                            "check v{floor} once for {} protected reciprocals",
                            hot.ratios.len()
                        ),
                    ));
                    self.hot.insert(id, hot);
                    break;
                }
            }
        }
    }
}

impl Hot {
    pub(super) fn guard(&self, s: &mut String) {
        writeln!(
            s,
            "  pf_pair = pf_pair && (as_type<uint>(v{}) - 0x00800000u <= 0x7e000000u);",
            self.floor
        )
        .unwrap();
    }

    pub(super) fn replace(&self, s: &mut String, ir: &Shader, i: &Inst, id: Id) -> Result<bool> {
        if self.maxima.contains(&id) {
            // A positive normal floor rules out zero ties and a second NaN.
            let x = super::super::value(ir, i.args[0])?;
            writeln!(s, "  v{id} = metal::fmax({x}, v{});", self.floor).unwrap();
        } else if self.ratios.contains(&id) {
            // Protect the fast reciprocal even when select evaluates both sides.
            let y = i.args[1];
            writeln!(
                s,
                "  v{id} = select(0.0f, pf_rcp(min(v{y}, 0x1p126f)), v{y} <= 0x1p126f);"
            )
            .unwrap();
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}
