//! A draw can supply a possible last reader. Only the later, independently
//! encoded whole RTV clear supplies a write. Neither test needs coverage.
use super::{
    axis, placement, Check, GroupKind, Kind, Pins, Plan, Read, Reader, Readers, Resident, Step,
    View, SWIZZLE_IDENTITY,
};
use crate::metal::{
    native::{record::read_only_raster_access, registry::strict_native, tables},
    pipeline::{GraphicsPipeline, MtlRenderPipeline},
};
use dxil_metal::{
    native::NativeBindings, native_dxil::ResourceAccess, CompiledShader, RootSignature,
    ShaderProducer, ShaderStage,
};
use objc2::rc::Retained;
use std::{ptr, sync::Arc};

fn sampled_table(a: &ResourceAccess) -> bool {
    axis::eligible(a)
        && a.sampled
        && matches!(a.kind, Kind::Texture2d { component: 9 })
        && a.mip_guard.is_none()
        && a.inactive.is_none()
}

// GraphicsPipeline exposes replaceable stages, root and Metal state. Bind
// the exception to the ordinary link that checked the original signatures,
// including when both libraries came from cache.
pub(in crate::metal) struct FragmentPipeline {
    pso: Retained<MtlRenderPipeline>,
    root: u128,
    vs: Arc<CompiledShader>,
    ps: Arc<CompiledShader>,
    vertex_slots: u32,
}

impl FragmentPipeline {
    pub(in crate::metal) fn capture(
        pso: &Retained<MtlRenderPipeline>,
        rs: &RootSignature,
        vs: &Arc<CompiledShader>,
        ps: Option<&Arc<CompiledShader>>,
        vertex_slots: u32,
    ) -> Option<Box<Self>> {
        let ps = ps?;
        if vs.stage != ShaderStage::Vertex
            || ps.stage != ShaderStage::Fragment
            || !matches!(&ps.native_bindings, Some(NativeBindings::Dxil(rows))
                if rows.iter().any(sampled_table))
            // GraphicsAccess conservatively schedules every native DXIL
            // stage as a UAV writer. Keep that synchronization. The linked
            // contracts below enumerate the actual possible operands.
            || ![vs, ps].iter().all(|s| {
                s.producer == ShaderProducer::NativeDxil
                    && matches!(&s.native_bindings, Some(NativeBindings::Dxil(rows))
                        if rows.iter().all(|a| read_only_raster_access(a)
                            && !a.guarded_index() && a.indexed_draw.is_none()))
            })
            || !strict_native()
        {
            return None;
        }
        Some(Box::new(Self {
            pso: pso.clone(),
            root: rs.hash(),
            vs: vs.clone(),
            ps: ps.clone(),
            vertex_slots,
        }))
    }
}

impl Plan {
    // Called only by ordinary, unpredicated Draw[Indexed]Instanced. Other
    // read-only heap rows may be narrowed by proven inline root words. A
    // private line heap serves those rows only, never this table binding.
    pub(in crate::metal) fn fragment_candidate(
        &self,
        start: usize,
        p: &GraphicsPipeline,
    ) -> Option<usize> {
        let original = p.fragment_pipeline.as_ref()?;
        let Step::Group(g) = self.steps.last()? else {
            return None;
        };
        (matches!(g.kind, GroupKind::Graphics { .. })
            && ptr::eq(&*original.pso, &*p.pso)
            && original.root == p.rs.hash()
            && Arc::ptr_eq(&original.vs, &p.vs)
            && Arc::ptr_eq(&original.ps, p.ps.as_ref()?)
            && original.vertex_slots == p.vertex_slots
            && p.tbuf_spec.is_none()
            && p.gs_emu.is_none()
            && p.tess_emu.is_none()
            && p.vertex_check.is_none()
            && p.ordered_route.is_none()
            && !p.ps_uses_rov
            && p.sample_count == 1
            && g.draw.is_none()
            && g.tables.as_ref().is_none_or(|t| t.copy.is_none())
            && self.checks[start..g.end].iter().all(|c| {
                c.known_index
                    && c.access.count == Some(1)
                    && !c.access.nonuniform
                    && c.axis == axis::Use::Ordinary
            }))
        .then_some(self.steps.len() - 1)
    }

    // Failed setup, indirect commands and deferred batches never reach here.
    pub(in crate::metal) fn issued_fragment_draw(&mut self, step: usize) {
        if let Step::Group(g) = &mut self.steps[step] {
            g.fragment_reader = true;
            self.fragment_clear_start.get_or_insert(step);
        }
    }
}

impl Pins {
    pub(in crate::metal::native) fn begin_fragment_reads(&mut self, step: usize) {
        if let Some(spans) = &mut self.dispatch {
            spans.colors = Some(Box::new(Readers::Fragment {
                step,
                reads: Vec::new(),
            }));
        }
    }

    // Resolve all siblings before using this evidence. A private copy of
    // the candidate root table, even for another index, is outside the rule.
    pub(in crate::metal::native) fn check_fragment_tables(&mut self, selected: &tables::Selection) {
        if let Some(Readers::Fragment { reads, .. }) =
            self.dispatch.as_mut().and_then(|s| s.colors.as_deref_mut())
        {
            reads.retain(|r| {
                matches!(r.kind, Reader::Fragment { binding, .. }
                if !selected.projects(binding) && selected.legacy_minimum.is_none())
            });
        }
    }
}

// Only called for an exact managed final write, under the registry lock.
// Normal admission checks the remaining rows, the actual publication,
// and uniqueness across every simultaneous operand before remembering it.
pub(super) fn read(step: usize, c: &Check, owner: &Arc<Resident>, view: &View) -> Option<Read> {
    let a = &c.access;
    if c.stage != ShaderStage::Fragment || !sampled_table(a) {
        return None;
    }
    let View::Texture {
        whole_image: Some(image),
        depth: false,
        readable: true,
        projection_swizzle: Some(SWIZZLE_IDENTITY),
        ..
    } = *view
    else {
        return None;
    };
    Some(Read {
        range: placement(owner)?,
        size: image.clear_size(26)?,
        step,
        register: a.register,
        space: a.space,
        kind: Reader::Fragment {
            image,
            shader: c.key,
            binding: a.binding,
        },
    })
}
