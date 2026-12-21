//! Dynamic native descriptor-admission policy and one-time hardware capability
//! probing for `Profile::Compat` pipelines.
//!
//! `Profile::Strict` (the default) and `Profile::DebugFaults` always retain
//! full submission-time admission, fail-closed validation, and fault reports.
//! Under `Profile::Compat` (or `PORT_NATIVE_ADMISSION=off`), unguarded compute
//! pipelines that do not require sibling view projection bypass per-dispatch
//! admission and share the MSC exact-bind compute path, while `CommandList::begin`
//! continues reserving `MTLTextureViewPool` headroom.

use super::{array_uav, cube, slice};
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{self as nd, ResourceAccess, ResourceKind},
    CompiledShader, ShaderProducer, ShaderStage,
};
#[cfg(target_os = "macos")]
use dxil_metal::DescriptorRangeType as Class;
use objc2_metal::{MTLCompileOptions, MTLDevice};
#[cfg(target_os = "macos")]
use objc2_metal::MTLTextureType;
use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Once, OnceLock,
};

/// Monotonic latch set once any admitted compute group performs a descriptor
/// table or line-heap view projection. Lets `AdmissionMode::Auto` promote
/// projection-candidate compute pipelines after one probe on games with
/// matching view dimensions while immediately re-enabling admission on games
/// that bind mismatched views (e.g. cube↔cube-array, 2D↔array, slice→2D) on
/// later dispatches.
static SAW_COMPUTE_PROJECTION: AtomicBool = AtomicBool::new(false);

#[inline(always)]
pub(crate) fn saw_compute_projection() -> bool {
    SAW_COMPUTE_PROJECTION.load(Ordering::Relaxed)
}

#[inline]
pub(super) fn note_compute_projection() {
    if !SAW_COMPUTE_PROJECTION.swap(true, Ordering::Relaxed) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            log::info!(
                target: "d3d",
                "native admission: observed compute view projection; keeping projection-candidate compute pipelines admitted under Auto"
            );
        });
    }
}

#[cfg(test)]
pub(crate) fn reset_compute_projection_for_test() {
    SAW_COMPUTE_PROJECTION.store(false, Ordering::SeqCst);
}

/// Always run full native descriptor admission and root-wrapper handling.
pub(crate) const ADMIT_ALWAYS: u8 = 0;
/// Bypass native admission on direct compute dispatch and use the MSC exact-bind path.
pub(crate) const DIRECT_ALWAYS: u8 = 1;
/// Run full native admission on the first submission to observe whether any
/// sibling view projection activates; promote to [`DIRECT_ALWAYS`] if none does,
/// or lock to [`ADMIT_ALWAYS`] otherwise.
pub(crate) const PROBE_FIRST: u8 = 2;

/// Controls whether native DXIL pipelines run submission-time admission.
/// Configured via `PORT_NATIVE_ADMISSION` (`auto` default, `1`/`on`/`strict`,
/// `compute`/`cs`, or `0`/`off`/`none`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionMode {
    /// Strict/debug-faults/DXBC always admit; `Profile::Compat` pipelines
    /// without hard guards or active wrappers/projections bypass admission
    /// automatically after a one-time first-submission probe (and re-enable
    /// admission for compute projection candidates if any compute table
    /// projection is later observed).
    Auto,
    /// Always run full native admission for every native shader.
    Strict,
    /// Keep native admission on compute shaders that may require cross-dimension
    /// view projection, wrapper/index guards, or non-compat/DXBC admission,
    /// while bypassing unguarded `Profile::Compat` compute, graphics, and mesh
    /// pipelines.
    Compute,
    /// Bypass native admission for every native shader that has no hard guard
    /// requirements or unspecialized `PFMips`/`PFInactive` wrappers.
    Off,
}

impl AdmissionMode {
    /// Parse a `PORT_NATIVE_ADMISSION` value. Unknown values return `None` so
    /// callers fail closed to [`Self::Strict`].
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "1" | "on" | "true" | "yes" | "strict" => Some(Self::Strict),
            "compute" | "cs" => Some(Self::Compute),
            "0" | "off" | "false" | "no" | "none" => Some(Self::Off),
            _ => None,
        }
    }

    /// Cached process-wide `PORT_NATIVE_ADMISSION` mode (default [`Self::Auto`]).
    #[inline]
    pub fn active() -> Self {
        static MODE: OnceLock<AdmissionMode> = OnceLock::new();
        *MODE.get_or_init(|| match std::env::var("PORT_NATIVE_ADMISSION") {
            Err(std::env::VarError::NotPresent) => Self::Auto,
            Ok(raw) => Self::parse(&raw).unwrap_or_else(|| {
                log::warn!(
                    target: "d3d",
                    "unknown PORT_NATIVE_ADMISSION {raw:?}; defaulting to strict admission"
                );
                Self::Strict
            }),
            Err(_) => {
                log::warn!(
                    target: "d3d",
                    "non-UTF-8 PORT_NATIVE_ADMISSION; defaulting to strict admission"
                );
                Self::Strict
            }
        })
    }
}

