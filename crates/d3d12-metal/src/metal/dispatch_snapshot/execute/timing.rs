//! Serial, single-dispatch submissions for offline measurements.
//!
//! A Metal timestamp command can overlap *subsequent* work, even at precise
//! granularity. Instead, use both GPU endpoints of an isolated commit. The
//! upload and download commits complete separately, outside those endpoints.

use super::super::transfer::Encoder;
use super::*;
use crate::metal::queue::MtlQueue;
use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
use std::{ptr::NonNull, sync::mpsc};

/// Raw MTL4CommitFeedback times, in seconds on the host uptime clock.
/// Includes the GPU cost of the one-command submission and its encoder.
#[derive(Clone, Copy, Debug)]
pub struct GpuInterval {
    pub start_seconds: f64,
    pub end_seconds: f64,
}

impl GpuInterval {
    fn checked(self) -> Result<Self, String> {
        if self.start_seconds > 0.0 && self.end_seconds > self.start_seconds && self.end_seconds.is_finite()
        {
            Ok(self)
        } else {
            Err(format!("missing or invalid Metal GPU interval {self:?}"))
        }
    }
}

/// Exact result of one [`TimedReplay::sample_checked`] dispatch.
#[derive(Debug)]
#[must_use]
pub enum SampleComparison {
    /// Every logical byte matched, including untouched data.
    Match(GpuInterval),
    /// All packed resource images, in snapshot order, for the failing sample.
    Mismatch(Vec<Vec<u8>>),
}

struct Bound {
    args: Arguments,
    table: Retained<binding::MtlArgumentTable>,
}

impl Bound {
    fn new(args: Arguments) -> Result<Self, String> {
        Ok(Self { table: args.table()?, args })
    }
}

struct Variant {
    pso: Retained<pipeline::MtlComputePipeline>,
    native: Option<Arc<CompiledShader>>,
    admit_native: bool,
    spec_flags: u32,
    coalesce: Option<crate::metal::native::spec::CoalescedDispatch>,
    linear: Option<Bound>,
}

/// Prepared PFCDSP replay. Every variant sees the same allocations and
/// preimages. Compatible variants share heap and root addresses. Restore
/// the physical depth mapping and sampler layout of the selected variant.
/// Prepare variants before sampling to keep those addresses fixed.
/// The caller must check all returned bytes before using times.
pub struct TimedReplay<'a> {
    snapshot: &'a Snapshot,
    queue: Retained<MtlQueue>,
    images: Vec<Image>,
    rs: Arc<RootSignature>,
    compatible: Option<Bound>,
    conditional: bool,
    started: bool,
    // Reserve index zero even when the snapshot forbids recorded execution.
    // Never install that variant on a heap prepared for guarded use only.
    variants: Vec<Option<Variant>>,
}

impl<'a> TimedReplay<'a> {
    /// Reserved for the recorded compatible kernel. Sampling it fails
    /// for any snapshot that requires guarded native execution.
    pub const RECORDED: usize = 0;

    pub fn new(snapshot: &'a Snapshot) -> Result<Self, String> {
        let conditional = snapshot.validated_exclusion()?;
        let d = device().ok_or("no Metal 4 device")?;
        let desc = MTL4CommandQueueDescriptor::new();
        desc.setLabel(Some(&NSString::from_str("isolated dispatch timing")));
        let queue = d
            .dev
            .newMTL4CommandQueueWithDescriptor_error(&desc)
            .map_err(|e| format!("creating measurement queue: {e}"))?;
        d.attach_residency(&queue);
        let recorded = if snapshot.requires_guarded_replay() {
            None
        } else {
            let pso = checked_pipeline(snapshot, &snapshot.kernel, false, None)?;
            Some(Variant { pso, native: None, admit_native: false, spec_flags: 0, coalesce: None, linear: None })
        };
        let rs = RootSignature::new_deferred(plan::signature(&snapshot.root_signature)?);
        let images = native::registered(|| {
            snapshot.resources.iter().map(Image::restore).collect::<Result<Vec<_>, _>>()
        })?;
        Ok(Self {
            snapshot,
            queue,
            images,
            rs,
            compatible: None,
            conditional,
            started: false,
            variants: vec![recorded],
        })
    }

