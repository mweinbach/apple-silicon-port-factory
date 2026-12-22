//! A passing sample can prove one real write to an opaque placement. It
//! cannot prove full coverage. Only after that write invalidated *all*
//! earlier contents of a different returning image may we initialize the
//! latter before a real Load. Neither recording nor a possible SRV read
//! supplies that invalidation.
use super::super::{
    guarded::Shared, record::read_only_raster_access, GroupKind, Input, Plan, Step,
};
use super::{color::placement, strict_native, Image, Pins, Range, RecordedResource};
use crate::metal::{
    pipeline::GraphicsPipeline,
    queue::MtlCommandBuffer,
    resource::{unpack_swizzle, MtlTexture, Resource, SWIZZLE_IDENTITY},
    temporal_queue,
};
use dxil_metal::{
    native::NativeBindings, FragmentComponent, FragmentDepth, ShaderProducer, ShaderStage,
    StageInfo,
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::{
    ptr,
    sync::{Arc, OnceLock},
};

pub(in crate::metal) fn eligible(r: &Resource) -> bool {
    r.native
        .as_ref()
        .and_then(|reg| reg.owner.history.as_ref())
        .is_some_and(|h| h.render_target.is_some())
}

// Native linking rejects partial sample masks, logic ops and unsupported
// rasterization. It checks the cached color contract against the original
// DXIL, including which lanes reach every surviving return. A declared
// SV_Target alone cannot establish a write.
fn writes_red(p: &GraphicsPipeline) -> bool {
    let Some(ps) = &p.ps else { return false };
    let StageInfo::LinkedFragment {
        outputs,
        discards: false,
    } = &ps.reflection.info
    else {
        return false;
    };
    let blend = &p.blend.attachments[0];
    p.vs.stage == ShaderStage::Vertex
        && ps.stage == ShaderStage::Fragment
        && [&*p.vs, &**ps].iter().all(|s| {
            s.producer == ShaderProducer::NativeDxil
                && matches!(&s.native_bindings, Some(NativeBindings::Dxil(rows))
                    if rows.iter().all(|a| read_only_raster_access(a)
                        && !a.guarded_index() && a.indexed_draw.is_none()))
        })
        && p.rtv_formats == [54]
        && p.dsv_format == 0
        && p.sample_count == 1
        && p.topology_type == 3
        && !p.raster.unsupported_conservative
        && p.raster.forced_sample_count == 0
        && !p.depth_bounds
        && !p.blend.alpha_to_coverage
        && !p.blend.dual_source
        && p.blend.unsupported_logic_ops.is_empty()
        && p.blend.invalid.is_empty()
        && !blend.enabled
        && blend.write_mask.contains(MTLColorWriteMask::Red)
        && !p.ps_uses_rov
        && p.gs_emu.is_none()
        && p.tess_emu.is_none()
        && p.vertex_check.is_none()
        && p.ordered_route.is_none()
        && outputs.depth == FragmentDepth::None
        && !outputs.coverage
        && outputs.colors[0]
            .is_some_and(|c| c.component == FragmentComponent::Float && c.mask & 1 != 0)
        && outputs.possibly_unwritten[0] & 1 == 0
}

pub(in crate::metal::native) struct Draw {
    ordinal: usize,
    target: RecordedResource,
    image: Image,
    samples: Arc<Shared>,
    issued: bool,
    reader: Option<usize>,
}

impl Plan {
    // Caller is opening the pass for one unpredicated direct triangle with
    // an exact RTV, no DSV or guest query. Do not disturb guest query state.
    pub(in crate::metal) fn observe_render_draw(
        &mut self,
        r: &Resource,
        p: &GraphicsPipeline,
        rp: &MTL4RenderPassDescriptor,
    ) -> Option<usize> {
        if !strict_native()
            || !eligible(r)
            || !r.may_alias_placed()
            || !r.native.as_ref()?.owner.history.as_ref()?.continuous()
            || !writes_red(p)
            || rp.visibilityResultBuffer().is_some()
        {
            return None;
        }
        let parent = r.texture()?;
        let a = unsafe { rp.colorAttachments().objectAtIndexedSubscript(0) };
        if !ptr::eq(&*a.texture()?, parent)
            || parent.swizzle() != unpack_swizzle(SWIZZLE_IDENTITY)
            || a.level() != 0
            || a.slice() != 0
            || a.depthPlane() != 0
            || a.loadAction() != MTLLoadAction::Load
            || a.storeAction() != MTLStoreAction::Store
        {
            return None;
        }
        let (Step::Group(g), prev) = self.steps.split_last()? else {
            return None;
        };
        let first = prev
            .iter()
            .rev()
            .find_map(|s| match s {
                Step::Group(g) => Some(g.input_end),
                _ => None,
            })
            .unwrap_or_default();
        let target = RecordedResource::capture(r);
        if !matches!(g.kind, GroupKind::Graphics { indexed: false, .. })
            || g.draw.is_some()
            || g.indexed.is_some()
            || g.line_heap.is_some()
            || !matches!(self.inputs.get(first..g.input_end)?,
                [Input::Attachment { resource, slot: 0, mip: 0, slices: (0, 1),
                    read_only: false, accesses_storage: true }, rest @ ..]
                if target.same_registration(resource) && rest.iter().all(|i| matches!(i, Input::Buffer(..))))
        {
            return None;
        }
        let ordinal = prev.len();
        let reader = self.load_point.as_ref().and_then(|point| {
            if ordinal < point.at || self.pending_depth() {
                return None;
            }
            self.indirect_clear_reader()
                .filter(|&start| start < point.at)
        });
        // A fresh, private slot for just this issued draw. Allocation
        // failure merely leaves ordinary admission in force.
        let samples = Arc::new(Shared::new(8).ok()?);
        unsafe {
            samples
                .0
                .contents()
                .cast::<u64>()
                .as_ptr()
                .write_unaligned(0);
            rp.setVisibilityResultBuffer(Some(&samples.0));
        }
        rp.setVisibilityResultType(MTLVisibilityResultType::Reset);
        let slot = self.render_draws.len();
        self.render_draws.push(Draw {
            ordinal,
            target,
            image: Image::new(r.desc),
            samples,
            issued: false,
            reader,
        });
        Some(slot)
    }

    pub(in crate::metal) fn issued_render_draw(&mut self, slot: usize) {
        self.render_draws[slot].issued = true;
    }

    // Created only at the physical prefix release of the first companion
    // temporal pass. Match the very same insertion point again at admission.
    pub(in crate::metal) fn ordered_load_point(&mut self) -> Arc<Point> {
        let p = Arc::new(Point {
            at: self.steps.len(),
            commands: OnceLock::new(),
        });
        self.load_point = Some(p.clone());
        p
    }

    pub(in crate::metal::native) fn render_load_point(
        &self,
        cb: &MtlCommandBuffer,
    ) -> Option<&Arc<Point>> {
        let p = self.load_point.as_ref()?;
        (self.temporal_passes == 1
            && self.rays.is_empty()
            && self
                .render_draws
                .iter()
                .any(|d| d.issued && d.reader.is_some())
            && Arc::ptr_eq(p, &temporal_queue::single_load_point(cb)?))
        .then_some(p)
    }

    pub(in crate::metal::native) fn admit_render_load(
        &self,
        keep: &mut Pins,
        point: &Arc<Point>,
        cut: usize,
        ordinal: usize,
        input: &Input,
    ) -> Result<(), String> {
        let Some(draw) = self
            .render_draws
            .iter()
            .find(|d| d.ordinal == ordinal && d.issued)
        else {
            return Ok(());
        };
        let Some(start) = draw.reader else {
            return Ok(());
        };
        if !matches!(input, Input::Attachment { resource, .. } if draw.target.same_registration(resource))
        {
            return Err("render Load lost its original attachment".into());
        }
        let owner = draw.target.live()?;
        let next = placement(&owner).ok_or("render Load lost its placement")?;
        // Explicit grants and disjoint or same-owner accesses always take
        // their original Load. Only the first incoming contact can switch.
        let Err(error) = keep.activity.check_access(next) else {
            return Ok(());
        };
        if keep.allocations.contains_key(&next.owner) {
            return Err(error);
        }
        let size = draw.image.render_size().ok_or("missing render extent")?;
        let Some(read) = keep.activity.clear_after_read(next, size, |r| {
            (r.step < point.at && r.indirect()?.render_size().is_some()).then_some(start)
        }) else {
            return Err(error);
        };
        // All following checks, including ordinary simultaneous inputs,
        // still run. Nothing in the reusable recording changes on refusal.
        keep.allocations.insert(next.owner, owner);
        keep.require_render_resize(read.range, read.indirect().unwrap(), next, draw.image)
            .map_err(|e| format!("{error} ({e})"))?;
        keep.loads.staged.push(Staged {
            point: point.clone(),
            cut,
            old: read.range,
            next,
            commands: None,
        });
        keep.handoff_warnings.push(format!(
            "compatibility placed image R16_FLOAT Load without a D3D aliasing barrier. Possible indirect SRV t{} space {} at step {}, heap {:#x}, owner {:#x} {:?} [{:#x},{:#x}) to owner {:#x} {:?} [{:#x},{:#x}). Metal initializes the invalidated image with whole +0 Clear/Store at ordered step {} before the original Load at step {ordinal}. No coverage or effective dispatch count inferred. Earlier invalidated samples and untouched output have no promised D3D value",
            read.register, read.space, read.step, next.heap, read.range.owner, read.size, read.range.lo,
            read.range.hi, next.owner, size, next.lo, next.hi, point.at,
        ));
        Ok(())
    }
}

// The point is shared by the weak plan and the actual continuation. Its
// commands are installed exactly once, after the whole Execute is accepted.
pub(in crate::metal) struct Point {
    pub(in crate::metal::native) at: usize,
    commands: OnceLock<Commands>,
}

impl Point {
    pub(in crate::metal) fn commands(&self) -> Option<&MtlCommandBuffer> {
        self.commands.get().map(|c| &*c.cb)
    }
}

#[derive(Default)]
pub(super) struct Pending {
    // Metal 4 retains neither the query buffer nor the command allocator.
    // The submission pins keep both through physical execution.
    counters: Vec<Arc<Shared>>,
    staged: Vec<Staged>,
}

impl Pending {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.counters.is_empty() && self.staged.is_empty()
    }
}