/// Hardware capabilities probed once during `Device` initialization (at game
/// launch, not during offline porting) to size runtime dispatch policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeHardwareCaps {
    pub apple_gpu_family: u32,
    /// Physical GPU core count (`0` when unavailable, e.g. iOS sandbox).
    pub gpu_core_count: u32,
    /// True when the active Metal runtime compiled a minimal MSL 4.1 probe
    /// with `MTLFloatingPointConversionRoundingModeTowardZero`.
    pub metal41_rtz_fp: bool,
    /// True on `Apple10`+ when `MTLTextureViewDescriptor` exposes `setMinLOD:`.
    pub view_min_lod: bool,
    /// True on `Apple10`+ (read-only `RGB32` texture-buffer SRVs).
    pub rgb32_tbuf: bool,
    /// True when Metal Shader Validation is active on the device.
    pub shader_validation: bool,
    /// Target minimum remaining physical threadgroups after TG coalescing,
    /// scaled to the GPU's width.
    pub min_phys_groups: u64,
}

/// Compute the default minimum physical threadgroup floor for TG coalescing
/// from GPU core count (or working-set heuristic when core count is `0`).
pub(crate) fn min_phys_groups_for_hardware(
    gpu_core_count: u32,
    recommended_working_set: u64,
    is_ios: bool,
) -> u64 {
    if gpu_core_count > 0 {
        // Keep roughly >= 2 physical threadgroups per GPU core (clamped to
        // [32, 128]) so small GPUs still coalesce medium dispatches while wide
        // GPUs (e.g. 80-core Ultra) avoid under-filling.
        return (u64::from(gpu_core_count).saturating_mul(2))
            .next_power_of_two()
            .clamp(32, 128);
    }
    if is_ios {
        const GIB: u64 = 1024 * 1024 * 1024;
        if recommended_working_set <= 6 * GIB {
            32
        } else if recommended_working_set <= 16 * GIB {
            64
        } else {
            128
        }
    } else {
        128
    }
}

/// Probe Metal 4.1 RTZ compilation and hardware view `minLOD` once on device init.
/// Skips MSL source compilation when `dxil_metal::cache::source_compilation_disabled()`.
pub(in crate::metal) fn probe_hardware_caps(
    dev: &crate::metal::device::MtlDevice,
    apple_gpu_family: u32,
    gpu_core_count: u32,
    recommended_working_set: u64,
    shader_validation: bool,
) -> NativeHardwareCaps {
    let apple10 = apple_gpu_family >= 10;
    let metal41_rtz_fp = if dxil_metal::cache::source_compilation_disabled() {
        false
    } else {
        probe_metal41_rtz_fp(dev)
    };
    let view_min_lod = apple10 && probe_view_min_lod_selector();
    let min_phys_groups =
        min_phys_groups_for_hardware(gpu_core_count, recommended_working_set, cfg!(target_os = "ios"));
    NativeHardwareCaps {
        apple_gpu_family,
        gpu_core_count,
        metal41_rtz_fp,
        view_min_lod,
        rgb32_tbuf: apple10,
        shader_validation,
        min_phys_groups,
    }
}

fn probe_metal41_rtz_fp(dev: &crate::metal::device::MtlDevice) -> bool {
    let opts = MTLCompileOptions::new();
    let has_sel: objc2::runtime::Bool = unsafe {
        objc2::msg_send![
            &*opts,
            respondsToSelector: objc2::sel!(setFloatingPointConversionRoundingMode:)
        ]
    };
    if !has_sel.as_bool() {
        return false;
    }
    opts.setLanguageVersion(dxil_metal::pso_cache::LANGUAGE_VERSION_4_1);
    unsafe {
        let _: () = objc2::msg_send![&*opts, setFloatingPointConversionRoundingMode: 1isize];
    }
    let src = objc2_foundation::NSString::from_str(
        "#include <metal_stdlib>\nusing namespace metal;\nkernel void pf_rtz_probe(device half* o [[buffer(0)]], constant float* i [[buffer(1)]]) { o[0] = half(i[0]); }\n",
    );
    dev.newLibraryWithSource_options_error(&src, Some(&opts)).is_ok()
}

fn probe_view_min_lod_selector() -> bool {
    objc2::runtime::AnyClass::get(c"MTLTextureViewDescriptor").is_some_and(|cls| {
        let ok: objc2::runtime::Bool =
            unsafe { objc2::msg_send![cls, instancesRespondToSelector: objc2::sel!(setMinLOD:)] };
        ok.as_bool()
    })
}

