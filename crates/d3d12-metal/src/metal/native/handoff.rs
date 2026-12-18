//! Optional ordering for a direct dispatch. Only the submission walk can
//! select a compatibility handoff. Its private arguments start closed and
//! are fully rewritten for every admission attempt, including ordinary use.
use super::{
    guarded::{Report, Shared},
    registry::Pins,
    GroupKind, Plan, Step,
};
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{mip::Level, Binding, ImageStores, ResourceKind as Kind},
    CompiledShader, DescriptorRangeType as Class, RootSignature, ShaderProducer, ShaderStage,
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

mod witness;

// Keep the optional mip contract separate from the existing direct pairs.
// Only a single fixed-level reader and a single definite 2D output can
// use it. Admission must still establish that the original, whole view
// survived all the normal table, projection and simultaneous checks.
fn fixed_sample(proof: &ImageStores) -> bool {
    proof.bindings().iter().any(|a| a.mip_guard.is_some())
}

fn full_sample_store(proof: &ImageStores) -> bool {
    let [store] = proof.stores() else {
        return false;
    };
    let mut inputs = proof.bindings().iter().filter(|a| a.class == Class::Srv);
    store.unconditional
        && store.volume_source.is_none()
        && proof.offsets() == [None; 3]
        && proof.bindings().iter().all(|a| a.inactive.is_none())
        && inputs
            .next()
            .is_some_and(|a| a.sampled && a.mip_guard.is_some_and(|g| g.level == Level::Fixed(0)))
        && inputs.next().is_none()
}

pub(super) fn checked(
    dxil: &[u8],
    rs: &RootSignature,
    shader: &CompiledShader,
) -> Result<Option<Arc<ImageStores>>, String> {
    let (ShaderProducer::NativeDxil, ShaderStage::Compute, Some(NativeBindings::Dxil(rows))) =
        (shader.producer, shader.stage, &shader.native_bindings)
    else {
        return Ok(None);
    };
    // Mixed producers can touch resources outside native admission.
    if !super::native_sampler_layout()
        || super::registry::compat_relaxed_placements()
        || !rows
            .iter()
            .any(|a| a.class == Class::Uav && a.write && !a.read)
        || !rows.iter().any(|a| a.class == Class::Srv && a.read)
        || rows.iter().any(|a| {
            !matches!(
                a.kind,
                Kind::Texture2d { component: 9 | 14 }
                    | Kind::Texture3d { component: 9 }
                    | Kind::Sampler
                    | Kind::ConstantBuffer { .. }
            ) || !matches!(a.binding, Binding::Table { .. })
                || a.count != Some(1)
                || a.index_value.is_some()
                || a.root_index.is_some()
                || a.nonuniform
                || a.guarded_index()
                || a.mip_guard
                    .is_some_and(|g| a.class != Class::Srv || g.level != Level::Fixed(0))
                || a.atomic
                || a.counter
        })
    {
        return Ok(None);
    }
    let Some(proof) = ImageStores::from_dxil(dxil, rs).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let proof = proof.for_library(rows).ok_or_else(|| {
        "image store proof disagrees with the complete native binding plan".to_owned()
    })?;
    if fixed_sample(&proof) && (!super::registry::strict_native() || !full_sample_store(&proof)) {
        return Ok(None);
    }
    Ok(Some(Arc::new(proof)))
}

// Keep in sync with image_handoff.metal. The first 12 bytes in both records
// are indirect group counts. The Metal argument-buffer ABI uses the implicit
// texture ID for the exact, pinned backing view.
#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Origin {
    counts: [u32; 3],
    status: u32,
    requested: [u32; 3],
    enabled: u32,
    words: [u64; 3],
    observed: [u32; 3],
    reserved: u32,
}
#[repr(C)]
#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(super) struct Discard {
    counts: [u32; 3],
    reserved: u32,
    target: u64,
    width: u32,
    height: u32,
}
impl Discard {
    pub(super) fn new(target: u64, width: u32, height: u32) -> Self {
        Self {
            counts: [width.div_ceil(8), height.div_ceil(8), 1],
            reserved: 0,
            target,
            width,
            height,
        }
    }
}
const _: () = assert!(
    size_of::<Origin>() == 72
        && std::mem::offset_of!(Origin, words) == 32
        && size_of::<Discard>() == 32
        && std::mem::offset_of!(Discard, target) == 16
);

enum Work {
    // No eligible predecessor in this list. Observe writes without a discard.
    Observe,
    Volume(Option<Shared>),
    Color(Shared),
}
pub(in crate::metal) struct Arguments {
    pub(super) proof: Arc<ImageStores>,
    pub(super) extent: [u32; 3],
    // Only the fixed-level proof can follow a possible indirect reader.
    // Never carry that link across an opaque scaler, including a split.
    pub(super) sample_start: Option<usize>,
    groups: [u32; 3],
    work: Work,
    witness: Option<witness::Witness>,
}