struct Staged {
    point: Arc<Point>,
    cut: usize,
    old: Range,
    next: Range,
    commands: Option<Commands>,
}

impl Pins {
    pub(in crate::metal::native) fn render_cut(&mut self) -> Option<usize> {
        self.depth.render_cut()
    }

    pub(super) fn render_witness(
        &mut self,
        draw: &Draw,
    ) -> Option<(RecordedResource, super::invalidation::Witness)> {
        self.loads.counters.push(draw.samples.clone());
        if !draw.issued {
            return None;
        }
        let owner = draw.target.live().ok()?;
        self.retained_image(placement(&owner)?, draw.image)?;
        let samples = draw.samples.clone();
        // Evaluated only after the joined physical vote and ordered reports.
        let witness = move || {
            let count = unsafe { samples.0.contents().cast::<u64>().as_ptr().read_unaligned() };
            count != 0
        };
        Some((draw.target.clone(), Arc::new(witness)))
    }

    pub(super) fn check_loads(&self) -> Result<(), String> {
        for (i, s) in self.loads.staged.iter().enumerate() {
            if i != 0
                || s.point.commands.get().is_some()
                || !self.depth.untouched_since(s.cut, s.old)
            {
                return Err(
                    "render Load requires a unique cut after every earlier placement use".into(),
                );
            }
        }
        Ok(())
    }