/// True when `shader` is a `NativeDxil` or `NativeDxbc` shader built with
/// `Profile::Compat` (not `Profile::Strict` or `Profile::DebugFaults`).
#[inline]
pub(crate) fn is_compat_native_shader(shader: &CompiledShader) -> bool {
    matches!(
        shader.producer,
        ShaderProducer::NativeDxil | ShaderProducer::NativeDxbc
    ) && nd::is_compat_reflection_json(&shader.reflection.json)
}

/// True when `shader` is a `NativeDxil` compute shader built with `Profile::Compat`
/// (not `Profile::Strict`, `Profile::DebugFaults`, or `NativeDxbc`).
#[inline]
pub(crate) fn is_compat_compute_shader(shader: &CompiledShader) -> bool {
    shader.stage == ShaderStage::Compute && is_compat_native_shader(shader)
}

#[inline]
fn has_hard_guards(access: &[ResourceAccess], has_axis_guard: bool) -> bool {
    // Descriptor-table `guarded_index()` and ordinary `indexed_draw` entries
    // check `MARKER`/`TAG` and fall straight through to raw `PFTable` slots
    // (or `pf_dense_page`) when given an untagged root buffer. Raster-ordered
    // (`PFOrderedRoot`) bindings share the raw root buffer and wire
    // `ordered_native_va()` / `sync_fragment_rov_table()` independently of
    // admission. Direct-heap (`guarded_heap()`) entries and
    // `experimental-prepared-gradients` sparse fragments dereference
    // `PFIndexedDispatch*` unconditionally and remain hard-guarded.
    has_axis_guard
        || access.iter().any(|a| {
            a.guarded_heap()
                || (cfg!(feature = "experimental-prepared-gradients")
                    && a.indexed_draw.is_some())
                || a.kind == ResourceKind::AccelerationStructure
        })
}

#[inline]
fn wrapper_guards(access: &[ResourceAccess]) -> (bool, bool) {
    let mut mip = false;
    let mut inactive = false;
    for a in access {
        mip |= a.mip_guard.is_some();
        inactive |= a.inactive.is_some();
    }
    (mip, inactive)
}

#[cfg(any(target_os = "macos", test))]
#[inline]
fn wrappers_compiled_out(has_mip: bool, has_inactive: bool, spec_flags: u32) -> bool {
    if !has_mip && !has_inactive {
        return true;
    }
    (spec_flags & nd::PF_SPEC_DIRECT_ROOT) != 0
        && (!has_mip || (spec_flags & nd::PF_SPEC_NO_MIP_PROJECT) != 0)
        && (!has_inactive || (spec_flags & nd::PF_SPEC_NO_INACTIVE) != 0)
}

fn has_projection_candidate(access: &[ResourceAccess]) -> bool {
    access.iter().any(|a| {
        array_uav::fixed(a)
            || cube::sampled(a)
            || cube::array_sampled(a)
            || slice::fixed_read(a)
            || !a.heap_lod_samplers.is_empty()
    })
}

pub(crate) fn has_projection_candidate_shader(shader: &CompiledShader) -> bool {
    matches!(
        &shader.native_bindings,
        Some(NativeBindings::Dxil(access)) if has_projection_candidate(access)
    )
}

/// Specialization bits required to compile out `PFMips` / `PFInactive` wrapper
/// prologues when binding the raw root buffer directly on a bypassed compute
/// dispatch (`0` when the shader declares neither wrapper).
pub(crate) fn direct_wrapper_spec_flags(shader: &CompiledShader) -> u32 {
    let Some(NativeBindings::Dxil(access)) = &shader.native_bindings else {
        return 0;
    };
    let (has_mip, has_inactive) = wrapper_guards(access);
    let mut flags = 0u32;
    if has_mip {
        flags |= nd::PF_SPEC_DIRECT_ROOT | nd::PF_SPEC_NO_MIP_PROJECT;
    }
    if has_inactive {
        flags |= nd::PF_SPEC_DIRECT_ROOT | super::spec::ALL_NO_INACTIVE;
    }
    flags
}

