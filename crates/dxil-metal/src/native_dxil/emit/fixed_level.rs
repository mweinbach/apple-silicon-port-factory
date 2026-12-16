//! Common proof for explicit samples and gathers scheduled after binding resolution.
//! The descriptor, its bytecode use and its access row are never replaced.
use super::{Plan, Shader};
use crate::native_dxil::{
    bindings::{Binding, ResourceAccess},
    graphics,
    ir::*,
    wave,
};
use crate::DescriptorRangeType as Class;

pub(super) fn schedulable(ir: &Shader, plan: &Plan) -> bool {
    !ir.disable_optimizations
        && wave::is_compute(ir)
        && plan.memory.masked_sync.is_none()
        && !graphics::uses_derivatives(ir)
        && !ir.blocks.iter().any(|b| wave::call_site(b).is_some())
        && !plan.access.iter().any(ResourceAccess::guarded_index)
}

pub(super) fn symbolic(ir: &Shader, i: &Inst) -> bool {
    matches!(
        i.op,
        Op::Dx {
            opcode: 57 | 216 | 217,
            ..
        }
    ) && i.result.is_some_and(|v| ir.values[v].ty == Ty::Handle)
}

pub(in crate::native_dxil) struct Level<'a> {
    pub slot: u32,
    pub image: &'a ResourceAccess,
    pub sampler: usize,
    pub sample: &'a Inst,
}

impl<'a> Level<'a> {
    pub fn fixed(ir: &Shader, plan: &'a Plan, i: &'a Inst) -> Option<Self> {
        if !matches!(i.op, Op::Dx { opcode: 62, .. }) {
            return None;
        }
        Self::pair(ir, plan, i, false)
    }

    /// Only for the array emitter, which keeps the original descriptor
    /// projection and tests the exclusion flag in the original branch.
    pub(super) fn conditional(ir: &Shader, plan: &'a Plan, i: &'a Inst) -> Option<Self> {
        if !matches!(i.op, Op::Dx { opcode: 62, .. }) {
            return None;
        }
        Self::pair(ir, plan, i, true)
    }

    pub(super) fn gather(ir: &Shader, plan: &'a Plan, i: &'a Inst) -> Option<Self> {
        if !matches!(i.op, Op::Dx { opcode: 73, .. }) {
            return None;
        }
        Self::pair(ir, plan, i, false)
    }

    fn pair(ir: &Shader, plan: &'a Plan, i: &'a Inst, conditional: bool) -> Option<Self> {
        if ir.values[i.result?].ty != Ty::Resource(Scalar::F32) {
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
            || (image.inactive.is_some() && !conditional)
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
        Some(Self {
            slot,
            image,
            sampler,
            sample: i,
        })
    }

    /// Require equal SSA inputs after the two symbolic handles. Only the
    /// register and absolute slot in the same root table may differ.
    pub fn compatible(&self, other: &Self) -> bool {
        if self.sampler != other.sampler || self.sample.args[2..] != other.sample.args[2..] {
            return false;
        }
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
