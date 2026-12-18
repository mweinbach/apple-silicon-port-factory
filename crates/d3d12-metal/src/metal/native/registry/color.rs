//! A requested whole color clear can initialize a distinct opaque image.
//! Keep this evidence independent of the fresh-destination compute proof.
use super::super::{axis, record::Check, Group, GroupKind, Input, Plan, Step};
use super::{heap_kind, Image, Pins, Range, RecordedResource, Registry, Resident, View};
use crate::{
    metal::resource::{MtlTexture, Resource, SWIZZLE_IDENTITY},
    types::{dim, heap_type},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind as Kind},
    ShaderProducer, ShaderStage,
};
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLHeap, MTLStorageMode, MTLTexture, MTLTextureType, MTLTextureUsage};
use std::sync::Arc;

mod fragment;
pub(in crate::metal) use fragment::FragmentPipeline;

// Both owners are different extents of the same typed RT/UAV.
// Restrict heap flags to the placement class
// restrictions compatible with an RT. Exclude shared and custom heaps.
pub(super) fn placement(owner: &Arc<Resident>) -> Option<Range> {
    let p = owner.placement.as_ref()?;
    (p.heap.desc.Properties.Type == heap_type::DEFAULT
        && p.heap.desc.Flags & !(0x4 | 0x80) == 0
        && p.heap.heap.storageMode() == MTLStorageMode::Private)
        .then(|| p.range(Arc::as_ptr(owner) as usize))
}

pub(in crate::metal) struct ColorClear {
    target: RecordedResource,
    image: Image,
    size: [u32; 2],
    direct: Option<usize>,
    indirect: Option<usize>,
    fragment: Option<usize>,
    // Index of the actual utility dispatch's write in this plan. The same
    // snapshot and bound heap govern both admission and later write credit.
    uav: Option<usize>,
}

fn reads_color(c: &Check, indirect: bool) -> bool {
    axis::eligible(&c.access)
        && c.access.mip_guard.is_none()
        && c.axis == axis::Use::Ordinary
        && if indirect {
            c.possible_indirect_reader()
        } else {
            c.access.sampled
        }
}

fn possible_reader(group: &[Check], indirect: bool) -> bool {
    // Other rows can include ordinary buffers and different texture types.
    // Exclude indirect selections, guarded sets and side effects that reach
    // other allocations. All final rows still have to pass normal admission.
    group.iter().any(|c| reads_color(c, indirect))
        && group.iter().all(|c| {
            let a = &c.access;
            c.producer == ShaderProducer::NativeDxil
                && c.stage == ShaderStage::Compute
                && c.known_index
                && a.count == Some(1)
                && a.index_value.is_none()
                && a.root_index.is_none()
                && !a.nonuniform
                && !a.guarded_index()
                && !a.atomic
                && !a.counter
                && !a.globally_coherent
                && (!indirect
                    || (matches!(a.binding, Binding::Table { .. })
                        && !a.raster_ordered
                        && a.mip_guard.is_none()
                        && a.inactive.is_none()
                        && c.axis == axis::Use::Ordinary))
        })
}

impl Group {
    // Only the successfully encoded, unpredicated single dispatch with
    // the original PSO, root and one 12-byte argument can set plain_indirect.
    pub(in crate::metal::native) fn plain_color_reader(&self, inputs: &[Input]) -> bool {
        self.plain_indirect
            && self.kind == GroupKind::IndirectCompute
            && matches!(inputs, [Input::Buffer(_, _, 12)])
            && self.projection.is_none()
            && self.inactive.is_none()
            && self.indexed.is_none()
            && self.line_heap.is_none()
    }
}