/// Choose the initial admission state for a live `ComputePipeline` at compile time.
///
/// `can_specialize_flags` must be `true` only when `specialize_flags` will actually
/// apply `pf_spec_flags` (i.e. `has_native_spec && !has_tbuf_r && !has_tbuf_w`);
/// shaders with `mip_guard` or `inactive` wrappers stay `ADMIT_ALWAYS` without it
/// so the shader never reads a wrapper marker past the raw root buffer.
pub(crate) fn initial_compute_admission(
    mode: AdmissionMode,
    shader: &CompiledShader,
    has_axis_guard: bool,
    can_specialize_flags: bool,
) -> u8 {
    if !shader.producer.is_native() || mode == AdmissionMode::Strict {
        return ADMIT_ALWAYS;
    }
    if matches!(mode, AdmissionMode::Auto | AdmissionMode::Compute)
        && !is_compat_compute_shader(shader)
    {
        return ADMIT_ALWAYS;
    }
    let access = match &shader.native_bindings {
        Some(NativeBindings::Dxil(access)) => access,
        Some(NativeBindings::Dxbc(bindings)) if !has_axis_guard && mode != AdmissionMode::Compute => {
            if bindings.iter().any(|b| b.counter || b.atomic || b.comparison) {
                return ADMIT_ALWAYS;
            }
            return DIRECT_ALWAYS;
        }
        _ => return ADMIT_ALWAYS,
    };
    if has_hard_guards(access, has_axis_guard) {
        return ADMIT_ALWAYS;
    }
    let (has_mip, has_inactive) = wrapper_guards(access);
    let proj = has_projection_candidate(access);
    if mode == AdmissionMode::Compute && proj {
        return ADMIT_ALWAYS;
    }
    // Under `Auto`, probe projection-candidate compute pipelines once while no
    // compute table projection has been observed; once any compute group uses a
    // projection, pin projection candidates to `ADMIT_ALWAYS` so later
    // dispatches that bind mismatched views still receive projection.
    let pin_proj = mode == AdmissionMode::Auto && proj && saw_compute_projection();
    if has_mip || has_inactive {
        if !can_specialize_flags || pin_proj {
            return ADMIT_ALWAYS;
        }
        return if mode == AdmissionMode::Off { DIRECT_ALWAYS } else { PROBE_FIRST };
    }
    if mode == AdmissionMode::Off {
        DIRECT_ALWAYS
    } else if pin_proj {
        ADMIT_ALWAYS
    } else if proj || access.iter().any(|a| a.guarded_index()) {
        PROBE_FIRST
    } else {
        DIRECT_ALWAYS
    }
}

/// Choose the initial admission state for a live `GraphicsPipeline` or
/// `MeshPipeline` at compile time.
///
/// Mixed native/MSC pipelines, strict/debug-faults stages, hard-guarded stages,
/// and pipelines with pipeline-level guards (`view_lod`, GS/tess emulation,
/// fragment visibility/filters) stay `ADMIT_ALWAYS`. ROV/ordered-route draws
/// wire `ordered_native_va()` and `sync_fragment_rov_table()` unconditionally.
/// Under `AdmissionMode::Auto`, pipelines touching candidate projections or
/// texture descriptor tables start in `PROBE_FIRST` so any view projection or
/// RTV-feedback `draw_copy` is observed on the first draw before promoting.
pub(crate) fn initial_graphics_admission<'a>(
    mode: AdmissionMode,
    stages: impl IntoIterator<Item = &'a CompiledShader>,
    has_pipeline_guards: bool,
) -> u8 {
    if mode == AdmissionMode::Strict || has_pipeline_guards {
        return ADMIT_ALWAYS;
    }
    let mut any_native = false;
    let mut needs_probe = false;
    for stage in stages {
        if !stage.producer.is_native() {
            return ADMIT_ALWAYS;
        }
        any_native = true;
        if matches!(mode, AdmissionMode::Auto | AdmissionMode::Compute)
            && !is_compat_native_shader(stage)
        {
            return ADMIT_ALWAYS;
        }
        match &stage.native_bindings {
            Some(NativeBindings::Dxil(access)) => {
                if has_hard_guards(access, false) {
                    return ADMIT_ALWAYS;
                }
                let (has_mip, has_inactive) = wrapper_guards(access);
                if has_mip || has_inactive {
                    return ADMIT_ALWAYS;
                }
                needs_probe |= has_projection_candidate(access)
                    || access.iter().any(|a| {
                        a.guarded_index()
                            || a.indexed_draw.is_some()
                            || (a.index_value.is_none()
                                && matches!(a.binding, nd::Binding::Table { .. })
                                && a.kind.texture_component().is_some())
                    });
            }
            Some(NativeBindings::Dxbc(bindings)) => {
                use dxil_metal::native_dxbc::{Location, Resource};
                if bindings.iter().any(|b| b.counter || b.atomic || b.comparison) {
                    return ADMIT_ALWAYS;
                }
                needs_probe |= bindings.iter().any(|b| {
                    matches!(b.location, Location::Table { .. })
                        && matches!(
                            b.resource,
                            Resource::Texture2D(_)
                                | Resource::Texture2DArray(_)
                                | Resource::TextureCube(_)
                        )
                });
            }
            _ => return ADMIT_ALWAYS,
        }
    }
    if !any_native {
        return ADMIT_ALWAYS;
    }
    if matches!(mode, AdmissionMode::Off | AdmissionMode::Compute) || !needs_probe {
        DIRECT_ALWAYS
    } else {
        PROBE_FIRST
    }
}

