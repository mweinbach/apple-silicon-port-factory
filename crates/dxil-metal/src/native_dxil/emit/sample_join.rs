//! Factor mutually exclusive SampleLevel arms into their common successor.
//! This is a post-link schedule. Preserve the verified graph, including every
//! access row, use site, phi refinement and the complete descriptor contract.
//! Each path still performs exactly its own sample (or none) between the same
//! two guest operations. Never move an implicit gradient or a memory effect.
use super::{flow, instruction, msl_type, Plan, Result, Shader};
use crate::native_dxil::{
    bindings::{Binding, ResourceAccess},
    graphics,
    ir::*,
    texture, wave, Optimization,
};
use crate::DescriptorRangeType as Class;
use std::{collections::BTreeMap, fmt::Write};

#[derive(Debug, Default)]
pub(in crate::native_dxil) struct SampleJoins {
    // An arm has a single unconditional successor. A join has at least
    // two participating arms, and possibly ordinary incoming edges.
    arms: BTreeMap<usize, u32>,
    representative: BTreeMap<usize, usize>,
}

struct Arm<'a> {
    from: usize,
    slot: u32,
    image: &'a ResourceAccess,
    sampler: usize,
    sample: &'a Inst,
    channels: Vec<u32>,
}

impl Arm<'_> {
    fn compatible(&self, other: &Self) -> bool {
        if self.sampler != other.sampler
            || self.channels != other.channels
            || self.sample.args[2..] != other.sample.args[2..]
        {
            return false;
        }
        // Both calls have a verified float overload. Only the register
        // and absolute slot in the same root table may differ.
        let Binding::Table { offset, .. } = self.image.binding else {
            return false;
        };
        let mut image = self.image.clone();
        image.binding = Binding::Table {
            offset,
            index: other.slot,
        };
        image.register = other.image.register;
        &image == other.image
    }
}

/// The only values defined locally are symbolic handles, one sample and
/// projections used exclusively on this precise phi edge. Equal coordinate
/// and level IDs therefore dominate both arms. The channel order below is
/// the successor's phi order, independent of the source extraction order.
fn arm<'a>(
    ir: &'a Shader,
    plan: &'a Plan,
    uses: &[usize],
    from: usize,
    incoming: &[Id],
) -> Option<Arm<'a>> {
    let mut code = ir.blocks[from].code.iter().skip_while(|i| {
        matches!(
            i.op,
            Op::Dx {
                opcode: 57 | 216 | 217,
                ..
            }
        ) && i.result.is_some_and(|v| ir.values[v].ty == Ty::Handle)
    });
    let i = code.next()?;
    if !matches!(i.op, Op::Dx { opcode: 62, .. })
        || ir.values[i.result?].ty != Ty::Resource(Scalar::F32)
        || uses[i.result?] != incoming.len()
        || !(1..=4).contains(&incoming.len())
    {
        return None;
    }
    let image = &plan.access[plan.handles[&i.args[0]]];
    let Binding::Table { index: slot, .. } = image.binding else {
        return None;
    };
    let sampler = plan.handles[&i.args[1]];
    let smp = &plan.access[sampler];
    if image.class != Class::Srv
        || !image.sampled
        || image.write
        || image.atomic
        || image.mip_guard.is_some()
        || image.inactive.is_some()
        || plan.ordered.typed(image)
        || smp.class != Class::Sampler
        || smp.inactive.is_some()
        || !matches!(
            smp.binding,
            Binding::Table { .. } | Binding::StaticSampler { .. }
        )
        || [image, smp].into_iter().any(|a| {
            a.count != Some(1)
                || a.index_value.is_some()
                || a.root_index.is_some()
                || a.guarded_index()
                || a.nonuniform
        })
    {
        return None;
    }
    let mut channels = vec![u32::MAX; incoming.len()];
    for extract in code {
        let Op::Extract(lane @ 0..=3) = extract.op else {
            return None;
        };
        let value = extract.result?;
        if extract.args != [i.result?] || uses[value] != 1 {
            return None;
        }
        let dest = incoming.iter().position(|&v| v == value)?;
        channels[dest] = lane;
    }
    if channels.contains(&u32::MAX) {
        return None;
    }
    Some(Arm {
        from,
        slot,
        image,
        sampler,
        sample: i,
        channels,
    })
}

