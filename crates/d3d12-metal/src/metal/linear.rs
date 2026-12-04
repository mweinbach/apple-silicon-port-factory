//! Opt-in MSC automatic layout control for direct compute. The guest pipeline, root
//! state and access tracking stay compatible. Only a successfully uploaded flat image
//! and its own pipeline may replace the final direct bind. See docs/design/LINEAR_COMPUTE.md.

mod bindings;
pub(super) use bindings::{forget_heap, register_heap, Written};
pub use bindings::{HeapImage, LinearEncoder};

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use dispatch2::{DispatchData, DispatchQueue, DispatchRetained};
use dxil_metal::hash::KeyHasher;
use dxil_metal::linear::{Layout, ABI_VERSION};
use dxil_metal::{
    cache, compile_uncached, precompiled, pso_cache, BackendKind, CompileOptions, CompileRequest,
    RootSignature, ShaderPipeline, ShaderStage, StageInfo,
};
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_metal::{MTL4ComputePipelineDescriptor, MTLDevice};

use super::binding::{RootState, UploadRing};
use super::m41::ComputeSchedulingOpts;
use super::passtiming::{self, ContributorKey, PipelineVariantInputs};
use super::pipeline::{self, lifecycle, ComputePipeline, MtlComputePipeline};

/// Read once, before resource and descriptor heap creation. Never enabled implicitly.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(target_os = "macos") && std::env::var("PORT_SHADER_LINEAR").as_deref() == Ok("1")
    })
}

static TRACK_BINDINGS: OnceLock<bool> = OnceLock::new();

/// Opt a separate compiler into the Metal binding adapter at startup. Call before
/// creating any roots, samplers, resources or heaps. This only records metadata.
/// MSC trial preparation and automatic dispatch still require PORT_SHADER_LINEAR=1.
pub fn enable_binding_tracking() -> Result<(), &'static str> {
    if *TRACK_BINDINGS.get_or_init(|| true) {
        Ok(())
    } else {
        Err("linear binding tracking must start before resource creation")
    }
}

pub(super) fn track_bindings() -> bool {
    *TRACK_BINDINGS.get_or_init(enabled)
}

fn development_pipeline() -> Result<&'static ShaderPipeline, String> {
    // Check the caller's thread-local restrictions BEFORE handing work to another thread.
    if !enabled() {
        return Err("linear compute requires macOS and PORT_SHADER_LINEAR=1".into());
    }
    if cache::is_cache_only_mode()
        || pso_cache::is_archive_only_mode()
        || BackendKind::from_env() == Some(BackendKind::CacheOnly)
        || precompiled::active().is_some()
        || pso_cache::export_dir().is_some()
    {
        return Err(
            "linear conversion disabled during cache-only, sealed or export operation".into(),
        );
    }
    let pipeline = ShaderPipeline::global().map_err(|e| e.to_string())?;
    if pipeline.backend() == BackendKind::CacheOnly {
        return Err("linear conversion disabled for the cache-only backend".into());
    }
    Ok(pipeline)
}

/// A separately keyed reference PSO. The same original DXIL goes to MSC with no
/// explicit signature and embedded signatures ignored. Never add a portable recipe,
/// Tier-1 cache entry or worker protocol for this experiment.
pub struct LinearCompute {
    pub encoder: LinearEncoder,
    pub pso: Retained<MtlComputePipeline>,
    pub threadgroup: [u32; 3],
    pub shader_key: u128,
    pub device_key: u128,
    pub(crate) contributor: u32,
}

// Like ComputePipeline, the retained Metal PSO is immutable and shareable across lists.
unsafe impl Send for LinearCompute {}
unsafe impl Sync for LinearCompute {}

impl LinearCompute {
    /// Synchronous preparation for offline comparisons, including frozen replay of
    /// version 1.0 tables. Runtime dispatch never waits for this operation.
    pub fn build(
        rs: &RootSignature,
        dxil: &[u8],
        pin_tg: bool,
        immut_opt: bool,
    ) -> Result<Self, String> {
        let pipeline = development_pipeline()?;
        let layout = Layout::parse(rs, dxil)?;
        Self::prepare(
            pipeline,
            layout,
            rs,
            dxil,
            pin_tg,
            immut_opt,
            ComputeSchedulingOpts::from_env(),
        )
    }