    /// Prepare a translation of this snapshot's original DXIL and root.
    /// Recheck the actual descriptors at *every* submission.
    pub fn prepare_native(&mut self, shader: Arc<CompiledShader>) -> Result<usize, String> {
        if self.started {
            return Err("prepare native variants before sampling".into());
        }
        let kernel = native_kernel(self.snapshot, &shader)?;
        let slots = self.snapshot.slots()?;
        let spec = snapshot_spec_flags(self.snapshot, &slots, &self.rs, &shader);
        let pso = checked_pipeline(self.snapshot, &kernel, true, spec)?;
        // Check every candidate's requirements using the ordinary relocation
        // path. The source of every descriptor is the same snapshot and set
        // of images. Reuse one relocated root, then admit its *actual* contents
        // at each commit.
        let mut has_guard = self.snapshot.requires_guarded_replay();
        native::registered(|| {
            let s = self.snapshot;
            let args = compatible(s, &self.images, &slots, &self.rs, Some(&shader))?;
            has_guard |= args.requires_guard || args.requires_indexed || args.axis.is_some();
            if self.compatible.is_none() {
                self.compatible = Some(Bound::new(args)?);
            }
            Ok::<_, String>(())
        })?;
        let spec_flags = spec.map_or(0, |sp| sp.flags);
        let admit_native = snapshot_needs_admission(self.snapshot, &slots, &shader, has_guard, spec_flags);
        let coalesce = if (spec_flags & dxil_metal::native_dxil::PF_SPEC_COALESCE_TG) != 0 {
            let mode =
                dxil_metal::native_dxil::TgCoalesce::from_reflection_json(&shader.reflection.json);
            crate::metal::native::spec::choose_coalesced_tg(
                mode,
                kernel.threads,
                self.snapshot.groups,
                pso.maxTotalThreadsPerThreadgroup(),
            )
        } else {
            None
        };
        self.variants.push(Some(Variant {
            pso,
            native: Some(shader),
            admit_native,
            spec_flags,
            coalesce,
            linear: None,
        }));
        Ok(self.variants.len() - 1)
    }

    /// Only the checked linear argument mapping differs. Resource identities
    /// and the captured dispatch, specialization and scheduling remain fixed.
    pub fn prepare_linear(&mut self, shader: &CompiledShader) -> Result<usize, String> {
        if self.started {
            return Err("prepare linear variants before sampling".into());
        }
        let s = self.snapshot;
        s.require_ordinary()?;
        if self.conditional {
            return Err("conditional snapshot cannot authorize a different linear kernel".into());
        }
        let kernel = Kernel::from_compiled(shader, s.kernel.tbuf_masks)?;
        let pso = checked_pipeline(s, &kernel, false, None)?;
        let args = linear(s, &self.images, &s.slots()?, &self.rs, &shader.reflection.resources)?;
        self.variants.push(Some(Variant { pso, native: None, admit_native: false, spec_flags: 0, coalesce: None, linear: Some(Bound::new(args)?) }));
        Ok(self.variants.len() - 1)
    }

    /// Restore every logical subresource, run one dispatch and read every
    /// postimage, including untouched bytes. Each phase waits for GPU feedback.
    pub fn sample(&mut self, index: usize) -> Result<(GpuInterval, Vec<Vec<u8>>), String> {
        let interval = self.dispatch(index)?;
        Ok((interval, self.postimages()))
    }

