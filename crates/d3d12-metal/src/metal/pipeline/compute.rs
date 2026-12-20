//! Compute pipeline creation (`ComputePipeline` and MSL helper compute PSOs).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use dxil_metal::native_dxil::ComputeWaveRequirement;
use dxil_metal::pso_cache::PipelineCache;
use dxil_metal::root_signature::RootSignature;
use dxil_metal::{CompileOptions, CompileRequest, CompiledShader, CompilerPolicy, ShaderPipeline, ShaderStage, StageInfo};
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_metal::*;

use super::dxil_hk::HandleKindProfile;
use super::lifecycle::{self, PipelineBuildReason};
use super::opts::{cs_pso_tg, shader_immutable_opt, IMMUTABLE_OPT_KEY_SALT};
use super::reflection::{ComputeAccess, ShaderStageSummary};
use super::{
    apply_immutable_pipeline_options, effective_tbuf_masks, function_descriptor,
    initial_tbuf_spec_masks, library, mix_tbuf_cache_key, needs_tbuf_spec_tracker, pso_cache,
    shader_function_descriptor_with_tbuf, MtlComputePipeline, MtlLibrary, PsoRef,
};
use crate::metal::linear::LinearTrial;
use crate::metal::m41::{ComputeSchedulingOpts, ForwardProgressUsage};
use crate::metal::passtiming::{
    self, intern_pipeline_contributor, ContributorKey, PipelineVariantInputs,
};

/// Applies Metal 4.1 (`macOS 27` / `iOS 27`) compute pipeline scheduling hints
/// (`forwardProgressUsage`, `contentionRelief`, `optimizeForPersistentKernel`) via
/// `respondsToSelector:` so macOS 26 remains unaffected.
pub fn apply_compute_scheduling_options(
    desc: &MTL4ComputePipelineDescriptor,
    sched: &ComputeSchedulingOpts,
) {
    if !sched.is_active() {
        return;
    }
    unsafe {
        if let Some(fp) = sched.forward_progress {
            let has_sel: objc2::runtime::Bool = objc2::msg_send![
                desc,
                respondsToSelector: objc2::sel!(setForwardProgressUsage:)
            ];
            if has_sel.as_bool() {
                let _: () = objc2::msg_send![desc, setForwardProgressUsage: fp as isize];
            }
        }
        if let Some(cr) = sched.contention_relief {
            let has_sel: objc2::runtime::Bool = objc2::msg_send![
                desc,
                respondsToSelector: objc2::sel!(setContentionRelief:)
            ];
            if has_sel.as_bool() {
                let _: () = objc2::msg_send![desc, setContentionRelief: cr as isize];
            }
        }
        if sched.optimize_for_persistent_kernel
            && sched.forward_progress != Some(ForwardProgressUsage::Weak)
        {
            let has_sel: objc2::runtime::Bool = objc2::msg_send![
                desc,
                respondsToSelector: objc2::sel!(setOptimizeForPersistentKernel:)
            ];
            if has_sel.as_bool() {
                let _: () = objc2::msg_send![
                    desc,
                    setOptimizeForPersistentKernel: objc2::runtime::Bool::YES
                ];
            }
        }
    }
}

/// Builds a `MTLComputePipelineState` for `function_name` in `lib` through the `MTL4Compiler`
/// and `MTL4Archive` PSO cache.
pub fn compute_pipeline_from_function(
    lib: &MtlLibrary,
    function_name: &str,
) -> Result<Retained<MtlComputePipeline>, String> {
    compute_pipeline_from_function_tg(lib, function_name, None)
}

/// Builds a `MTLComputePipelineState` for `function_name` in `lib`, optionally
/// pinning `requiredThreadsPerThreadgroup` and `threadGroupSizeIsMultipleOfThreadExecutionWidth`.
pub fn compute_pipeline_from_function_tg(
    lib: &MtlLibrary,
    function_name: &str,
    tg: Option<[u32; 3]>,
) -> Result<Retained<MtlComputePipeline>, String> {
    compute_pipeline_from_function_tg_opts(lib, function_name, tg, shader_immutable_opt())
}

/// Like [`compute_pipeline_from_function_tg`], with explicit `immut_opt` control.
pub fn compute_pipeline_from_function_tg_opts(
    lib: &MtlLibrary,
    function_name: &str,
    tg: Option<[u32; 3]>,
    immut_opt: bool,
) -> Result<Retained<MtlComputePipeline>, String> {
    let sched = ComputeSchedulingOpts::from_env();
    if tg.is_none() && !immut_opt && !sched.is_active() {
        let mut k = dxil_metal::hash::KeyHasher::new("d3d12-metal msl compute pso v1");
        k.bytes(function_name.as_bytes());
        return pso_cache()?
            .compute_pipeline_from_function(Some(k.finish()), lib, function_name)
            .map_err(|e| format!("{function_name}: {e}"));
    }
    let mut cache_key = if let Some(tg) = tg {
        let mut k = dxil_metal::hash::KeyHasher::new("d3d12-metal msl compute pso tg v1");
        k.bytes(function_name.as_bytes());
        k.u32(tg[0]);
        k.u32(tg[1]);
        k.u32(tg[2]);
        k.finish()
    } else {
        let mut k = dxil_metal::hash::KeyHasher::new("d3d12-metal msl compute pso v1");
        k.bytes(function_name.as_bytes());
        k.finish()
    };
    let desc = MTL4ComputePipelineDescriptor::new();
    desc.setComputeFunctionDescriptor(Some(&function_descriptor(lib, function_name)));
    desc.setLabel(Some(&NSString::from_str(function_name)));
    if let Some(tg) = tg {
        let total = (tg[0] as usize).saturating_mul(tg[1] as usize).saturating_mul(tg[2] as usize);
        if total > 0 && total <= 1024 {
            desc.setMaxTotalThreadsPerThreadgroup(total);
            desc.setRequiredThreadsPerThreadgroup(MTLSize {
                width: tg[0] as usize,
                height: tg[1] as usize,
                depth: tg[2] as usize,
            });
            desc.setThreadGroupSizeIsMultipleOfThreadExecutionWidth(total.is_multiple_of(32));
        }
    }
    if immut_opt {
        apply_immutable_pipeline_options(&desc);
        desc.setSupportBinaryLinking(false);
        desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
        cache_key ^= IMMUTABLE_OPT_KEY_SALT;
    }
    if sched.is_active() {
        apply_compute_scheduling_options(&desc, &sched);
        cache_key ^= sched.cache_key_salt();
    }
    pso_cache()?
        .compute_pipeline(Some(cache_key), &desc)
        .map_err(|e| format!("{function_name}: {e}"))
}