    fn prepare(
        pipeline: &ShaderPipeline,
        layout: Layout,
        rs: &RootSignature,
        dxil: &[u8],
        pin_tg: bool,
        immut_opt: bool,
        sched: ComputeSchedulingOpts,
    ) -> Result<Self, String> {
        let opts = CompileOptions {
            ignore_embedded_root_signature: true,
            ..Default::default()
        };
        let req = CompileRequest::new(dxil, None, &opts).stage(ShaderStage::Compute);
        let shader_key = req.cache_key(pipeline.converter_fingerprint());
        let shader = match pipeline.backend() {
            BackendKind::InProcess => compile_uncached(&req),
            BackendKind::Helper => pipeline
                .helper()
                .ok_or("missing MSC helper")?
                .compile(&req, shader_key),
            BackendKind::CacheOnly => return Err("cache-only backend".into()),
        }
        .map_err(|e| format!("MSC automatic layout: {e}"))?;
        let threadgroup = match shader.reflection.info {
            StageInfo::Compute { threadgroup_size } if !threadgroup_size.contains(&0) => {
                threadgroup_size
            }
            _ => return Err("missing linear threadgroup size".into()),
        };
        let plan = layout.with_reflection(&shader.reflection)?;
        // Root hash + original shader identify the source map. Include actual offsets,
        // producer output and all compute descriptor options in a separate key domain.
        let mut key = KeyHasher::new("d3d12-metal MSC linear compute");
        key.u32(ABI_VERSION)
            .u128(rs.hash())
            .u128(shader_key)
            .bytes(&shader.metallib)
            .bytes(shader.function_name.as_bytes())
            .u32(pin_tg as u32)
            .u32(immut_opt as u32)
            .u128(sched.cache_key_salt());
        for n in threadgroup {
            key.u32(n);
        }
        for b in plan.bindings() {
            let r = b.slot.register;
            key.u32(r.class as u32)
                .u32(r.space)
                .u32(r.register)
                .u32(b.slot.offset);
        }
        let device_key = key.finish();
        let encoder = LinearEncoder::new(rs, plan)?;
        // Load these exact bytes alongside their validated offsets. Leave the
        // shared request-keyed library map and portable export path untouched.
        let data = DispatchData::from_bytes(&shader.metallib);
        let lib = super::device()
            .ok_or("no Metal device")?
            .dev
            .newLibraryWithData_error(&data)
            .map_err(|e| format!("linear library: {e}"))?;
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&pipeline::shader_function_descriptor(
            &lib, &shader,
        )));
        desc.setLabel(Some(&NSString::from_str(&format!(
            "MSC linear {device_key:032x}"
        ))));
        ComputePipeline::configure_descriptor(&desc, threadgroup, pin_tg, immut_opt, &sched);
        let uid = pipeline::next_pso_uid();
        let stages = passtiming::StageArtifacts {
            cs: Some(&shader),
            ..Default::default()
        };
        let contributor_key = ContributorKey {
            shader_key: shader_key as u64,
            tag: Some("msc-linear"),
            pso_kind: "compute",
            pso_uid: uid,
            portable_recipe_key: Some(super::pso_manifest::compute_recipe_key(
                rs, dxil, pin_tg, immut_opt,
            )),
            base_device_key: Some(device_key),
            device_key: Some(device_key),
            stages: stages.keys(),
            stage_producers: stages.producers(),
            variant: PipelineVariantInputs {
                pin_tg,
                threadgroup,
                immut_opt,
                icb_enabled: !immut_opt,
                sched_salt: sched.cache_key_salt(),
                ..Default::default()
            },
        };
        let start = lifecycle::begin_build();
        // The process-wide keyed cache retains this immutable PSO across command-list
        // reset, just as it retains the corresponding explicit-root PSO.
        let (pso, meta) = pipeline::pso_cache()?
            .compute_pipeline_with_meta(Some(device_key), &desc)
            .map_err(|e| format!("linear compute PSO: {e}"))?;
        let contributor = passtiming::intern_pipeline_contributor(&contributor_key);
        lifecycle::finish_build(
            start,
            uid,
            contributor,
            contributor_key,
            lifecycle::PipelineBuildReason::Create,
            meta,
        );
        Ok(Self {
            encoder,
            pso,
            threadgroup,
            shader_key,
            device_key,
            contributor,
        })
    }
}

/// CPU encoding counters for direct non-predicated dispatches. Remap time includes
/// failed runtime guards and ring allocation. Verify GPU completion separately.
#[derive(Debug, Default, Clone, Copy)]
pub struct TrialStats {
    pub encoded: u64,
    pub pending: u64,
    pub declined: u64,
    pub upload_bytes: u64,
    pub remap_ns: u64,
}

pub struct LinearTrial {
    ready: OnceLock<Result<LinearCompute, String>>,
    first_guard: OnceLock<String>,
    encoded: AtomicU64,
    pending: AtomicU64,
    declined: AtomicU64,
    remap_ns: AtomicU64,
}

