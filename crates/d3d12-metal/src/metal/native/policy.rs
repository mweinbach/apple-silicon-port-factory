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
    atomic::{AtomicU8, Ordering},
    OnceLock,
};

/// Always run full native descriptor admission and root-wrapper handling.
pub(crate) const ADMIT_ALWAYS: u8 = 0;
/// Bypass native admission on direct compute dispatch and use the MSC exact-bind path.
pub(crate) const DIRECT_ALWAYS: u8 = 1;
/// Run full native admission on the first submission to observe whether any
/// sibling view projection activates; promote to [`DIRECT_ALWAYS`] if none does,
/// or lock to [`ADMIT_ALWAYS`] otherwise.
pub(crate) const PROBE_FIRST: u8 = 2;

/// Controls whether native DXIL compute dispatches run submission-time admission.
/// Configured via `PORT_NATIVE_ADMISSION` (`auto` default, `1`/`on`/`strict`, or
/// `0`/`off`/`none`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionMode {
    /// Strict/debug-faults/DXBC always admit; `Profile::Compat` pipelines
    /// without hard guards or active wrappers/projections bypass admission
    /// automatically (after a one-time first-dispatch projection probe on live
    /// pipelines).
    Auto,
    /// Always run full native admission for every native shader.
    Strict,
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

/// True when `shader` is a `NativeDxil` compute shader built with `Profile::Compat`
/// (not `Profile::Strict`, `Profile::DebugFaults`, or `NativeDxbc`).
#[inline]
pub(crate) fn is_compat_compute_shader(shader: &CompiledShader) -> bool {
    shader.producer == ShaderProducer::NativeDxil
        && shader.stage == ShaderStage::Compute
        && nd::is_compat_reflection_json(&shader.reflection.json)
}

#[inline]
fn has_hard_guards(access: &[ResourceAccess], has_axis_guard: bool) -> bool {
    has_axis_guard
        || access.iter().any(|a| {
            a.guarded_index()
                || a.guarded_heap()
                || a.indexed_draw.is_some()
                || a.raster_ordered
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

/// Choose the initial admission state for a live `ComputePipeline` at compile time.
pub(crate) fn initial_compute_admission(
    mode: AdmissionMode,
    shader: &CompiledShader,
    has_axis_guard: bool,
) -> u8 {
    if !shader.producer.is_native() || mode == AdmissionMode::Strict {
        return ADMIT_ALWAYS;
    }
    if mode == AdmissionMode::Auto && !is_compat_compute_shader(shader) {
        return ADMIT_ALWAYS;
    }
    let Some(NativeBindings::Dxil(access)) = &shader.native_bindings else {
        return ADMIT_ALWAYS;
    };
    if has_hard_guards(access, has_axis_guard) {
        return ADMIT_ALWAYS;
    }
    let (has_mip, has_inactive) = wrapper_guards(access);
    // Live `live_flags` does not yet prove `PF_SPEC_DIRECT_ROOT` for volatile
    // tables, so keep admission active whenever a `PFMips`/`PFInactive` wrapper
    // prologue is emitted to prevent OOB reads past the root buffer.
    if has_mip || has_inactive {
        return ADMIT_ALWAYS;
    }
    if mode == AdmissionMode::Off || !has_projection_candidate(access) {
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
    if !shader.producer.is_native() || mode == AdmissionMode::Strict {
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
#[inline]
pub(super) fn resolve_probe(probe: &AtomicU8, used_projection: bool) {
    let next = if used_projection { ADMIT_ALWAYS } else { DIRECT_ALWAYS };
    let _ = probe.compare_exchange(PROBE_FIRST, next, Ordering::Release, Ordering::Relaxed);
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
        resolve_probe(&p, true);
        assert_eq!(p.load(Ordering::Acquire), DIRECT_ALWAYS);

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
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &strict, false), ADMIT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &dbg, false), ADMIT_ALWAYS);
        // Compat with no guards/projections goes straight to DirectAlways under Auto.
        assert_eq!(initial_compute_admission(AdmissionMode::Auto, &compat, false), DIRECT_ALWAYS);
        // Explicit Strict overrides Compat.
        assert_eq!(initial_compute_admission(AdmissionMode::Strict, &compat, false), ADMIT_ALWAYS);
        // Axis guard or Off still preserves hard-guard admission.
        assert_eq!(initial_compute_admission(AdmissionMode::Off, &compat, true), ADMIT_ALWAYS);
        assert_eq!(initial_compute_admission(AdmissionMode::Off, &strict, false), DIRECT_ALWAYS);
    }
}