/// Map a DXIL texture `ResourceKind` to its expected `MTLTextureType`.
#[cfg(target_os = "macos")]
pub(crate) fn expected_mtl_texture_type(kind: ResourceKind) -> Option<MTLTextureType> {
    Some(match kind {
        // Native DXIL lowers 1D and 1D-array views to height-one 2D / 2D-array views.
        ResourceKind::Texture1d { .. } | ResourceKind::Texture2d { .. } => MTLTextureType::Type2D,
        ResourceKind::Texture1dArray { .. } | ResourceKind::Texture2dArray { .. } => {
            MTLTextureType::Type2DArray
        }
        ResourceKind::Texture3d { .. } => MTLTextureType::Type3D,
        ResourceKind::TextureCube { .. } => MTLTextureType::TypeCube,
        ResourceKind::TextureCubeArray { .. } => MTLTextureType::TypeCubeArray,
        ResourceKind::TypedBuffer { .. }
        | ResourceKind::Raw
        | ResourceKind::Structured { .. }
        | ResourceKind::ConstantBuffer { .. }
        | ResourceKind::Sampler
        | ResourceKind::AccelerationStructure => return None,
    })
}

/// True when a snapshot replay of `shader` must run `record_native` + `admit`
/// under `mode`, honoring exact `spec_flags` and captured texture-type matches.
#[cfg(target_os = "macos")]
pub(crate) fn snapshot_needs_admission(
    mode: AdmissionMode,
    shader: &CompiledShader,
    has_axis_guard: bool,
    spec_flags: u32,
    needs_projection: bool,
) -> bool {
    if !shader.producer.is_native()
        || matches!(mode, AdmissionMode::Strict | AdmissionMode::Compute)
    {
        return true;
    }
    if mode == AdmissionMode::Auto && !is_compat_compute_shader(shader) {
        return true;
    }
    let Some(NativeBindings::Dxil(access)) = &shader.native_bindings else {
        return true;
    };
    if has_hard_guards(access, has_axis_guard) {
        return true;
    }
    let (has_mip, has_inactive) = wrapper_guards(access);
    if !wrappers_compiled_out(has_mip, has_inactive, spec_flags) {
        return true;
    }
    if mode == AdmissionMode::Auto && needs_projection {
        return true;
    }
    // `heap_lod_samplers` projections rewrite relative minLOD unless proven zero.
    if access.iter().any(|a| !a.heap_lod_samplers.is_empty())
        && (spec_flags & nd::PF_SPEC_ZERO_MIN_LOD) == 0
    {
        return true;
    }
    false
}

/// True when an optional `array_uav` descriptor slot is a null entry (kept on
/// admission so null-array checks match `validate.rs`).
#[cfg(target_os = "macos")]
#[inline]
pub(crate) fn is_array_uav_access(a: &ResourceAccess) -> bool {
    a.class == Class::Uav && array_uav::fixed(a)
}