impl LinearTrial {
    pub(crate) fn start(
        base: &ComputePipeline,
        dxil: &[u8],
        pin_tg: bool,
        immut_opt: bool,
    ) -> Arc<Self> {
        let trial = Arc::new(Self {
            ready: OnceLock::new(),
            first_guard: OnceLock::new(),
            encoded: AtomicU64::new(0),
            pending: AtomicU64::new(0),
            declined: AtomicU64::new(0),
            remap_ns: AtomicU64::new(0),
        });
        let pipeline = match development_pipeline() {
            Ok(p) => p,
            Err(why) => {
                trial.finish(base.shader.key, Err(why));
                return trial;
            }
        };
        let rs = base.rs.clone();
        let compatible = base.shader.key;
        let tg = base.threadgroup;
        let dxil = dxil.to_vec();
        let sched = ComputeSchedulingOpts::from_env();
        let weak = Arc::downgrade(&trial);
        // Serialize experimental builds off the recording path, using the existing
        // backend and device compiler. Skip work for pipelines already discarded.
        static QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
        QUEUE
            .get_or_init(|| DispatchQueue::new("port.shader.linear", None))
            .exec_async(move || {
                let Some(trial) = weak.upgrade() else { return };
                let built = objc2::rc::autoreleasepool(|_| {
                    let layout = Layout::parse(&rs, &dxil)?;
                    layout.require_live()?;
                    let linear = LinearCompute::prepare(
                        pipeline, layout, &rs, &dxil, pin_tg, immut_opt, sched,
                    )?;
                    if linear.threadgroup != tg || linear.shader_key == compatible {
                        return Err("threadgroup mismatch or indistinguishable shader keys".into());
                    }
                    Ok(linear)
                });
                trial.finish(compatible, built);
            });
        trial
    }

    fn finish(&self, key: u128, result: Result<LinearCompute, String>) {
        match &result {
            Ok(p) => {
                log::info!(target: "d3d", "MSC linear {key:032x} ready, device {:032x}", p.device_key)
            }
            Err(why) => log::info!(target: "d3d", "MSC linear {key:032x} declined: {why}"),
        }
        let _ = self.ready.set(result);
    }

    /// Nonblocking status. None means the compatible PSO is still used while preparing.
    pub fn result(&self) -> Option<Result<&LinearCompute, &str>> {
        self.ready.get().map(|r| r.as_ref().map_err(String::as_str))
    }

    /// Deterministic preparation barrier for offline comparisons and tests only.
    pub fn wait(&self) -> Result<&LinearCompute, &str> {
        self.ready.wait().as_ref().map_err(String::as_str)
    }

    pub fn first_guard_failure(&self) -> Option<&str> {
        self.first_guard.get().map(String::as_str)
    }

    pub fn stats(&self) -> TrialStats {
        let encoded = self.encoded.load(Relaxed);
        let bytes = self
            .result()
            .and_then(Result::ok)
            .map_or(0, |p| p.encoder.plan().upload_bytes());
        TrialStats {
            encoded,
            pending: self.pending.load(Relaxed),
            declined: self.declined.load(Relaxed),
            upload_bytes: encoded * bytes as u64,
            remap_ns: self.remap_ns.load(Relaxed),
        }
    }

    pub(crate) fn direct(
        &self,
        ring: &Mutex<UploadRing>,
        root: &RootState,
        heaps: [u64; 2],
    ) -> Option<(&LinearCompute, u64)> {
        let linear = match self.result() {
            Some(Ok(p)) => p,
            Some(Err(_)) => {
                self.declined.fetch_add(1, Relaxed);
                return None;
            }
            None => {
                self.pending.fetch_add(1, Relaxed);
                return None;
            }
        };
        let start = Instant::now();
        let uploaded = if cache::is_cache_only_mode()
            || pso_cache::is_archive_only_mode()
            || precompiled::active().is_some()
        {
            Err("strict lookup requires the compatible pipeline".into())
        } else if super::gpunan::is_capturing() {
            Err("diagnostic capture requires the compatible root".into())
        } else {
            linear
                .encoder
                .upload_live(&mut ring.lock().unwrap(), root, heaps)
        };
        self.remap_ns
            .fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        match uploaded {
            Ok(va) => {
                if self.encoded.fetch_add(1, Relaxed) == 0 {
                    log::info!(target: "d3d", "encoding MSC linear {:032x}, {} upload bytes", linear.device_key, linear.encoder.plan().upload_bytes());
                }
                Some((linear, va))
            }
            Err(why) => {
                self.declined.fetch_add(1, Relaxed);
                self.first_guard.get_or_init(|| {
                    log::info!(target: "d3d", "first MSC linear fallback {:032x}: {why}", linear.device_key);
                    why
                });
                None
            }
        }
    }
}