// Inspect only immutable recording facts here. Avoid forcing a separate
// pass when there is no possible reader, including after an explicit
// barrier. Even a wrongly named barrier ends the window. Retain the first
// possible reader since the boundary, as later groups can use other heaps.
fn first_reader(plan: &Plan, indirect: bool) -> Option<usize> {
    let (enabled, floor) = if indirect {
        (plan.has_plain_indirect, plan.indirect_clear_start)
    } else {
        (plan.has_direct, plan.color_start)
    };
    if !enabled || !plan.rays.is_empty() {
        return None;
    }
    let mut start = 0;
    let mut input_start = 0;
    let mut reader = None;
    for (step, op) in plan.steps.iter().enumerate() {
        match op {
            Step::Group(g) => {
                let group = &plan.checks[start..g.end];
                let inputs = &plan.inputs[input_start..g.input_end];
                start = g.end;
                input_start = g.input_end;
                if step < floor {
                    continue;
                }
                if g.kind == GroupKind::OtherCompute
                    || group
                        .iter()
                        .any(|c| c.access.kind == Kind::AccelerationStructure)
                {
                    reader = None;
                } else if reader.is_none() {
                    let eligible = if indirect {
                        g.plain_color_reader(inputs)
                    } else {
                        g.direct
                    };
                    if eligible && possible_reader(group, indirect) {
                        reader = Some(step);
                    }
                }
            }
            Step::Access(_) | Step::ColorClear(_) => {}
            // This is a concrete ordered depth copy and replacement.
            // Its admission visits all three placements and consumes
            // overlapping evidence. Only the indirect route rechecks
            // disjointness over the entire Execute at publication.
            Step::DepthHandoff(_) if indirect => {}
            _ => reader = None,
        }
    }
    reader
}

impl Plan {
    pub(in crate::metal) fn indirect_clear_reader(&self) -> Option<usize> {
        if super::strict_native() {
            first_reader(self, true)
        } else {
            None
        }
    }
}

impl ColorClear {
    pub(in crate::metal::native) fn traces_compute(&self) -> bool {
        self.direct.is_some() || self.indirect.is_some()
    }

    pub(in crate::metal::native) fn traces_fragment(&self) -> bool {
        self.fragment.is_some()
    }

    // The caller checks the original clear, arguments and predication,
    // then records this step only after encoding a real clear and store.
    pub(in crate::metal) fn capture(
        plan: &Plan,
        r: &Resource,
        tex: &MtlTexture,
        format: u32,
    ) -> Option<Self> {
        let owner = &r.native.as_ref()?.owner;
        let d = r.desc;
        let image = Image::new(d);
        let size = image.clear_size(format)?;
        if !r.may_alias_placed()
            || !super::native_sampler_layout()
            || super::compat_relaxed_placements()
            || placement(owner).is_none()
            || d.Dimension != dim::TEXTURE2D
            || d.Layout != 0
            || d.SampleCount != 1
            || d.SampleQuality != 0
            || d.DepthOrArraySize != 1
            || d.MipLevels != 1
            || !std::ptr::eq(&*owner.allocation, ProtocolObject::from_ref(tex))
            || tex.textureType() != MTLTextureType::Type2D
            || tex.pixelFormat() != crate::format::info(d.Format).mtl
            || tex.width() as u64 != d.Width
            || tex.height() != d.Height as usize
            || tex.depth() != 1
            || tex.mipmapLevelCount() != 1
            || tex.arrayLength() != 1
            || tex.sampleCount() != 1
            || !tex.usage().contains(
                MTLTextureUsage::RenderTarget
                    | MTLTextureUsage::ShaderRead
                    | MTLTextureUsage::ShaderWrite,
            )
        {
            return None;
        }
        let direct = if format == 26 {
            first_reader(plan, false)
        } else {
            None
        };
        // Do not introduce a new kind of intervening operation while a
        // depth clear is deferred. Its existing recording rules still apply.
        let indirect = if owner.history.is_some() && !plan.pending_depth() {
            plan.indirect_clear_reader()
        } else {
            None
        };
        let fragment = if format == 26
            && owner.history.is_some()
            && !plan.pending_depth()
            && plan.rays.is_empty()
        {
            plan.fragment_clear_start
        } else {
            None
        };
        direct.or(indirect).or(fragment)?;
        Some(Self {
            target: RecordedResource::capture(r),
            image,
            size,
            direct,
            indirect,
            fragment,
            uav: None,
        })
    }

    pub(in crate::metal) fn record_rtv(mut self, plan: &mut Plan, first: usize) {
        // Only the observation just made by this exact Clear/Store can
        // support the fragment switch. Never search for an earlier clear.
        if !matches!(plan.encoded_clears.get(first..),
            Some([write]) if write.rtv_for(&self.target))
        {
            self.fragment = None;
        }
        plan.steps.push(Step::ColorClear(self));
    }

    pub(in crate::metal) fn record_uav(
        mut self,
        plan: &mut Plan,
        first: usize,
    ) -> Result<(), String> {
        match plan.encoded_clears.get(first..) {
            Some([write]) if write.uav_for(&self.target).is_some() => {
                self.uav = Some(first);
                plan.steps.push(Step::ColorClear(self));
                Ok(())
            }
            _ => Err("ordered UAV clear lost its whole dispatch".into()),
        }
    }