    /// Compare every logical byte against the supplied packed images.
    /// A mismatch returns the complete readback of this same dispatch for
    /// diagnostics. Only a match yields a usable GPU interval.
    pub fn sample_checked(
        &mut self,
        index: usize,
        expected: &[&[u8]],
    ) -> Result<SampleComparison, String> {
        if expected.len() != self.images.len() {
            return Err("wrong number of reference postimages".into());
        }
        for (i, (image, bytes)) in self.images.iter().zip(expected).enumerate() {
            if image.footprint.packed_size != bytes.len() {
                return Err(format!("wrong reference size for resource {i}"));
            }
        }
        let interval = self.dispatch(index)?;
        for (image, bytes) in self.images.iter().zip(expected) {
            // The download commit completed. The private queue and these
            // shared buffers remain exclusive until the next mutable call.
            let staged = unsafe { image.readback.read() };
            if !image.footprint.matches(staged, bytes) {
                return Ok(SampleComparison::Mismatch(self.postimages()));
            }
        }
        Ok(SampleComparison::Match(interval))
    }

    fn postimages(&self) -> Vec<Vec<u8>> {
        // All GPU writers have completed and the private queue is exclusively ours.
        self.images
            .iter()
            .map(|i| unsafe { i.footprint.download(&i.readback) })
            .collect()
    }

    fn dispatch(&mut self, index: usize) -> Result<GpuInterval, String> {
        autoreleasepool(|_| {
            let v = self
                .variants
                .get_mut(index)
                .ok_or("unknown replay variant")?
                .as_mut()
                .ok_or("this snapshot requires guarded native replay")?;
            if self.compatible.is_none() {
                // No native variant passed preparation. The reference is
                // still valid for older snapshots without D3D view origins.
                let s = self.snapshot;
                self.compatible =
                    Some(Bound::new(compatible(s, &self.images, &s.slots()?, &self.rs, None)?)?);
            }
            self.started = true;
            let compatible_layout = v.linear.is_none();
            let bound = v
                .linear
                .as_mut()
                .or(self.compatible.as_mut())
                .expect("live replay arguments");
            for d in &bound.args.variant_slots {
                d.restore(&bound.args.heaps, v.native.is_some())?;
            }
            if compatible_layout {
                if let Some(t) = self.rs.layout().static_samplers {
                    let va = binding::static_sampler_table_for(&self.rs, v.native.is_some())?
                        .ok_or("missing static replay samplers")?;
                    // The shared root is private and the preceding run has
                    // completed. Native restores the same pointer recorded in
                    // RootState. MSC sees its own immutable sampler layout.
                    let offset = t.offset as usize;
                    if offset + 8 > bound.args.root.0.length() {
                        return Err("static sampler table outside replay root".into());
                    }
                    unsafe {
                        bound
                            .args
                            .root
                            .0
                            .contents()
                            .cast::<u8>()
                            .as_ptr()
                            .add(offset)
                            .cast::<u64>()
                            .write_unaligned(va);
                    }
                }
            }
            submit(&self.queue, None, |e| {
                for i in &self.images {
                    i.footprint.copy(e, &i.resource.backing, &i.upload, true);
                }
            })?;
            // A preceding native sample may have installed private arguments
            // that expired with its commit. Always restore the original root.
            unsafe {
                bound.table.setAddress_atIndex(
                    bound.args.root.0.gpuAddress(), ARGUMENT_BUFFER_BIND_POINT as usize,
                );
            }
            let check = if v.admit_native {
                v.native
                    .as_deref()
                    .map(|s| (&mut bound.args, &*self.rs, s, &*bound.table, v.spec_flags))
            } else {
                None
            };
            let interval = submit(&self.queue, check, |e| {
                e.setArgumentTable(Some(&bound.table));
                e.setComputePipelineState(&v.pso);
                if let Some(c) = v.coalesce {
                    if c.exact_groups {
                        e.dispatchThreadgroups_threadsPerThreadgroup(size(c.grid), size(c.phys_tg));
                    } else {
                        e.dispatchThreads_threadsPerThreadgroup(size(c.grid), size(c.phys_tg));
                    }
                } else {
                    e.dispatchThreadgroups_threadsPerThreadgroup(
                        size(self.snapshot.groups),
                        size(self.snapshot.kernel.threads),
                    );
                }
            })?
            .checked()?;
            submit(&self.queue, None, |e| {
                for i in &self.images {
                    i.footprint.copy(e, &i.resource.backing, &i.readback, false);
                }
            })?;
            Ok(interval)
        })
    }

