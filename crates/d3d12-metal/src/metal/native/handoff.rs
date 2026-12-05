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
    native_dxil::{Binding, ImageStores, ResourceKind as Kind},
    CompiledShader, DescriptorRangeType as Class, RootSignature, ShaderProducer, ShaderStage,
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

mod witness;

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
                || a.mip_guard.is_some()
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
#[derive(Default, Copy, Clone)]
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
    // First direct in a list. There is no earlier direct to transfer
    // from. Record writes without an indirect guest dispatch or discard.
    Observe,
    Volume(Option<Shared>),
    Color(Shared),
}
pub(in crate::metal) struct Arguments {
    pub(super) proof: Arc<ImageStores>,
    pub(super) extent: [u32; 3],
    groups: [u32; 3],
    work: Work,
    witness: Option<witness::Witness>,
}

impl Arguments {
    pub(in crate::metal) fn new(
        proof: &Arc<ImageStores>,
        threads: [u32; 3],
        groups: [u32; 3],
        prior: bool,
        observe: bool,
    ) -> Result<Option<Arc<Self>>, String> {
        let Some(extent) = proof.extent(threads, groups) else {
            return Ok(None);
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
        let witness = if observe && !proof.witness().is_empty() {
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
            groups,
            work,
            witness,
        })))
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