    pub(in crate::metal::native) fn admit(
        &self,
        plan: &Plan,
        live: &Registry,
        keep: &mut Pins,
        step: usize,
    ) -> Result<(), String> {
        // As for any standalone access, revalidate and pin the recorded
        // allocation under the registry lock. Never override an explicit
        // grant. Never replay a speculative warning for a rejected batch.
        let owner = self.target.live()?;
        let next = placement(&owner).ok_or("ordered color clear lost its placement")?;
        let first = keep.allocations.insert(next.owner, owner.clone()).is_none();
        keep.depth.touch(next);
        let Err(error) = keep.activity.access(next) else {
            return Ok(());
        };
        if !first {
            return Err(error);
        }
        // The switch, lease and warning remain provisional until the
        // entire Execute (including the physical extension) is admitted.
        let Some(read) = keep
            .activity
            .clear_after_read(next, self.size, |r| match r.kind {
                Reader::Direct => self.direct,
                Reader::Indirect(_) => self.indirect,
                Reader::Fragment { .. } => self.fragment,
            })
        else {
            return Err(error);
        };
        if let Reader::Fragment { image, shader, .. } = read.kind {
            keep.require_clear_bounds(read.range, image, next, self.image)
                .map_err(|reason| format!("{error} ({reason})"))?;
            keep.handoff_warnings.push(format!(
                "compatibility placed color clear without a D3D aliasing barrier: possible fragment SRV read t{} space {} at step {}, PS {shader:032x}, heap {:#x}, owner {:#x} {:?} [{:#x},{:#x}) to owner {:#x} {:?} [{:#x},{:#x}), DXGI 26. Metal orders the requested whole ClearRenderTargetView at step {step}. No contents inherited. Earlier invalidated samples have no promised value",
                read.register, read.space, read.step, next.heap,
                read.range.owner, read.size, read.range.lo, read.range.hi,
                next.owner, self.size, next.lo, next.hi,
            ));
        } else if let Reader::Indirect(old) = read.kind {
            let (name, format) = if let Some(index) = self.uav {
                let (view, bound) = plan
                    .encoded_clears
                    .get(index)
                    .and_then(|write| write.uav_for(&self.target))
                    .ok_or("ordered UAV clear lost its original write")?;
                // An ordinary historical clear can simply lose write credit
                // on a late mismatch. Here the switch itself depends on it.
                if !view.matches(live, bound, &owner) {
                    return Err(format!(
                        "{error} (whole UAV clear requires matching final handles)"
                    ));
                }
                live.bound_heap(bound, heap_kind::CBV_SRV_UAV)?
                    .owner
                    .pin(keep)?;
                ("ClearUnorderedAccessViewUint", 10)
            } else if self.image.clear_size(26).is_some() {
                ("ClearRenderTargetView", 26)
            } else {
                return Err(error);
            };
            keep.require_clear_bounds(read.range, old, next, self.image)
                .map_err(|e| format!("{error} ({e})"))?;
            keep.handoff_warnings.push(format!(
                "compatibility placed color clear without a D3D aliasing barrier: possible indirect SRV read t{} space {} at step {}, heap {:#x}, owner {:#x} {:?} [{:#x},{:#x}) to owner {:#x} {:?} [{:#x},{:#x}), DXGI {format}. Metal orders the requested whole {name} at step {step}. No contents inherited. Earlier invalidated samples have no promised value",
                read.register, read.space, read.step, next.heap,
                read.range.owner, read.size, read.range.lo, read.range.hi,
                next.owner, self.size, next.lo, next.hi,
            ));
        } else {
            keep.handoff_warnings.push(format!(
            "compatibility placed color clear without a D3D aliasing barrier: possible SRV read t{} space {} at step {}, heap {:#x}, owner {:#x} {:?} [{:#x},{:#x}) to owner {:#x} {:?} [{:#x},{:#x}), DXGI 26. Metal orders the requested whole clear at step {step}. No contents inherited",
            read.register, read.space, read.step, next.heap,
            read.range.owner, read.size, read.range.lo, read.range.hi,
            next.owner, self.size, next.lo, next.hi,
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reader {
    Direct,
    Indirect(Image),
    Fragment {
        image: Image,
        shader: u128,
        binding: Binding,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Read {
    pub(super) range: Range,
    pub(super) size: [u32; 2],
    pub(super) step: usize,
    pub(super) register: u32,
    pub(super) space: u32,
    kind: Reader,
}

impl Read {
    pub(super) fn indirect(self) -> Option<Image> {
        match self.kind {
            Reader::Indirect(image) => Some(image),
            _ => None,
        }
    }
}

pub(super) enum Readers {
    Compute(ComputeReaders),
    Fragment { step: usize, reads: Vec<Read> },
}

pub(super) struct ComputeReaders {
    step: usize,
    indirect: bool,
    render: bool,
    reads: Vec<Read>,
}

impl Pins {
    pub(in crate::metal::native) fn begin_color_reads(
        &mut self,
        step: usize,
        group: &[Check],
        indirect: bool,
        render: bool,
    ) {
        let Some(spans) = &mut self.dispatch else {
            return;
        };
        if possible_reader(group, indirect) {
            spans.colors = Some(Box::new(Readers::Compute(ComputeReaders {
                step,
                indirect,
                render,
                reads: Vec::new(),
            })));
        }
    }

    pub(in crate::metal::native) fn exclude_indirect_color(&mut self) {
        if let Some(spans) = &mut self.dispatch {
            if matches!(spans.colors.as_deref(), Some(Readers::Compute(r)) if r.indirect) {
                spans.colors = None;
            }
        }
    }

    // Called only for an exact tracked final write. A read is possible even
    // if the shader conditionally skips the sample on some or all lanes.
    pub(in crate::metal::native) fn color_view(
        &mut self,
        c: &Check,
        owner: &Arc<Resident>,
        view: &View,
    ) {
        let readers = match self.dispatch.as_mut().and_then(|s| s.colors.as_deref_mut()) {
            Some(Readers::Compute(r)) => r,
            Some(Readers::Fragment { step, reads }) => {
                reads.extend(fragment::read(*step, c, owner, view));
                return;
            }
            None => return,
        };
        let a = &c.access;
        if !reads_color(c, readers.indirect) {
            return;
        }
        let View::Texture {
            dxgi,
            whole_image,
            render_read,
            depth: false,
            readable: true,
            projection_swizzle: Some(SWIZZLE_IDENTITY),
            ..
        } = view
        else {
            return;
        };
        let candidate = if readers.indirect && readers.render && *render_read {
            owner
                .history
                .as_ref()
                .and_then(|h| h.render_image())
                .and_then(|image| Some((image, image.render_size()?)))
        } else {
            whole_image.and_then(|image| {
                Some((
                    image,
                    image.clear_size(if readers.indirect { *dxgi } else { 26 })?,
                ))
            })
        };
        let Some((image, size)) = candidate else {
            return;
        };
        let Some(range) = placement(owner) else {
            return;
        };
        readers.reads.push(Read {
            range,
            size,
            step: readers.step,
            register: a.register,
            space: a.space,
            kind: if readers.indirect {
                Reader::Indirect(image)
            } else {
                Reader::Direct
            },
        });
    }

    pub(in crate::metal::native) fn finish_color_reads(&mut self) {
        let Some(spans) = &mut self.dispatch else {
            return;
        };
        let Some(readers) = spans.colors.take() else {
            return;
        };
        let reads = match *readers {
            Readers::Compute(r) => r.reads,
            Readers::Fragment { reads, .. } => reads,
        };
        for read in reads {
            if spans.sole_operand(read.range) {
                self.activity.remember_color(read);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Activity;
    use super::*;

    const OLD: Range = Range {
        heap: 1,
        lo: 4,
        hi: 12,
        owner: 2,
    };
    const NEXT: Range = Range { owner: 3, ..OLD };
    const SIZE: [u32; 2] = [9, 5];
    const READ: Read = Read {
        range: OLD,
        size: [10, 6],
        step: 7,
        register: 2,
        space: 0,
        kind: Reader::Direct,
    };

    fn active() -> Activity {
        let mut a = Activity::default();
        a.access(OLD).unwrap();
        let epoch = a.barriers();
        a.remember_color(READ);
        assert_ne!(a.barriers(), epoch);
        assert_eq!(a.earlier(OLD), None);
        a
    }

    #[test]
    fn only_the_intact_placement_transfers_once() {
        let mut a = active();
        let epoch = a.barriers();
        for r in [
            OLD,
            Range { heap: 4, ..NEXT },
            Range { lo: 5, ..NEXT },
            Range { lo: 3, ..NEXT },
            Range {
                hi: NEXT.lo,
                ..NEXT
            },
        ] {
            assert_eq!(a.clear_after_read(r, SIZE, |_| Some(0)), None);
        }
        assert_eq!(a.clear_after_read(NEXT, READ.size, |_| Some(0)), None);
        assert_eq!(
            a.clear_after_read(NEXT, SIZE, |_| Some(READ.step + 1)),
            None
        );
        assert_eq!(a.barriers(), epoch);
        assert!(a.access(NEXT).is_err());
        assert_eq!(
            a.clear_after_read(NEXT, SIZE, |_| Some(READ.step)),
            Some(READ)
        );
        assert_ne!(a.barriers(), epoch);
        assert_eq!(a.clear_after_read(OLD, SIZE, |_| Some(0)), None);
        assert!(a.access(OLD).is_err());
        a.access(NEXT).unwrap();
    }

    #[test]
    fn split_granted_or_stale_reads_cannot_transfer() {
        let mut a = active();
        a.barrier(Some(Range { lo: 8, ..OLD }), None);
        assert_eq!(
            a.clear_after_read(Range { hi: 8, ..NEXT }, SIZE, |_| Some(0)),
            None
        );
        assert_eq!(a.clear_after_read(NEXT, SIZE, |_| Some(0)), None);

        let mut a = active();
        a.barrier(Some(OLD), Some(NEXT));
        assert_eq!(a.clear_after_read(NEXT, SIZE, |_| Some(0)), None);
        a.access(NEXT).unwrap();

        let mut a = active();
        a.begin_list();
        assert_eq!(a.clear_after_read(NEXT, SIZE, |_| Some(0)), None);
        assert!(a.access(NEXT).is_err());
    }

    #[test]
    fn shrinking_keeps_the_suffix_occupied_without_read_evidence() {
        let mut a = active();
        let small = Range { hi: 8, ..NEXT };
        let suffix = Range {
            lo: 8,
            owner: 4,
            ..NEXT
        };
        assert_eq!(a.clear_after_read(small, SIZE, |_| Some(0)), Some(READ));
        assert!(a.access(OLD).is_err());
        assert!(a.access(suffix).is_err());
        assert_eq!(a.clear_after_read(suffix, SIZE, |_| Some(0)), None);
        let whole = Range { owner: 4, ..NEXT };
        // Even an independent fresh read of the prefix cannot grow back
        // across the old owner's remaining bytes.
        a.access(small).unwrap();
        a.remember_color(Read {
            range: small,
            size: SIZE,
            ..READ
        });
        assert_eq!(a.clear_after_read(whole, READ.size, |_| Some(0)), None);
        // A grant for the new prefix cannot transfer the occupied tail.
        a.barrier(Some(small), Some(whole));
        assert!(a.access(whole).is_err());
        a.barrier(Some(OLD), Some(whole));
        a.access(whole).unwrap();
    }

    #[test]
    fn growing_needs_an_empty_extension_but_preserves_its_neighbor() {
        let mut a = active();
        let neighbor = Range {
            lo: 16,
            hi: 20,
            owner: 4,
            ..OLD
        };
        let other = Read {
            range: neighbor,
            ..READ
        };
        a.access(neighbor).unwrap();
        a.remember_color(other);
        let grow = Range { hi: 16, ..NEXT };
        assert_eq!(
            a.clear_after_read(Range { hi: 17, ..grow }, SIZE, |_| Some(0)),
            None
        );
        assert_eq!(a.clear_after_read(grow, SIZE, |_| Some(0)), Some(READ));
        assert!(a
            .access(Range {
                lo: 12,
                hi: 16,
                ..neighbor
            })
            .is_err());
        assert_eq!(
            a.clear_after_read(
                Range {
                    owner: 5,
                    ..neighbor
                },
                SIZE,
                |_| Some(0)
            ),
            Some(other)
        );
        a.access(grow).unwrap();
    }

    #[test]
    fn even_a_granted_extension_cannot_be_combined_with_a_read() {
        let mut a = active();
        let grow = Range { hi: 24, ..NEXT };
        let tail = Range {
            lo: 20,
            owner: 4,
            ..grow
        };
        a.access(tail).unwrap();
        a.barrier(Some(tail), Some(grow));
        assert_eq!(a.clear_after_read(grow, SIZE, |_| Some(0)), None);
        // The decline consumed neither history nor the ordinary grant.
        a.barrier(Some(OLD), Some(grow));
        a.access(grow).unwrap();
    }
}