    /// Minimal nonempty submission control. An empty encoder may be elided.
    /// Report this independently, since a four-byte copy uses the blit stage.
    pub fn control(&mut self) -> Result<GpuInterval, String> {
        autoreleasepool(|_| {
            let src = Shared::upload(&[1, 2, 3, 4])?;
            let dst = Shared::upload(&[0; 4])?;
            let time = submit(&self.queue, None, |e| unsafe {
                e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(&src.0, 0, &dst.0, 0, 4);
            })?
            .checked()?;
            if unsafe { dst.read() } != [1, 2, 3, 4] {
                return Err("four-byte timing control readback mismatch".into());
            }
            Ok(time)
        })
    }
}

// One freshly recorded buffer per commit. No global feedback hook, deferred
// batching, presentation or other queue users can widen the measured interval.
fn submit(
    queue: &MtlQueue,
    check: Option<(&mut Arguments, &RootSignature, &CompiledShader, &binding::MtlArgumentTable, u32)>,
    encode: impl FnOnce(&Encoder),
) -> Result<GpuInterval, String> {
    let d = device().ok_or("no Metal 4 device")?;
    let alloc = CommandAllocator::new(ListType::Compute).ok_or("creating replay allocator")?;
    let mut list = CommandList::new(ListType::Compute).ok_or("creating replay list")?;
    list.begin(&alloc)?;
    let guarded = check.as_ref().is_some_and(|(args, ..)| args.requires_guard);
    if let Some((args, rs, shader, table, spec_flags)) = check {
        if let Err(e) = args.record_native(&mut list, rs, shader, table, spec_flags) {
            list.close()?;
            return Err(e);
        }
    }
    let Some(e) = list.cb.computeCommandEncoder() else {
        list.close()?;
        return Err("creating timing encoder".into());
    };
    encode(&e);
    e.endEncoding();
    list.close()?;

    // Same admission and residency as Queue::try_submit. Keep the pins,
    // recording, allocator, and all caller-owned objects through feedback.
    let pins = crate::metal::native::admit(&list.cb, guarded)?;
    let (tx, rx) = mpsc::channel();
    {
        let handler = block2::RcBlock::new(move |fb: NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
            let fb = unsafe { fb.as_ref() };
            let result = match fb.error() {
                Some(e) => Err(format!("Metal timing commit failed: {e}")),
                None => Ok(GpuInterval { start_seconds: fb.GPUStartTime(), end_seconds: fb.GPUEndTime() }),
            };
            let _ = tx.send(result);
        });
        let opts = MTL4CommitOptions::new();
        let mut cb = NonNull::from(&*list.cb);
        // Metal copies the callback and consumes the one-element array at commit.
        unsafe { opts.addFeedbackHandler(&*handler as *const _ as *mut _) };
        d.with_committed_residency(|| unsafe {
            queue.commit_count_options(NonNull::from(&mut cb), 1, &opts)
        });
    }
    let interval = rx.recv().map_err(|_| "missing Metal timing feedback")??;
    if let Some(hold) = pins {
        hold.check_reports()?;
    }
    Ok(interval)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_reversed_gpu_times_are_errors() {
        for (start_seconds, end_seconds) in
            [(0., 1.), (1., 1.), (2., 1.), (f64::NAN, 2.), (1., f64::INFINITY)]
        {
            assert!(GpuInterval { start_seconds, end_seconds }.checked().is_err());
        }
    }
}