impl SampleJoins {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut result = Self::default();
        // An ordinary group barrier remains at the same point in the
        // unchanged CFG. A widened rendezvous can execute between two
        // scheduled blocks, so exclude every such shader.
        if ir.disable_optimizations
            || !wave::is_compute(ir)
            || plan.memory.masked_sync.is_some()
            || graphics::uses_derivatives(ir)
            || ir.blocks.iter().any(|b| wave::call_site(b).is_some())
            || plan.access.iter().any(ResourceAccess::guarded_index)
        {
            return result;
        }
        let mut uses = vec![0usize; ir.values.len()];
        for b in &ir.blocks {
            for &id in b.code.iter().flat_map(|i| &i.args) {
                uses[id] += 1;
            }
            if let Some(id) = b.exit.operand() {
                uses[id] += 1;
            }
        }
        for (to, b) in ir.blocks.iter().enumerate() {
            let phis = b.code.iter().take_while(|i| matches!(i.op, Op::Phi(_)));
            let count = phis.clone().count();
            if !(1..=4).contains(&count) {
                continue;
            }
            let mut incoming = BTreeMap::<usize, Vec<Id>>::new();
            for i in phis {
                let Op::Phi(pred) = &i.op else { unreachable!() };
                for (&from, &id) in pred.iter().zip(&i.args) {
                    if matches!(ir.blocks[from].exit, Exit::Jump(next) if next == to) {
                        incoming.entry(from).or_default().push(id);
                    }
                }
            }
            let mut arms = incoming
                .iter()
                .filter(|(_, ids)| ids.len() == count)
                .filter_map(|(&from, ids)| arm(ir, plan, &uses, from, ids));
            let Some(first) = arms.next() else { continue };
            for other in arms.filter(|a| first.compatible(a)) {
                result.arms.insert(first.from, first.slot);
                result.arms.insert(other.from, other.slot);
                result.representative.insert(to, first.from);
                changes.push(Optimization {
                    pass: "sample_join",
                    block: other.sample.loc.block,
                    instruction: Some(other.sample.loc.instruction),
                    value: other.sample.result,
                    reason: format!(
                        "share SampleLevel with {} at successor {to}",
                        first.sample.loc
                    ),
                });
            }
        }
        result
    }

    pub(super) fn declarations(&self, s: &mut String) {
        for to in self.representative.keys() {
            writeln!(s, "  uint pf_slot{to} = 0u; bool pf_pending{to} = false;").unwrap();
        }
    }

    pub(super) fn select(&self, s: &mut String, from: usize, to: usize) -> bool {
        let Some(slot) = self.arms.get(&from) else {
            return false;
        };
        writeln!(s, "pf_slot{to} = {slot}u; pf_pending{to} = true;").unwrap();
        true
    }

    pub(super) fn skip_arm(&self, b: usize) -> bool {
        self.arms.contains_key(&b)
    }

    pub(super) fn prefix(&self, s: &mut String, ir: &Shader, plan: &Plan, to: usize) -> Result<()> {
        let Some(&from) = self.representative.get(&to) else {
            return Ok(());
        };
        // A fallback edge has already copied its original values. It must
        // not fetch a descriptor, even when the last loop visit sampled.
        writeln!(s, "if (pf_pending{to}) {{").unwrap();
        let mut body = String::new();
        for i in &ir.blocks[from].code {
            let id = i.result.unwrap();
            let ty = ir.ty(id)?;
            if ty == Ty::Handle {
                continue;
            }
            writeln!(body, "{} v{id};", msl_type(ty)?).unwrap();
            if matches!(i.op, Op::Dx { opcode: 62, .. }) {
                texture::emit_joined_level(&mut body, ir, plan, i, to)?;
            } else {
                instruction(&mut body, ir, plan, i)?;
            }
        }
        flow::copy_values(&mut body, ir, from, to)?;
        writeln!(body, "pf_pending{to} = false;").unwrap();
        flow::indented(s, &body, 1);
        s.push_str("}\n");
        Ok(())
    }
}
