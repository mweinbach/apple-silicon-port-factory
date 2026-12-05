//! A requested whole color clear can initialize a distinct opaque image.
//! Keep this evidence independent of the fresh-destination compute proof.
use super::super::{axis, record::Check};
use super::{Image, Pins, Range, RecordedResource, Resident, View};
use crate::{
    metal::resource::{MtlTexture, Resource, SWIZZLE_IDENTITY},
    types::{dim, heap_type},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind as Kind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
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

impl ColorClear {
    // The caller checks the unnormalized RTV, arguments and predication,
    // then records this step only after encoding a real clear and store.
    pub(in crate::metal) fn capture(r: &Resource, tex: &MtlTexture, start: usize) -> Option<Self> {
        let owner = &r.native.as_ref()?.owner;
        let d = r.desc;
        let size = Image::new(d).packed_color_size()?;
        if !r.may_alias_placed()
            || placement(owner).is_none()
            || d.Dimension != dim::TEXTURE2D
            || d.Layout != 0
            || d.SampleCount != 1
            || d.SampleQuality != 0
            || d.DepthOrArraySize != 1
            || d.MipLevels != 1
            || !std::ptr::eq(r.texture()?, tex)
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
            || !super::native_sampler_layout()
        {
            return None;
        }
        Some(Self {
            target: RecordedResource::capture(r),
            size,
            start,
        })
    }

    pub(in crate::metal::native) fn admit(
        &self,
        keep: &mut Pins,
        step: usize,
        start: usize,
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
            .clear_after_read(next, self.size, start.max(self.start))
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
        // The earlier dispatch can have ordinary buffer and other texture
        // operands. They still undergo all slot, projection, simultaneous
        // and activity checks. Exclude dynamic/guarded sets here.
        if group.iter().all(|c| {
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
        }) {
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
        if a.class != Class::Srv
            || !a.read
            || a.write
            || !a.sampled
            || !matches!(a.binding, Binding::Table { .. })
            || !matches!(a.kind, Kind::Texture2d { .. })
            || a.mip_guard.is_some()
            || c.axis != axis::Use::Ordinary
        {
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