/// Resolve a live first-dispatch probe once admission completes cleanly.
/// If any in-flight probe (recorded while in `PROBE_FIRST`) observes a real
/// projection, lock to `ADMIT_ALWAYS` even if an earlier probe had promoted.
#[inline]
pub(super) fn resolve_probe(probe: &AtomicU8, used_projection: bool) {
    if used_projection {
        probe.store(ADMIT_ALWAYS, Ordering::Release);
    } else {
        let _ = probe.compare_exchange(
            PROBE_FIRST,
            DIRECT_ALWAYS,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_mode_parses_and_fails_closed() {
        assert_eq!(AdmissionMode::parse(""), Some(AdmissionMode::Auto));
        assert_eq!(AdmissionMode::parse("auto"), Some(AdmissionMode::Auto));
        assert_eq!(AdmissionMode::parse(" AUTO "), Some(AdmissionMode::Auto));
        assert_eq!(AdmissionMode::parse("1"), Some(AdmissionMode::Strict));
        assert_eq!(AdmissionMode::parse("on"), Some(AdmissionMode::Strict));
        assert_eq!(AdmissionMode::parse("strict"), Some(AdmissionMode::Strict));
        assert_eq!(AdmissionMode::parse("compute"), Some(AdmissionMode::Compute));
        assert_eq!(AdmissionMode::parse("cs"), Some(AdmissionMode::Compute));
        assert_eq!(AdmissionMode::parse("0"), Some(AdmissionMode::Off));
        assert_eq!(AdmissionMode::parse("off"), Some(AdmissionMode::Off));
        assert_eq!(AdmissionMode::parse("none"), Some(AdmissionMode::Off));
        assert_eq!(AdmissionMode::parse("bogus"), None);
    }

    #[test]
    fn min_phys_groups_scales_with_gpu_width() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert_eq!(min_phys_groups_for_hardware(8, 16 * GIB, false), 32);
        assert_eq!(min_phys_groups_for_hardware(16, 24 * GIB, false), 32);
        assert_eq!(min_phys_groups_for_hardware(30, 36 * GIB, false), 64);
        assert_eq!(min_phys_groups_for_hardware(40, 64 * GIB, false), 128);
        assert_eq!(min_phys_groups_for_hardware(80, 192 * GIB, false), 128);
        assert_eq!(min_phys_groups_for_hardware(0, 16 * GIB, false), 128);
        assert_eq!(min_phys_groups_for_hardware(0, 5 * GIB, true), 32);
        assert_eq!(min_phys_groups_for_hardware(0, 8 * GIB, true), 64);
    }

    #[test]
    fn wrappers_require_direct_root_and_matching_no_bits() {
        assert!(wrappers_compiled_out(false, false, 0));
        assert!(!wrappers_compiled_out(true, false, nd::PF_SPEC_DIRECT_ROOT));
        assert!(!wrappers_compiled_out(true, false, nd::PF_SPEC_NO_MIP_PROJECT));
        assert!(wrappers_compiled_out(
            true,
            false,
            nd::PF_SPEC_DIRECT_ROOT | nd::PF_SPEC_NO_MIP_PROJECT
        ));
        assert!(!wrappers_compiled_out(
            true,
            true,
            nd::PF_SPEC_DIRECT_ROOT | nd::PF_SPEC_NO_MIP_PROJECT
        ));
        assert!(wrappers_compiled_out(
            true,
            true,
            nd::PF_SPEC_DIRECT_ROOT | nd::PF_SPEC_NO_MIP_PROJECT | nd::PF_SPEC_NO_INACTIVE
        ));
    }

    #[test]
    fn probe_transitions_once_from_probe_first() {
        let p = AtomicU8::new(PROBE_FIRST);
        resolve_probe(&p, false);
        assert_eq!(p.load(Ordering::Acquire), DIRECT_ALWAYS);
        // A second in-flight probe observing a projection demotes back to ADMIT_ALWAYS.
        resolve_probe(&p, true);
        assert_eq!(p.load(Ordering::Acquire), ADMIT_ALWAYS);
        resolve_probe(&p, false);
        assert_eq!(p.load(Ordering::Acquire), ADMIT_ALWAYS);

        let q = AtomicU8::new(PROBE_FIRST);
        resolve_probe(&q, true);
        assert_eq!(q.load(Ordering::Acquire), ADMIT_ALWAYS);
        resolve_probe(&q, false);
        assert_eq!(q.load(Ordering::Acquire), ADMIT_ALWAYS);
    }

    #[test]
    fn device_probe_reports_positive_cores_on_macos() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        assert_eq!(d.native_caps.apple_gpu_family, d.apple_gpu_family);
        assert_eq!(d.native_caps.gpu_core_count, d.gpu_core_count);
        assert!((32..=128).contains(&d.native_caps.min_phys_groups));
        #[cfg(target_os = "macos")]
        if d.apple_gpu_family >= 7 {
            assert!(d.gpu_core_count > 0, "expected AGX gpu-core-count on {}", d.name);
        }
    }

    #[test]
    fn initial_admission_respects_profile_mode_and_guards() {
        use dxil_metal::{ShaderReflection, StageInfo};
        let make_shader = |producer, json: &str, access| CompiledShader {
            producer,
            native_bindings: Some(NativeBindings::Dxil(access)),
            function_name: "port_compute".into(),
            stage: ShaderStage::Compute,
            reflection: ShaderReflection {
                stage: ShaderStage::Compute,
                function_name: "port_compute".into(),
                resources: vec![],
                needs_function_constants: !json.is_empty(),
                function_constants: vec![],
                info: StageInfo::Compute { threadgroup_size: [8, 8, 1] },
                json: json.into(),
            },
            metallib: vec![],
            key: 0,
        };
        let strict = make_shader(ShaderProducer::NativeDxil, "", vec![]);
        let compat = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![]);
        let dbg = make_shader(
            ShaderProducer::NativeDxil,
            "{\"tg_coalesce\":\"any1024\"}",
            vec![],
        );
        // Strict and DebugFaults always admit under Auto.
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &strict, false, true), ADMIT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &dbg, false, true), ADMIT_ALWAYS);
        // Compat with no guards/projections goes straight to DirectAlways under Auto.
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &compat, false, true), DIRECT_ALWAYS);
        // Explicit Strict keeps compute admitted; Compute bypasses unguarded
        // projection-free compat DXIL compute while keeping guarded/projection
        // candidates (checked below) and non-compat compute pinned.
        assert_eq!(initial_compute_admission(AdmissionMode::Strict, &compat, false, true), ADMIT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Compute, &compat, false, true), DIRECT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Compute, &strict, false, true), ADMIT_ALWAYS);
        // Axis guard or Off still preserves hard-guard admission.
        assert_eq!(initial_compute_admission(AdmissionMode::Off, &compat, true, true), ADMIT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Off, &strict, false, true), DIRECT_ALWAYS);
        assert_eq!(direct_wrapper_spec_flags(&compat), 0);

        // Graphics / mesh admission respects profile, pipeline guards, and mixed producers.
        let mut vs_compat = compat.clone();
        vs_compat.stage = ShaderStage::Vertex;
        vs_compat.reflection.stage = ShaderStage::Vertex;
        let mut ps_compat = compat.clone();
        ps_compat.stage = ShaderStage::Fragment;
        ps_compat.reflection.stage = ShaderStage::Fragment;
        let mut ps_strict = strict.clone();
        ps_strict.stage = ShaderStage::Fragment;
        ps_strict.reflection.stage = ShaderStage::Fragment;
        let mut ps_msc = ps_strict.clone();
        ps_msc.producer = ShaderProducer::Msc;
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_compat], false),
            DIRECT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_compat], true),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_strict], false),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_msc], false),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Strict, [&vs_compat, &ps_compat], false),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Off, [&vs_compat, &ps_strict], false),
            DIRECT_ALWAYS
        );

        let tex_table = |mip_guard, inactive| ResourceAccess {
            class: dxil_metal::DescriptorRangeType::Srv,
            space: 0,
            register: 0,
            kind: ResourceKind::Texture2d { component: 9 },
            binding: nd::Binding::Table { offset: 0, index: 0 },
            count: Some(1),
            index_value: None,
            root_index: None,
            flags: 0,
            nonuniform: false,
            read: true,
            sampled: true,
            texel_load: false,
            write: false,
            atomic: false,
            counter: false,
            globally_coherent: false,
            raster_ordered: false,
            comparison: false,
            zero_bias: false,
            sampler_lod: nd::SamplerLod::Unknown,
            instruction_clamp: None,
            mip_guard,
            inactive,
            guarded_raw: false,
            guarded_texture: false,
            indexed_draw: None,
            heap_lod_samplers: Box::new([]),
            fractional_lod: false,
            cube_samplers: None,
            packed_samplers: None,
            float16_filter: false,
        };
        let mip_access = tex_table(
            Some(nd::mip::Guard {
                sampler: nd::Binding::Table { offset: 8, index: 0 },
                level: nd::mip::Level::Fixed(0),
            }),
            None,
        );
        let mip_shader = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![mip_access]);
        assert_eq!(
            initial_compute_admission(AdmissionMode::Auto, &mip_shader, false, false),
            ADMIT_ALWAYS
        );
        reset_compute_projection_for_test();
        // Fixed 2D texture SRVs probe once under Auto until a compute table
        // projection is observed, after which Auto pins projection candidates.
        assert_eq!(
            initial_compute_admission(AdmissionMode::Auto, &mip_shader, false, true),
            PROBE_FIRST
        );
        let mut mip_3d = tex_table(
            Some(nd::mip::Guard {
                sampler: nd::Binding::Table { offset: 8, index: 0 },
                level: nd::mip::Level::Fixed(0),
            }),
            None,
        );
        mip_3d.kind = ResourceKind::Texture3d { component: 9 };
        let mip_3d_shader = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![mip_3d]);
        assert_eq!(
            initial_compute_admission(AdmissionMode::Auto, &mip_3d_shader, false, true),
            PROBE_FIRST
        );
        assert!(has_projection_candidate_shader(&mip_shader));
        assert!(!has_projection_candidate_shader(&mip_3d_shader));
        note_compute_projection();
        assert_eq!(
            initial_compute_admission(AdmissionMode::Auto, &mip_shader, false, true),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_compute_admission(AdmissionMode::Auto, &mip_3d_shader, false, true),
            PROBE_FIRST
        );
        assert_eq!(
            initial_compute_admission(AdmissionMode::Off, &mip_shader, false, true),
            DIRECT_ALWAYS
        );
        reset_compute_projection_for_test();
        assert_eq!(
            initial_compute_admission(AdmissionMode::Off, &mip_shader, false, true),
            DIRECT_ALWAYS
        );
        // Compute pins projection candidates even before any projection is
        // observed, probes non-projectable specializable wrappers and
        // guarded_index tables once, and bypasses pure non-projectable compat shaders.
        assert_eq!(
            initial_compute_admission(AdmissionMode::Compute, &mip_shader, false, true),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_compute_admission(AdmissionMode::Compute, &mip_3d_shader, false, false),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_compute_admission(AdmissionMode::Compute, &mip_3d_shader, false, true),
            PROBE_FIRST
        );
        let proj_only = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![tex_table(None, None)]);
        assert_eq!(
            initial_compute_admission(AdmissionMode::Compute, &proj_only, false, true),
            ADMIT_ALWAYS
        );
        let mut tex_3d = tex_table(None, None);
        tex_3d.kind = ResourceKind::Texture3d { component: 9 };
        let tex_3d_shader = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![tex_3d.clone()]);
        assert_eq!(
            initial_compute_admission(AdmissionMode::Compute, &tex_3d_shader, false, true),
            DIRECT_ALWAYS
        );
        let mut guarded_3d = tex_3d;
        guarded_3d.guarded_texture = true;
        let guarded_3d_shader = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![guarded_3d]);
        assert_eq!(
            initial_compute_admission(AdmissionMode::Compute, &guarded_3d_shader, false, true),
            PROBE_FIRST
        );
        assert_eq!(
            direct_wrapper_spec_flags(&mip_shader),
            nd::PF_SPEC_DIRECT_ROOT | nd::PF_SPEC_NO_MIP_PROJECT
        );

        let inact_access = tex_table(
            None,
            Some(nd::inactive::Guard {
                group: 0,
                offset: 16,
                index: 0,
                word: 0,
                predicate: nd::inactive::Predicate::Zero,
            }),
        );
        let inact_shader =
            make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![inact_access]);
        assert_eq!(
            initial_compute_admission(AdmissionMode::Auto, &inact_shader, false, false),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_compute_admission(AdmissionMode::Auto, &inact_shader, false, true),
            PROBE_FIRST
        );
        assert_eq!(
            direct_wrapper_spec_flags(&inact_shader),
            nd::PF_SPEC_DIRECT_ROOT | super::super::spec::ALL_NO_INACTIVE
        );

        let mut ps_tex = ps_compat.clone();
        ps_tex.native_bindings = Some(NativeBindings::Dxil(vec![tex_table(None, None)]));
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_tex], false),
            PROBE_FIRST
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Compute, [&vs_compat, &ps_tex], false),
            DIRECT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Compute, [&vs_compat, &ps_strict], false),
            ADMIT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Off, [&vs_compat, &ps_tex], false),
            DIRECT_ALWAYS
        );

        // Table-bound indexed SRV/raw accesses support untagged raw-root fallback:
        // probe once under Auto, bypass under Off, keep Admitted for Strict/heap.
        let mut idx_tbl = tex_table(None, None);
        idx_tbl.guarded_texture = true;
        idx_tbl.count = Some(64);
        let cs_idx = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![idx_tbl.clone()]);
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &cs_idx, false, true), PROBE_FIRST);
        assert_eq!(initial_compute_admission(AdmissionMode::Off, &cs_idx, false, true), DIRECT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Strict, &cs_idx, false, true), ADMIT_ALWAYS);
        let cs_idx_strict = make_shader(ShaderProducer::NativeDxil, "", vec![idx_tbl.clone()]);
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &cs_idx_strict, false, true), ADMIT_ALWAYS);

        let mut idx_heap = idx_tbl.clone();
        idx_heap.binding = nd::Binding::Heap { index: 0 };
        idx_heap.count = None;
        let cs_heap = make_shader(ShaderProducer::NativeDxil, "{\"compat\":true}", vec![idx_heap]);
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &cs_heap, false, true), ADMIT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Off, &cs_heap, false, true), ADMIT_ALWAYS);

        let mut idx_draw = idx_tbl;
        idx_draw.indexed_draw = Some(ShaderStage::Fragment);
        let mut ps_idx = ps_compat.clone();
        ps_idx.native_bindings = Some(NativeBindings::Dxil(vec![idx_draw]));
        let want_draw_auto = if cfg!(feature = "experimental-prepared-gradients") {
            ADMIT_ALWAYS
        } else {
            PROBE_FIRST
        };
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_idx], false),
            want_draw_auto
        );

        let mut rov = tex_table(None, None);
        rov.class = dxil_metal::DescriptorRangeType::Uav;
        rov.read = true;
        rov.write = true;
        rov.sampled = false;
        rov.raster_ordered = true;
        let mut ps_rov = ps_compat.clone();
        ps_rov.native_bindings = Some(NativeBindings::Dxil(vec![rov.clone()]));
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_rov], false),
            PROBE_FIRST
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Off, [&vs_compat, &ps_rov], false),
            DIRECT_ALWAYS
        );
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Strict, [&vs_compat, &ps_rov], false),
            ADMIT_ALWAYS
        );
        let mut ps_rov_strict = ps_strict.clone();
        ps_rov_strict.native_bindings = Some(NativeBindings::Dxil(vec![rov]));
        assert_eq!(
            initial_graphics_admission(AdmissionMode::Auto, [&vs_compat, &ps_rov_strict], false),
            ADMIT_ALWAYS
        );
    }
}
