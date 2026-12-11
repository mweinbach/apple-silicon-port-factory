//! Checked constant-memory loads from static SRV tables in read-only draws.
use super::{invalid, table, Binding, Kind, Plan, ResourceAccess, Result};
use crate::native_dxil::{ir::*, memory, Optimization};
use crate::{DescriptorRangeType, ShaderStage};
use std::{collections::BTreeMap, fmt::Write};

mod bounds;
use bounds::Bounds;

#[derive(Default)]
pub(in crate::native_dxil) struct ConstantSrvs {
    sites: BTreeMap<Id, Option<Bounds>>,
    max_words: u32,
}

fn eligible(plan: &Plan, r: &ResourceAccess) -> bool {
    r.class == DescriptorRangeType::Srv
        && matches!(r.binding, Binding::Table { offset, .. } if offset % 4 == 0)
        && r.index_value.is_none()
        && r.count == Some(1)
        && r.read
        && !r.write
        && !r.atomic
        && !r.raster_ordered
        && !r.globally_coherent
        && !r.guarded_index()
        && r.inactive.is_none()
        && !r.counter
        && !plan.ordered.typed(r)
        && !memory::atomic::may_alias(&plan.access, r)
        && match r.kind {
            Kind::Raw => true,
            Kind::Structured { stride } => (4..=2048).contains(&stride) && stride % 4 == 0,
            _ => false,
        }
}

impl ConstantSrvs {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        compact: bool,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        if ir.disable_optimizations
            || plan.indexed_draw() != Some(ShaderStage::Fragment)
            || plan
                .access
                .iter()
                .any(|a| a.write || a.atomic || a.raster_ordered || a.globally_coherent)
        {
            return out;
        }
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let (Op::Dx { opcode: 139, .. }, Some(id)) = (&i.op, i.result) else {
                continue;
            };
            let r = &plan.access[plan.handles[&i.args[0]]];
            if !matches!(ir.values[id].ty, Ty::Resource(Scalar::F32 | Scalar::U32))
                || !matches!(plan.load_lanes.get(&id), Some(1..=15))
                || !eligible(plan, r)
            {
                continue;
            }
            if let Kind::Structured { stride } = r.kind {
                out.max_words = out.max_words.max(stride / 4);
            }
            let bounds = if compact {
                Bounds::derive(ir, plan, i, id, r.kind)
            } else {
                None
            };
            if bounds.is_some() {
                changes.push(Optimization::inst(
                    "srv_bounds",
                    i,
                    "test the available bytes or records before forming a constant SRV address",
                ));
            }
            out.sites.insert(id, bounds);
            changes.push(Optimization::inst(
                "constant_srvs",
                i,
                "select an in-range address before fetching a read-only buffer word or record",
            ));
        }
        out
    }

    pub(in crate::native_dxil) fn contains(&self, id: Id) -> bool {
        self.sites.contains_key(&id)
    }

    pub(super) fn bounds(&self, id: Id) -> Option<Bounds> {
        self.sites.get(&id).copied().flatten()
    }

    pub(super) fn active(&self) -> bool {
        !self.sites.is_empty()
    }

    pub(super) fn declare(&self, s: &mut String) {
        s.push_str(
            "struct PFReadBuffer { constant uint* data; ulong view; ulong meta; };
static_assert(sizeof(PFReadBuffer) == sizeof(PFBuffer), \"read buffer ABI\");
",
        );
        if self.max_words != 0 {
            writeln!(
                s,
                "constant uint pf_invalid_field[{}] = {{}};",
                self.max_words
            )
            .unwrap();
        }
    }
}

pub(super) fn bind(s: &mut String, plan: &Plan, r: &ResourceAccess, prepared: bool) -> Result<()> {
    if !eligible(plan, r) {
        return Err(invalid("constant SRV changed after verification"));
    }
    let slot = table(r, "PFReadBuffer")?;
    writeln!(
        s,
        "    constant PFReadBuffer& slot = {slot};
    constant uint* p = slot.data;"
    )
    .unwrap();
    if !prepared {
        s.push_str("    ulong size = uint(slot.meta);\n");
    }
    Ok(())
}
