//! A requested whole color clear can initialize a distinct opaque image.
//! Keep this evidence independent of the fresh-destination compute proof.
use super::super::{axis, record::Check, GroupKind, Plan, Step};
use super::{Image, Pins, Range, RecordedResource, Resident, View};
use crate::{
    metal::resource::{MtlTexture, Resource, SWIZZLE_IDENTITY},
    types::{dim, heap_type},
};
use dxil_metal::{native_dxil::ResourceKind as Kind, ShaderProducer, ShaderStage};
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLHeap, MTLStorageMode, MTLTexture, MTLTextureType, MTLTextureUsage};
use std::sync::Arc;

// The supported pair is two different extents of a single, typed
// R11G11B10_FLOAT RT/UAV. Restrict heap flags to the placement class
// restrictions compatible with an RT. Exclude shared and custom heaps.
fn placement(owner: &Arc<Resident>) -> Option<Range> {
    let p = owner.placement.as_ref()?;
    (p.heap.desc.Properties.Type == heap_type::DEFAULT
        && p.heap.desc.Flags & !(0x4 | 0x80) == 0
        && p.heap.heap.storageMode() == MTLStorageMode::Private)
        .then(|| p.range(Arc::as_ptr(owner) as usize))
}

pub(in crate::metal) struct ColorClear {
    target: RecordedResource,
    size: [u32; 2],
    start: usize,
}

fn sampled_color(c: &Check) -> bool {
    axis::eligible(&c.access)
        && c.access.sampled
        && c.access.mip_guard.is_none()
        && c.axis == axis::Use::Ordinary
}

fn possible_reader(group: &[Check]) -> bool {
    // Other rows can include ordinary buffers and different texture types.
    // Exclude indirect selections, guarded sets and side effects that reach
    // other allocations. All final rows still have to pass normal admission.
    group.iter().any(sampled_color)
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
        })
}

// Inspect only immutable recording facts here. Avoid forcing a separate
// pass when there is no possible reader, including after an explicit
// barrier. Even a wrongly named barrier ends the window. Retain the first
// possible reader since the boundary, as later groups can use other heaps.
fn first_reader(plan: &Plan) -> Option<usize> {
    if !plan.rays.is_empty() {
        return None;
    }
    let mut start = 0;
    let mut reader = None;
    for (step, op) in plan.steps.iter().enumerate() {
        match op {
            Step::Group(g) => {
                let group = &plan.checks[start..g.end];
                start = g.end;
                if step < plan.color_start {
                    continue;
                }
                if g.kind == GroupKind::OtherCompute
                    || group
                        .iter()
                        .any(|c| c.access.kind == Kind::AccelerationStructure)
                {
                    reader = None;
                } else if reader.is_none() && g.direct && possible_reader(group) {
                    reader = Some(step);
                }
            }
            Step::Access(_) | Step::ColorClear(_) => {}
            _ => reader = None,
        }
    }
    reader
}

impl ColorClear {
    // The caller checks the unnormalized RTV, arguments and predication,
    // then records this step only after encoding a real clear and store.
    pub(in crate::metal) fn capture(plan: &Plan, r: &Resource, tex: &MtlTexture) -> Option<Self> {
        let owner = &r.native.as_ref()?.owner;
        let d = r.desc;
        let size = Image::new(d).packed_color_size()?;
        if !r.may_alias_placed()
            || !super::native_sampler_layout()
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
        Some(Self {
            target: RecordedResource::capture(r),
            size,
            start: first_reader(plan)?,
        })
    }