/// Lazy re-specialization state for compute pipelines whose shader uses `dxil_metal::air_tbuf`
/// function constants. Allocated only for shaders with typed-buffer operations (~9% of PSOs).
pub(crate) struct ComputeTbufSpec {
    wave: Option<ComputeWaveRequirement>,
    has_read: bool,
    has_write: bool,
    read_volatile: bool,
    write_volatile: bool,
    spec_read: AtomicU64,
    spec_write: AtomicU64,
    spec_gen: AtomicU64,
    has_override: AtomicBool,
    base_cache_key: u128,
    base_contrib: ContributorKey,
    lib: Retained<MtlLibrary>,
    compile_mu: Mutex<Retained<MTL4ComputePipelineDescriptor>>,
    override_pso: RwLock<Option<(Retained<MtlComputePipeline>, u64)>>,
    retired: Mutex<Vec<Retained<MtlComputePipeline>>>,
    has_native_spec: bool,
    is_compat: bool,
    has_heap_rows: bool,
    tg_coalesce: dxil_metal::native_dxil::TgCoalesce,
    pin_tg: bool,
    admission_state: Arc<std::sync::atomic::AtomicU8>,
    recheck_on_compute_proj: bool,
    direct_wrapper_flags: u32,
    native_spec: RwLock<
        std::collections::HashMap<
            u32,
            (Retained<MtlComputePipeline>, usize),
            std::hash::BuildHasherDefault<crate::metal::resource::U64MixHasher>,
        >,
    >,
}
unsafe impl Send for ComputeTbufSpec {}
unsafe impl Sync for ComputeTbufSpec {}

pub struct ComputePipeline {
    pub(crate) uid: u64,
    pub(crate) contrib_id: AtomicU32,
    pub pso: Retained<MtlComputePipeline>,
    pub rs: Arc<RootSignature>,
    pub threadgroup: [u32; 3],
    pub shader: Arc<CompiledShader>,
    pub access: ComputeAccess,
    pub(crate) slot_plans: super::StageSlotPlans,
    pub hk_profile: HandleKindProfile,
    pub(crate) tbuf_spec: Option<Arc<ComputeTbufSpec>>,
    pub(in crate::metal) axis: Option<Box<crate::metal::native::axis::Pipeline>>,
    // Only attached to opt-in runtime PSOs. Prewarm and expected keys stay compatible.
    pub(crate) linear: Option<Arc<LinearTrial>>,
}
unsafe impl Send for ComputePipeline {}
unsafe impl Sync for ComputePipeline {}

// Use the same check for cache-key prediction and actual dispatch. A cached
// native library must agree with the original dcl_thread_group, even when
// Metal does not pin requiredThreadsPerThreadgroup on the PSO.
pub(super) fn compute_threadgroup(shader: &CompiledShader, bytecode: &[u8]) -> Result<[u32; 3], String> {
    let StageInfo::Compute { threadgroup_size } = shader.reflection.info else {
        return Err(format!("compute shader without compute reflection: {:?}", shader.reflection.info));
    };
    if shader.producer == dxil_metal::ShaderProducer::NativeDxbc {
        let declarations = dxil_metal::dxbc::Container::parse(bytecode)
            .and_then(|c| c.legacy_declarations())
            .map_err(|e| format!("native DXBC compute declarations: {e}"))?;
        if declarations.threadgroup_size != Some(threadgroup_size) {
            return Err(format!(
                "native DXBC dcl_thread_group {:?} disagrees with compiled {threadgroup_size:?}",
                declarations.threadgroup_size
            ));
        }
    }
    Ok(threadgroup_size)
}

impl ComputePipeline {
    /// Optional MSC linear control, including readiness and actual dispatch counts.
    pub fn linear_trial(&self) -> Option<&LinearTrial> {
        self.linear.as_deref()
    }

    /// Cached `Profile::Compat` flag for native compute shaders (avoids
    /// re-parsing `shader.reflection.json` on every `CommandList::dispatch`).
    #[inline(always)]
    pub(crate) fn is_compat_compute(&self) -> bool {
        self.tbuf_spec.as_ref().is_some_and(|s| s.is_compat)
    }

    /// Active interned GPU pass-timing / lifecycle contributor ID for this pipeline's current
    /// specialization (1 relaxed load on hot dispatch path).
    #[inline(always)]
    pub(crate) fn active_contrib_id(&self) -> u32 {
        self.contrib_id.load(Ordering::Relaxed)
    }