impl Arguments {
    pub(in crate::metal) fn new(
        proof: &Arc<ImageStores>,
        threads: [u32; 3],
        groups: [u32; 3],
        plan: &Plan,
        observe: bool,
    ) -> Result<Option<Arc<Self>>, String> {
        let Some(extent) = proof.extent(threads, groups) else {
            return Ok(None);
        };
        let sample_start = fixed_sample(proof).then_some(plan.color_start);
        let prior = if sample_start.is_some() {
            plan.has_indirect_image_reader
        } else {
            plan.has_direct
        };
        let volume = proof.stores()[0].volume_source.is_some();
        let work = if !prior {
            if volume {
                return Ok(None);
            }
            Work::Observe
        } else if volume {
            let dynamic = proof.offsets().iter().any(Option::is_some);
            Work::Volume(
                dynamic
                    .then(|| Shared::new(size_of::<Origin>()))
                    .transpose()?,
            )
        } else {
            Work::Color(Shared::new(size_of::<Discard>() * proof.stores().len())?)
        };
        let witness = if sample_start.is_none() && observe && !proof.witness().is_empty() {
            witness::Witness::new(proof.witness())
                .map_err(|e| {
                    log::warn!(target: "d3d", "conditional image evidence unavailable: {e}");
                })
                .ok()
        } else {
            None
        };
        Ok(Some(Arc::new(Self {
            proof: proof.clone(),
            extent,
            sample_start,
            groups,
            work,
            witness,
        })))
    }
    pub(in crate::metal) fn orders_placements(&self) -> bool {
        !matches!(self.work, Work::Observe)
    }
    pub(in crate::metal) fn origin(&self) -> Option<u64> {
        match &self.work {
            Work::Volume(Some(b)) => Some(b.0.gpuAddress()),
            _ => None,
        }
    }
    pub(in crate::metal) fn discards(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.proof.stores().len()).filter_map(|n| match &self.work {
            Work::Color(b) => Some(b.0.gpuAddress() + (n * size_of::<Discard>()) as u64),
            _ => None,
        })
    }
    // An admission claimant exclusively owns these arguments until rejection
    // or GPU completion. Never retain addresses or success from an old attempt.
    pub(super) fn ordinary(&self) {
        if let Some(w) = &self.witness {
            w.ordinary(self.groups);
        }
        match &self.work {
            Work::Observe | Work::Volume(None) => (),
            Work::Volume(Some(b)) => unsafe {
                b.0.contents().cast::<Origin>().as_ptr().write(Origin {
                    counts: self.groups,
                    ..Default::default()
                });
            },
            Work::Color(b) => unsafe {
                b.0.contents()
                    .cast::<Discard>()
                    .as_ptr()
                    .write_bytes(0, self.proof.stores().len());
            },
        }
    }
    pub(super) fn guard(self: &Arc<Self>, words: [u64; 3], keep: &mut Pins) -> Result<(), String> {
        match &self.work {
            Work::Volume(None) if words == [0; 3] => Ok(()),
            Work::Volume(Some(b)) => {
                unsafe {
                    b.0.contents().cast::<Origin>().as_ptr().write(Origin {
                        requested: self.groups,
                        enabled: 1,
                        words,
                        ..Default::default()
                    });
                }
                keep.reports.push(Box::new(self.clone()));
                Ok(())
            }
            _ => Err("missing image origin check".into()),
        }
    }
    pub(super) fn discard(
        &self,
        n: usize,
        target: u64,
        [width, height, _]: [u32; 3],
    ) -> Result<(), String> {
        let Work::Color(b) = &self.work else {
            return Err("missing image initialization".into());
        };
        if target == 0 || n >= self.proof.stores().len() || width == 0 || height == 0 {
            return Err("invalid image initialization target".into());
        }
        let mut discard = Discard::new(target, width, height);
        if self
            .witness
            .as_ref()
            .is_some_and(witness::Witness::required)
        {
            discard.counts = [0; 3];
        }
        unsafe {
            b.0.contents()
                .cast::<Discard>()
                .as_ptr()
                .add(n)
                .write(discard);
        }
        Ok(())
    }
}

impl Report for Arc<Arguments> {
    fn check(&self) -> Result<(), String> {
        let Work::Volume(Some(b)) = &self.work else {
            return Err("missing image origin report".into());
        };
        let result = unsafe { b.0.contents().cast::<Origin>().as_ptr().read() };
        if result.status == 1 && result.observed == [0; 3] && result.counts == self.groups {
            return Ok(());
        }
        Err(format!("placed image handoff failed the GPU origin check (status {}, observed {:?}, dispatched {:?}, required zero origin for full overwrite)",result.status,result.observed,result.counts))
    }
}

impl Plan {
    pub(in crate::metal) fn arm_handoff(&mut self, args: Arc<Arguments>) -> Result<(), String> {
        let (g, checks, _) = self.current_dispatch()?;
        if g.kind != GroupKind::Compute
            || g.handoff.is_some()
            || checks.len() != args.proof.bindings().len()
            || checks
                .iter()
                .enumerate()
                .any(|(n, c)| c.row != n || c.access != args.proof.bindings()[n])
        {
            return Err("image store proof no longer describes this recorded dispatch".into());
        }
        g.handoff = Some(args);
        Ok(())
    }

    // Only successfully encoded direct dispatches can supply the earlier
    // operation. Indirect, predicated and snapshot paths have no such tag.
    pub(in crate::metal) fn finish_direct(&mut self) {
        if let Some(Step::Group(g)) = self.steps.last_mut() {
            if g.kind == GroupKind::Compute {
                g.direct = true;
                self.has_direct = true;
            }
        }
    }
}