    pub(in crate::metal::native) fn admit(
        &self,
        keep: &mut Pins,
        step: usize,
    ) -> Result<(), String> {
        // As for any standalone access, revalidate and pin the recorded
        // allocation under the registry lock. Never override an explicit
        // grant. Never replay a speculative warning for a rejected batch.
        let owner = self.target.live()?;
        let next = placement(&owner).ok_or("ordered color clear lost its placement")?;
        let first = keep.allocations.insert(next.owner, owner).is_none();
        let Err(error) = keep.activity.access(next) else {
            return Ok(());
        };
        if !first {
            return Err(error);
        }
        let read = keep
            .activity
            .clear_after_read(next, self.size, self.start)
            .ok_or(error)?;
        keep.handoff_warnings.push(format!(
            "compatibility placed color clear without a D3D aliasing barrier: possible SRV read t{} space {} at step {}, heap {:#x} [{:#x},{:#x}), owner {:#x} {:?} to owner {:#x} {:?}, DXGI 26. Metal orders the requested whole clear at step {step}. No contents inherited",
            read.register, read.space, read.step, next.heap, next.lo, next.hi,
            read.range.owner, read.size, next.owner, self.size,
        ));
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Read {
    pub(super) range: Range,
    pub(super) size: [u32; 2],
    pub(super) step: usize,
    register: u32,
    space: u32,
}

pub(super) struct Readers {
    step: usize,
    reads: Vec<Read>,
}

impl Pins {
    pub(in crate::metal::native) fn begin_color_reads(&mut self, step: usize, group: &[Check]) {
        let Some(spans) = &mut self.dispatch else {
            return;
        };
        if possible_reader(group) {
            spans.colors = Some(Box::new(Readers {
                step,
                reads: Vec::new(),
            }));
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
        let Some(readers) = self.dispatch.as_mut().and_then(|s| s.colors.as_mut()) else {
            return;
        };
        let a = &c.access;
        if !sampled_color(c) {
            return;
        }
        let View::Texture {
            whole_image: Some(image),
            depth: false,
            readable: true,
            projection_swizzle: Some(SWIZZLE_IDENTITY),
            ..
        } = view
        else {
            return;
        };
        let Some(size) = image.packed_color_size() else {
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
        });
    }

    pub(in crate::metal::native) fn finish_color_reads(&mut self) {
        let Some(spans) = &mut self.dispatch else {
            return;
        };
        let Some(readers) = spans.colors.take() else {
            return;
        };
        for read in readers.reads {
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
    fn only_the_exact_placement_transfers_once() {
        let mut a = active();
        let epoch = a.barriers();
        for r in [
            OLD,
            Range { heap: 4, ..NEXT },
            Range { lo: 5, ..NEXT },
            Range { hi: 13, ..NEXT },
        ] {
            assert_eq!(a.clear_after_read(r, SIZE, 0), None);
        }
        assert_eq!(a.clear_after_read(NEXT, READ.size, 0), None);
        assert_eq!(a.clear_after_read(NEXT, SIZE, READ.step + 1), None);
        assert_eq!(a.barriers(), epoch);
        assert!(a.access(NEXT).is_err());
        assert_eq!(a.clear_after_read(NEXT, SIZE, READ.step), Some(READ));
        assert_ne!(a.barriers(), epoch);
        assert_eq!(a.clear_after_read(OLD, SIZE, 0), None);
        assert!(a.access(OLD).is_err());
        a.access(NEXT).unwrap();
    }

    #[test]
    fn split_granted_or_stale_reads_cannot_transfer() {
        let mut a = active();
        a.barrier(Some(Range { lo: 8, ..OLD }), None);
        assert_eq!(a.clear_after_read(Range { hi: 8, ..NEXT }, SIZE, 0), None);
        assert_eq!(a.clear_after_read(NEXT, SIZE, 0), None);

        let mut a = active();
        a.barrier(Some(OLD), Some(NEXT));
        assert_eq!(a.clear_after_read(NEXT, SIZE, 0), None);
        a.access(NEXT).unwrap();

        let mut a = active();
        a.begin_list();
        assert_eq!(a.clear_after_read(NEXT, SIZE, 0), None);
        assert!(a.access(NEXT).is_err());
    }
}