    #[inline(always)]
    pub(crate) fn slot_plans(&self) -> super::PlansRef<'_> {
        super::PlansRef::resolve(&self.slot_plans, &self.access)
    }

    /// Monotonic specialization generation (`0` for the initial PSO; incremented on every
    /// `air_tbuf` re-specialization so encoders sharing this `Arc<ComputePipeline>` notice
    /// when another list re-specialized it).
    #[inline(always)]
    pub fn tbuf_spec_gen(&self) -> u64 {
        self.tbuf_spec.as_ref().map_or(0, |s| s.spec_gen.load(Ordering::Acquire))
    }

    /// Returns `(admit_native, probe)` for a direct compute dispatch.
    /// `probe` is `Some` only on the one-time first-dispatch projection probe
    /// under `AdmissionMode::Auto` for an unguarded `Profile::Compat` pipeline.
    #[inline]
    pub(crate) fn admission_probe(
        &self,
    ) -> (bool, Option<Arc<std::sync::atomic::AtomicU8>>) {
        use crate::metal::native::policy::{
            saw_compute_projection, ADMIT_ALWAYS, DIRECT_ALWAYS, PROBE_FIRST,
        };
        if !self.shader.producer.is_native() {
            return (false, None);
        }
        let Some(spec) = &self.tbuf_spec else {
            return (true, None);
        };
        match spec.admission_state.load(Ordering::Relaxed) {
            DIRECT_ALWAYS => {
                if spec.recheck_on_compute_proj && saw_compute_projection() {
                    spec.admission_state.store(ADMIT_ALWAYS, Ordering::Relaxed);
                    (true, None)
                } else {
                    (false, None)
                }
            }
            PROBE_FIRST => (true, Some(spec.admission_state.clone())),
            _ => (true, None),
        }
    }

    /// Specialization bits (`PF_SPEC_DIRECT_ROOT` + wrapper-inactive bits) needed
    /// to suppress `PFMips` / `PFInactive` prologues on bypassed direct dispatches.
    #[inline(always)]
    pub(crate) fn direct_wrapper_flags(&self) -> u32 {
        self.tbuf_spec.as_ref().map_or(0, |s| s.direct_wrapper_flags)
    }

    /// Returns `true` when the compute shader declares the native `pf_spec_flags`
    /// function constant (and has no `air_tbuf` re-specialization tracker).
    #[inline(always)]
    pub fn has_native_spec(&self) -> bool {
        self.tbuf_spec
            .as_ref()
            .is_some_and(|s| s.has_native_spec && !s.has_read && !s.has_write)
    }

    /// Returns the compiler-proven threadgroup coalescing mode for this pipeline
    /// (`TgCoalesce::None` for strict or non-native shaders, or when `air_tbuf`
    /// re-specialization is active).
    #[inline(always)]
    pub fn tg_coalesce(&self) -> dxil_metal::native_dxil::TgCoalesce {
        self.tbuf_spec.as_ref().map_or(dxil_metal::native_dxil::TgCoalesce::None, |s| {
            if s.has_read || s.has_write {
                dxil_metal::native_dxil::TgCoalesce::None
            } else {
                s.tg_coalesce
            }
        })
    }

    /// Cached `maxTotalThreadsPerThreadgroup` for a previously specialized `flags`
    /// variant (falling back to the base PSO's limit).
    #[inline]
    pub fn specialized_max_tg(&self, flags: u32) -> usize {
        if flags != 0 {
            if let Some(ref spec) = self.tbuf_spec {
                if let Some(&(_, max_tg)) = spec.native_spec.read().unwrap().get(&flags) {
                    return max_tg;
                }
            }
        }
        self.pso.maxTotalThreadsPerThreadgroup()
    }

    /// Returns `true` if a new software typed-buffer format or swizzle was created after this
    /// pipeline's last specialization, requiring lazy re-specialization before dispatch.
    #[inline(always)]
    pub fn needs_tbuf_respec(&self) -> bool {
        let Some(ref spec) = self.tbuf_spec else {
            return false;
        };
        if !spec.has_read && !spec.has_write {
            return false;
        }
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        (spec.has_read && (cur_r & !spec.spec_read.load(Ordering::Acquire)) != 0)
            || (spec.has_write && (cur_w & !spec.spec_write.load(Ordering::Acquire)) != 0)
    }

    /// Returns the up-to-date `MTLComputePipelineState`, borrowing `&self.pso` with zero locking
    /// or cloning on the common steady-state path and lazily re-specializing only when a new
    /// software typed-buffer format was created after PSO compilation.
    #[inline(always)]
    pub fn active_pso(&self) -> Result<PsoRef<'_, MtlComputePipeline>, String> {
        self.active_pso_with_gen().map(|(pso, _)| pso)
    }

    /// Like [`Self::active_pso`], also returning the exact specialization generation of the
    /// returned Metal PSO for per-encoder bind tracking across shared pipelines.
    #[inline(always)]
    pub fn active_pso_with_gen(&self) -> Result<(PsoRef<'_, MtlComputePipeline>, u64), String> {
        crate::metal::native::axis::check_heap_pipeline(self)?;
        let Some(ref spec) = self.tbuf_spec else {
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        };
        if !spec.has_read && !spec.has_write {
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        }
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        let need_r = spec.has_read && (cur_r & !spec.spec_read.load(Ordering::Acquire)) != 0;
        let need_w = spec.has_write && (cur_w & !spec.spec_write.load(Ordering::Acquire)) != 0;
        if !need_r && !need_w {
            if !spec.has_override.load(Ordering::Acquire) {
                return Ok((PsoRef::Borrowed(&self.pso), 0));
            }
            if let Some((ref ov, gen)) = *spec.override_pso.read().unwrap() {
                return Ok((PsoRef::Owned(ov.clone()), gen));
            }
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        }
        self.respecialize_tbuf(spec)
    }

    #[inline]
    pub(crate) const fn native_spec_cache_salt(flags: u32) -> u128 {
        0x5046_5350_4543_0000_u128 ^ ((flags as u128).wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    #[inline]
    fn coalesce_needs_variant(
        tg_coalesce: dxil_metal::native_dxil::TgCoalesce,
        threadgroup: [u32; 3],
        has_native_spec: bool,
        pin_tg: bool,
        has_tbuf_r: bool,
        has_tbuf_w: bool,
    ) -> bool {
        if has_tbuf_r
            || has_tbuf_w
            || tg_coalesce == dxil_metal::native_dxil::TgCoalesce::None
            || !crate::metal::native::spec::tg_coalesce_enabled()
        {
            return false;
        }
        let orig_total = threadgroup.iter().copied().try_fold(1u32, u32::checked_mul).unwrap_or(0);
        let cap = tg_coalesce.max_threads(orig_total) as usize;
        let pin_cap = cap >= orig_total as usize && cap < 1024;
        has_native_spec || pin_tg || pin_cap
    }

    /// Return a cached `MTLComputePipelineState` specialized with `pf_spec_flags = flags`
    /// when the native DXIL shader declares that function constant. Returns `&self.pso`
    /// (the conservative `flags = 0` pipeline) when `flags == 0` or the shader does not
    /// use `pf_spec_flags`. Callers are responsible for proving that every set bit holds
    /// at GPU execution time (i.e. not violated by volatile descriptor writes).
    pub fn specialize_flags(&self, flags: u32) -> Result<PsoRef<'_, MtlComputePipeline>, String> {
        self.specialize_flags_in_cache(pso_cache()?, flags)
    }

    pub(crate) fn prewarm_coalesce_in_cache(&self, cache: &PipelineCache) -> Result<(), String> {
        let Some(ref spec) = self.tbuf_spec else {
            return Ok(());
        };
        if !Self::coalesce_needs_variant(
            spec.tg_coalesce,
            self.threadgroup,
            spec.has_native_spec,
            spec.pin_tg,
            spec.has_read,
            spec.has_write,
        ) {
            return Ok(());
        }
        self.specialize_flags_in_cache(cache, dxil_metal::native_dxil::PF_SPEC_COALESCE_TG)
            .map(|_| ())
    }

    fn specialize_flags_in_cache(
        &self,
        cache: &PipelineCache,
        flags: u32,
    ) -> Result<PsoRef<'_, MtlComputePipeline>, String> {
        let Some(ref spec) = self.tbuf_spec else {
            crate::metal::native::axis::check_heap_pipeline(self)?;
            return Ok(PsoRef::Borrowed(&self.pso));
        };
        if self.axis.is_some() || spec.has_heap_rows {
            crate::metal::native::axis::check_heap_pipeline(self)?;
        }
        let coalesce_bit = dxil_metal::native_dxil::PF_SPEC_COALESCE_TG;
        let want_coalesce =
            (flags & coalesce_bit) != 0 && spec.tg_coalesce != dxil_metal::native_dxil::TgCoalesce::None;
        let orig_total = self.threadgroup.iter().copied().try_fold(1u32, u32::checked_mul).unwrap_or(0);
        let cap = spec.tg_coalesce.max_threads(orig_total) as usize;
        let pin_cap = (want_coalesce && cap >= orig_total as usize && cap < 1024).then_some(cap);
        let alter_tg = want_coalesce && (spec.pin_tg || pin_cap.is_some());
        let fc_flags = if spec.has_native_spec { flags } else { 0 };
        if (fc_flags == 0 && !alter_tg) || spec.has_read || spec.has_write {
            return Ok(PsoRef::Borrowed(&self.pso));
        }
        if let Some((cached, _)) = spec.native_spec.read().unwrap().get(&flags) {
            return Ok(PsoRef::Owned(cached.clone()));
        }
        let desc = spec.compile_mu.lock().unwrap();
        if let Some((cached, _)) = spec.native_spec.read().unwrap().get(&flags) {
            return Ok(PsoRef::Owned(cached.clone()));
        }
        let bytes = fc_flags.to_le_bytes();
        let fc_override = [(
            dxil_metal::native_dxil::PF_SPEC_FLAGS_FC_NAME,
            MTLDataType::UInt,
            bytes.as_slice(),
        )];
        let overrides: &[(&str, MTLDataType, &[u8])] =
            if spec.has_native_spec { &fc_override } else { &[] };
        let f = super::specialized_function_descriptor_with_tbuf(
            &spec.lib,
            &self.shader.function_name,
            &self.shader,
            overrides,
            (0, 0),
        );
        desc.setComputeFunctionDescriptor(Some(&f));
        if alter_tg {
            desc.setMaxTotalThreadsPerThreadgroup(pin_cap.unwrap_or(0));
            desc.setRequiredThreadsPerThreadgroup(MTLSize { width: 0, height: 0, depth: 0 });
            desc.setThreadGroupSizeIsMultipleOfThreadExecutionWidth(orig_total.is_multiple_of(32));
        }
        let cache_key = spec.base_cache_key ^ Self::native_spec_cache_salt(flags);
        let built = cache
            .compute_pipeline_with_meta(Some(cache_key), &desc)
            .map_err(|e| format!("compute pipeline (native spec {flags:#x}): {e}"));
        if alter_tg {
            if spec.pin_tg && orig_total > 0 && orig_total <= 1024 {
                let total = orig_total as usize;
                desc.setMaxTotalThreadsPerThreadgroup(total);
                desc.setRequiredThreadsPerThreadgroup(MTLSize {
                    width: self.threadgroup[0] as usize,
                    height: self.threadgroup[1] as usize,
                    depth: self.threadgroup[2] as usize,
                });
                desc.setThreadGroupSizeIsMultipleOfThreadExecutionWidth(total.is_multiple_of(32));
            } else {
                desc.setMaxTotalThreadsPerThreadgroup(0);
            }
        }
        let (new_pso, _) = built?;
        if let Some(wave) = spec.wave {
            wave.check(new_pso.threadExecutionWidth()).map_err(|e| e.to_string())?;
        }
        let max_tg = new_pso.maxTotalThreadsPerThreadgroup();
        spec.native_spec.write().unwrap().insert(flags, (new_pso.clone(), max_tg));
        Ok(PsoRef::Owned(new_pso))
    }

    #[cold]
    fn respecialize_tbuf(
        &self,
        spec: &ComputeTbufSpec,
    ) -> Result<(PsoRef<'_, MtlComputePipeline>, u64), String> {
        let desc = spec.compile_mu.lock().unwrap();
        let (cur_r, cur_w) = crate::metal::views::active_sw_typed_masks();
        let need_r = spec.has_read && (cur_r & !spec.spec_read.load(Ordering::Acquire)) != 0;
        let need_w = spec.has_write && (cur_w & !spec.spec_write.load(Ordering::Acquire)) != 0;
        if !need_r && !need_w {
            if let Some((ref ov, gen)) = *spec.override_pso.read().unwrap() {
                return Ok((PsoRef::Owned(ov.clone()), gen));
            }
            return Ok((PsoRef::Borrowed(&self.pso), 0));
        }
        let (eff_r, eff_w) = effective_tbuf_masks(
            spec.has_read,
            spec.has_write,
            spec.read_volatile,
            spec.write_volatile,
            cur_r,
            cur_w,
        );
        desc.setComputeFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
            &spec.lib,
            &self.shader,
            (eff_r, eff_w),
        )));
        let cache_key = mix_tbuf_cache_key(
            spec.base_cache_key,
            spec.has_read,
            spec.has_write,
            eff_r,
            eff_w,
        );
        let build_tok = lifecycle::begin_build();
        let (new_pso, build_meta) = pso_cache()?
            .compute_pipeline_with_meta(Some(cache_key), &desc)
            .map_err(|e| format!("compute pipeline (tbuf respec): {e}"))?;
        if let Some(wave) = spec.wave {
            wave.check(new_pso.threadExecutionWidth()).map_err(|e| e.to_string())?;
        }
        let next_gen = spec.spec_gen.load(Ordering::Relaxed).wrapping_add(1);
        let mut variant_key = spec.base_contrib.clone();
        variant_key.device_key = Some(cache_key);
        variant_key.variant.tbuf_read_mask = eff_r;
        variant_key.variant.tbuf_write_mask = eff_w;
        variant_key.variant.tbuf_spec_gen = next_gen;
        #[cfg(target_os = "macos")]
        crate::metal::dispatch_snapshot::record_variant(&variant_key);
        let new_cid = intern_pipeline_contributor(&variant_key);
        self.contrib_id.store(new_cid, Ordering::Release);
        lifecycle::finish_build(
            build_tok,
            self.uid,
            new_cid,
            variant_key,
            PipelineBuildReason::TbufRespec,
            build_meta,
        );
        let prev = spec.override_pso.write().unwrap().replace((new_pso.clone(), next_gen));
        if let Some((old, _)) = prev {
            spec.retired.lock().unwrap().push(old);
        }
        // Publish override -> spec_gen -> spec_read/write (Release) so any encoder that observes
        // !needs_tbuf_respec() (Acquire) is guaranteed to observe the incremented spec_gen.
        spec.has_override.store(true, Ordering::Release);
        spec.spec_gen.store(next_gen, Ordering::Release);
        spec.spec_read.store(eff_r, Ordering::Release);
        spec.spec_write.store(eff_w, Ordering::Release);
        log::debug!(
            target: "d3d",
            "re-specialized compute PSO {} (gen={next_gen}) for active sw typed-buffer masks (r={eff_r:#x}, w={eff_w:#x})",
            self.shader.function_name,
        );
        Ok((PsoRef::Owned(new_pso), next_gen))
    }

    pub fn new(rs: Arc<RootSignature>, dxil: &[u8], label: &str) -> Result<ComputePipeline, String> {
        Self::new_with_all_opts(rs, dxil, label, cs_pso_tg(), shader_immutable_opt())
    }

    pub fn new_with_opts(
        rs: Arc<RootSignature>,
        dxil: &[u8],
        label: &str,
        pin_tg: bool,
    ) -> Result<ComputePipeline, String> {
        Self::new_with_all_opts(rs, dxil, label, pin_tg, shader_immutable_opt())
    }

    pub fn new_with_all_opts(
        rs: Arc<RootSignature>,
        dxil: &[u8],
        label: &str,
        pin_tg: bool,
        immut_opt: bool,
    ) -> Result<ComputePipeline, String> {
        let rs_for_manifest = rs.clone();
        let mut out = Self::new_in_cache(pso_cache()?, rs, dxil, label, pin_tg, immut_opt)?;
        crate::metal::pso_manifest::note_compute(&rs_for_manifest, dxil, pin_tg, immut_opt);
        if crate::metal::linear::enabled() {
            out.linear = Some(LinearTrial::start(&out, dxil, pin_tg, immut_opt));
        }
        Ok(out)
    }

    pub(crate) fn configure_descriptor(
        desc: &MTL4ComputePipelineDescriptor,
        threadgroup: [u32; 3],
        pin_tg: bool,
        immut_opt: bool,
        sched: &ComputeSchedulingOpts,
    ) {
        if pin_tg {
            let total = (threadgroup[0] as usize)
                .saturating_mul(threadgroup[1] as usize)
                .saturating_mul(threadgroup[2] as usize);
            if total > 0 && total <= 1024 {
                desc.setMaxTotalThreadsPerThreadgroup(total);
                desc.setRequiredThreadsPerThreadgroup(MTLSize {
                    width: threadgroup[0] as usize,
                    height: threadgroup[1] as usize,
                    depth: threadgroup[2] as usize,
                });
                desc.setThreadGroupSizeIsMultipleOfThreadExecutionWidth(total.is_multiple_of(32));
            }
        }
        if immut_opt {
            apply_immutable_pipeline_options(desc);
            desc.setSupportBinaryLinking(false);
            desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
        }
        apply_compute_scheduling_options(desc, sched);
    }

    fn compute_base_cache_key(
        shader_key: u128,
        threadgroup: [u32; 3],
        pin_tg: bool,
        immut_opt: bool,
        sched: &ComputeSchedulingOpts,
    ) -> u128 {
        let mut base_cache_key = shader_key;
        if pin_tg {
            let total = (threadgroup[0] as usize)
                .saturating_mul(threadgroup[1] as usize)
                .saturating_mul(threadgroup[2] as usize);
            if total > 0 && total <= 1024 {
                base_cache_key ^= 0x5447_5f52_4551_5f31_u128;
            }
        }
        if immut_opt {
            base_cache_key ^= IMMUTABLE_OPT_KEY_SALT;
        }
        if sched.is_active() {
            base_cache_key ^= sched.cache_key_salt();
        }
        base_cache_key
    }

    fn compile_recipe(
        rs: &RootSignature,
        dxil: &[u8],
        pin_tg: bool,
        immut_opt: bool,
    ) -> Result<Arc<CompiledShader>, String> {
        let pipe = ShaderPipeline::global().map_err(|e| format!("shader pipeline: {e}"))?;
        let opts = CompileOptions::default();
        let req = CompileRequest::new(dxil, Some(rs), &opts).stage(ShaderStage::Compute);
        if pipe.policy() == CompilerPolicy::PreferNative {
            let key = crate::metal::pso_manifest::compute_recipe_key(rs, dxil, pin_tg, immut_opt);
            pipe.compile_compute(key, &req)
        } else {
            pipe.compile(&req)
        }.map_err(|e| format!("compute shader: {e}"))
    }

    /// Computes the exact `PipelineCache` compute key(s) for a portable compute recipe without
    /// creating any `MTLLibrary` or `MTLComputePipelineState`. Call inside `run_cache_only` to
    /// inspect coverage without invoking the shader converter.
    pub(crate) fn expected_cache_keys(
        rs: &RootSignature,
        dxil: &[u8],
        pin_tg: bool,
        immut_opt: bool,
    ) -> Result<Vec<u128>, String> {
        let shader = Self::compile_recipe(rs, dxil, pin_tg, immut_opt)?;
        let threadgroup = compute_threadgroup(&shader, dxil)?;
        let (has_tbuf_r, has_tbuf_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&shader.reflection);
        let (_, _, init_r, init_w) = initial_tbuf_spec_masks(rs, has_tbuf_r, has_tbuf_w);
        let sched = ComputeSchedulingOpts::from_env();
        let base_cache_key =
            Self::compute_base_cache_key(shader.key, threadgroup, pin_tg, immut_opt, &sched);
        let mut keys = vec![mix_tbuf_cache_key(base_cache_key, has_tbuf_r, has_tbuf_w, init_r, init_w)];
        if shader.producer == dxil_metal::ShaderProducer::NativeDxil
            && crate::metal::native::spec::tg_coalesce_enabled()
        {
            let axis_locked = crate::metal::native::axis::Pipeline::is_locked(dxil, rs, &shader)?;
            if !axis_locked {
                let has_native_spec = shader.reflection.function_constants.iter().any(|c| {
                    c.name == dxil_metal::native_dxil::PF_SPEC_FLAGS_FC_NAME
                        && c.ty == dxil_metal::native_dxil::PF_SPEC_FLAGS_MTL_TYPE
                });
                let tg_coalesce =
                    dxil_metal::native_dxil::TgCoalesce::from_reflection_json(&shader.reflection.json);
                if Self::coalesce_needs_variant(
                    tg_coalesce,
                    threadgroup,
                    has_native_spec,
                    pin_tg,
                    has_tbuf_r,
                    has_tbuf_w,
                ) {
                    keys.push(
                        base_cache_key
                            ^ Self::native_spec_cache_salt(dxil_metal::native_dxil::PF_SPEC_COALESCE_TG),
                    );
                }
            }
        }
        Ok(keys)
    }

    pub(crate) fn new_in_cache(
        cache: &PipelineCache,
        rs: Arc<RootSignature>,
        dxil: &[u8],
        label: &str,
        pin_tg: bool,
        immut_opt: bool,
    ) -> Result<ComputePipeline, String> {
        let shader = Self::compile_recipe(&rs, dxil, pin_tg, immut_opt)?;
        let threadgroup = compute_threadgroup(&shader, dxil)?;
        let summary = ShaderStageSummary::new(dxil, &shader, &rs);
        let (access, hk_profile) = summary.for_compute(dxil, &rs, &shader);
        let lib = library(&shader)?;
        let (has_tbuf_r, has_tbuf_w) = dxil_metal::air_tbuf::shader_tbuf_fc_flags(&shader.reflection);
        let (read_vol, write_vol, init_r, init_w) =
            initial_tbuf_spec_masks(&rs, has_tbuf_r, has_tbuf_w);
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
            &lib,
            &shader,
            (init_r, init_w),
        )));
        if !label.is_empty() {
            desc.setLabel(Some(&NSString::from_str(label)));
        } else if let Some(l) =
            crate::metal::gpucapture::pipeline_label(label, "cs", shader.key as u64)
        {
            desc.setLabel(Some(&NSString::from_str(&l)));
        }
        let sched = ComputeSchedulingOpts::from_env();
        Self::configure_descriptor(&desc, threadgroup, pin_tg, immut_opt, &sched);
        let sched_salt = sched.cache_key_salt();
        let base_cache_key =
            Self::compute_base_cache_key(shader.key, threadgroup, pin_tg, immut_opt, &sched);
        let cache_key =
            mix_tbuf_cache_key(base_cache_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
        let build_tok = lifecycle::begin_build();
        let (pso, build_meta) = cache
            .compute_pipeline_with_meta(Some(cache_key), &desc)
            .map_err(|e| format!("compute pipeline: {e}"))?;
        // Check the actual pipeline, including archive hits. The portable
        // library alone cannot establish the destination execution width.
        let wave = if shader.producer == dxil_metal::ShaderProducer::NativeDxil {
            let req = ComputeWaveRequirement::from_dxil(dxil).map_err(|e| e.to_string())?;
            req.check(pso.threadExecutionWidth()).map_err(|e| e.to_string())?;
            Some(req)
        } else {
            None
        };
        let uid = super::next_pso_uid();
        let portable_recipe_key =
            (passtiming::enabled() || lifecycle::enabled() || cfg!(test)).then(|| {
                crate::metal::pso_manifest::compute_recipe_key(&rs, dxil, pin_tg, immut_opt)
            });
        let stages = passtiming::StageArtifacts {
            cs: Some(&shader),
            ..Default::default()
        };
        let contrib_key = ContributorKey {
            shader_key: shader.key as u64,
            tag: None,
            pso_kind: "compute",
            pso_uid: uid,
            portable_recipe_key,
            base_device_key: Some(base_cache_key),
            device_key: Some(cache_key),
            stages: stages.keys(),
            stage_producers: stages.producers(),
            variant: PipelineVariantInputs {
                tbuf_has_read: has_tbuf_r,
                tbuf_has_write: has_tbuf_w,
                tbuf_read_volatile: read_vol,
                tbuf_write_volatile: write_vol,
                tbuf_read_mask: init_r,
                tbuf_write_mask: init_w,
                tbuf_spec_gen: 0,
                icb_enabled: !immut_opt,
                lazy_icb: false,
                pin_tg,
                threadgroup,
                immut_opt,
                pso_opt_v2: false,
                null_ps_elided: false,
                sched_salt,
            },
        };
        #[cfg(target_os = "macos")]
        crate::metal::dispatch_snapshot::record_pipeline(&contrib_key, &rs, dxil, sched);
        let contrib_id = intern_pipeline_contributor(&contrib_key);
        lifecycle::finish_build(
            build_tok,
            uid,
            contrib_id,
            contrib_key.clone(),
            PipelineBuildReason::Create,
            build_meta,
        );
        let axis = crate::metal::native::axis::Pipeline::new(dxil, &rs, &shader, &pso)?;
        let has_axis_guard =
            axis.as_ref().is_some_and(|a| a.proof.is_some() || a.stores.is_some() || a.tiles.is_some());
        // `axis::Pipeline::identifies` and `check_heap_pipeline` require the
        // original unspecialized PSO / threadgroup size (`tbuf_spec.is_none()`).
        let axis_locked = has_axis_guard || axis.as_ref().is_some_and(|a| a.heap_directory);
        let has_native_spec = !axis_locked
            && shader.reflection.function_constants.iter().any(|c| {
                c.name == dxil_metal::native_dxil::PF_SPEC_FLAGS_FC_NAME
                    && c.ty == dxil_metal::native_dxil::PF_SPEC_FLAGS_MTL_TYPE
            });
        let tg_coalesce = if !axis_locked && shader.producer == dxil_metal::ShaderProducer::NativeDxil {
            dxil_metal::native_dxil::TgCoalesce::from_reflection_json(&shader.reflection.json)
        } else {
            dxil_metal::native_dxil::TgCoalesce::None
        };
        let can_specialize_flags = has_native_spec && !has_tbuf_r && !has_tbuf_w;
        let direct_wrapper_flags = if can_specialize_flags {
            crate::metal::native::policy::direct_wrapper_spec_flags(&shader)
        } else {
            0
        };
        let admission_mode = crate::metal::native::AdmissionMode::active();
        let init_admission = crate::metal::native::policy::initial_compute_admission(
            admission_mode,
            &shader,
            has_axis_guard,
            can_specialize_flags,
        );
        let recheck_on_compute_proj =
            admission_mode == crate::metal::native::AdmissionMode::Auto
                && crate::metal::native::policy::has_projection_candidate_shader(&shader);
        let is_compat = crate::metal::native::policy::is_compat_compute_shader(&shader);
        let has_heap_rows = crate::metal::native::axis::has_heap_rows(&shader);
        let tbuf_spec = (needs_tbuf_spec_tracker(has_tbuf_r, has_tbuf_w, read_vol, write_vol)
            || has_native_spec
            || (is_compat && !axis_locked && axis.is_none())
            || tg_coalesce != dxil_metal::native_dxil::TgCoalesce::None
            || init_admission != crate::metal::native::policy::ADMIT_ALWAYS)
            .then(|| {
                Arc::new(ComputeTbufSpec {
                    wave,
                    has_read: has_tbuf_r,
                    has_write: has_tbuf_w,
                    read_volatile: read_vol,
                    write_volatile: write_vol,
                    spec_read: AtomicU64::new(init_r),
                    spec_write: AtomicU64::new(init_w),
                    spec_gen: AtomicU64::new(0),
                    has_override: AtomicBool::new(false),
                    base_cache_key,
                    base_contrib: contrib_key,
                    lib,
                    compile_mu: Mutex::new(desc),
                    override_pso: RwLock::new(None),
                    retired: Mutex::new(Vec::new()),
                    has_native_spec,
                    is_compat,
                    has_heap_rows,
                    tg_coalesce,
                    pin_tg,
                    admission_state: Arc::new(std::sync::atomic::AtomicU8::new(init_admission)),
                    recheck_on_compute_proj,
                    direct_wrapper_flags,
                    native_spec: RwLock::new(std::collections::HashMap::default()),
                })
            });
        let slot_plans = super::StageSlotPlans::from_access(&access);
        Ok(ComputePipeline {
            axis,
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            pso,
            rs,
            threadgroup,
            shader,
            access,
            slot_plans,
            hk_profile,
            tbuf_spec,
            linear: None,
        })
    }

    /// Test-only helper: build a real Metal 4 `ComputePipeline` from inline MSL
    /// without requiring `libmetalirconverter.dylib` on the test host.
    #[cfg(test)]
    pub(crate) fn new_test_msl(
        msl: &str,
        fn_name: &str,
        threadgroup: [u32; 3],
        label: &str,
    ) -> Result<Self, String> {
        use dxil_metal::root_signature::{RootSignatureDesc, RootSignatureVersion};
        use dxil_metal::{ShaderReflection, ShaderStage, StageInfo};

        let d = crate::metal::device().ok_or("no Metal 4 device")?;
        let lib = d
            .dev
            .newLibraryWithSource_options_error(&NSString::from_str(msl), None)
            .map_err(|e| format!("newLibraryWithSource({label}): {e}"))?;
        let pso = compute_pipeline_from_function(&lib, fn_name)?;
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: Vec::new(),
            static_samplers: Vec::new(),
            flags: 0,
        });
        let synth_key = dxil_metal::hash::hash128(
            format!("test-msl-cs:{label}:{fn_name}:{msl}").as_bytes(),
        );
        let shader = Arc::new(CompiledShader {
            producer: dxil_metal::ShaderProducer::Msc,
            native_bindings: None,
            metallib: Vec::new(),
            function_name: fn_name.to_string(),
            stage: ShaderStage::Compute,
            reflection: ShaderReflection {
                stage: ShaderStage::Compute,
                function_name: fn_name.to_string(),
                resources: Vec::new(),
                needs_function_constants: false,
                function_constants: Vec::new(),
                info: StageInfo::Compute { threadgroup_size: threadgroup },
                json: String::new(),
            },
            key: synth_key,
        });
        let uid = super::next_pso_uid();
        let contrib_key = ContributorKey {
            shader_key: synth_key as u64,
            tag: None,
            pso_kind: "compute",
            pso_uid: uid,
            portable_recipe_key: None,
            base_device_key: Some(synth_key),
            device_key: Some(synth_key),
            stages: passtiming::PipelineStageKeys { cs: Some(synth_key), ..Default::default() },
            stage_producers: Default::default(),
            variant: PipelineVariantInputs { threadgroup, ..Default::default() },
        };
        let contrib_id = passtiming::intern_contributor(contrib_key);
        let access = ComputeAccess::opaque();
        let slot_plans = super::StageSlotPlans::from_access(&access);
        Ok(ComputePipeline {
            axis: None,
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            pso,
            rs,
            threadgroup,
            shader,
            access,
            slot_plans,
            hk_profile: HandleKindProfile::OPAQUE,
            tbuf_spec: None,
            linear: None,
        })
    }

    /// Test-only helper: build a real Metal 4 `ComputePipeline` from a pre-compiled
    /// `CompiledShader` (e.g. rewritten by `dxil_metal::air_tbuf`) with full function-constant
    /// specialization and lazy re-specialization support.
    #[cfg(test)]
    pub(crate) fn new_test_from_shader(
        shader: Arc<CompiledShader>,
        threadgroup: [u32; 3],
        label: &str,
    ) -> Result<Self, String> {
        use dxil_metal::root_signature::{RootSignatureDesc, RootSignatureVersion};

        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: Vec::new(),
            static_samplers: Vec::new(),
            flags: 0,
        });
        Self::new_test_from_shader_with_rs(rs, shader, threadgroup, label)
    }

    #[cfg(test)]
    pub(crate) fn new_test_from_shader_with_rs(
        rs: Arc<RootSignature>,
        shader: Arc<CompiledShader>,
        threadgroup: [u32; 3],
        label: &str,
    ) -> Result<Self, String> {
        let lib = library(&shader)?;
        let (has_tbuf_r, has_tbuf_w) =
            dxil_metal::air_tbuf::shader_tbuf_fc_flags(&shader.reflection);
        let (read_vol, write_vol, init_r, init_w) =
            initial_tbuf_spec_masks(&rs, has_tbuf_r, has_tbuf_w);
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&shader_function_descriptor_with_tbuf(
            &lib,
            &shader,
            (init_r, init_w),
        )));
        if !label.is_empty() {
            desc.setLabel(Some(&NSString::from_str(label)));
        }
        let base_cache_key = shader.key;
        let cache_key =
            mix_tbuf_cache_key(base_cache_key, has_tbuf_r, has_tbuf_w, init_r, init_w);
        let build_tok = lifecycle::begin_build();
        let (pso, build_meta) = pso_cache()?
            .compute_pipeline_with_meta(Some(cache_key), &desc)
            .map_err(|e| format!("compute pipeline ({label}): {e}"))?;
        let uid = super::next_pso_uid();
        let stages = passtiming::StageArtifacts {
            cs: Some(&shader),
            ..Default::default()
        };
        let contrib_key = ContributorKey {
            shader_key: shader.key as u64,
            tag: None,
            pso_kind: "compute",
            pso_uid: uid,
            portable_recipe_key: None,
            base_device_key: Some(base_cache_key),
            device_key: Some(cache_key),
            stages: stages.keys(),
            stage_producers: stages.producers(),
            variant: PipelineVariantInputs {
                tbuf_has_read: has_tbuf_r,
                tbuf_has_write: has_tbuf_w,
                tbuf_read_volatile: read_vol,
                tbuf_write_volatile: write_vol,
                tbuf_read_mask: init_r,
                tbuf_write_mask: init_w,
                tbuf_spec_gen: 0,
                threadgroup,
                ..Default::default()
            },
        };
        let contrib_id = intern_pipeline_contributor(&contrib_key);
        lifecycle::finish_build(
            build_tok,
            uid,
            contrib_id,
            contrib_key.clone(),
            PipelineBuildReason::Create,
            build_meta,
        );
        let has_native_spec = shader.reflection.function_constants.iter().any(|c| {
            c.name == dxil_metal::native_dxil::PF_SPEC_FLAGS_FC_NAME
                && c.ty == dxil_metal::native_dxil::PF_SPEC_FLAGS_MTL_TYPE
        });
        let tbuf_spec = (needs_tbuf_spec_tracker(has_tbuf_r, has_tbuf_w, read_vol, write_vol)
            || has_native_spec)
            .then(|| {
                Arc::new(ComputeTbufSpec {
                    wave: None,
                    has_read: has_tbuf_r,
                    has_write: has_tbuf_w,
                    read_volatile: read_vol,
                    write_volatile: write_vol,
                    spec_read: AtomicU64::new(init_r),
                    spec_write: AtomicU64::new(init_w),
                    spec_gen: AtomicU64::new(0),
                    has_override: AtomicBool::new(false),
                    base_cache_key,
                    base_contrib: contrib_key,
                    lib,
                    compile_mu: Mutex::new(desc),
                    override_pso: RwLock::new(None),
                    retired: Mutex::new(Vec::new()),
                    has_native_spec,
                    is_compat: false,
                    has_heap_rows: false,
                    tg_coalesce: dxil_metal::native_dxil::TgCoalesce::None,
                    pin_tg: false,
                    admission_state: Arc::new(std::sync::atomic::AtomicU8::new(
                        crate::metal::native::policy::ADMIT_ALWAYS,
                    )),
                    recheck_on_compute_proj: false,
                    direct_wrapper_flags: 0,
                    native_spec: RwLock::new(std::collections::HashMap::default()),
                })
            });
        let access = ComputeAccess::opaque();
        let slot_plans = super::StageSlotPlans::from_access(&access);
        Ok(ComputePipeline {
            axis: None,
            uid,
            contrib_id: AtomicU32::new(contrib_id),
            pso,
            rs,
            threadgroup,
            shader,
            access,
            slot_plans,
            hk_profile: HandleKindProfile::OPAQUE,
            tbuf_spec,
            linear: None,
        })
    }
}