    pub(super) fn prepare_loads(&mut self) -> Result<(), String> {
        for s in &mut self.loads.staged {
            let target = self.allocations[&s.next.owner]
                .history
                .as_ref()
                .and_then(|h| h.render_target.as_deref())
                .ok_or("missing typed render parent")?;
            s.commands = Some(Commands::new(target)?);
        }
        Ok(())
    }

    pub(in crate::metal::native) fn publish_loads(&mut self) {
        for s in &mut self.loads.staged {
            s.point
                .commands
                .set(s.commands.take().unwrap())
                .unwrap_or_else(|_| unreachable!("single claimant and unique insertion point"));
        }
    }
}

struct Commands {
    cb: Retained<MtlCommandBuffer>,
    _allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
}

// Immutable after encoding. Only the claimant submits this command buffer.
unsafe impl Send for Commands {}
unsafe impl Sync for Commands {}

impl Commands {
    fn new(target: &MtlTexture) -> Result<Self, String> {
        let d = &super::device()
            .ok_or("missing render initialization device")?
            .dev;
        let allocator = d
            .newCommandAllocator()
            .ok_or("missing render initialization allocator")?;
        let cb = d
            .newCommandBuffer()
            .ok_or("missing render initialization commands")?;
        let all = MTLStages::All;
        let visibility = MTL4VisibilityOptions::Device | MTL4VisibilityOptions::ResourceAlias;
        cb.beginCommandBufferWithAllocator(&allocator);
        // Release all earlier stages, including tile stores, to the clear.
        let e = cb
            .computeCommandEncoder()
            .ok_or("missing render initialization ordering")?;
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(all, all, visibility);
        e.endEncoding();
        let rp = MTL4RenderPassDescriptor::new();
        let a = unsafe { rp.colorAttachments().objectAtIndexedSubscript(0) };
        a.setTexture(Some(target));
        a.setLoadAction(MTLLoadAction::Clear);
        a.setClearColor(MTLClearColor {
            red: 0.,
            green: 0.,
            blue: 0.,
            alpha: 0.,
        });
        a.setStoreAction(MTLStoreAction::Store);
        let e = cb
            .renderCommandEncoderWithDescriptor(&rp)
            .ok_or("missing render initialization pass")?;
        e.endEncoding();
        let e = cb
            .computeCommandEncoder()
            .ok_or("missing render initialization publication")?;
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(all, all, visibility);
        e.endEncoding();
        cb.endCommandBuffer();
        Ok(Self {
            cb,
            _allocator: allocator,
        })
    }
}
